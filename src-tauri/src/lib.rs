pub mod added;
pub mod cast_credentials;
pub mod dacp;
pub mod doctor;
pub mod engine;
pub mod launch;
pub mod mirror;
pub mod mirror_options;
pub mod mirror_targets;
pub mod netwatch;
pub mod panel;
pub mod prefs;
pub mod process_guard;
pub mod rotating_log;
pub mod sender;
pub mod speakers;
pub mod status;
pub mod supervisor;
mod update;
mod virtual_display;
#[cfg(windows)]
mod native_ui;
#[cfg(windows)]
mod tray_icon;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{json, Value};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, RunEvent};

use prefs::AppPrefs;
use sender::SenderSidecar;

/// The processes the app owns. `shutdown` stops and reaps all of them; it runs on every exit path.
#[derive(Default)]
pub struct Sidecars {
    /// (generation, sidecar): the generation lets a late exit notice skip a newer sidecar.
    sender: Mutex<Option<(u64, SenderSidecar)>>,
    sender_generation: AtomicU64,
    /// The running cast sidecar's ready line ({"event": "ready", "pyatv": ...}), once it has printed it.
    sender_ready: Mutex<Option<Value>>,
    /// Devices this PC is casting to right now (identifiers), from the sidecar's playing and final events.
    casting: Mutex<std::collections::BTreeSet<String>>,
}

impl Sidecars {
    /// True while this PC is casting to at least one device.
    pub fn is_casting(&self) -> bool {
        !self.casting.lock().unwrap().is_empty()
    }

    pub fn shutdown(&self) {
        let sender = self.sender.lock().unwrap().take();
        if let Some((_, s)) = sender {
            s.stop();
        }
    }
}

#[derive(Default)]
struct AppState {
    sidecars: Sidecars,
    prefs: Mutex<AppPrefs>,
    /// Where prefs are saved; set during setup.
    prefs_path: Mutex<Option<PathBuf>>,
    panel: PanelState,
    #[cfg(windows)]
    native_ui: native_ui::NativeUi,
    /// Mirroring this PC to a TV; set during setup.
    mirror: std::sync::OnceLock<mirror::Mirror>,
    #[cfg(windows)]
    virtual_display: Mutex<Option<ActiveExtension>>,
    /// Cast pairings made this run, kept in memory too so they work even if they can't be saved.
    cast_pairings: Mutex<cast_credentials::CastCredentials>,
}

#[cfg(windows)]
struct ActiveExtension {
    display: virtual_display::windows::Display,
    identifier: Option<String>,
    starting_placement: Option<virtual_display::Placement>,
    resolution: (u32, u32),
}

/// The tray panel's placement and dismissal bookkeeping (see panel.rs for the rules).
#[derive(Default)]
struct PanelState {
    visible: AtomicBool,
    /// The tray icon's rectangle the last time it was clicked (physical px).
    anchor: Mutex<Option<panel::Rect>>,
    /// The content's height in logical px, as the UI last reported it.
    content_height: Mutex<Option<f64>>,
    last_dismissed: Mutex<Option<Instant>>,
    /// Until when a window the app opened may take the focus without closing the panel.
    grace_until: Mutex<Option<Instant>>,
}

impl PanelState {
    #[cfg(windows)]
    fn in_grace(&self) -> bool {
        self.grace_until.lock().unwrap().is_some_and(|until| Instant::now() < until)
    }

    fn grace_for(&self, d: std::time::Duration) {
        let until = Instant::now() + d;
        let mut grace = self.grace_until.lock().unwrap();
        if grace.is_none_or(|t| t < until) {
            *grace = Some(until);
        }
    }
}

impl AppState {
    fn update_prefs(&self, change: impl FnOnce(&mut AppPrefs)) -> AppPrefs {
        let mut prefs = self.prefs.lock().unwrap();
        change(&mut prefs);
        if let Some(path) = self.prefs_path.lock().unwrap().as_ref() {
            if let Err(e) = prefs.save(path) {
                eprintln!("open-airplay: could not save settings to {}: {e}", path.display());
            }
        }
        prefs.clone()
    }

    fn save_prefs(&self, change: impl FnOnce(&mut AppPrefs)) -> Result<AppPrefs, String> {
        let mut prefs = self.prefs.lock().unwrap();
        let mut updated = prefs.clone();
        change(&mut updated);
        let path = self.prefs_path.lock().unwrap();
        let path = path.as_ref().ok_or("The settings folder is unavailable.")?;
        updated.save(path).map_err(|err| format!("Could not save settings: {err}"))?;
        *prefs = updated;
        Ok(prefs.clone())
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn exe_name(stem: &str) -> String {
    if cfg!(windows) { format!("{stem}.exe") } else { stem.to_string() }
}

fn default_name() -> String {
    std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "open-airplay".into())
}

/// Offer Stop sending while this PC mirrors or casts to any device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct TrayItems {
    stop_sending: bool,
}

impl TrayItems {
    fn ids(self) -> Vec<(&'static str, &'static str)> {
        let mut items = Vec::new();
        if self.stop_sending {
            items.push(("stop_sending", "Stop sending"));
        }
        items.push(("quit", "Quit"));
        items
    }
}

fn tray_menu(app: &AppHandle, items: TrayItems) -> tauri::Result<Menu<tauri::Wry>> {
    let items = items.ids().into_iter().map(|(id, text)| MenuItem::with_id(app, id, text, true, None::<&str>)).collect::<tauri::Result<Vec<_>>>()?;
    let refs: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> = items.iter().map(|i| i as &dyn tauri::menu::IsMenuItem<tauri::Wry>).collect();
    Menu::with_items(app, &refs)
}

static TRAY_MIRRORING: AtomicBool = AtomicBool::new(false);
static TRAY_CASTING: AtomicBool = AtomicBool::new(false);

/// Rebuilds the tray menu when what it offers changed. Waits for the main thread, so never call it there.
fn set_tray_menu(app: &AppHandle, tray: &tauri::tray::TrayIcon) {
    static SHOWN: Mutex<TrayItems> = Mutex::new(TrayItems { stop_sending: false });
    let mut shown = SHOWN.lock().unwrap();
    let want = TrayItems { stop_sending: TRAY_MIRRORING.load(Ordering::SeqCst) || TRAY_CASTING.load(Ordering::SeqCst) };
    if *shown == want {
        return;
    }
    if let Ok(menu) = tray_menu(app, want) {
        let _ = tray.set_menu(Some(menu));
        *shown = want;
    }
}

