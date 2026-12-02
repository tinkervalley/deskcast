# Display Cast

The current Windows preview and Display Cast installer are on [`winui-preview`](https://github.com/tinkervalley/display-cast/tree/winui-preview). The instructions below apply to the earlier version on `main`.

DeskCast sends a Windows screen or media to AirPlay devices from the system tray. It is a send-only fork of [open-airplay](https://github.com/parsakhaz/open-airplay).

## Send a screen

1. Open DeskCast from the notification area and choose a device under **Send to**.
2. Select **Mirror screen**, then choose a physical display or add a virtual one.
3. Start mirroring. Pairing prompts appear when the target requires a code.

## Add a virtual display

DeskCast uses [SudoVDA](https://github.com/SudoMaker/SudoVDA) and the [sunshine-vdisplay helper](https://github.com/Zayrick/sunshine-vdisplay/tree/4fccddb0bb837e095e0b804031fb351b857708fa) for Windows virtual monitors. Install the driver through your approved Windows driver deployment process. Build the helper from the linked revision and place `vdisplay.exe` next to `deskcast.exe`. The app installer does not install the driver or helper.

In the **Mirror screen** sheet, enter Width and Height and select **Add virtual display**. The default is **1920 × 1080** at 60 Hz. DeskCast selects the new display once Windows makes it available for capture. Drag a window onto the virtual desktop and start mirroring to show it on the TV. Stop mirroring before removing the display or creating one at a different resolution.

Virtual display support needs a Windows and Apple TV pilot before workstation deployment. Check that Windows uses the new display as an extension, the TV shows that display only, a custom resolution such as 1600 × 900 works, and the display disappears after removal or exit.

## Show only selected devices

Open **Settings → Visible devices** and enter one device name or address per line. Matches are exact and case-insensitive. A blank list shows every device.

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
4. Run `npm run build` from a Windows terminal. The NSIS installer is placed under `src-tauri/target/release/bundle/nsis`.

## Credits and license

DeskCast builds on [open-airplay](https://github.com/parsakhaz/open-airplay), [doubletake](https://github.com/omarroth/doubletake), and [pyatv](https://github.com/postlund/pyatv). See [NOTICE](NOTICE) and the upstream [research timeline](docs/timeline.html) for component credits and provenance. Licensed under [GPL-3.0](LICENSE). AirPlay and Apple TV are trademarks of Apple Inc.
