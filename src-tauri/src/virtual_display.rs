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
    use std::collections::HashMap;
    use std::ptr::{null, null_mut};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiCreateDeviceInfoList, SetupDiDestroyDeviceInfoList, SetupDiGetDeviceInterfaceDetailW,
        SetupDiGetDeviceRegistryPropertyW, SetupDiOpenDeviceInterfaceW, HDEVINFO, SPDRP_HARDWAREID,
        SP_DEVICE_INTERFACE_DATA, SP_DEVINFO_DATA,
    };
    use windows_sys::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
        SetDisplayConfig, DISPLAYCONFIG_ADAPTER_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_0, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
        DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_PIXELFORMAT_32BPP, DISPLAYCONFIG_ROTATION_IDENTITY,
        DISPLAYCONFIG_SCALING_PREFERRED, DISPLAYCONFIG_SCANLINE_ORDERING_UNSPECIFIED,
        DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_SOURCE_MODE, DISPLAYCONFIG_TARGET_DEVICE_NAME,
        QDC_ALL_PATHS, QDC_ONLY_ACTIVE_PATHS, QDC_VIRTUAL_MODE_AWARE, SDC_APPLY, SDC_SAVE_TO_DATABASE,
        SDC_USE_SUPPLIED_DISPLAY_CONFIG, SDC_VIRTUAL_MODE_AWARE,
    };
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, INVALID_HANDLE_VALUE, LUID, POINTL};
    use windows_sys::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, EnumDisplayDevicesW, EnumDisplaySettingsW, CDS_NORESET,
        CDS_UPDATEREGISTRY, DEVMODEW, DISPLAY_DEVICEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP,
        DISPLAY_DEVICE_PRIMARY_DEVICE, DISPLAYCONFIG_PATH_ACTIVE, DISPLAYCONFIG_PATH_MODE_IDX_INVALID,
        DISP_CHANGE_SUCCESSFUL, DM_POSITION, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS,
    };
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::UI::WindowsAndMessaging::EDD_GET_DEVICE_INTERFACE_NAME;

    use super::{layout::{self, Monitor, Rect}, Placement};

    const VIRTUAL_ADAPTER_HARDWARE_ID: &str = r"root\mttvdd";

    pub struct Display {
        pub name: String,
        device: [u16; 32],
        needs_cleanup: bool,
        managed: bool,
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
        text(&device.DeviceID).to_ascii_lowercase().contains(VIRTUAL_ADAPTER_HARDWARE_ID)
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

    /// Report whether an idle desktop actually needed a change. Leave display
    /// drivers configured by other applications alone.
    pub fn park_idle_display() -> Result<bool, String> {
        if !installed_by_deskcast() {
            return Ok(false);
        }
        park_once(false)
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
            match park_once(wait_for_driver) {
                Ok(_) if !wait_for_driver => return Ok("Verified the virtual display is disconnected."),
                Ok(disconnected) => {
                    let now = Instant::now();
                    if disconnected {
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

    fn display_config(flags: u32) -> Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>), String> {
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
                return Err(format!("Windows could not read the display paths (code {status})."));
            }
            paths.truncate(path_count as usize);
            modes.truncate(mode_count as usize);
            return Ok((paths, modes));
        }
        Err("The Windows display topology changed while it was being read.".into())
    }

    fn source_name(path: &DISPLAYCONFIG_PATH_INFO) -> Result<[u16; 32], i32> {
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
        if status == 0 { Ok(source.viewGdiDeviceName) } else { Err(status) }
    }

    fn target_monitor_id(path: &DISPLAYCONFIG_PATH_INFO) -> Option<String> {
        let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                size: std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                adapterId: path.targetInfo.adapterId,
                id: path.targetInfo.id,
            },
            ..Default::default()
        };
        let status = unsafe { DisplayConfigGetDeviceInfo(&mut target.header) };
        (status == 0).then(|| text(&target.monitorDevicePath).to_ascii_lowercase())
    }

    struct DeviceInfoSet(HDEVINFO);

    impl Drop for DeviceInfoSet {
        fn drop(&mut self) {
            unsafe { SetupDiDestroyDeviceInfoList(self.0) };
        }
    }

    fn is_virtual_adapter(adapter_id: LUID) -> bool {
        let mut adapter = DISPLAYCONFIG_ADAPTER_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
                size: std::mem::size_of::<DISPLAYCONFIG_ADAPTER_NAME>() as u32,
                adapterId: adapter_id,
                id: 0,
            },
            ..Default::default()
        };
        if unsafe { DisplayConfigGetDeviceInfo(&mut adapter.header) } != 0 {
            return false;
        }
        let handle = unsafe { SetupDiCreateDeviceInfoList(null(), null_mut()) };
        if handle == INVALID_HANDLE_VALUE as HDEVINFO {
            return false;
        }
        let devices = DeviceInfoSet(handle);
        let mut interface = SP_DEVICE_INTERFACE_DATA {
            cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        let mut device = SP_DEVINFO_DATA {
            cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        let mut ids = [0u16; 512];
        unsafe {
            if SetupDiOpenDeviceInterfaceW(devices.0, adapter.adapterDevicePath.as_ptr(), 0, &mut interface) == 0 {
                return false;
            }
            // A null detail buffer still returns the devnode in DeviceInfoData.
            if SetupDiGetDeviceInterfaceDetailW(devices.0, &interface, null_mut(), 0, null_mut(), &mut device) == 0
                && GetLastError() != ERROR_INSUFFICIENT_BUFFER
            {
                return false;
            }
            if SetupDiGetDeviceRegistryPropertyW(devices.0, &device, SPDRP_HARDWAREID, null_mut(),
                ids.as_mut_ptr().cast(), std::mem::size_of_val(&ids) as u32, null_mut()) == 0
            {
                return false;
            }
        }
        ids.split(|ch| *ch == 0).take_while(|id| !id.is_empty())
            .any(|id| text(id).eq_ignore_ascii_case(VIRTUAL_ADAPTER_HARDWARE_ID))
    }

    fn same_adapter(a: LUID, b: LUID) -> bool {
        a.HighPart == b.HighPart && a.LowPart == b.LowPart
    }

    fn same_source(a: &DISPLAYCONFIG_PATH_INFO, b: &DISPLAYCONFIG_PATH_INFO) -> bool {
        a.sourceInfo.id == b.sourceInfo.id && same_adapter(a.sourceInfo.adapterId, b.sourceInfo.adapterId)
    }

    fn same_target(a: &DISPLAYCONFIG_PATH_INFO, b: &DISPLAYCONFIG_PATH_INFO) -> bool {
        a.targetInfo.id == b.targetInfo.id && same_adapter(a.targetInfo.adapterId, b.targetInfo.adapterId)
    }

    fn set_display_config(paths: &[DISPLAYCONFIG_PATH_INFO], modes: &[DISPLAYCONFIG_MODE_INFO], flags: u32) -> Result<(), i32> {
        let status = unsafe {
            SetDisplayConfig(paths.len() as u32, paths.as_ptr(), modes.len() as u32, modes.as_ptr(),
                SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | flags)
        };
        if status == 0 { Ok(()) } else { Err(status) }
    }

    fn is_attached(device: &[u16; 32]) -> bool {
        devices().any(|output| output.DeviceName == *device
            && output.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0)
    }

    const ACTIVE_PATH_FLAGS: u32 = QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_MODE_AWARE;

    fn desktop_without_virtual_paths(
        paths: &[DISPLAYCONFIG_PATH_INFO],
        devices: &[DISPLAY_DEVICEW],
    ) -> Vec<DISPLAYCONFIG_PATH_INFO> {
        let mut adapters = HashMap::new();
        let monitors: Vec<_> = devices.iter().filter_map(monitor_id).collect();
        paths.iter().copied().filter(|path| {
            let id = path.targetInfo.adapterId;
            let virtual_adapter = *adapters.entry((id.HighPart, id.LowPart))
                .or_insert_with(|| is_virtual_adapter(id));
            if virtual_adapter {
                return false;
            }
            // A clone group shares a source name. In that case only a positive
            // virtual adapter match above is enough to remove a path.
            let unique_source = paths.iter().filter(|other| same_source(path, other)).count() == 1;
            !unique_source
                || (!target_monitor_id(path).is_some_and(|id| monitors.contains(&id))
                    && !source_name(path).is_ok_and(|name| devices.iter().any(|device| device.DeviceName == name)))
        }).collect()
    }

    fn park_once(wait_for_driver: bool) -> Result<bool, String> {
        let devices: Vec<_> = virtual_devices().collect();
        let (paths, modes) = display_config(ACTIVE_PATH_FLAGS)?;
        let retained = desktop_without_virtual_paths(&paths, &devices);
        let mut attached = devices.iter().filter(|device| device.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0);
        if retained.len() == paths.len() && attached.clone().next().is_none() {
            if wait_for_driver && devices.is_empty() {
                return Err("Windows has not exposed the installed virtual display yet.".into());
            }
            return Ok(false);
        }
        if retained.is_empty() || attached.clone().any(|device| device.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0) {
            return Err("Set a physical monitor as your main display before disconnecting the virtual display.".into());
        }

        // Prefer changing the active paths. The legacy detach writes a zero
        // display mode to the registry, which some drivers cannot reactivate.
        let path_error = if retained.len() < paths.len() {
            set_display_config(&retained, &modes, SDC_SAVE_TO_DATABASE | SDC_VIRTUAL_MODE_AWARE).err()
        } else {
            None
        };
        if path_error.is_some() || retained.len() == paths.len() {
            for device in attached.by_ref() {
                detach(&device.DeviceName)?;
            }
        }
        let (active, _) = display_config(ACTIVE_PATH_FLAGS)?;
        let devices: Vec<_> = virtual_devices().collect();
        if desktop_without_virtual_paths(&active, &devices).len() != active.len()
            || devices.iter().any(|device| device.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0)
        {
            return Err(match path_error {
                Some(code) => format!("Windows kept a virtual monitor attached after rejecting the display configuration (code {code})."),
                None => "Windows still reports the virtual monitor as active after disconnecting it.".into(),
            });
        }
        Ok(true)
    }

    fn attach_with_display_config(device: &DISPLAY_DEVICEW, mode: &DEVMODEW) -> Result<[u16; 32], String> {
        // Use the legacy index fields for this query and its matching SetDisplayConfig call.
        let (paths, mut modes) = display_config(QDC_ALL_PATHS)?;
        let mut active: Vec<_> = paths.iter().copied().filter(|path| path.flags & DISPLAYCONFIG_PATH_ACTIVE != 0).collect();
        if active.is_empty() {
            return Err("Windows did not report an active desktop to extend.".into());
        }
        let monitor = monitor_id(device);
        let source = text(&device.DeviceName);
        let mut adapters = HashMap::new();
        let mut matched = 0;
        let mut available = 0;
        let mut candidates = Vec::new();
        for path in &paths {
            let id = path.targetInfo.adapterId;
            let virtual_adapter = *adapters.entry((id.HighPart, id.LowPart))
                .or_insert_with(|| is_virtual_adapter(id));
            let priority = if monitor.as_ref().is_some_and(|id| target_monitor_id(path).as_ref() == Some(id)) {
                3
            } else if source_name(path).is_ok_and(|name| text(&name).eq_ignore_ascii_case(&source)) {
                2
            } else if virtual_adapter {
                // An inactive indirect display can have no monitor interface or GDI name.
                1
            } else {
                continue;
            };
            matched += 1;
            if path.targetInfo.targetAvailable != 0 {
                available += 1;
                if !active.iter().any(|existing| same_source(existing, path) || same_target(existing, path)) {
                    candidates.push((priority, *path));
                }
            }
        }
        let Some(&(priority, mut path)) = candidates.iter().max_by_key(|(priority, _)| *priority) else {
            return Err(format!("Windows did not expose a usable virtual monitor path ({} paths, {matched} matched the driver, {available} available).", paths.len()));
        };
        if candidates.iter().any(|(rank, other)| *rank == priority && !same_target(other, &path)) {
            return Err("Windows reported more than one possible virtual monitor.".into());
        }
        let mode_index = modes.len();
        modes.push(DISPLAYCONFIG_MODE_INFO {
            infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
            id: path.sourceInfo.id,
            adapterId: path.sourceInfo.adapterId,
            Anonymous: DISPLAYCONFIG_MODE_INFO_0 {
                sourceMode: DISPLAYCONFIG_SOURCE_MODE {
                    width: mode.dmPelsWidth,
                    height: mode.dmPelsHeight,
                    pixelFormat: DISPLAYCONFIG_PIXELFORMAT_32BPP,
                    position: unsafe { mode.Anonymous1.Anonymous2.dmPosition },
                },
            },
        });
        path.flags |= DISPLAYCONFIG_PATH_ACTIVE;
        path.sourceInfo.Anonymous.modeInfoIdx = mode_index as u32;
        path.targetInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
        path.targetInfo.rotation = DISPLAYCONFIG_ROTATION_IDENTITY;
        path.targetInfo.scaling = DISPLAYCONFIG_SCALING_PREFERRED;
        path.targetInfo.refreshRate = Default::default();
        path.targetInfo.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_UNSPECIFIED;
        active.push(path);
        set_display_config(&active, &modes, 0)
            .map_err(|code| format!("Windows could not activate the virtual monitor path (code {code})."))?;

        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if let Ok(name) = source_name(&path) {
                if is_attached(&name) {
                    return Ok(name);
                }
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        active.pop();
        let rollback = set_display_config(&active, &modes[..mode_index], 0);
        Err(match rollback {
            Ok(()) => "Windows applied the display configuration but did not expose the virtual monitor.".into(),
            Err(code) => format!("Windows did not expose the virtual monitor and could not restore the previous layout (code {code})."),
        })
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
        // Submit the active topology with just the requested virtual output removed.
        let (paths, modes) = display_config(QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_MODE_AWARE)?;
        let mut retained = Vec::with_capacity(paths.len());
        for path in &paths {
            let name = source_name(path).map_err(|code| format!("Windows could not identify a display path (code {code})."))?;
            if name != *device {
                retained.push(*path);
            }
        }
        if retained.len() == paths.len() && !is_attached(device) {
            return Ok(());
        }
        if retained.is_empty() || retained.len() + 1 != paths.len() {
            return Err("Windows did not report one removable virtual display path.".into());
        }
        set_display_config(&retained, &modes, SDC_SAVE_TO_DATABASE | SDC_VIRTUAL_MODE_AWARE)
            .map_err(|code| format!("Windows could not disconnect the virtual display (code {code})."))?;
        if is_attached(device) {
            return Err("Windows still reports the virtual display as connected.".into());
        }
        Ok(())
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
            let managed = installed_by_deskcast();
            let original_mode = if managed { None } else {
                read_mode(&device.DeviceName, ENUM_CURRENT_SETTINGS)
            };
            let mut display = Self { name: text(&device.DeviceName), device: device.DeviceName,
                needs_cleanup: true, managed, original_mode };
            let saved_position = placement.and_then(|saved| layout::restore(&monitors, saved, (width, height)));
            if let Some((x, y)) = saved_position.filter(|position| *position != default_position) {
                mode.Anonymous1.Anonymous2.dmPosition = POINTL { x, y };
                if display.activate(&device, &mode).is_ok() {
                    return Ok(display);
                }
            }
            let (x, y) = default_position;
            mode.Anonymous1.Anonymous2.dmPosition = POINTL { x, y };
            if let Err(error) = display.activate(&device, &mode) {
                let _ = display.remove();
                return Err(error);
            }
            Ok(display)
        }

        fn activate(&mut self, device: &DISPLAY_DEVICEW, mode: &DEVMODEW) -> Result<(), String> {
            if self.active() && read_mode(&self.device, ENUM_CURRENT_SETTINGS).is_some_and(|current| {
                let (current, wanted) = (bounds(&current), bounds(mode));
                (current.x, current.y, current.width, current.height) == (wanted.x, wanted.y, wanted.width, wanted.height)
            }) {
                return Ok(());
            }
            let error = match apply_mode(&self.device, mode) {
                Ok(()) if self.active() => return Ok(()),
                Ok(()) => "Windows did not attach the virtual monitor with the display mode API.".into(),
                Err(error) => error,
            };
            let name = attach_with_display_config(device, mode)
                .map_err(|fallback| format!("{error} {fallback}"))?;
            self.name = text(&name);
            self.device = name;
            Ok(())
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
            if self.managed {
                park_idle_display()?;
            } else if let Some(mode) = &self.original_mode {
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
