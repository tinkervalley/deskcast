use serde::{Deserialize, Serialize};

pub const RESOLUTIONS: [(u32, u32); 5] = [
    (1280, 720),
    (1366, 768),
    (1920, 1080),
    (2560, 1440),
    (3840, 2160),
];

#[derive(Default, Serialize)]
pub struct Status {
    pub available: bool,
    pub name: Option<String>,
    pub resolutions: Vec<(u32, u32)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Profile {
    pub resolution: (u32, u32),
    pub placement: Option<Placement>,
}

#[cfg(any(windows, test))]
impl Profile {
    pub fn after_session(
        self,
        requested: (u32, u32),
        starting_placement: Option<&Placement>,
        previous: Option<&Self>,
    ) -> Self {
        let previous_placement = previous.and_then(|saved| saved.placement.as_ref());
        let placement = match self.placement {
            Some(placement) if previous_placement.is_none() || Some(&placement) != starting_placement => Some(placement),
            _ => previous_placement.cloned(),
        };
        let resolution = if RESOLUTIONS.contains(&self.resolution) { self.resolution } else { requested };
        Self { resolution, placement }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Placement {
    anchor: String,
    edge: Edge,
    offset: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Edge {
    Left,
    Right,
    Above,
    Below,
}

#[cfg(any(windows, test))]
mod layout {
    use super::{Edge, Placement};

    #[derive(Clone, Copy)]
    pub(super) struct Rect {
        pub x: i32,
        pub y: i32,
        pub width: i32,
        pub height: i32,
    }

    impl Rect {
        pub fn right(self) -> i32 {
            self.x + self.width
        }

        fn bottom(self) -> i32 {
            self.y + self.height
        }

        fn overlaps(self, other: Self) -> bool {
            self.x < other.right() && other.x < self.right()
                && self.y < other.bottom() && other.y < self.bottom()
        }
    }

    pub(super) type Monitor = (Option<String>, Rect);

    pub(super) fn remember(monitors: &[Monitor], screen: Rect) -> Option<Placement> {
        monitors.iter().filter_map(|(id, anchor)| {
            let id = id.as_ref()?;
            let (edge, offset, overlap) = if screen.right() == anchor.x || screen.x == anchor.right() {
                let edge = if screen.right() == anchor.x { Edge::Left } else { Edge::Right };
                let overlap = screen.bottom().min(anchor.bottom()) - screen.y.max(anchor.y);
                (edge, screen.y - anchor.y, overlap)
            } else if screen.bottom() == anchor.y || screen.y == anchor.bottom() {
                let edge = if screen.bottom() == anchor.y { Edge::Above } else { Edge::Below };
                let overlap = screen.right().min(anchor.right()) - screen.x.max(anchor.x);
                (edge, screen.x - anchor.x, overlap)
            } else {
                return None;
            };
            (overlap > 0).then(|| (overlap, Placement { anchor: id.clone(), edge, offset }))
        }).max_by_key(|(overlap, _)| *overlap).map(|(_, placement)| placement)
    }

    pub(super) fn restore(monitors: &[Monitor], placement: &Placement, size: (u32, u32)) -> Option<(i32, i32)> {
        let (_, anchor) = monitors.iter().find(|(id, _)| id.as_deref() == Some(&placement.anchor))?;
        let (width, height) = (size.0 as i32, size.1 as i32);
        let vertical = || anchor.y + placement.offset.clamp(1 - height, anchor.height - 1);
        let horizontal = || anchor.x + placement.offset.clamp(1 - width, anchor.width - 1);
        let (x, y) = match placement.edge {
            Edge::Left => (anchor.x - width, vertical()),
            Edge::Right => (anchor.right(), vertical()),
            Edge::Above => (horizontal(), anchor.y - height),
            Edge::Below => (horizontal(), anchor.bottom()),
        };
        let screen = Rect { x, y, width, height };
        monitors.iter().all(|(_, other)| !screen.overlaps(*other)).then_some((x, y))
    }
}

#[cfg(windows)]
pub mod windows {
    use std::ptr::{null, null_mut};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
        SetDisplayConfig, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
        DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
        DISPLAYCONFIG_SOURCE_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS, QDC_VIRTUAL_MODE_AWARE,
        SDC_APPLY, SDC_SAVE_TO_DATABASE, SDC_USE_SUPPLIED_DISPLAY_CONFIG, SDC_VIRTUAL_MODE_AWARE,
    };
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, POINTL};
    use windows_sys::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, EnumDisplayDevicesW, EnumDisplaySettingsW, CDS_NORESET,
        CDS_UPDATEREGISTRY, DEVMODEW, DISPLAY_DEVICEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP,
        DISPLAY_DEVICE_PRIMARY_DEVICE, DISP_CHANGE_SUCCESSFUL, DM_POSITION, DM_PELSHEIGHT,
        DM_PELSWIDTH, ENUM_CURRENT_SETTINGS,
    };
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::UI::WindowsAndMessaging::EDD_GET_DEVICE_INTERFACE_NAME;

