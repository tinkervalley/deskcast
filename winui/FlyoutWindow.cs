using System.Diagnostics;
using System.Runtime.InteropServices;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;
using Windows.Graphics;
using VirtualKey = Windows.System.VirtualKey;
using Windows.UI.ViewManagement;

namespace DeskCast.Panel;

public sealed partial class MainWindow
{
    private DispatcherQueueTimer? openingSlide;
    private bool isWindowActive;
    private Storyboard? pageSlide;

    private void ConfigureFlyout()
    {
        SystemBackdrop = new DesktopAcrylicBackdrop();
        var presenter = OverlappedPresenter.Create();
        presenter.SetBorderAndTitleBar(true, false);
        presenter.IsAlwaysOnTop = true;
        presenter.IsResizable = presenter.IsMaximizable = presenter.IsMinimizable = false;
        AppWindow.SetPresenter(presenter);
        AppWindow.IsShownInSwitchers = false;
        var handle = WinRT.Interop.WindowNative.GetWindowHandle(this);
        int round = 2;
        if (OperatingSystem.IsWindowsVersionAtLeast(10, 0, 22000))
            _ = DwmSetWindowAttribute(handle, 33, ref round, sizeof(int));

        Activated += (window, args) =>
        {
            isWindowActive = args.WindowActivationState != WindowActivationState.Deactivated;
            if (isWindowActive) return;
            DispatcherQueue.TryEnqueue(() =>
            {
                if (isWindowActive || !AppWindow.IsVisible || dialogOpen || closing) return;
                var foreground = GetForegroundWindow();
                if (foreground == IntPtr.Zero) return;
                _ = GetWindowThreadProcessId(foreground, out var owner);
                if (owner != Environment.ProcessId) DismissFlyout(dismissed: true);
            });
        };
        Root.AddHandler(UIElement.KeyDownEvent, new KeyEventHandler((_, args) =>
        {
            if (args.Handled || args.Key != VirtualKey.Escape || dialogOpen) return;
            args.Handled = true;
            DismissFlyout(dismissed: false);
        }), true);
    }

    internal void OpenFromLaunch()
    {
        var placement = Environment.GetCommandLineArgs().Skip(1)
            .Select(arg => int.TryParse(arg, out var value) ? (int?)value : null).ToArray();
        ShowFlyout(placement);
    }

    private void ShowFlyout(int?[] placement)
    {
        var scale = DpiScale();
        var bounds = placement is [int x, int y, int width, int height] && width > 0 && height > 0
            ? new RectInt32(x, y, width, height) : DefaultBounds(scale);
        var animate = !AppWindow.IsVisible && new UISettings().AnimationsEnabled;
        openingSlide?.Stop();

        AppWindow.MoveAndResize(bounds);
        var distance = animate ? (int)Math.Round(40 * DpiScale()) : 0;
        if (distance > 0) AppWindow.Move(new PointInt32(bounds.X, bounds.Y + distance));
        Activate();
        if (distance <= 0) return;

        var time = new Stopwatch();
        var timer = DispatcherQueue.CreateTimer();
        openingSlide = timer;
        timer.Interval = TimeSpan.FromMilliseconds(15);
        timer.Tick += (_, _) =>
        {
            if (!time.IsRunning) time.Start();
            var progress = Math.Min(1, time.Elapsed.TotalMilliseconds / 210);
            var offset = (int)Math.Round(distance * Math.Pow(1 - progress, 3));
            AppWindow.Move(new PointInt32(bounds.X, bounds.Y + offset));
            if (progress >= 1) timer.Stop();
        };
        timer.Start();
    }

    private void AnimatePage(FrameworkElement page, double offset)
    {
        pageSlide?.Stop();
        if (!new UISettings().AnimationsEnabled) return;
        var translation = new TranslateTransform();
        page.RenderTransform = translation;
        var transition = new DoubleAnimation
        {
            From = offset,
            To = 0,
            Duration = TimeSpan.FromMilliseconds(175),
            EnableDependentAnimation = true,
            EasingFunction = new CubicEase { EasingMode = EasingMode.EaseOut },
        };
        Storyboard.SetTarget(transition, translation);
        Storyboard.SetTargetProperty(transition, nameof(TranslateTransform.X));
        var slide = new Storyboard();
        slide.Children.Add(transition);
        pageSlide = slide;
        slide.Begin();
    }

    private RectInt32 DefaultBounds(double scale)
    {
        var work = DisplayArea.GetFromWindowId(AppWindow.Id, DisplayAreaFallback.Primary).WorkArea;
        var gap = (int)Math.Round(10 * scale);
        var width = Math.Max(1, Math.Min((int)Math.Round(420 * scale), work.Width - 2 * gap));
        var height = Math.Max(1, Math.Min((int)Math.Round(514 * scale), work.Height - 2 * gap));
        return new RectInt32(work.X + work.Width - width - gap, work.Y + work.Height - height - gap, width, height);
    }

    private double DpiScale()
    {
        var dpi = GetDpiForWindow(WinRT.Interop.WindowNative.GetWindowHandle(this));
        return dpi == 0 ? 1 : dpi / 96.0;
    }

    private void HidePanel()
    {
        openingSlide?.Stop();
        pageSlide?.Stop();
        AppWindow.Hide();
        ShowConnectionPage(false, animate: false);
        Devices.SelectedIndex = -1;
    }

    private void DismissFlyout(bool dismissed)
    {
        HidePanel();
        _ = ReportHidden(dismissed);
    }

    [DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr window, int attribute, ref int value, int size);

    [DllImport("user32.dll")]
    private static extern uint GetDpiForWindow(IntPtr window);

    [DllImport("user32.dll")]
    private static extern IntPtr GetForegroundWindow();

    [DllImport("user32.dll")]
    private static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
}
