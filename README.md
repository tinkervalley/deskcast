# Display Cast

Display Cast sends a Windows screen or media to AirPlay devices from the system tray. It is a send-only fork of [open-airplay](https://github.com/parsakhaz/open-airplay).

## Send a screen

1. Click the Display Cast icon in the Windows notification area, or press **Win+K**. Click outside the flyout or press **Esc** to dismiss it.
2. Click a device. **Mirror** and **Extend** appear under that device. **Mirror** shares an existing display. **Extend** creates a second desktop for the TV.
3. Choose **...** beside a device for resolution, quality, sound, and media playback. Pairing prompts appear when the target requires a code.

Display Cast checks [GitHub releases](https://github.com/tinkervalley/display-cast/releases) for a newer version. When one is available, it downloads the installer and opens it. Windows asks for administrator approval before the update is installed.

## Add a virtual display

The Windows installer bundles the code-signed x64 and ARM64 [Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/25.7.23) packages. Setup installs the package that matches the PC. Run the installer normally and select **Install** if Windows asks to approve the driver from **SignPath Foundation**. If Windows requests a restart, finish the restart before using Extend. On a Snapdragon PC, Windows may still refuse the ARM64 driver while Memory Integrity is on.

For unattended installs with `/S`, approve the driver signing certificate in the computer's **Trusted Publishers** store through Group Policy before running setup.

Windows may briefly show the virtual monitor while the driver starts. Setup then disables that adapter, so Windows Display Settings does not keep an extra monitor while you are not using Extend. If setup runs as SYSTEM through Group Policy, Display Cast hides the monitor when it starts in a Windows desktop session. The tray app checks again while idle, including after Windows wakes. The adapter stays listed in Device Manager. Setup records its result in `virtual-display-install.log` in the installation folder. The app records cleanup errors in `%LOCALAPPDATA%\deskcast\logs\virtual-display.log`.

The installer registers a per-machine task named **Display Cast Virtual Display**. The tray app uses it to turn the adapter on for Extend and off again afterward. Any signed-in account can start that task, including an account without administrator rights. The task only enables, disables, or restarts Display Cast's own virtual display adapter.

**Extend** defaults to **1920 × 1080**. Open **Advanced** to choose another resolution or change the stream settings. When the TV is connected, drag a window onto the extended desktop. Stop sharing before changing the resolution. Display Cast removes its bundled virtual monitor from Windows display settings when the last Extend stream stops. The driver stays installed.

To remember where the extended desktop goes, move the virtual display in **Windows Settings → System → Display** while sharing, apply the arrangement, and stop sharing. Display Cast saves the placement and resolution for that TV in your Windows profile. If the physical monitor you arranged it beside is unavailable, the virtual display starts to the right of your current screens. TVs connected to the same Extend session share one virtual display, with the layout saved for the TV that started the session.

Virtual display support needs a Windows and Apple TV pilot before workstation deployment. Check that Windows uses the new display as an extension, the TV shows that display only, a different resolution such as 2560 × 1440 works, and the display disappears after removal or exit.

## Show only selected devices

Open **Settings → Visible devices** and enter one device name or address per line. Matches are exact and case-insensitive. A blank list shows every device.

Right-click a device and choose **Hide device** to hide it for your profile. Choose **More → Show hidden devices** to see hidden devices and right-click them to unhide them. The configured visibility list still applies.

To provision this setting, set the top-level `visible_devices` array in each user's `%APPDATA%\deskcast\settings.json`. Device identifiers also work. Display Cast migrates existing Windows settings on launch and writes logs to `%LOCALAPPDATA%\deskcast\logs`.

```json
{
  "visible_devices": ["Conference Room", "192.168.1.42"]
}
```

## Build the Windows installer

The [CI workflow](https://github.com/tinkervalley/display-cast/actions/workflows/ci.yml) builds the Windows installer on pushes to `main`, on version tags, and when started with **Run workflow**. Download **Display-Cast-Windows-x64** from the completed run's **Artifacts** section for the NSIS installer and its SHA-256 checksum.

To publish a release, push a version tag from the current `main` commit. Tags such as `v1.0` and `v1.0.1` set the installer version. GitHub publishes the Windows setup and its SHA-256 checksum to [Releases](https://github.com/tinkervalley/display-cast/releases) after the Windows checks pass.

### Build locally

Use Windows x64 with Rust, Node, Go 1.27.3 or later, Python, .NET 10, and MSYS2 UCRT64. Display Cast keeps the upstream sender protocol and sidecar layout.

1. Run `npm ci` from the repository root. Create `sender/.venv` with Python, install `sender/requirements-bootstrap.txt`, `sender/requirements.txt`, and `sender/requirements-build.txt` into it, then run `npm run build-sender`.
2. Create `engine/runtime/bin` and build the mirror sender with `go build -trimpath -o engine/runtime/bin/open-airplay-sender.exe ./cmd/open-airplay`.
3. From MSYS2 UCRT64, run `bash engine/stage-mirror-sender.sh` to stage FFmpeg and its dependencies.
4. In PowerShell, run `./engine/stage-virtual-display.ps1` to stage the signed driver, then run `npm run build`. This publishes the native WinUI 3 panel and its Windows App SDK runtime into the bundle. The NSIS installer is placed under `src-tauri/target/release/bundle/nsis`.

## Credits and license

Display Cast builds on [open-airplay](https://github.com/parsakhaz/open-airplay), [doubletake](https://github.com/omarroth/doubletake), and [pyatv](https://github.com/postlund/pyatv). See [NOTICE](NOTICE) and the upstream [research timeline](docs/timeline.html) for component credits and provenance. Licensed under [GPL-3.0](LICENSE). AirPlay and Apple TV are trademarks of Apple Inc.