    use super::{layout::{self, Monitor, Rect}, Placement};

    pub struct Display {
        pub name: String,
        device: [u16; 32],
        needs_cleanup: bool,
        original_mode: Option<DEVMODEW>,
    }

    fn devices() -> impl Iterator<Item = DISPLAY_DEVICEW> {
        (0..).map_while(|index| {
            let mut device = DISPLAY_DEVICEW {
                cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            (unsafe { EnumDisplayDevicesW(null(), index, &mut device, 0) } != 0).then_some(device)
        })
    }

    fn text(wide: &[u16]) -> String {
        String::from_utf16_lossy(wide.split(|ch| *ch == 0).next().unwrap_or_default())
    }

    fn is_virtual(device: &DISPLAY_DEVICEW) -> bool {
        text(&device.DeviceID).to_ascii_lowercase().contains(r"root\mttvdd")
            || text(&device.DeviceString).eq_ignore_ascii_case("Virtual Display Driver")
    }

    fn virtual_devices() -> impl Iterator<Item = DISPLAY_DEVICEW> {
        devices().filter(is_virtual)
    }

    pub fn available() -> bool {
        virtual_devices().next().is_some()
    }

    fn installed_by_deskcast() -> bool {
        let utf16 = |value: &str| value.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
        let subkey = utf16(r"SOFTWARE\MikeTheTech\VirtualDisplayDriver");
        let name = utf16("VDDPATH");
        let mut data = [0u16; 512];
        let mut bytes = std::mem::size_of_val(&data) as u32;
        let result = unsafe {
            RegGetValueW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ,
                null_mut(), data.as_mut_ptr().cast(), &mut bytes)
        };
        let expected = std::env::var("ProgramFiles").unwrap_or_default() + r"\DeskCast Virtual Display";
        result == 0 && text(&data).eq_ignore_ascii_case(&expected)
    }

    const DRIVER_START_TIMEOUT: Duration = Duration::from_secs(12);
    const PARK_STABILITY_TIME: Duration = Duration::from_secs(1);

    fn park_once() -> Result<bool, String> {
        let mut devices = virtual_devices().peekable();
        if devices.peek().is_none() {
            return Err("Windows has not exposed the installed virtual display yet.".into());
        }
        let mut already_inactive = true;
        for device in devices.filter(|device| device.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0) {
            already_inactive = false;
            if device.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0 {
                return Err("Set a physical monitor as your main display before disconnecting the virtual display.".into());
            }
            detach(&device.DeviceName)?;
        }
        Ok(already_inactive)
    }

