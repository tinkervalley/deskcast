using System.Text.Json;
using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.Storage.Pickers;

namespace DeskCast.Panel;

public sealed partial class MainWindow : Window
{
    private sealed record Device(string Id, string Name, string Address, string? Model, string[] Services, int? Port, string? AddedHost)
    {
        public bool IsSpeaker => Services.Contains("RAOP") && !Services.Contains("AirPlay")
            || (Model?.Contains("HomePod", StringComparison.OrdinalIgnoreCase) ?? false);
        public bool CanScreen => !IsSpeaker && (Services.Length == 0 || Services.Contains("AirPlay"));
        public bool CanPlay => Services.Contains("AirPlay") || Services.Contains("RAOP");
        public string Type => IsSpeaker ? "Speaker" : Model ?? (AddedHost is null ? "AirPlay display" : "Added by address");
    }

    private sealed record Choice(string Label, object? Value);
    private sealed record ScreenSession(string Address, string Name, string Status, string Action, bool Stopping);
    private readonly Backend backend = new();
    private readonly Dictionary<string, TaskCompletionSource<JsonElement>> senderRequests = new();
    private readonly List<Device> discovered = [];
    private readonly Dictionary<string, bool> mediaStatus = new(StringComparer.OrdinalIgnoreCase);
    private readonly HashSet<string> stoppingScreens = new(StringComparer.OrdinalIgnoreCase);
    private ScreenSession[] displayedSessions = [];
    private JsonElement prefs;
    private JsonElement targets;
    private int mirrorRevision;
    private JsonElement displayDriver;
    private Device? selected;
    private string? expandedId;
    private Button? mirrorButton;
    private Button? extendButton;
    private bool ready;
    private bool loadingOptions;
    private bool refreshing;
    private bool sharing;
    private bool pairingScreen;
    private bool dialogOpen;
    private bool closing;
    private bool? activeExtend;
    private ComboBox? resolution;
    private ComboBox? frameRate;
    private ComboBox? bitrate;
    private ComboBox? latency;
    private ComboBox? encoder;
    private CheckBox? pointer;
    private CheckBox? audio;

    public MainWindow()
    {
        InitializeComponent();
        ConfigureFlyout();
        AppWindow.Closing += (window, args) =>
        {
            if (closing) return;
            args.Cancel = true;
            DismissFlyout(dismissed: false);
        };
        backend.Event += OnBackendEvent;
        backend.Disconnected += () => { closing = true; Close(); };
        backend.Listen(DispatcherQueue);
        Root.Loaded += (_, _) => _ = Initialize();
    }

    private async Task Initialize()
    {
        if (ready) return;
        ready = true;
        try
        {
            prefs = await backend.Call("get_prefs");
            targets = (await backend.Call("mirror_status")).Property("targets");
            RenderStatus();
            await Refresh();
        }
        catch (Exception error) { ShowError(error.Message); }
    }

    private void CloseClicked(object sender, RoutedEventArgs args) => DismissFlyout(dismissed: false);

    private async Task ReportHidden(bool dismissed)
    {
        try { await backend.Call("panel_hidden", new { dismissed }); }
        catch (Exception error) { Console.Error.WriteLine(error.Message); }
    }

    private void OnBackendEvent(string name, JsonElement payload)
    {
        switch (name)
        {
            case "show":
                ShowFlyout(payload.Items().Select(item => item.TryGetInt32(out var coordinate) ? (int?)coordinate : null).ToArray());
                _ = Refresh();
                _ = PromptForScreenCode();
                break;
            case "hide":
                HidePanel();
                break;
            case "network-changed":
                if (AppWindow.IsVisible) _ = Refresh();
                break;
            case "mirror-status":
                mirrorRevision++;
                targets = payload.Property("targets");
                if (!targets.Items().Any(IsSending)) activeExtend = null;
                RenderStatus();
                _ = PromptForScreenCode();
                break;
            case "sender-event":
                if (payload.Text("id") is { } id && payload.Text("event") is ("devices" or "error" or "playing" or "paired" or "pairing" or "ok" or "stopped")
                    && senderRequests.Remove(id, out var waiter))
                    waiter.TrySetResult(payload);
                if (payload.Text("event") is ("stopped" or "ended" or "failed" or "error") && payload.Text("identifier") is { } identifier)
                {
                    mediaStatus.Remove(identifier);
                    RenderStatus();
                }
                break;
            case "sender-exit":
                foreach (var pending in senderRequests.Values)
                    pending.TrySetException(new IOException(payload.Text("message") ?? "Media playback stopped."));
                senderRequests.Clear();
                mediaStatus.Clear();
                RenderStatus();
                break;
        }
    }

