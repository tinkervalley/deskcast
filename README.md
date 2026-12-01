# DeskCast

DeskCast sends a Windows screen or media to AirPlay devices from the system tray. It is a send-only fork of [open-airplay](https://github.com/parsakhaz/open-airplay).

## Send a screen

1. Open DeskCast from the notification area and choose a device under **Send to**.
2. Select **Share screen**, then choose **Mirror** to share an existing display or **Extend** to create a second desktop for the TV.
3. Start sharing. Pairing prompts appear when the target requires a code.

## Add a virtual display

Install DeskCast normally. **Mirror** works with DeskCast alone. **Extend** requires the separately installed x64 Virtual Display Driver (MttVDD).

1. Download and extract [Virtual Driver Control 25.7.23](https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/25.7.23) from `VDD.Control.25.7.23.zip`.
2. Run Virtual Driver Control and choose **Install** for **Virtual Display Driver**. If Windows requests a restart, restart before using Extend.
3. Open DeskCast and choose **Share screen → Extend**. If the driver is missing or disabled, DeskCast disables Extend.

**Extend** defaults to **1920 × 1080**. Open **Advanced** to choose another resolution or change the stream settings. When the TV is connected, drag a window onto the extended desktop. Stop sharing before changing the resolution. The display driver can also be used by other apps and remains installed after removing DeskCast.

Virtual display support needs a Windows and Apple TV pilot before workstation deployment. Check that Windows uses the new display as an extension, the TV shows that display only, a custom resolution such as 1600 × 900 works, and DeskCast restores the display’s previous mode when sharing stops.

## Show only selected devices

Open **Settings → Visible devices** and enter one device name or address per line. Matches are exact and case-insensitive. A blank list shows every device.

Right-click a device and choose **Hide device** to hide it for your profile. Choose **More → Show hidden devices** to see hidden devices and right-click them to unhide them. The configured visibility list still applies.

To provision this setting, set the top-level `visible_devices` array in each user's `%APPDATA%\com.tinkervalley.deskcast\settings.json`. Device identifiers also work.

```json
{
  "visible_devices": ["Conference Room", "192.168.1.42"]
}
```

## Build the Windows installer

The [Build DeskCast installer workflow](https://github.com/tinkervalley/deskcast/actions/workflows/build-installer.yml) runs on pushes to `main` and can also be started with **Run workflow**. Download **DeskCast-Windows-x64** from the completed run's **Artifacts** section for the NSIS installer and its SHA-256 checksum.

### Build locally

Use Windows x64 with Rust, Node, Go 1.27.3 or later, Python, and MSYS2 UCRT64. DeskCast keeps the upstream sender protocol and sidecar layout.

1. Run `npm ci` from the repository root. Create `sender/.venv` with Python, install `sender/requirements-bootstrap.txt`, `sender/requirements.txt`, and `sender/requirements-build.txt` into it, then run `npm run build-sender`.
2. Create `engine/runtime/bin` and build the mirror sender with `go build -trimpath -o engine/runtime/bin/open-airplay-sender.exe ./cmd/open-airplay`.
3. From MSYS2 UCRT64, run `bash engine/stage-mirror-sender.sh` to stage FFmpeg and its dependencies.
4. In PowerShell, run `npm run build`. The NSIS installer is placed under `src-tauri/target/release/bundle/nsis`.

## Credits and license

DeskCast builds on [open-airplay](https://github.com/parsakhaz/open-airplay), [doubletake](https://github.com/omarroth/doubletake), and [pyatv](https://github.com/postlund/pyatv). See [NOTICE](NOTICE) and the upstream [research timeline](docs/timeline.html) for component credits and provenance. Licensed under [GPL-3.0](LICENSE). AirPlay and Apple TV are trademarks of Apple Inc.