    /// Wait for Windows to enumerate the driver and let pending topology changes settle.
    pub fn park_installed_display(wait_for_driver: bool) -> Result<&'static str, String> {
        if !installed_by_deskcast() {
            return Ok("No Display Cast-managed virtual display to disconnect.");
        }
        let mut session = 0;
        if unsafe { ProcessIdToSessionId(std::process::id(), &mut session) } == 0 {
            return Err(format!("Could not identify the Windows session: {}", std::io::Error::last_os_error()));
        }
        if session == 0 {
            return Ok("The installer is running as a system service. Display Cast will disconnect the virtual display when it starts in a Windows desktop session.");
        }
        let deadline = Instant::now() + DRIVER_START_TIMEOUT;
        let mut inactive_since = None;
        loop {
            match park_once() {
                Ok(_) if !wait_for_driver => return Ok("Verified the virtual display is disconnected."),
                Ok(already_inactive) => {
                    let now = Instant::now();
                    if !already_inactive {
                        inactive_since = None;
                    }
                    let start = inactive_since.get_or_insert(now);
                    if now.duration_since(*start) >= PARK_STABILITY_TIME {
                        return Ok("Verified the virtual display is disconnected.");
                    }
                    if now >= deadline {
                        return Err("Windows did not keep the virtual display disconnected.".into());
                    }
                }
                Err(error) if !wait_for_driver || Instant::now() >= deadline => return Err(error),
                Err(_) => inactive_since = None,
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    fn read_mode(device: &[u16; 32], index: u32) -> Option<DEVMODEW> {
        let mut mode = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        (unsafe { EnumDisplaySettingsW(device.as_ptr(), index, &mut mode) } != 0).then_some(mode)
    }

    fn bounds(mode: &DEVMODEW) -> Rect {
        let point = unsafe { mode.Anonymous1.Anonymous2.dmPosition };
        Rect { x: point.x, y: point.y, width: mode.dmPelsWidth as i32, height: mode.dmPelsHeight as i32 }
    }

    fn monitor_id(device: &DISPLAY_DEVICEW) -> Option<String> {
        let mut monitor = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        let found = unsafe {
            EnumDisplayDevicesW(device.DeviceName.as_ptr(), 0, &mut monitor, EDD_GET_DEVICE_INTERFACE_NAME)
        };
        let id = text(&monitor.DeviceID);
        (found != 0 && !id.is_empty()).then(|| id.to_ascii_lowercase())
    }

    fn physical_monitors() -> Vec<Monitor> {
        devices()
            .filter(|device| device.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0 && !is_virtual(device))
            .filter_map(|device| {
                let mode = read_mode(&device.DeviceName, ENUM_CURRENT_SETTINGS)?;
                Some((monitor_id(&device), bounds(&mode)))
            })
            .collect()
    }

    fn apply_mode(device: &[u16; 32], mode: &DEVMODEW) -> Result<(), String> {
        let result = unsafe {
            ChangeDisplaySettingsExW(
                device.as_ptr(), mode, null_mut(), CDS_UPDATEREGISTRY | CDS_NORESET, null(),
            )
        };
        if result != DISP_CHANGE_SUCCESSFUL {
            return Err(format!("Windows did not save the virtual display mode (code {result})."));
        }
        let result = unsafe { ChangeDisplaySettingsExW(null(), null(), null_mut(), 0, null()) };
        if result != DISP_CHANGE_SUCCESSFUL {
            return Err(format!("Windows did not apply the virtual display mode (code {result})."));
        }
        Ok(())
    }

    fn is_attached(device: &[u16; 32]) -> bool {
        devices().any(|output| output.DeviceName == *device
            && output.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0)
    }

    fn detach(device: &[u16; 32]) -> Result<(), String> {
        let mode = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            dmFields: DM_POSITION,
            ..Default::default()
        };
        if apply_mode(device, &mode).is_ok() && !is_attached(device) {
            return Ok(());
        }
        // Some display drivers keep their path active after the legacy display API call.
        // Submit the current topology with only this virtual output removed.
        let name = text(device);
        let flags = QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_MODE_AWARE;
        for _ in 0..3 {
            let (mut path_count, mut mode_count) = (0, 0);
            let status = unsafe { GetDisplayConfigBufferSizes(flags, &mut path_count, &mut mode_count) };
            if status != ERROR_SUCCESS {
                return Err(format!("Windows could not read the display topology (code {status})."));
            }
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
            let status = unsafe {
                QueryDisplayConfig(flags, &mut path_count, paths.as_mut_ptr(),
                    &mut mode_count, modes.as_mut_ptr(), null_mut())
            };
            if status == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            if status != ERROR_SUCCESS {
                return Err(format!("Windows could not read the active displays (code {status})."));
            }
            let mut retained = Vec::with_capacity(path_count as usize);
            for path in paths.into_iter().take(path_count as usize) {
                let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                        size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                        adapterId: path.sourceInfo.adapterId,
                        id: path.sourceInfo.id,
                    },
                    ..Default::default()
                };
                let status = unsafe { DisplayConfigGetDeviceInfo(&mut source.header) };
                if status != 0 {
                    return Err(format!("Windows could not identify a display path (code {status})."));
                }
                if !text(&source.viewGdiDeviceName).eq_ignore_ascii_case(&name) {
                    retained.push(path);
                }
            }
            if retained.len() == path_count as usize && !is_attached(device) {
                return Ok(());
            }
            if retained.is_empty() || retained.len() + 1 != path_count as usize {
                return Err("Windows did not report one removable virtual display path.".into());
            }
            let status = unsafe {
                SetDisplayConfig(retained.len() as u32, retained.as_ptr(), mode_count, modes.as_ptr(),
                    SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_SAVE_TO_DATABASE | SDC_VIRTUAL_MODE_AWARE)
            };
            if status != 0 {
                return Err(format!("Windows could not disconnect the virtual display (code {status})."));
            }
            return if is_attached(device) {
                Err("Windows still reports the virtual display as connected.".into())
            } else {
                Ok(())
            };
        }
        Err("The display topology changed while disconnecting the virtual display.".into())
    }