    private async Task<JsonElement> SenderRequest(string method, Dictionary<string, object?> parameters)
    {
        var token = Guid.NewGuid().ToString("N");
        var waiter = new TaskCompletionSource<JsonElement>(TaskCreationOptions.RunContinuationsAsynchronously);
        senderRequests[token] = waiter;
        try
        {
            parameters["id"] = token;
            await backend.Call(method, method == "sender_send" ? new { command = parameters } : parameters);
            return await waiter.Task.WaitAsync(TimeSpan.FromSeconds(32));
        }
        finally { senderRequests.Remove(token); }
    }

    private Task<JsonElement> SenderCommand(string command, Dictionary<string, object?>? parameters = null)
    {
        parameters ??= new();
        parameters["cmd"] = command;
        return SenderRequest("sender_send", parameters);
    }

    private async Task Refresh()
    {
        if (refreshing || !ready) return;
        refreshing = Scanning.IsActive = true;
        try
        {
            RenderDevices();
            var reply = await SenderCommand("scan", new() { ["timeout"] = 5 });
            if (reply.Text("event") == "error") throw new InvalidOperationException(reply.Text("message"));
            discovered.Clear();
            foreach (var entry in reply.Property("devices").Items())
                if (entry.Text("identifier") is { } id && entry.Text("address") is { } address)
                    discovered.Add(new Device(id, entry.Text("name") ?? address, address, entry.Text("model"),
                        entry.Strings("services"), null, null));
        }
        catch (Exception error) { ShowError(error.Message); }
        finally
        {
            refreshing = Scanning.IsActive = false;
            RenderDevices();
        }
    }

    private IEnumerable<Device> AllDevices()
    {
        var devices = discovered.ToList();
        foreach (var added in prefs.Property("added_devices").Items())
        {
            var host = added.Text("host");
            if (host is null) continue;
            var id = added.Text("cast_id");
            var index = devices.FindIndex(device => device.Address.Equals(host, StringComparison.OrdinalIgnoreCase) || device.Id == id);
            var port = added.Number("port");
            if (index >= 0) devices[index] = devices[index] with { Port = port ?? devices[index].Port, AddedHost = host };
            else devices.Add(new Device(id ?? host, added.Text("name") ?? host, host, null, id is null ? [] : ["AirPlay"], port, host));
        }
        return devices;
    }

