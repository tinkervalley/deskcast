//! The WinUI panel uses newline-delimited JSON over inherited pipes. No listening port is needed.
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Mutex;

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Listener, Manager};

#[derive(Default)]
pub struct NativeUi(Mutex<Option<Panel>>);

struct Panel {
    process: Child,
    input: ChildStdin,
}

impl Panel {
    fn send(&mut self, message: &Value) -> std::io::Result<()> {
        serde_json::to_writer(&mut self.input, message)?;
        self.input.write_all(b"\n")?;
        self.input.flush()
    }
}

impl NativeUi {
    pub fn listen(app: &AppHandle) {
        for name in ["mirror-status", "sender-event", "sender-exit", "network-changed"] {
            let app = app.clone();
            app.clone().listen(name, move |event| {
                if let Ok(payload) = serde_json::from_str::<Value>(event.payload()) {
                    app.state::<super::AppState>().native_ui.event(name, payload);
                }
            });
        }
    }

    fn event(&self, name: &str, payload: Value) -> bool {
        self.0.lock().unwrap().as_mut().is_some_and(|panel| {
            panel.send(&json!({"event": name, "payload": payload})).is_ok()
        })
    }

    pub fn show(&self, app: &AppHandle, bounds: Option<[i32; 4]>) -> bool {
        let mut session = self.0.lock().unwrap();
        if let Some(panel) = session.as_mut() {
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(panel.process.id());
            }
            if panel.send(&json!({"event": "show", "payload": bounds})).is_ok() {
                return true;
            }
            let _ = panel.process.kill();
            let _ = panel.process.wait();
        }
        *session = None;
        let Ok(resources) = app.path().resource_dir() else { return false };
        let executable = resources.join("winui").join("DeskCast.Panel.exe");
        if !executable.is_file() {
            return false;
        }
        let stderr = app.path().app_log_dir().ok().and_then(|folder| {
            std::fs::create_dir_all(&folder).ok()?;
            std::fs::OpenOptions::new().create(true).append(true)
                .open(folder.join("winui.log")).ok()
        }).map_or_else(Stdio::null, Stdio::from);
        // Let the child take focus when the user opens the panel from the tray.
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
            AllowSetForegroundWindow(ASFW_ANY);
        }
        let Ok(mut process) = Command::new(executable)
            .args(bounds.into_iter().flatten().map(|coordinate| coordinate.to_string()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .creation_flags(0x08000000)
            .spawn() else { return false };
        crate::process_guard::tie_to_app(&process);
        let pid = process.id();
        let input = process.stdin.take().expect("piped stdin");
        let output = process.stdout.take().expect("piped stdout");
        *session = Some(Panel { process, input });

        let app = app.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                let Ok(line) = line else { break };
                let Ok(request) = serde_json::from_str::<Request>(&line) else { continue };
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    let result = dispatch(app.clone(), &request).await;
                    let reply = match result {
                        Ok(value) => json!({"id": request.id, "result": value}),
                        Err(error) => json!({"id": request.id, "error": error}),
                    };
                    let state = app.state::<super::AppState>();
                    let mut session = state.native_ui.0.lock().unwrap();
                    if let Some(panel) = session.as_mut().filter(|panel| panel.process.id() == pid) {
                        let _ = panel.send(&reply);
                    }
                });
            }
            let state = app.state::<super::AppState>();
            let mut session = state.native_ui.0.lock().unwrap();
            if session.as_ref().is_some_and(|panel| panel.process.id() == pid) {
                if let Some(mut panel) = session.take() {
                    let _ = panel.process.wait();
                }
                state.panel.visible.store(false, std::sync::atomic::Ordering::SeqCst);
            }
        });
        true
    }

    pub fn hide(&self) -> bool {
        self.event("hide", Value::Null)
    }

    pub fn running(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }

    pub fn shutdown(&self) {
        if let Some(mut panel) = self.0.lock().unwrap().take() {
            let _ = panel.process.kill();
            let _ = panel.process.wait();
        }
    }
}

#[derive(Deserialize)]
struct Request {
    id: u64,
    method: String,
    #[serde(default)]
    params: Value,
}

impl Request {
    fn arg<T: DeserializeOwned>(&self, name: &str) -> Result<T, String> {
        serde_json::from_value(self.params[name].clone()).map_err(|e| format!("{name}: {e}"))
    }
}

fn value(data: impl Serialize) -> Result<Value, String> {
    serde_json::to_value(data).map_err(|error| error.to_string())
}

async fn dispatch(app: AppHandle, request: &Request) -> Result<Value, String> {
    let args = request;
    match request.method.as_str() {
        "get_prefs" => value(super::get_prefs(app)),
        "set_prefs" => value(super::set_prefs(app, args.arg("start_at_login")?)?),
        "set_visible_devices" => value(super::set_visible_devices(app, args.arg("devices")?)?),
        "set_device_hidden" => value(super::set_device_hidden(app, args.arg("identifier")?, args.arg("hidden")?)?),
        "set_mirror_options" => value(super::set_mirror_options(app, args.arg("options")?)),
        "added_device_check" => value(super::added_device_check(args.arg("input")?, args.arg("port")?).await?),
        "added_device_save" => value(super::added_device_save(app, args.arg("device")?)?),
        "added_device_remove" => value(super::added_device_remove(app, args.arg("host")?)),
        "sender_send" => value(super::sender_send(app, args.arg("command")?).await?),
        "sender_stop" => value(super::sender_stop(app, args.arg("identifier")?).await?),
        "sender_pair_begin" => value(super::sender_pair_begin(app, args.arg("id")?, args.arg("identifier")?,
            args.arg("name")?, args.arg("protocol")?, args.arg("address")?).await?),
        "sender_pair_code" => value(super::sender_pair_code(app, args.arg("id")?,
            args.arg("identifier")?, args.arg("code")?).await?),
        "sender_pair_cancel" => value(super::sender_pair_cancel(app, args.arg("id")?, args.arg("identifier")?).await?),
        "mirror_status" => value(super::mirror_status(app)),
        "mirror_displays" => value(super::mirror_displays(app).await?),
        "mirror_capabilities" => value(super::mirror_capabilities(app).await?),
        "virtual_display_status" => value(super::virtual_display_status(app).await?),
        "mirror_start" => value(super::mirror_start(app, args.arg("target")?, args.arg("port")?,
            args.arg("name")?, args.arg("display")?, args.arg("virtual_resolution")?, args.arg("identifier")?).await?),
        "mirror_stop" => value(super::mirror_stop(app, args.arg("target")?).await?),
        "mirror_code" => value(super::mirror_code(app, args.arg("target")?, args.arg("code")?).await?),
        "panel_hidden" => {
            let state = app.state::<super::AppState>();
            if args.arg::<Option<bool>>("dismissed")?.unwrap_or(false) {
                *state.panel.last_dismissed.lock().unwrap() = Some(std::time::Instant::now());
            }
            state.panel.visible.store(false, std::sync::atomic::Ordering::SeqCst);
            Ok(Value::Null)
        }
        _ => Err("Unknown panel request.".into()),
    }
}
