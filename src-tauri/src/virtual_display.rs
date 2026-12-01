use serde::Serialize;

#[derive(Default, Serialize)]
pub struct Status {
    pub available: bool,
    pub name: Option<String>,
}

#[cfg(windows)]
pub mod windows {
    use std::io::{BufRead, BufReader};
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    pub struct Display {
        helper: PathBuf,
        child: Child,
        pub name: String,
    }

    impl Display {
        pub fn create(helper: &Path, width: u32, height: u32) -> Result<Self, String> {
            let mut child = Command::new(helper)
                .args([
                    "daemon",
                    "--width",
                    &width.to_string(),
                    "--height",
                    &height.to_string(),
                    "--fps",
                    "60",
                    "--no-hdr",
                    "--name",
                    "DeskCast",
                    "--watch-pid",
                    &std::process::id().to_string(),
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("Could not start the virtual display helper: {e}"))?;
            let stdout = child
                .stdout
                .take()
                .expect("virtual display stdout is piped");
            let (send, ready) = mpsc::channel();
            std::thread::spawn(move || {
                let mut line = String::new();
                let result = BufReader::new(stdout).read_line(&mut line).map(|_| line);
                let _ = send.send(result);
            });
            let mut display = Self {
                helper: helper.to_owned(),
                child,
                name: String::new(),
            };
            let line = ready
                .recv_timeout(Duration::from_secs(20))
                .map_err(|_| "The virtual display helper did not respond.".to_owned())?
                .map_err(|e| format!("Could not read virtual display status: {e}"))?;
            let name = line.trim().strip_prefix("READY ").filter(|name| !name.is_empty())
                .ok_or_else(|| line.trim().strip_prefix("ERROR ").unwrap_or(
                    "The virtual display helper failed. Check that its display driver is installed.").to_owned())?;
            display.name = name.to_owned();
            Ok(display)
        }

        pub fn active(&mut self) -> bool {
            matches!(self.child.try_wait(), Ok(None))
        }

        pub fn remove(&mut self) -> Result<(), String> {
            if !self.active() {
                return Ok(());
            }
            let result = Command::new(&self.helper)
                .arg("stop")
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .map_err(|e| format!("Could not stop the virtual display helper: {e}"))?;
            if !result.status.success() {
                return Err("The virtual display helper failed to remove the display.".into());
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            while self.active() {
                if Instant::now() >= deadline {
                    return Err("The virtual display did not stop in time.".into());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(())
        }
    }

    impl Drop for Display {
        fn drop(&mut self) {
            if self.active() {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }
}
