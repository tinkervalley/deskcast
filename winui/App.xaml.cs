using Microsoft.UI.Xaml;

namespace DeskCast.Panel;

public partial class App : Application
{
    private MainWindow? window;

    public App() => InitializeComponent();

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        window = new MainWindow();
        window.OpenFromLaunch();
    }
}