/// Mirroring or casting started or ended: offer Stop sending while either sends. Callers hold the
/// mirror's or the cast sidecar's lock, so the menu is rebuilt on its own thread.
fn set_tray_sending(app: &AppHandle, flag: &AtomicBool, sending: bool) {
    if flag.swap(sending, Ordering::SeqCst) == sending {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        if let Some(tray) = app.tray_by_id("main") {
            set_tray_menu(&app, &tray);
        }
    });
}

#[tauri::command]
fn get_prefs(app: AppHandle) -> AppPrefs {
    app.state::<AppState>().prefs.lock().unwrap().clone()
}

/// Saves and applies the start-at-login preference.
#[tauri::command]
fn set_prefs(app: AppHandle, start_at_login: bool) -> Result<AppPrefs, String> {
    let prefs = app.state::<AppState>().update_prefs(|p| p.start_at_login = start_at_login);
    apply_start_at_login(&app, prefs.start_at_login)?;
    Ok(prefs)
}

#[tauri::command]
fn set_visible_devices(app: AppHandle, devices: Vec<String>) -> Result<Vec<String>, String> {
    Ok(app.state::<AppState>().save_prefs(|prefs| {
        prefs.visible_devices = devices.into_iter().map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty()).collect();
    })?.visible_devices)
}

#[tauri::command]
fn set_device_hidden(app: AppHandle, identifier: String, hidden: bool) -> Result<Vec<String>, String> {
    if identifier.trim().is_empty() {
        return Err("The device identifier is missing.".into());
    }
    Ok(app.state::<AppState>().save_prefs(|prefs| {
        prefs.hidden_devices.retain(|id| id != &identifier);
        if hidden {
            prefs.hidden_devices.push(identifier);
        }
    })?.hidden_devices)
}

/// Saves the Advanced choices in the Mirror sheet: the defaults for every mirror.
#[tauri::command]
fn set_mirror_options(app: AppHandle, options: mirror_options::MirrorOptions) -> AppPrefs {
    app.state::<AppState>().update_prefs(|p| p.mirror = options)
}

fn apply_start_at_login(app: &AppHandle, enabled: bool) -> Result<(), String> {
    use tauri_plugin_autostart::ManagerExt;
    // Dev builds share the installed app's Run entry name; registering target\debug would hijack it.
    if cfg!(debug_assertions) && std::env::var_os("OAP_DEV_AUTOSTART").is_none() {
        eprintln!("open-airplay: dev build, leaving start at login alone (set OAP_DEV_AUTOSTART=1 to test it)");
        return Ok(());
    }
    let launcher = app.autolaunch();
    let result = if enabled { launcher.enable() } else { launcher.disable() };
    // Disabling when it was never enabled is fine.
    result.or_else(|e| if enabled { Err(format!("Could not turn on start at login: {e}")) } else { Ok(()) })
}

/// Brings the Run entry in line with the pref at launch: an older entry gains --autostart, and one an
/// uninstall removed comes back. An entry the user turned off in Task Manager is left alone, since
/// enabling it would turn it back on.
fn refresh_start_at_login(app: &AppHandle) -> Result<(), String> {
    use tauri_plugin_autostart::ManagerExt;
    let entry = if app.autolaunch().is_enabled().unwrap_or(false) {
        launch::RunEntry::Enabled
    } else if run_value_exists(&app.package_info().name) {
        launch::RunEntry::DisabledByUser
    } else {
        launch::RunEntry::Missing
    };
    if launch::should_write_run_entry(true, entry) {
        apply_start_at_login(app, true)
    } else {
        Ok(())
    }
}

/// Whether the current user's Run key has a value with this name (enabled or not).
#[cfg(windows)]
fn run_value_exists(name: &str) -> bool {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (key, value) = (wide(r"Software\Microsoft\Windows\CurrentVersion\Run"), wide(name));
    let status = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut())
    };
    status == 0
}

/// Elsewhere the plugin's "enabled" is the whole story.
#[cfg(not(windows))]
fn run_value_exists(_name: &str) -> bool {
    false
}

#[tauri::command]
async fn added_device_check(input: String, port: Option<String>) -> Result<added::Address, String> {
    let addr = added::parse_address_with_port(&input, port.as_deref()).map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || added::check_reachable(&addr, Duration::from_secs(3)).map(|()| addr))
        .await
        .map_err(|e| e.to_string())?
}

/// Remembers an added device (or updates the one at that address) and returns the list.
#[tauri::command]
fn added_device_save(app: AppHandle, device: added::AddedDevice) -> Result<Vec<added::AddedDevice>, String> {
    let addr = added::parse_address(&device.host).map_err(|e| e.to_string())?;
    let device = added::AddedDevice { host: addr.host, ..device };
    Ok(app.state::<AppState>().update_prefs(|p| added::remember(&mut p.added_devices, device)).added_devices)
}

/// Forgets an added device and returns the list.
#[tauri::command]
fn added_device_remove(app: AppHandle, host: String) -> Vec<added::AddedDevice> {
    app.state::<AppState>().update_prefs(|p| {
        added::forget(&mut p.added_devices, &host);
    })
    .added_devices
}

fn sender_python() -> PathBuf {
    std::env::var_os("OAP_PYTHON").map(PathBuf::from).unwrap_or_else(|| {
        let venv = repo_root().join("sender").join(".venv");
        let p = if cfg!(windows) { venv.join("Scripts").join("python.exe") } else { venv.join("bin").join("python") };
        if p.is_file() { p } else { PathBuf::from(if cfg!(windows) { "python" } else { "python3" }) }
    })
}

fn find_sender_program(app: &AppHandle) -> Option<sender::SenderProgram> {
    let resources = app.path().resource_dir().ok();
    let override_exe = std::env::var_os("OAP_SENDER").map(PathBuf::from);
    sender::find_sender(resources.as_deref(), override_exe, sender_python(), &repo_root())
}