    impl Display {
        pub fn create(width: u32, height: u32, placement: Option<&Placement>) -> Result<Self, String> {
            let device = virtual_devices().next().ok_or("The virtual display driver is unavailable.")?;
            if device.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0 {
                return Err("Set a physical monitor as your main display first.".into());
            }
            let mut modes = (0..).map_while(|index| read_mode(&device.DeviceName, index))
                .filter(|mode| mode.dmPelsWidth == width && mode.dmPelsHeight == height);
            let first = modes.next().ok_or("The driver does not offer that resolution.")?;
            let mut mode = if first.dmDisplayFrequency == 60 { first } else {
                modes.find(|mode| mode.dmDisplayFrequency == 60).unwrap_or(first)
            };
            let monitors = physical_monitors();
            let default_position = monitors.iter()
                .map(|(_, rect)| (rect.right(), rect.y))
                .max_by_key(|(right, _)| *right)
                .ok_or("Windows did not report an active physical display.")?;
            mode.dmFields |= DM_POSITION | DM_PELSWIDTH | DM_PELSHEIGHT;
            let original_mode = if installed_by_deskcast() { None } else {
                read_mode(&device.DeviceName, ENUM_CURRENT_SETTINGS)
            };
            let mut display = Self { name: text(&device.DeviceName), device: device.DeviceName,
                needs_cleanup: true, original_mode };
            let saved_position = placement.and_then(|saved| layout::restore(&monitors, saved, (width, height)));
            if let Some((x, y)) = saved_position.filter(|position| *position != default_position) {
                mode.Anonymous1.Anonymous2.dmPosition = POINTL { x, y };
                if apply_mode(&display.device, &mode).is_ok() {
                    return Ok(display);
                }
            }
            let (x, y) = default_position;
            mode.Anonymous1.Anonymous2.dmPosition = POINTL { x, y };
            if let Err(error) = apply_mode(&display.device, &mode) {
                let _ = display.remove();
                return Err(error);
            }
            Ok(display)
        }

        pub fn active(&self) -> bool {
            is_attached(&self.device)
        }

        pub fn profile(&self) -> Option<super::Profile> {
            if !self.active() {
                return None;
            }
            let mode = read_mode(&self.device, ENUM_CURRENT_SETTINGS)?;
            Some(super::Profile {
                resolution: (mode.dmPelsWidth, mode.dmPelsHeight),
                placement: layout::remember(&physical_monitors(), bounds(&mode)),
            })
        }

        pub fn remove(&mut self) -> Result<(), String> {
            if !self.needs_cleanup {
                return Ok(());
            }
            if virtual_devices().any(|device| device.DeviceName == self.device
                && device.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0) {
                return Err("Set a physical monitor as your main display before removing the virtual display.".into());
            }
            if let Some(mode) = &self.original_mode {
                apply_mode(&self.device, mode)?;
            } else if self.active() {
                detach(&self.device)?;
            }
            self.needs_cleanup = false;
            Ok(())
        }
    }

    impl Drop for Display {
        fn drop(&mut self) {
            if let Err(error) = self.remove() {
                eprintln!("DeskCast: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{layout::*, *};

    fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect { x, y, width, height }
    }

    #[test]
    fn placement_follows_its_physical_monitor_and_the_new_virtual_resolution() {
        let original = [(Some("monitor-a".into()), rect(0, 0, 1920, 1080))];
        let saved = remember(&original, rect(-1920, 120, 1920, 1080)).unwrap();
        let docked = [(Some("monitor-a".into()), rect(-1600, 25, 1600, 900))];
        assert_eq!(restore(&docked, &saved, (1280, 720)), Some((-2880, 145)));
        let unavailable = [(Some("monitor-b".into()), rect(0, 0, 1920, 1080))];
        assert_eq!(restore(&unavailable, &saved, (1280, 720)), None);
    }

    #[test]
    fn placement_that_would_overlap_a_physical_monitor_is_rejected() {
        let original = [(Some("laptop".into()), rect(0, 0, 1920, 1080))];
        let saved = remember(&original, rect(-1920, 0, 1920, 1080)).unwrap();
        let docked = [original[0].clone(), (Some("docked".into()), rect(-1280, 0, 1280, 720))];
        assert_eq!(restore(&docked, &saved, (1920, 1080)), None);
    }

    #[test]
    fn temporary_placement_keeps_the_saved_layout_until_the_user_moves_it() {
        let monitors = [(Some("laptop".into()), rect(0, 0, 1920, 1080))];
        let fallback = remember(&monitors, rect(1920, 0, 1920, 1080));
        let saved = Profile {
            resolution: (1920, 1080),
            placement: Some(Placement { anchor: "dock".into(), edge: Edge::Left, offset: 0 }),
        };
        let observed = Profile { resolution: (1280, 720), placement: fallback.clone() };
        let updated = observed.after_session((1280, 720), fallback.as_ref(), Some(&saved));
        assert_eq!(updated.placement, saved.placement);
        assert_eq!(updated.resolution, (1280, 720));

        let moved = remember(&monitors, rect(0, -720, 1280, 720));
        let observed = Profile { resolution: (1280, 720), placement: moved.clone() };
        assert_eq!(observed.after_session((1280, 720), fallback.as_ref(), Some(&saved)).placement, moved);
    }
}
