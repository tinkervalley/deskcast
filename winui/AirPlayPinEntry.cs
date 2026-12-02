using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.System;

namespace DeskCast.Panel;

internal sealed class AirPlayPinEntry : StackPanel
{
    private readonly TextBox[] digits = new TextBox[4];
    private bool updating;

    public AirPlayPinEntry()
    {
        Orientation = Orientation.Horizontal;
        HorizontalAlignment = HorizontalAlignment.Center;
        Spacing = 10;

        for (var i = 0; i < digits.Length; i++)
        {
            int index = i;
            var box = new TextBox
            {
                Width = 54,
                Height = 60,
                FontSize = 28,
                TextAlignment = TextAlignment.Center,
                VerticalContentAlignment = VerticalAlignment.Center,
                Padding = new Thickness(0),
                IsSpellCheckEnabled = false,
                InputScope = new InputScope { Names = { new InputScopeName(InputScopeNameValue.Number) } },
            };
            AutomationProperties.SetName(box, $"AirPlay code digit {index + 1} of {digits.Length}");
            digits[i] = box;
            box.GotFocus += (_, _) => box.SelectAll();
            box.TextChanged += (_, _) => UpdateDigit(index);
            box.PreviewKeyDown += (_, args) =>
            {
                if (args.Key != VirtualKey.Back || box.Text.Length != 0 || index == 0) return;
                args.Handled = true;
                digits[index - 1].Text = "";
                digits[index - 1].Focus(FocusState.Keyboard);
            };
            Children.Add(box);
        }
    }

    public string Code => string.Concat(digits.Select(box => box.Text));
    public bool IsComplete => digits.All(box => box.Text.Length == 1);
    public event Action? Changed;

    public void FocusFirst() => digits[0].Focus(FocusState.Programmatic);

    private void UpdateDigit(int index)
    {
        if (updating) return;
        var text = digits[index].Text;
        var typed = text.Where(char.IsAsciiDigit).Take(digits.Length).ToArray();
        int start = typed.Length == digits.Length ? 0 : index;

        updating = true;
        if (typed.Length == 0)
        {
            if (text.Length != 0) digits[index].Text = "";
        }
        else
        {
            int written = Math.Min(typed.Length, digits.Length - start);
            for (var i = 0; i < written; i++)
                digits[start + i].Text = typed[i].ToString();

            int next = Math.Min(start + written, digits.Length - 1);
            if (next != index)
                digits[next].Focus(FocusState.Programmatic);
            else
                digits[index].SelectAll();
        }
        updating = false;
        Changed?.Invoke();
    }
}