/// <app log dir>/sender.log (rotated): the cast sidecar's own log (its stderr) and the app's notes about it.
fn sender_log(app: &AppHandle) -> Option<std::sync::Arc<rotating_log::RotatingLog>> {
    rotating_log::shared(&app.path().app_log_dir().ok()?.join("sender.log"))
}

fn sender_log_line(app: &AppHandle, line: &str) {
    if let Some(log) = sender_log(app) {
        log.write_line(&format!("open-airplay: {line}"));
    }
}

const CASTING_UNAVAILABLE: &str = "Casting isn't available. Reinstall Display Cast to fix it.";
const CASTING_STOPPED: &str = "Casting stopped unexpectedly. Try again.";

type SenderSlot<'a> = std::sync::MutexGuard<'a, Option<(u64, SenderSidecar)>>;

/// Starts the cast sidecar if it isn't running and returns the lock holding it.
fn ensure_sender(app: &AppHandle) -> Result<SenderSlot<'_>, String> {
    let sidecars = &app.state::<AppState>().inner().sidecars;
    let mut guard = sidecars.sender.lock().unwrap();
    if guard.as_ref().is_some_and(|(_, s)| !s.is_running()) {
        *guard = None;
    }
    if guard.is_some() {
        return Ok(guard);
    }
    let Some(program) = find_sender_program(app) else {
        sender_log_line(app, "no cast sidecar found (no bundled oap-sender, OAP_SENDER or dev script)");
        return Err(CASTING_UNAVAILABLE.into());
    };
    let generation = sidecars.sender_generation.fetch_add(1, Ordering::SeqCst) + 1;
    *sidecars.sender_ready.lock().unwrap() = None;
    sidecars.casting.lock().unwrap().clear();
    set_tray_sending(app, &TRAY_CASTING, false);
    sender_log_line(app, &format!("starting {:?} {:?} ({:?})", program.program, program.args, program.source));
    let (events, exits) = (app.clone(), app.clone());
    let sidecar = SenderSidecar::spawn(
        &program,
        sender_log(app),
        move |mut event| {
            let sidecars = &events.state::<AppState>().inner().sidecars;
            // A "paired" reply loses its credentials here; if they couldn't be saved it says so.
            let note = cast_credentials::on_sidecar_event(cast_store(&events).as_ref(), &mut events.state::<AppState>().cast_pairings.lock().unwrap(), &mut event);
            if let Some(note) = note {
                sender_log_line(&events, &note);
            }
            if event["event"] == "ready" {
                *sidecars.sender_ready.lock().unwrap() = Some(event.clone());
            }
            if let Some((identifier, on)) = sender::casting_change(&event) {
                let mut casting = sidecars.casting.lock().unwrap();
                if on {
                    casting.insert(identifier);
                } else {
                    casting.remove(&identifier);
                }
                set_tray_sending(&events, &TRAY_CASTING, !casting.is_empty());
            }
            let _ = events.emit("sender-event", &event);
        },
        move |exit| {
            if exit.requested {
                return;
            }
            sender_log_line(&exits, &format!("cast sidecar exited unexpectedly: {:?}", exit.code));
            let state = exits.state::<AppState>();
            let mut current = state.sidecars.sender.lock().unwrap();
            if current.as_ref().is_some_and(|(g, _)| *g == generation) {
                *current = None;
                state.sidecars.casting.lock().unwrap().clear();
                set_tray_sending(&exits, &TRAY_CASTING, false);
            }
            drop(current);
            let _ = exits.emit("sender-exit", json!({ "message": CASTING_STOPPED }));
        },
    )
    .map_err(|e| {
        sender_log_line(app, &format!("could not start the cast sidecar: {e}"));
        CASTING_UNAVAILABLE.to_string()
    })?;
    *guard = Some((generation, sidecar));
    Ok(guard)
}

fn send_to_sender(app: &AppHandle, command: &Value) -> Result<(), String> {
    let mut guard = ensure_sender(app)?;
    let result = guard.as_ref().unwrap().1.send(command);
    result.map_err(|e| {
        *guard = None;
        sender_log_line(app, &format!("writing to the cast sidecar failed: {e}"));
        CASTING_STOPPED.to_string()
    })
}

/// Sends one command to the pyatv sidecar, (re)starting it if needed. Replies arrive as "sender-event".
/// If the sidecar dies, "sender-exit" is emitted so the UI can fail outstanding requests and retry.
#[tauri::command]
async fn sender_send(app: AppHandle, command: Value) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut command = command;
        let session = app.state::<AppState>().cast_pairings.lock().unwrap().clone();
        cast_credentials::attach(&mut command, |id| cast_credentials::credentials_for(cast_store(&app).as_ref(), &session, id));
        send_to_sender(&app, &command)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(windows)]
fn migrate_windows_profile(app: &AppHandle) -> std::io::Result<()> {
    use std::fs;
    let path = app.path();
    let legacy = &app.config().identifier;
    if let (Ok(base), Ok(new)) = (path.config_dir(), path.app_config_dir()) {
        let old = base.join(legacy);
        if old.is_dir() && !new.exists() {
            fs::rename(&old, &new)?;
        } else if old.is_dir() {
            for name in ["settings.json", cast_credentials::FILE_NAME] {
                let source = old.join(name);
                let destination = new.join(name);
                if source.is_file() && !destination.exists() {
                    fs::rename(source, destination)?;
                }
            }
        }
    }
    if let (Ok(base), Ok(new)) = (path.local_data_dir(), path.app_log_dir()) {
        let old = base.join(legacy).join("logs");
        if old.is_dir() && !new.exists() {
            if let Some(parent) = new.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::rename(old, new)?;
        }
    }
    Ok(())
}

/// What pairing a cast device gave us, per device: in Windows Credential Manager, elsewhere in
/// <app config dir>/cast-credentials.json. On Windows, a pairing an unfinished move left in that
/// file still works (see cast_credentials::LegacyFallback).
#[cfg(windows)]
fn cast_store(app: &AppHandle) -> Box<dyn cast_credentials::Store> {
    let keyring = cast_credentials::Keyring::new(cast_credentials::SERVICE);
    match app.path().app_config_dir() {
        Ok(dir) => Box::new(cast_credentials::LegacyFallback::new(keyring, dir.join(cast_credentials::FILE_NAME))),
        Err(_) => Box::new(keyring),
    }
}