    private void RenderDevices()
    {
        var allowed = prefs.Strings("visible_devices").ToHashSet(StringComparer.OrdinalIgnoreCase);
        var hidden = prefs.Strings("hidden_devices").ToHashSet(StringComparer.OrdinalIgnoreCase);
        var visible = AllDevices().Where(device => (allowed.Count == 0 || allowed.Contains(device.Name)
            || allowed.Contains(device.Id) || allowed.Contains(device.Address)) && (ShowHidden.IsChecked || !hidden.Contains(device.Id))).ToList();
        if (expandedId is not null && visible.All(device => device.Id != expandedId)) expandedId = null;
        mirrorButton = extendButton = null;
        DeviceRows.Children.Clear();
        foreach (var device in visible)
        {
            var expanded = expandedId == device.Id;
            var sending = IsSending(StatusFor(device));
            var subtitle = hidden.Contains(device.Id) ? "Hidden"
                : sending && activeExtend == true ? "Extended desktop"
                : sending ? "Sharing screen"
                : device.Type;
            var row = new Grid { MinHeight = 48, Padding = new Thickness(6, 4, 4, 4), ColumnSpacing = 4 };
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            var open = new Button
            {
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Left,
                Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent),
                BorderThickness = new Thickness(0),
                Padding = new Thickness(4, 2, 4, 2),
            };
            var line = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 12 };
            line.Children.Add(new FontIcon { Glyph = device.IsSpeaker ? "\uE7F5" : "\uE7F4", VerticalAlignment = VerticalAlignment.Center });
            var metadata = new StackPanel { Spacing = 1, VerticalAlignment = VerticalAlignment.Center };
            metadata.Children.Add(new TextBlock { Text = device.Name, TextTrimming = TextTrimming.CharacterEllipsis });
            metadata.Children.Add(new TextBlock { Text = subtitle, FontSize = 12, Opacity = .72 });
            line.Children.Add(metadata);
            open.Content = line;
            AutomationProperties.SetName(open, device.Name);
            var captured = device;
            open.Click += async (_, _) => await ToggleDevice(captured);
            var more = new Button
            {
                Content = new FontIcon { Glyph = "\uE712", FontSize = 16 },
                VerticalAlignment = VerticalAlignment.Center,
                Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent),
                BorderThickness = new Thickness(0),
            };
            AutomationProperties.SetName(more, "Advanced settings for " + device.Name);
            ToolTipService.SetToolTip(more, "Advanced settings");
            more.Click += async (_, _) => await OpenAdvanced(captured);
            Grid.SetColumn(more, 1);
            row.Children.Add(open);
            row.Children.Add(more);
            var card = new StackPanel();
            card.Children.Add(row);
            if (expanded && device.CanScreen)
            {
                var actions = new Grid { ColumnSpacing = 8, Padding = new Thickness(44, 0, 8, 8) };
                actions.ColumnDefinitions.Add(new ColumnDefinition());
                actions.ColumnDefinitions.Add(new ColumnDefinition());
                var mirror = new Button { Content = "Mirror", HorizontalAlignment = HorizontalAlignment.Stretch, Style = (Style)Application.Current.Resources["AccentButtonStyle"] };
                var extend = new Button { Content = "Extend", HorizontalAlignment = HorizontalAlignment.Stretch };
                mirror.IsEnabled = !sharing && !loadingOptions && !sending;
                extend.IsEnabled = mirror.IsEnabled && displayDriver.Flag("available");
                mirror.Click += async (_, _) => await StartShare(captured, false);
                extend.Click += async (_, _) => await StartShare(captured, true);
                Grid.SetColumn(extend, 1);
                actions.Children.Add(mirror);
                actions.Children.Add(extend);
                mirrorButton = mirror;
                extendButton = extend;
                card.Children.Add(actions);
                if (!displayDriver.Flag("available"))
                    card.Children.Add(new TextBlock { Text = "Extend requires the virtual display driver.", Margin = new Thickness(44, 0, 8, 8), Opacity = .72, TextWrapping = TextWrapping.Wrap });
            }
            DeviceRows.Children.Add(card);
        }
        EmptyDevices.Visibility = DeviceRows.Children.Count == 0 ? Visibility.Visible : Visibility.Collapsed;
        EmptyDevices.Text = refreshing ? "Looking for AirPlay devices…" : "No devices found. Refresh or add a device by address from the menu.";
    }

    private async Task ToggleDevice(Device device)
    {
        expandedId = expandedId == device.Id ? null : device.Id;
        selected = expandedId is null ? null : device;
        Notice.IsOpen = false;
        RenderDevices();
        if (expandedId == device.Id && device.CanScreen)
        {
            loadingOptions = true;
            RenderStatus();
            await Try(LoadSharingOptions);
            loadingOptions = false;
            RenderDevices();
        }
    }

    private async Task OpenAdvanced(Device device)
    {
        selected = device;
        Notice.IsOpen = false;
        await Try(LoadSharingOptions);
        PlayLink.Visibility = MediaUrl.Visibility = device.IsSpeaker ? Visibility.Collapsed : Visibility.Visible;
        var panel = new StackPanel { Spacing = 12 };
        var moved = new List<FrameworkElement>();
        void Take(FrameworkElement element)
        {
            if (element.Parent is Microsoft.UI.Xaml.Controls.Panel parent) parent.Children.Remove(element);
            panel.Children.Add(element);
            moved.Add(element);
        }
        if (device.CanScreen)
        {
            Displays.Visibility = Displays.Items.Count > 1 ? Visibility.Visible : Visibility.Collapsed;
            Take(Displays);
            Take(Options);
            Take(DriverHelp);
        }
        if (device.CanPlay)
        {
            Take(MediaUrl);
            if (PlayLink.Parent is FrameworkElement playRow) Take(playRow);
            if (PauseMedia.Parent is FrameworkElement playbackRow) Take(playbackRow);
        }
        var hiddenNow = prefs.Strings("hidden_devices").Contains(device.Id, StringComparer.OrdinalIgnoreCase);
        var hide = new Button { Content = hiddenNow ? "Unhide device" : "Hide device", HorizontalAlignment = HorizontalAlignment.Left };
        hide.Click += async (_, _) => await Try(async () =>
        {
            await backend.Call("set_device_hidden", new { identifier = device.Id, hidden = !hiddenNow });
            prefs = await backend.Call("get_prefs");
            RenderDevices();
        });
        panel.Children.Add(hide);
        if (device.AddedHost is { } host)
        {
            var remove = new Button { Content = "Remove saved address", HorizontalAlignment = HorizontalAlignment.Left };
            remove.Click += async (_, _) => await Try(async () =>
            {
                await backend.Call("added_device_remove", new { host });
                prefs = await backend.Call("get_prefs");
                expandedId = null;
                RenderDevices();
            });
            panel.Children.Add(remove);
        }
        try
        {
            var dialog = MakeDialog(device.Name, new ScrollViewer { Content = panel, MaxHeight = 420 }, "Save");
            if (await ShowDialog(dialog) == ContentDialogResult.Primary)
                await Try(SaveAdvancedOptions);
        }
        finally
        {
            foreach (var element in moved)
            {
                if (element.Parent is Microsoft.UI.Xaml.Controls.Panel parent) parent.Children.Remove(element);
                OptionStore.Children.Add(element);
            }
            RenderStatus();
        }
    }

    private async Task SaveAdvancedOptions()
    {
        var oldOptions = prefs.Property("mirror");
        prefs = await backend.Call("set_mirror_options", new
        {
            options = new
            {
                fps = Chosen(frameRate), bitrate_kbps = Chosen(bitrate), latency_ms = Chosen(latency),
                hwaccel = Chosen(encoder), video_codec = oldOptions.Text("video_codec"),
                virtual_resolution = oldOptions.Text("virtual_resolution"), show_cursor = pointer?.IsChecked,
                audio = audio?.IsChecked,
            }
        });
    }

    private async Task LoadSharingOptions()
    {
        var deviceId = selected?.Id;
        var physical = backend.Call("mirror_displays");
        var virtualStatus = backend.Call("virtual_display_status");
        var capabilities = backend.Call("mirror_capabilities");
        var preferences = backend.Call("get_prefs");
        await Task.WhenAll(physical, virtualStatus, capabilities, preferences);
        if (selected?.Id != deviceId) return;
        displayDriver = virtualStatus.Result;
        var displayChoices = physical.Result.Items()
            .Where(item => item.Text("name") != displayDriver.Text("name"))
            .OrderByDescending(item => item.Flag("primary"))
            .Select(item => new ComboBoxItem { Content = $"{item.Number("width")} × {item.Number("height")}", Tag = item.Number("index") })
            .ToList();
        Displays.ItemsSource = displayChoices;
        Displays.SelectedIndex = displayChoices.Count > 0 ? 0 : -1;
        ExtendOption.IsEnabled = displayDriver.Flag("available");
        DriverHelp.Visibility = ExtendOption.IsEnabled ? Visibility.Collapsed : Visibility.Visible;
        if (!ExtendOption.IsEnabled && ShareMode.SelectedIndex == 1) ShareMode.SelectedIndex = 0;
        BuildAdvanced(preferences.Result, deviceId, capabilities.Result.Flag("audio"));
        RenderStatus();
    }

    private void BuildAdvanced(JsonElement preferences, string? deviceId, bool sound)
    {
        var saved = preferences.Property("mirror");
        var sizes = displayDriver.Property("resolutions").Items()
            .Select(item => item.Items().Select(part => part.GetInt32()).ToArray())
            .Select(size => new Choice($"{size[0]} × {size[1]}", $"{size[0]}x{size[1]}")).ToArray();
        JsonElement[] savedResolution = deviceId is null ? [] : preferences.Property("extend_profiles")
            .Property(deviceId.ToLowerInvariant()).Property("resolution").Items().ToArray();
        var preferredSize = savedResolution.Length == 2
            ? $"{savedResolution[0].GetInt32()}x{savedResolution[1].GetInt32()}"
            : saved.Text("virtual_resolution");
        Options.Children.Clear();
        resolution = AddOptions("Extended display resolution",
            sizes.Any(size => Equals(size.Value, preferredSize)) ? preferredSize : "1920x1080", sizes);
        frameRate = AddOptions("Frame rate", saved.Number("fps"), new("Automatic", null), new("30 fps", 30), new("60 fps", 60));
        bitrate = AddOptions("Quality", saved.Number("bitrate_kbps"), new("Automatic", null), new("3 Mbps", 3000), new("8 Mbps", 8000), new("12 Mbps", 12000));
        latency = AddOptions("Delay", saved.Number("latency_ms"), new("Automatic", null), new("0.1 s", 100), new("0.25 s", 250), new("0.5 s", 500));
        encoder = AddOptions("Encoder", saved.Text("hwaccel"), new("Automatic", null), new("Graphics card", "nvenc"), new("Processor", "none"));
        pointer = new CheckBox { Content = "Show the pointer", IsChecked = saved.Property("show_cursor").ValueKind != JsonValueKind.False };
        Options.Children.Add(pointer);
        audio = null;
        if (sound)
        {
            audio = new CheckBox { Content = "Include sound", IsChecked = saved.Property("audio").ValueKind != JsonValueKind.False };
            Options.Children.Add(audio);
        }
    }

    private ComboBox AddOptions(string header, object? value, params Choice[] choices)
    {
        var box = new ComboBox { Header = header, ItemsSource = choices.Select(choice => new ComboBoxItem { Content = choice.Label, Tag = choice.Value }).ToArray(),
            HorizontalAlignment = HorizontalAlignment.Stretch };
        var index = Array.FindIndex(choices, choice => Equals(choice.Value, value));
        box.SelectedIndex = index < 0 ? 0 : index;
        Options.Children.Add(box);
        return box;
    }

    private static object? Chosen(ComboBox? box) => (box?.SelectedItem as ComboBoxItem)?.Tag;
    private static bool IsSending(JsonElement target) => target.Text("phase") is "connecting" or "code" or "mirroring";
    private JsonElement StatusFor(Device device) => targets.Items().FirstOrDefault(target => target.Text("target") == device.Address);

    private void RenderActiveSharing()
    {
        var sessions = targets.Items().Where(IsSending).Select(target =>
        {
            var address = target.Text("target")!;
            var stopping = stoppingScreens.Contains(address);
            var connected = target.Text("phase") == "mirroring";
            var status = target.Text("phase") switch
            {
                "code" => "Waiting for AirPlay code",
                "mirroring" when activeExtend == true => "Extended desktop",
                "mirroring" when activeExtend == false => "Mirroring screen",
                "mirroring" => "Sharing screen",
                _ => "Connecting…",
            };
            return new ScreenSession(address, target.Text("device") ?? address, status,
                stopping ? "Stopping…" : connected ? "Stop sharing" : "Cancel", stopping);
        }).ToArray();
        if (sessions.SequenceEqual(displayedSessions)) return;
        displayedSessions = sessions;
        ActiveSharing.Visibility = sessions.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        ActiveSharingRows.Children.Clear();
        foreach (var session in sessions)
        {
            var row = new Grid { ColumnSpacing = 12 };
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            var details = new StackPanel { Spacing = 2, VerticalAlignment = VerticalAlignment.Center };
            details.Children.Add(new TextBlock { Text = session.Name, TextTrimming = TextTrimming.CharacterEllipsis });
            details.Children.Add(new TextBlock { Text = session.Status, FontSize = 12, TextTrimming = TextTrimming.CharacterEllipsis });
            var action = new Button { Content = session.Action, IsEnabled = !session.Stopping, MinHeight = 32 };
            AutomationProperties.SetName(action, session.Action + " with " + session.Name);
            action.Click += async (_, _) => await StopScreenSharing(session.Address);
            Grid.SetColumn(action, 1);
            row.Children.Add(details);
            row.Children.Add(action);
            ActiveSharingRows.Children.Add(row);
        }
    }

    private void RenderStatus()
    {
        RenderActiveSharing();
        var target = selected is null ? default : StatusFor(selected);
        var sending = IsSending(target);
        var canStart = !sharing && !loadingOptions && !sending && activeExtend is null;
        if (mirrorButton is not null) mirrorButton.IsEnabled = canStart;
        if (extendButton is not null) extendButton.IsEnabled = canStart && displayDriver.Flag("available");
        var isPlaying = selected is not null && mediaStatus.ContainsKey(selected.Id);
        StopMedia.Visibility = isPlaying ? Visibility.Visible : Visibility.Collapsed;
        PauseMedia.Visibility = isPlaying && selected?.IsSpeaker != true ? Visibility.Visible : Visibility.Collapsed;
        PauseMedia.Content = isPlaying && mediaStatus[selected!.Id] ? "Resume" : "Pause";
        Displays.Visibility = Displays.Items.Count > 1 ? Visibility.Visible : Visibility.Collapsed;
        if (resolution is not null) resolution.IsEnabled = activeExtend != true;
        if (target.Text("message") is { Length: > 0 } message && target.Text("phase") == "error") ShowError(message);
    }

    private async Task StartShare(Device device, bool extend)
    {
        if (sharing) return;
        selected = device;
        ShareMode.SelectedIndex = extend ? 1 : 0;
        sharing = true;
        Notice.IsOpen = false;
        RenderStatus();
        await Try(async () =>
        {
            await SaveAdvancedOptions();
            var size = Chosen(resolution) as string ?? "1920x1080";
            var revision = mirrorRevision;
            var snapshot = await backend.Call("mirror_start", new
            {
                target = device.Address, port = device.Port, name = device.Name, display = Chosen(Displays),
                identifier = device.Id,
                virtual_resolution = extend ? size.Split('x').Select(int.Parse).ToArray() : null,
            });
            if (mirrorRevision == revision) targets = snapshot.Property("targets");
            activeExtend = targets.Items().Any(IsSending) ? extend : null;
        });
        sharing = false;
        RenderDevices();
    }

    private async Task StopScreenSharing(string address)
    {
        if (!stoppingScreens.Add(address)) return;
        Notice.IsOpen = false;
        await Try(async () =>
        {
            RenderStatus();
            var revision = mirrorRevision;
            var snapshot = await backend.Call("mirror_stop", new { target = address });
            if (mirrorRevision == revision) targets = snapshot.Property("targets");
            if (!targets.Items().Any(IsSending)) activeExtend = null;
            RenderStatus();
            if (expandedId is not null) await LoadSharingOptions();
        });
        stoppingScreens.Remove(address);
        RenderStatus();
    }

    private async Task PromptForScreenCode()
    {
        if (pairingScreen || dialogOpen || !AppWindow.IsVisible) return;
        var target = targets.Items().FirstOrDefault(item => item.Text("phase") == "code");
        if (target.Text("target") is not { } address) return;
        pairingScreen = true;
        try
        {
            var code = await AskCode(target.Text("device") ?? "the display", target.Text("credential") == "password", target.Text("message"));
            if (code is null) await backend.Call("mirror_stop", new { target = address });
            else await backend.Call("mirror_code", new { target = address, code });
        }
        catch (Exception error) { ShowError(error.Message); }
        finally { pairingScreen = false; }
    }

    private async Task<string?> AskCode(string device, bool isPassword, string? message)
    {
        var pin = isPassword ? null : new AirPlayPinEntry();
        var password = isPassword ? new PasswordBox { Header = "AirPlay password" } : null;
        var panel = new StackPanel { Spacing = 16 };
        panel.Children.Add(new TextBlock { Text = message ?? (isPassword
            ? "Enter the AirPlay password set on the device." : "Enter the four digits shown on the display."), TextWrapping = TextWrapping.Wrap });
        if (pin is not null) panel.Children.Add(pin);
        if (password is not null) panel.Children.Add(password);
        var dialog = MakeDialog(device, panel, "Connect");
        dialog.DefaultButton = ContentDialogButton.Primary;
        dialog.IsPrimaryButtonEnabled = false;
        if (pin is not null)
        {
            dialog.Opened += (_, _) => pin.FocusFirst();
            pin.Changed += () => dialog.IsPrimaryButtonEnabled = pin.IsComplete;
        }
        if (password is not null)
            password.PasswordChanged += (_, _) => dialog.IsPrimaryButtonEnabled = password.Password.Length != 0;
        return await ShowDialog(dialog) == ContentDialogResult.Primary ? password?.Password ?? pin!.Code : null;
    }

    private async void PlayLinkClicked(object sender, RoutedEventArgs args)
    {
        if (selected is not { } device) return;
        var address = MediaUrl.Text.Trim();
        if (!Uri.TryCreate(address, UriKind.Absolute, out var uri) || uri.Scheme is not ("http" or "https"))
        {
            ShowError("Enter a valid HTTP or HTTPS media link.");
            return;
        }
        await Try(() => Play(device, address));
    }

    private async void ChooseFileClicked(object sender, RoutedEventArgs args)
    {
        if (selected is not { } device) return;
        await Try(async () =>
        {
            var picker = new FileOpenPicker();
            WinRT.Interop.InitializeWithWindow.Initialize(picker, WinRT.Interop.WindowNative.GetWindowHandle(this));
            foreach (var extension in device.IsSpeaker ? new[] { ".mp3", ".aac", ".m4a", ".wav", ".flac" }
                : new[] { ".mp4", ".m4v", ".mov", ".mp3", ".m4a", ".aac", ".wav" })
                picker.FileTypeFilter.Add(extension);
            Windows.Storage.StorageFile? file;
            dialogOpen = true;
            try { file = await picker.PickSingleFileAsync(); }
            finally { dialogOpen = false; }
            if (file is not null) await Play(device, file.Path);
        });
    }

    private async Task Play(Device device, string location)
    {
        Notice.IsOpen = false;
        var parameters = new Dictionary<string, object?>
        {
            ["identifier"] = device.Id, ["name"] = device.Name, ["address"] = device.Address,
            [device.IsSpeaker ? "path" : "url"] = location,
        };
        var command = device.IsSpeaker ? "stream_file" : "play_url";
        var reply = await SenderCommand(command, parameters);
        if (reply.Text("code") == "needs_pairing")
        {
            var pairing = await SenderRequest("sender_pair_begin", new()
            {
                ["identifier"] = device.Id, ["name"] = device.Name, ["address"] = device.Address,
                ["protocol"] = device.IsSpeaker ? "RAOP" : "AirPlay",
            });
            if (pairing.Text("event") == "error") throw new InvalidOperationException(pairing.Text("message"));
            string? message = null;
            while (true)
            {
                var code = await AskCode(device.Name, pairing.Text("credential") == "password", message);
                if (code is null)
                {
                    await SenderRequest("sender_pair_cancel", new() { ["identifier"] = device.Id });
                    return;
                }
                var result = await SenderRequest("sender_pair_code", new() { ["identifier"] = device.Id, ["code"] = code });
                if (result.Text("code") == "wrong_code")
                {
                    message = result.Text("message");
                    continue;
                }
                if (result.Text("event") == "error") throw new InvalidOperationException(result.Text("message"));
                break;
            }
            reply = await SenderCommand(command, parameters);
        }
        if (reply.Text("event") == "error") throw new InvalidOperationException(reply.Text("message"));
        if (reply.Text("event") == "playing") mediaStatus[device.Id] = false;
        RenderStatus();
    }

    private async void PauseMediaClicked(object sender, RoutedEventArgs args)
    {
        if (selected is not { } device || !mediaStatus.TryGetValue(device.Id, out var paused)) return;
        await Try(async () =>
        {
            var reply = await SenderCommand(paused ? "resume" : "pause", new()
            {
                ["identifier"] = device.Id, ["name"] = device.Name, ["address"] = device.Address,
            });
            if (reply.Text("event") == "error") throw new InvalidOperationException(reply.Text("message"));
            if (mediaStatus.ContainsKey(device.Id)) mediaStatus[device.Id] = !paused;
            RenderStatus();
        });
    }

    private async void StopMediaClicked(object sender, RoutedEventArgs args)
    {
        if (selected is not { } device) return;
        await Try(async () =>
        {
            await backend.Call("sender_stop", new { identifier = device.Id });
            mediaStatus.Remove(device.Id);
            RenderStatus();
        });
    }

    private async void SettingsClicked(object sender, RoutedEventArgs args) => await Try(async () =>
    {
        var start = new ToggleSwitch { Header = "Start Display Cast at sign-in", IsOn = prefs.Flag("start_at_login") };
        var devices = new TextBox { Header = "Visible devices", AcceptsReturn = true, TextWrapping = TextWrapping.Wrap,
            MinHeight = 96, Text = string.Join(Environment.NewLine, prefs.Strings("visible_devices")) };
        var panel = new StackPanel { Spacing = 10 };
        panel.Children.Add(start);
        panel.Children.Add(devices);
        panel.Children.Add(new TextBlock { Text = "Enter one device name, address, or ID per line. Leave blank to show all devices.", TextWrapping = TextWrapping.Wrap });
        if (await ShowDialog(MakeDialog("Settings", panel, "Save")) != ContentDialogResult.Primary) return;
        await backend.Call("set_visible_devices", new { devices = devices.Text.Split(['\r', '\n'], StringSplitOptions.RemoveEmptyEntries) });
        prefs = await backend.Call("set_prefs", new { start_at_login = start.IsOn });
        RenderDevices();
    });

    private async void AddDeviceClicked(object sender, RoutedEventArgs args) => await Try(async () =>
    {
        var address = new TextBox { Header = "IP address or hostname", PlaceholderText = "192.168.1.20" };
        var port = new TextBox { Header = "Port (optional)" };
        var label = new TextBox { Header = "Display name (optional)" };
        var panel = new StackPanel { Spacing = 10 };
        panel.Children.Add(address);
        panel.Children.Add(port);
        panel.Children.Add(label);
        if (await ShowDialog(MakeDialog("Add device by address", panel, "Add")) != ContentDialogResult.Primary) return;
        var result = await backend.Call("added_device_check", new { input = address.Text, port = string.IsNullOrWhiteSpace(port.Text) ? null : port.Text });
        var host = result.Text("host")!;
        var scan = await SenderCommand("scan", new() { ["hosts"] = new[] { host }, ["timeout"] = 5 });
        var found = scan.Property("devices").Items().FirstOrDefault();
        var name = string.IsNullOrWhiteSpace(label.Text) ? found.Text("name") ?? host : label.Text.Trim();
        await backend.Call("added_device_save", new { device = new { host, port = result.Number("port"), name, cast_id = found.Text("identifier") } });
        prefs = await backend.Call("get_prefs");
        RenderDevices();
    });

    private ContentDialog MakeDialog(string title, object content, string primary) => new()
    {
        XamlRoot = Root.XamlRoot, Title = title, Content = content, PrimaryButtonText = primary, CloseButtonText = "Cancel",
    };

    private async Task<ContentDialogResult> ShowDialog(ContentDialog dialog)
    {
        if (dialogOpen) return ContentDialogResult.None;
        dialogOpen = true;
        try { return await dialog.ShowAsync(); }
        finally
        {
            dialogOpen = false;
            DispatcherQueue.TryEnqueue(() => _ = PromptForScreenCode());
        }
    }

    private void ModeChanged(object sender, SelectionChangedEventArgs args) => RenderStatus();
    private async void RefreshClicked(object sender, RoutedEventArgs args) => await Refresh();
    private void ShowHiddenClicked(object sender, RoutedEventArgs args) => RenderDevices();

    private async Task Try(Func<Task> work)
    {
        try { await work(); }
        catch (Exception error) { ShowError(error.Message); }
    }

    private void ShowError(string message)
    {
        Notice.Severity = InfoBarSeverity.Error;
        Notice.Message = message;
        Notice.IsOpen = true;
    }
}
