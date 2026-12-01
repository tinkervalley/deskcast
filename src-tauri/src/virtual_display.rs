use serde::Serialize;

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

#[cfg(windows)]
pub mod windows {
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::POINTL;
    use windows_sys::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, EnumDisplayDevicesW, EnumDisplaySettingsW, CDS_NORESET,
        CDS_UPDATEREGISTRY, DEVMODEW, DISPLAY_DEVICEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP,
        DISPLAY_DEVICE_PRIMARY_DEVICE, DISP_CHANGE_SUCCESSFUL, DM_POSITION, DM_PELSHEIGHT,
        DM_PELSWIDTH, ENUM_CURRENT_SETTINGS,
    };
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};

    pub struct Display {
        pub name: String,
        device: [u16; 32],
        attached: bool,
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

    fn virtual_devices() -> impl Iterator<Item = DISPLAY_DEVICEW> {
        devices().filter(|device| {
            text(&device.DeviceID).to_ascii_lowercase().contains(r"root\mttvdd")
                || text(&device.DeviceString).eq_ignore_ascii_case("Virtual Display Driver")
        })
    }

    pub fn supported_resolutions() -> Vec<(u32, u32)> {
        let Some(device) = virtual_devices().next() else { return Vec::new() };
        let modes: Vec<_> = (0..).map_while(|index| read_mode(&device.DeviceName, index))
            .map(|mode| (mode.dmPelsWidth, mode.dmPelsHeight))
            .collect();
        super::RESOLUTIONS.into_iter().filter(|size| modes.contains(size)).collect()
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

    /// A newly installed driver exposes a monitor immediately. Park only DeskCast's own monitor.
    pub fn park_installed_display() -> Result<(), String> {
        if installed_by_deskcast() {
            if let Some(device) = virtual_devices().find(|device| {
                device.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0
                    && device.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE == 0
            }) {
                let mut display = Display { name: text(&device.DeviceName), device: device.DeviceName,
                    attached: true, original_mode: None };
                display.remove()?;
            }
        }
        Ok(())
    }

    fn read_mode(device: &[u16; 32], index: u32) -> Option<DEVMODEW> {
        let mut mode = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        (unsafe { EnumDisplaySettingsW(device.as_ptr(), index, &mut mode) } != 0).then_some(mode)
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

    impl Display {
        pub fn create(width: u32, height: u32) -> Result<Self, String> {
            let device = virtual_devices().next().ok_or("Install and enable the Virtual Display Driver to use Extend.")?;
            if device.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0 {
                return Err("Set a physical monitor as your main display first.".into());
            }
            let mut modes = (0..).map_while(|index| read_mode(&device.DeviceName, index))
                .filter(|mode| mode.dmPelsWidth == width && mode.dmPelsHeight == height);
            let first = modes.next().ok_or("The driver does not offer that resolution.")?;
            let mut mode = if first.dmDisplayFrequency == 60 { first } else {
                modes.find(|mode| mode.dmDisplayFrequency == 60).unwrap_or(first)
            };
            let next_to = devices()
                .filter(|output| output.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0
                    && output.DeviceName != device.DeviceName)
                .filter_map(|output| read_mode(&output.DeviceName, ENUM_CURRENT_SETTINGS))
                .map(|mode| {
                    let point = unsafe { mode.Anonymous1.Anonymous2.dmPosition };
                    (point.x + mode.dmPelsWidth as i32, point.y)
                })
                .max_by_key(|(right, _)| *right)
                .ok_or("Windows did not report an active physical display.")?;
            mode.Anonymous1.Anonymous2.dmPosition = POINTL { x: next_to.0, y: next_to.1 };
            mode.dmFields |= DM_POSITION | DM_PELSWIDTH | DM_PELSHEIGHT;
            let original_mode = if installed_by_deskcast() { None } else {
                read_mode(&device.DeviceName, ENUM_CURRENT_SETTINGS)
            };
            let mut display = Self { name: text(&device.DeviceName), device: device.DeviceName,
                attached: true, original_mode };
            if let Err(error) = apply_mode(&display.device, &mode) {
                let _ = display.remove();
                return Err(error);
            }
            Ok(display)
        }

        pub fn active(&self) -> bool {
            virtual_devices().any(|device| device.DeviceName == self.device
                && device.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0)
        }

        pub fn remove(&mut self) -> Result<(), String> {
            if !self.attached || !self.active() {
                self.attached = false;
                return Ok(());
            }
            if virtual_devices().any(|device| device.DeviceName == self.device
                && device.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0) {
                return Err("Set a physical monitor as your main display before removing the virtual display.".into());
            }
            let mode = self.original_mode.unwrap_or(DEVMODEW {
                dmSize: std::mem::size_of::<DEVMODEW>() as u16,
                dmFields: DM_POSITION | DM_PELSWIDTH | DM_PELSHEIGHT,
                ..Default::default()
            });
            apply_mode(&self.device, &mode)?;
            self.attached = false;
            Ok(())
        }
    }

    impl Drop for Display {
        fn drop(&mut self) {
            let _ = self.remove();
        }
    }
}