#[cfg(not(windows))]
fn cast_store(app: &AppHandle) -> Box<dyn cast_credentials::Store> {
    let dir = app.path().app_config_dir().unwrap_or_default();
    Box::new(cast_credentials::FileStore::new(dir.join(cast_credentials::FILE_NAME)))
}

/// Starts pairing with a cast device that asked for it: it shows a code, or wants its password.
/// The reply ("pairing", or an error) arrives as "sender-event" with `id`.
#[tauri::command]
async fn sender_pair_begin(app: AppHandle, id: Value, identifier: String, name: String, protocol: String, address: Option<String>) -> Result<(), String> {
    let mut command = json!({ "id": id, "cmd": "pair_begin", "identifier": identifier, "name": name, "protocol": protocol });
    if let Some(address) = address {
        command["address"] = json!(address);
    }
    tauri::async_runtime::spawn_blocking(move || send_to_sender(&app, &command)).await.map_err(|e| e.to_string())?
}

/// Sends the code (or password) the user typed. On "paired" the shell saves the credentials and the
/// panel gets the reply without them.
#[tauri::command]
async fn sender_pair_code(app: AppHandle, id: Value, identifier: String, code: String) -> Result<(), String> {
    let command = json!({ "id": id, "cmd": "pair_code", "identifier": identifier, "code": code });
    tauri::async_runtime::spawn_blocking(move || send_to_sender(&app, &command)).await.map_err(|e| e.to_string())?
}

/// Gives up a pairing in progress (Cancel on the code sheet).
#[tauri::command]
async fn sender_pair_cancel(app: AppHandle, id: Value, identifier: String) -> Result<(), String> {
    let command = json!({ "id": id, "cmd": "pair_cancel", "identifier": identifier });
    tauri::async_runtime::spawn_blocking(move || send_to_sender(&app, &command)).await.map_err(|e| e.to_string())?
}

/// Stops casting to one device, or to every device when `identifier` is absent (the tray's Stop sending).
/// The ended cast reports "stopped" through "sender-event". With no sidecar running there is nothing to stop.
pub fn stop_casting(app: &AppHandle, identifier: Option<String>) -> Result<(), String> {
    let running = app.state::<AppState>().sidecars.sender.lock().unwrap().as_ref().is_some_and(|(_, s)| s.is_running());
    if !running {
        return Ok(());
    }
    static NEXT_STOP: AtomicU64 = AtomicU64::new(1);
    let mut command = json!({ "id": format!("stop-{}", NEXT_STOP.fetch_add(1, Ordering::SeqCst)), "cmd": "stop" });
    if let Some(identifier) = identifier {
        command["identifier"] = json!(identifier);
    }
    send_to_sender(app, &command)
}

#[tauri::command]
async fn sender_stop(app: AppHandle, identifier: Option<String>) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || stop_casting(&app, identifier)).await.map_err(|e| e.to_string())?
}

/// Whether casting works in this install.
#[derive(Debug, Clone, Serialize)]
struct SenderHealth {
    available: bool,
    source: Option<sender::SenderSource>,
    /// The casting library's version, from the sidecar's ready line.
    version: Option<String>,
    casting: bool,
    /// A plain sentence when casting isn't available.
    message: Option<String>,
}

/// Starts the cast sidecar if needed and waits for its ready line.
#[tauri::command]
async fn sender_health(app: AppHandle) -> Result<SenderHealth, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let source = find_sender_program(&app).map(|p| p.source);
        let unavailable = |message: String| SenderHealth { available: false, source, version: None, casting: false, message: Some(message) };
        if let Err(message) = ensure_sender(&app) {
            return unavailable(message);
        }
        let sidecars = &app.state::<AppState>().inner().sidecars;
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(ready) = sidecars.sender_ready.lock().unwrap().clone() {
                let version = ready["pyatv"].as_str().map(str::to_string);
                return SenderHealth { available: true, source, version, casting: sidecars.is_casting(), message: None };
            }
            let running = sidecars.sender.lock().unwrap().as_ref().is_some_and(|(_, s)| s.is_running());
            if !running || std::time::Instant::now() > deadline {
                sender_log_line(&app, "cast sidecar did not announce itself");
                return unavailable(CASTING_UNAVAILABLE.into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    })
    .await
    .map_err(|e| e.to_string())
}

/// The Go mirror sender: bundled next to the engine (with ffmpeg), then OAP_MIRROR_SENDER, then the
/// dev build from `go build -o bin/open-airplay-sender.exe ./cmd/open-airplay` (ffmpeg from PATH).
fn mirror_sender(app: &AppHandle) -> mirror::SenderCommand {
    let name = exe_name("open-airplay-sender");
    let mut candidates: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    if let Ok(res) = app.path().resource_dir() {
        let bin = res.join("engine").join("bin");
        candidates.push((bin.join(&name), vec![bin]));
    }
    if let Some(p) = std::env::var_os("OAP_MIRROR_SENDER") {
        candidates.push((PathBuf::from(p), vec![]));
    }
    let dev = (repo_root().join("bin").join(&name), vec![]);
    let (program, path_prepend) = candidates.into_iter().find(|(p, _)| p.is_file()).unwrap_or(dev);
    let log = app.path().app_log_dir().ok().map(|dir| dir.join("mirror.log"));
    mirror::SenderCommand { program, args: vec!["-stdio".into()], path_prepend, log }
}

fn the_mirror(app: &AppHandle) -> Result<mirror::Mirror, String> {
    app.state::<AppState>().mirror.get().cloned().ok_or_else(|| "Mirroring isn't ready yet. Try again.".into())
}

#[tauri::command]
fn mirror_status(app: AppHandle) -> mirror::MirrorSnapshot {
    the_mirror(&app).map(|m| m.snapshot()).unwrap_or_default()
}

/// Mirrors this PC to the TV at `target` (its address from the device list), alongside any TVs it
/// already mirrors to. Progress arrives as "mirror-status" events, one entry per TV.
/// The options are the saved Advanced choices, plus the `display` picked in the sheet (sent only when
/// this PC has more than one).
#[tauri::command]
async fn mirror_start(
    app: AppHandle,
    target: String,
    port: Option<u16>,
    name: String,
    display: Option<i32>,
    virtual_resolution: Option<(u32, u32)>,
    identifier: Option<String>,
) -> Result<mirror::MirrorSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(windows)]
        let state = app.state::<AppState>();
        #[cfg(windows)]
        let mut current = state.virtual_display.lock().unwrap();
        #[cfg(not(windows))]
        let _ = identifier;
        let mirror = the_mirror(&app)?;
        let sender = mirror_sender(&app);
        #[cfg(not(windows))]
        if virtual_resolution.is_some() {
            return Err("Virtual displays are available on Windows.".into());
        }
        #[cfg(windows)]
        let sending = mirror.snapshot().is_sending();
        #[cfg(windows)]
        if !sending {
            disconnect_virtual_display(&state, &mut current)?;
            if virtual_resolution.is_none() {
                if let Err(error) = virtual_display::windows::park_idle_display() {
                    virtual_display_log_line(&app, &format!("Before Mirror: {error}"));
                }
            }
        }
        #[cfg(windows)]
        let (display, new_display) = if let Some((width, height)) = virtual_resolution {
            if sending {
                let active = current.as_ref().ok_or("Stop mirroring before using Extend.")?;
                let index = capture_display(&mirror, &sender, &active.display.name, None)?;
                (Some(index), None)
            } else {
                if !virtual_display::RESOLUTIONS.contains(&(width, height)) {
                    return Err("Choose a supported virtual display resolution.".into());
                }
                let identifier = identifier.filter(|id| !id.is_empty()).map(|id| id.to_ascii_lowercase());
                let saved_placement = identifier.as_ref().and_then(|id| {
                    state.prefs.lock().unwrap().extend_profiles.get(id)?.placement.clone()
                });
                let log_error = |error: String| {
                    virtual_display_log_line(&app, &format!("Extend at {width}x{height}: {error}"));
                    error
                };
                let virtual_display = virtual_display::windows::Display::create(width, height, saved_placement.as_ref())
                    .map_err(log_error)?;
                let index = capture_display(&mirror, &sender, &virtual_display.name, Some((width, height)))
                    .map_err(log_error)?;
                let starting_placement = virtual_display.profile().and_then(|profile| profile.placement);
                (Some(index), Some(ActiveExtension {
                    display: virtual_display, identifier, starting_placement, resolution: (width, height),
                }))
            }
        } else {
            if current.is_some() {
                return Err("Stop extending before using Mirror.".into());
            }
            (display, None)
        };
        let caps = mirror.capabilities(&sender).unwrap_or_default();
        let mut options = app.state::<AppState>().prefs.lock().unwrap().mirror.connect_options(caps);
        if let Some(display) = display {
            options["display"] = display.into();
        }
        let snapshot = mirror.start(&sender, &target, port, &name, options)?;
        #[cfg(windows)]
        if let Some(display) = new_display {
            *current = Some(display);
        }
        Ok(snapshot)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// What the sender can do (today: whether it can send this PC's sound), so the Sound toggle shows
/// only when it would take effect.
#[tauri::command]
async fn mirror_capabilities(app: AppHandle) -> Result<mirror::SenderCapabilities, String> {
    tauri::async_runtime::spawn_blocking(move || the_mirror(&app)?.capabilities(&mirror_sender(&app))).await.map_err(|e| e.to_string())?
}

/// The code shown on a TV, or the password set on it. `target` names the TV; without it, the code
/// goes to the only TV asking.
#[tauri::command]
async fn mirror_code(app: AppHandle, target: Option<String>, code: String) -> Result<mirror::MirrorSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || the_mirror(&app)?.submit_code(target.as_deref(), &code)).await.map_err(|e| e.to_string())?
}

/// Removes the TV at `target` from the mirror, or without `target`, stops all.
#[tauri::command]
async fn mirror_stop(app: AppHandle, target: Option<String>) -> Result<mirror::MirrorSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || stop_mirror(&app, target.as_deref())).await.map_err(|e| e.to_string())?
}

fn stop_mirror(app: &AppHandle, target: Option<&str>) -> Result<mirror::MirrorSnapshot, String> {
    #[cfg(windows)]
    let state = app.state::<AppState>();
    #[cfg(windows)]
    let mut current = state.virtual_display.lock().unwrap();
    let snapshot = the_mirror(app)?.stop(target)?;
    #[cfg(windows)]
    if !snapshot.is_sending() {
        disconnect_virtual_display(&state, &mut current)?;
    }
    Ok(snapshot)
}

/// This PC's displays, for the picker shown when there is more than one.
#[tauri::command]
async fn mirror_displays(app: AppHandle) -> Result<Vec<mirror::Display>, String> {
    tauri::async_runtime::spawn_blocking(move || the_mirror(&app)?.displays(&mirror_sender(&app))).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn virtual_display_status(app: AppHandle) -> Result<virtual_display::Status, String> {
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(move || {
            let state = app.state::<AppState>();
            let current = state.virtual_display.lock().unwrap();
            let name = current.as_ref().and_then(|active| active.display.active().then(|| active.display.name.clone()));
            virtual_display::Status { available: virtual_display::windows::available(), name, resolutions: virtual_display::RESOLUTIONS.to_vec() }
        }).await.map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        let _ = app;
        Ok(virtual_display::Status { resolutions: virtual_display::RESOLUTIONS.to_vec(), ..Default::default() })
    }
}

#[cfg(windows)]
fn virtual_display_log_line(app: &AppHandle, message: &str) {
    if let Ok(directory) = app.path().app_log_dir() {
        if let Some(log) = rotating_log::shared(&directory.join("virtual-display.log")) {
            log.write_line(message);
        }
    }
}

#[cfg(windows)]
fn capture_display(
    mirror: &mirror::Mirror,
    sender: &mirror::SenderCommand,
    name: &str,
    resolution: Option<(u32, u32)>,
) -> Result<i32, String> {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Ok(displays) = mirror.displays(sender) {
            if let Some(display) = displays.into_iter().find(|display| {
                display.name.eq_ignore_ascii_case(name) && !display.primary
                    && resolution.is_none_or(|size| size == (display.width, display.height))
            }) {
                return Ok(display.index);
            }
        }
        if resolution.is_none() || Instant::now() >= deadline {
            return Err("Windows did not expose the extended display for capture.".into());
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

#[cfg(windows)]
fn disconnect_virtual_display(state: &AppState, current: &mut Option<ActiveExtension>) -> Result<(), String> {
    if let Some(active) = current.as_mut() {
        let observed = active.identifier.as_ref().and_then(|_| active.display.profile());
        active.display.remove()?;
        if let (Some(identifier), Some(observed)) = (&active.identifier, observed) {
            state.update_prefs(|prefs| {
                let profile = observed.after_session(active.resolution, active.starting_placement.as_ref(),
                    prefs.extend_profiles.get(identifier));
                prefs.extend_profiles.insert(identifier.clone(), profile);
            });
        }
    }
    *current = None;
    Ok(())
}

/// Refresh discovery after a network change or wake and check for desktop changes.
fn spawn_network_watcher(app: AppHandle) {
    std::thread::spawn(move || {
        const TICK: Duration = Duration::from_secs(3);
        let mut ip = netwatch::primary_ip();
        let mut last = SystemTime::now();
        #[cfg(windows)]
        let mut tray_light_mode = tray_icon::uses_light_mode();
        #[cfg(windows)]
        let mut idle_display_error = None;
        loop {
            std::thread::sleep(TICK);
            #[cfg(windows)]
            {
                check_idle_display(&app, &mut idle_display_error);
                let light_mode = tray_icon::uses_light_mode();
                if light_mode != tray_light_mode {
                    tray_light_mode = light_mode;
                    if let Some(tray) = app.tray_by_id("main") {
                        let _ = tray.set_icon(Some(tray_icon::icon(light_mode)));
                    }
                }
            }
            let now = SystemTime::now();
            let sample = netwatch::Sample {
                wall_gap: now.duration_since(last).unwrap_or(TICK),
                primary_ip: netwatch::primary_ip(),
            };
            last = now;
            let decision = netwatch::decide(ip, sample);
            if sample.primary_ip.is_some() {
                ip = sample.primary_ip;
            }
            if decision.is_some() {
                let _ = app.emit("network-changed", ());
            }
        }
    });
}

#[cfg(windows)]
fn check_idle_display(app: &AppHandle, last_error: &mut Option<String>) {
    let state = app.state::<AppState>();
    let Ok(mut current) = state.virtual_display.try_lock() else {
        return;
    };
    if !the_mirror(app).is_ok_and(|mirror| !mirror.snapshot().is_sending()) {
        return;
    }
    let result = disconnect_virtual_display(&state, &mut current)
        .and_then(|()| virtual_display::windows::park_idle_display());
    match result {
        Ok(disconnected) => {
            if disconnected {
                virtual_display_log_line(app, "Removed a virtual monitor Windows showed while idle.");
            }
            *last_error = None;
        }
        Err(error) if last_error.as_ref() != Some(&error) => {
            virtual_display_log_line(app, &format!("Idle: {error}"));
            *last_error = Some(error);
        }
        Err(_) => {}
    }
}

/// The work area (screen minus taskbar) the panel opens on: the monitor with the tray icon, else the primary one.
fn panel_work_area(window: &tauri::WebviewWindow, icon: Option<panel::Rect>) -> Option<(panel::Rect, f64)> {
    let monitor = icon
        .and_then(|r| window.monitor_from_point(r.x + r.w / 2.0, r.y + r.h / 2.0).ok().flatten())
        .or_else(|| window.primary_monitor().ok().flatten())?;
    let area = monitor.work_area();
    let work = panel::Rect { x: area.position.x as f64, y: area.position.y as f64, w: area.size.width as f64, h: area.size.height as f64 };
    Some((work, monitor.scale_factor()))
}

/// Sizes the panel to its content (capped to the screen) and anchors it to the tray icon.
fn place_panel(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else { return };
    let state = app.state::<AppState>();
    let icon = *state.panel.anchor.lock().unwrap();
    let Some((work, scale)) = panel_work_area(&window, icon) else { return };
    let gap = panel::GAP * scale;
    let width = (panel::WIDTH * scale).round();
    let content = state.panel.content_height.lock().unwrap().map(|h| h * scale);
    let height = content.or_else(|| window.inner_size().ok().map(|s| s.height as f64)).unwrap_or(400.0 * scale);
    // Round up: a pixel short and the content scrolls.
    let height = height.ceil().min(panel::max_height(work, gap).floor());
    let (x, y) = panel::position(icon, width, height, work, gap);
    eprintln!("open-airplay: panel at {x:.0},{y:.0} size {width}x{height} (tray icon {icon:?}, work area {work:?})");
    let _ = window.set_size(PhysicalSize::new(width, height));
    let _ = window.set_position(PhysicalPosition::new(x.round(), y.round()));
}

/// Opens the panel above the tray icon (the last clicked position, else wherever the icon is now).
fn show_panel(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.panel.anchor.lock().unwrap().is_none() {
        let rect = app.tray_by_id("main").and_then(|t| t.rect().ok().flatten());
        *state.panel.anchor.lock().unwrap() = rect.map(|r| to_panel_rect(&r, 1.0));
    }
    #[cfg(windows)]
    {
        let icon = *state.panel.anchor.lock().unwrap();
        let bounds = app.get_webview_window("main").and_then(|window| panel_work_area(&window, icon))
            .map(|(work, scale)| panel::native_flyout_bounds(icon, work, scale));
        if state.native_ui.show(app, bounds) {
            state.panel.visible.store(true, Ordering::SeqCst);
            return;
        }
    }
    place_panel(app);
    if let Some(window) = app.get_webview_window("main") {
        state.panel.grace_for(panel::OPEN_GRACE);
        state.panel.visible.store(true, Ordering::SeqCst);
        let _ = window.show();
        let _ = window.set_focus();
        let _ = window.emit("panel-shown", ());
    }
}

/// Closes the panel. `dismissed`: it closed itself because something else took the focus.
fn hide_panel(app: &AppHandle, dismissed: bool) {
    let state = app.state::<AppState>();
    state.panel.visible.store(false, Ordering::SeqCst);
    #[cfg(windows)]
    if state.native_ui.hide() {
        return;
    }
    if dismissed {
        *state.panel.last_dismissed.lock().unwrap() = Some(Instant::now());
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
}

fn to_panel_rect(rect: &tauri::Rect, scale: f64) -> panel::Rect {
    let pos: PhysicalPosition<f64> = rect.position.to_physical(scale);
    let size: PhysicalSize<f64> = rect.size.to_physical(scale);
    panel::Rect { x: pos.x, y: pos.y, w: size.width, h: size.height }
}

/// The UI reports its content height (logical px) whenever it changes; the panel follows it.
#[tauri::command]
fn panel_fit(app: AppHandle, height: f64) {
    if !(height.is_finite() && height > 0.0) {
        return;
    }
    *app.state::<AppState>().panel.content_height.lock().unwrap() = Some(height);
    place_panel(&app);
}

/// Whether the panel is open now. The page asks once at load: a manual launch may show the panel
/// before the page listens for "panel-shown".
#[tauri::command]
fn panel_visible(app: AppHandle) -> bool {
    app.state::<AppState>().panel.visible.load(Ordering::SeqCst)
}

/// Esc on the home page.
#[tauri::command]
fn panel_hide(app: AppHandle) {
    hide_panel(&app, false);
}

/// Closes the panel when another window takes the foreground, like Windows quick settings.
#[cfg(windows)]
fn spawn_foreground_watch(app: AppHandle) {
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetClassNameW, GetMessageW, GetWindowThreadProcessId, SetWindowsHookExW,
        TranslateMessage, EVENT_SYSTEM_FOREGROUND, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WINEVENT_OUTOFCONTEXT, WM_KEYDOWN,
        WM_SYSKEYDOWN,
    };

    static APP: OnceLock<AppHandle> = OnceLock::new();

    unsafe extern "system" fn on_foreground(_: HWINEVENTHOOK, _: u32, hwnd: HWND, _: i32, _: i32, _: u32, _: u32) {
        let Some(app) = APP.get() else { return };
        let state = app.state::<AppState>();
        if state.native_ui.running() || !state.panel.visible.load(Ordering::SeqCst) {
            return;
        }
        let mut fg = panel::Foreground { none: hwnd.is_null(), ..Default::default() };
        if !hwnd.is_null() {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            fg.own_process = pid == std::process::id();
            let mut class = [0u16; 256];
            let n = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
            fg.class = String::from_utf16_lossy(&class[..n.max(0) as usize]);
        }
        if panel::should_dismiss(&fg, state.panel.in_grace()) {
            hide_panel(app, true);
        }
    }

    unsafe extern "system" fn on_cast_key(code: i32, wparam: usize, lparam: isize) -> isize {
        if code == 0 {
            let info = &*(lparam as *const KBDLLHOOKSTRUCT);
            let pressed = wparam == WM_KEYDOWN as usize || wparam == WM_SYSKEYDOWN as usize;
            let down = |key: u16| (GetAsyncKeyState(key as i32) as u16) & 0x8000 != 0;
            if pressed && is_cast_shortcut(info.vkCode, down(VK_LWIN) || down(VK_RWIN), down(VK_CONTROL), down(VK_MENU), down(VK_SHIFT)) {
                if let Some(app) = APP.get() {
                    let panel = app.clone();
                    let _ = app.run_on_main_thread(move || show_panel(&panel));
                }
                return 1;
            }
        }
        CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
    }

    let _ = APP.set(app);
    std::thread::spawn(|| unsafe {
        // Out-of-context hooks call back on this thread, which must pump messages.
        let hook = SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, std::ptr::null_mut(), Some(on_foreground), 0, 0, WINEVENT_OUTOFCONTEXT);
        if hook.is_null() {
            eprintln!("open-airplay: could not watch the foreground window; the panel won't close by itself");
        }
        // Win+K is the Windows Cast shortcut. A low-level hook can take it before that flyout opens.
        if SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_cast_key), std::ptr::null_mut(), 0).is_null() {
            eprintln!("Display Cast could not listen for Win+K.");
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

fn is_cast_shortcut(key: u32, win: bool, control: bool, alt: bool, shift: bool) -> bool {
    key == u32::from(b'K') && win && !control && !alt && !shift
}

#[cfg(not(windows))]
fn spawn_foreground_watch(_app: AppHandle) {}

pub fn run() {
    #[cfg(windows)]
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--park-virtual-display") {
        match virtual_display::windows::park_installed_display(true) {
            Ok(message) => println!("{message}"),
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
        return;
    }
    // A second launch (from Start, say) holds the right to take the foreground; let the running
    // instance it signals use it, so the panel it opens gets the focus.
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
        AllowSetForegroundWindow(ASFW_ANY);
    }
    let app = tauri::Builder::default()
        // A manual second launch opens the running app; a sign-in launch stays in the tray.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if !launch::is_autostart(&args) {
                show_panel(app);
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec![launch::AUTOSTART_ARG])))
        .manage(AppState::default())
        .setup(|app| {
            #[cfg(windows)]
            match virtual_display::windows::park_installed_display(false) {
                Ok(message) => virtual_display_log_line(app.handle(), &format!("Startup: {message}")),
                Err(error) => virtual_display_log_line(app.handle(), &format!("Startup: {error}")),
            }
            #[cfg(windows)]
            if let Err(error) = migrate_windows_profile(app.handle()) {
                eprintln!("DeskCast could not migrate the Windows profile: {error}");
            }
            // Load saved prefs before anything reads them.
            {
                let state = app.state::<AppState>();
                let path = app.path().app_config_dir().ok().map(|d| d.join("settings.json"));
                let prefs = path.as_deref().map(|p| AppPrefs::load(p, &default_name())).unwrap_or_else(|| {
                    let mut p = AppPrefs::default();
                    p.receiver.name = default_name();
                    p
                });
                *state.prefs.lock().unwrap() = prefs;
                *state.prefs_path.lock().unwrap() = path;
                // Pairings an earlier version kept in <app config dir>/cast-credentials.json move to
                // Credential Manager, once. (Off Windows that file is still the store.)
                #[cfg(windows)]
                if let Some(old) = app.path().app_config_dir().ok().map(|d| d.join(cast_credentials::FILE_NAME)) {
                    let keyring = cast_credentials::Keyring::new(cast_credentials::SERVICE);
                    if let Some(note) = cast_credentials::migrate(&old, &keyring) {
                        sender_log_line(app.handle(), &note);
                    }
                }
                let mut offered = false;
                let prefs = state.update_prefs(|p| offered = p.offer_start_at_login());
                let result = if offered {
                    apply_start_at_login(app.handle(), true)
                } else if prefs.start_at_login {
                    refresh_start_at_login(app.handle())
                } else {
                    Ok(())
                };
                if let Err(e) = result {
                    eprintln!("open-airplay: {e}");
                }
            }
            {
                let events = app.handle().clone();
                let mirror = mirror::Mirror::new(
                    move |snapshot| {
                        let _ = events.emit("mirror-status", snapshot);
                        set_tray_sending(&events, &TRAY_MIRRORING, snapshot.is_sending());
                        #[cfg(windows)]
                        if !snapshot.is_sending() {
                            let app = events.clone();
                            // Mirror publishes with its mutex held. Recheck after taking the
                            // display lock so a late status cannot disconnect a newer session.
                            tauri::async_runtime::spawn_blocking(move || {
                                let state = app.state::<AppState>();
                                let mut current = state.virtual_display.lock().unwrap();
                                if current.is_some() && !the_mirror(&app).is_ok_and(|mirror| mirror.snapshot().is_sending()) {
                                    if let Err(error) = disconnect_virtual_display(&state, &mut current) {
                                        eprintln!("DeskCast: {error}");
                                    }
                                }
                            });
                        }
                    },
                    || {
                        SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
                    },
                );
                let _ = app.state::<AppState>().mirror.set(mirror);
            }
            let show_on_launch = !launch::is_autostart(&std::env::args().collect::<Vec<_>>());
            let menu = tray_menu(app.handle(), TrayItems::default())?;
            #[cfg(windows)]
            let icon = tray_icon::icon(tray_icon::uses_light_mode());
            #[cfg(not(windows))]
            let icon = app.default_window_icon().cloned().expect("bundle icon");
            TrayIconBuilder::with_id("main")
                .icon(icon)
                .tooltip("Display Cast")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, rect, .. } = event {
                        let app = tray.app_handle();
                        let state = app.state::<AppState>();
                        *state.panel.anchor.lock().unwrap() = Some(to_panel_rect(&rect, 1.0));
                        let visible = state.panel.visible.load(Ordering::SeqCst);
                        let last = *state.panel.last_dismissed.lock().unwrap();
                        match panel::tray_click(visible, last, Instant::now()) {
                            panel::TrayClick::Open => show_panel(app),
                            panel::TrayClick::Close => hide_panel(app, false),
                            panel::TrayClick::Nothing => {}
                        }
                    }
                })
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "stop_sending" => {
                        let app = app.clone();
                        std::thread::spawn(move || {
                            // Everything this PC sends: every mirrored TV and every cast.
                            if let Err(e) = stop_mirror(&app, None) {
                                eprintln!("open-airplay: {e}");
                            }
                            if let Err(e) = stop_casting(&app, None) {
                                eprintln!("open-airplay: {e}");
                            }
                        });
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .build(app)?;

            #[cfg(windows)]
            native_ui::NativeUi::listen(app.handle());
            spawn_network_watcher(app.handle().clone());
            spawn_foreground_watch(app.handle().clone());
            #[cfg(windows)]
            {
                let app = app.handle().clone();
                std::thread::spawn(move || {
                    if the_mirror(&app).ok().is_some_and(|mirror| mirror.snapshot().is_sending()) {
                        return;
                    }
                    match update::install_if_newer() {
                        Ok(true) => app.exit(0),
                        Ok(false) => {}
                        Err(error) => eprintln!("Display Cast update: {error}"),
                    }
                });
            }

            if show_on_launch {
                let handle = app.handle().clone();
                std::thread::spawn(move || show_panel(&handle));
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![get_prefs, set_prefs, set_visible_devices, set_device_hidden, sender_send, sender_stop, sender_health, sender_pair_begin, sender_pair_code, sender_pair_cancel, panel_fit, panel_hide, panel_visible, mirror_status, mirror_start, mirror_code, mirror_stop, mirror_displays, set_mirror_options, mirror_capabilities, virtual_display_status, added_device_check, added_device_save, added_device_remove])
        .build(tauri::generate_context!())
        .expect("error while building DeskCast");

    // Tauri's run loop ends the process without running destructors, so stop and reap the sidecars
    // explicitly on every way out (tray Quit, closing the last window, OS shutdown).
    app.run(|app, event| {
        if let RunEvent::Exit = event {
            #[cfg(windows)]
            app.state::<AppState>().native_ui.shutdown();
            if let Some(mirror) = app.state::<AppState>().mirror.get() {
                mirror.shutdown();
            }
            #[cfg(windows)]
            {
                let state = app.state::<AppState>();
                let mut current = state.virtual_display.lock().unwrap();
                if let Err(error) = disconnect_virtual_display(&state, &mut current) {
                    virtual_display_log_line(app, &format!("Exit: {error}"));
                    drop(current.take());
                }
                if let Err(error) = virtual_display::windows::park_idle_display() {
                    virtual_display_log_line(app, &format!("Exit: {error}"));
                }
            }
            app.state::<AppState>().sidecars.shutdown();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win_k_opens_display_cast_without_other_modifiers() {
        assert!(is_cast_shortcut(u32::from(b'K'), true, false, false, false));
        assert!(!is_cast_shortcut(u32::from(b'K'), false, false, false, false));
        assert!(!is_cast_shortcut(u32::from(b'K'), true, true, false, false));
        assert!(!is_cast_shortcut(u32::from(b'C'), true, false, false, false));
    }

    #[test]
    fn the_tray_offers_stop_sending_while_sending() {
        assert_eq!(TrayItems::default().ids(), [("quit", "Quit")]);
        assert_eq!(TrayItems { stop_sending: true }.ids(), [("stop_sending", "Stop sending"), ("quit", "Quit")]);
    }
}
