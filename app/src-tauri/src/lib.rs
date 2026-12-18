mod beam;
mod client;
mod control;
mod demo;
mod discovery;
mod hub;
mod keylock;
mod logbook;
mod secure;

use std::net::{Ipv4Addr, UdpSocket};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::Manager;
use tokio::sync::Mutex;

/// File in the app's data folder (%APPDATA%\id.mercusoar.app) that holds the
/// hub's key. Its fingerprint is what lab PCs pin, so keep this file.
const HUB_KEY_FILE: &str = "hub-key.der";
/// File in the same folder that holds the Logbook (every Flare, see logbook.rs).
const LOGBOOK_FILE: &str = "logbook.db";

/// The hub running in this app, if this PC hosts it.
struct Hosted {
    passcode: String,
    fingerprint: String,
    /// Why the Logbook is off, if it could not be opened.
    logbook_error: Option<String>,
}
static HUB: Mutex<Option<Hosted>> = Mutex::const_new(None);

#[derive(Serialize)]
struct HubInfo {
    /// "ip:port" the other PCs connect to.
    address: String,
    /// Session passcode the back assistant must type.
    passcode: String,
    /// The hub key's fingerprint, for `hub_fingerprint` in the lab config.
    fingerprint: String,
    /// Set when the Logbook is off. The hub works the same without it.
    logbook_error: Option<String>,
}

/// Called by the assistant window that hosts the hub (usually PC 1).
/// Starts the hub once and returns where it is, its passcode and fingerprint.
#[tauri::command]
async fn start_hub(app: tauri::AppHandle) -> Result<HubInfo, String> {
    let mut saved = HUB.lock().await;
    if saved.is_none() {
        let dir = app.path().app_data_dir().map_err(|e| format!("no app data folder: {e}"))?;
        let key = secure::HubKey::load_or_create(&dir.join(HUB_KEY_FILE))?;
        // Record every Flare on this PC. If that fails, the hub still runs.
        let (logbook, logbook_error) = match logbook::Logbook::open(&dir.join(LOGBOOK_FILE), hub::now_ms()) {
            Ok(log) => (Some(log), None),
            Err(e) => {
                eprintln!("the Logbook is off: {e}");
                (None, Some(e))
            }
        };
        let passcode = hub::start(&key, logbook).await?;
        let fingerprint = secure::fingerprint_text(&key.fingerprint());
        *saved = Some(Hosted { passcode, fingerprint, logbook_error });
        // Let student PCs find this hub without typing its address. If this
        // fails, the hub still works: students can type the address.
        let responder = match discovery::new_hub_id() {
            Ok(hub_id) => discovery::start_responder(hub_id, discovery::DISCOVERY_PORT).await,
            Err(e) => Err(e),
        };
        if let Err(e) = responder {
            eprintln!("hub discovery is off: {e}");
        }
    }
    let hosted = saved.as_ref().ok_or("the hub did not start")?;
    Ok(HubInfo {
        address: format!("{}:{}", local_ip(), hub::PORT),
        passcode: hosted.passcode.clone(),
        fingerprint: hosted.fingerprint.clone(),
        logbook_error: hosted.logbook_error.clone(),
    })
}

/// Adds `count` simulated students (test data) to the hub on this PC, on
/// free PCs not in `avoid`. Only on the PC that hosts the hub. Returns every
/// simulated PC.
#[tauri::command]
async fn demo_start(count: usize, avoid: Vec<u32>) -> Result<Vec<u32>, String> {
    if HUB.lock().await.is_none() {
        return Err("Simulated students can only be added on the PC that hosts the hub.".into());
    }
    demo::start(count, &avoid)
}

/// Removes every simulated student and cancels their Flares.
#[tauri::command]
fn demo_stop() -> usize {
    demo::stop()
}

/// PCs that simulated students use now (they outlive a page reload).
#[tauri::command]
fn demo_pcs() -> Vec<u32> {
    demo::pcs()
}

/// The newest Logbook export of this run, for `open_export`.
static LAST_EXPORT: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

#[derive(Serialize)]
struct LogbookExport {
    /// Where the CSV was saved.
    path: String,
    /// How many Flares it holds (all sessions).
    flares: usize,
}

/// Saves the Logbook of this PC (the hub PC) as a CSV file in
/// Documents\Mercusoar, named after the current date and time.
#[tauri::command]
async fn export_logbook(app: tauri::AppHandle) -> Result<LogbookExport, String> {
    let db = app.path().app_data_dir().map_err(|e| format!("no app data folder: {e}"))?.join(LOGBOOK_FILE);
    let docs = app.path().document_dir().map_err(|e| format!("no Documents folder: {e}"))?;
    let out = docs.join("Mercusoar").join(format!("logbook-{}.csv", logbook::local_stamp()));
    let flares = logbook::export_file(&db, &out)?;
    let path = out.display().to_string();
    *LAST_EXPORT.lock().map_err(|_| "the last export is not known")? = Some(out);
    Ok(LogbookExport { path, flares })
}

/// Opens the newest export in the PC's app for CSV files (usually Excel), or
/// shows it selected in File Explorer. The page cannot choose the file: only
/// one that `export_logbook` saved is ever opened.
#[tauri::command]
fn open_export(in_folder: bool) -> Result<(), String> {
    let last = LAST_EXPORT.lock().map_err(|_| "the last export is not known")?.clone();
    let path = last.ok_or("Export the Logbook first.")?;
    if !path.exists() {
        return Err("The file was moved or deleted. Export it again.".into());
    }
    explorer(&path, in_folder)
}

/// Explorer opens a file the same way as a double-click does.
#[cfg(windows)]
fn explorer(path: &Path, in_folder: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("explorer.exe")
        // Explorer has its own rules for quotes, so they are written by hand.
        .raw_arg(explorer_arg(path, in_folder))
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("File Explorer did not start: {e}"))
}

#[cfg(not(windows))]
fn explorer(_path: &Path, _in_folder: bool) -> Result<(), String> {
    Err("This only works on Windows.".into())
}

/// Quoted, because names may hold spaces or commas (a quote cannot be in one).
#[cfg(any(windows, test))]
fn explorer_arg(path: &Path, in_folder: bool) -> String {
    format!("{}\"{}\"", if in_folder { "/select," } else { "" }, path.display())
}

/// Looks for hubs on the local network for about 1.5 seconds.
/// Returns one address per hub that answered (usually one).
#[tauri::command]
async fn find_hubs() -> Result<Vec<String>, String> {
    let my_ip = local_ip().parse::<Ipv4Addr>().ok();
    let targets = discovery::targets(discovery::DISCOVERY_PORT, my_ip);
    discovery::find_hubs_on(&targets, discovery::SEARCH_TIME).await
}

/// Connect this window to the hub at `address` (IPv4 or "localhost"),
/// encrypted. Returns the connection id; `events` reports what happens.
/// If the lab config pins a hub fingerprint, only that hub is accepted. The
/// pin is read here from the config file, never taken from the page.
///
/// Events are JSON, except Beam screen frames: those are bare bytes (an
/// ArrayBuffer in the page), which is much faster than text.
#[tauri::command]
fn hub_open(
    webview: tauri::Webview,
    address: String,
    hello: client::Hello,
    events: Channel<InvokeResponseBody>,
) -> Result<u64, String> {
    let pin = load_config()?
        .and_then(|config| config.hub_fingerprint)
        .map(|text| secure::parse_fingerprint(&text).ok_or("hub_fingerprint is not valid"))
        .transpose()?;
    client::open(&address, hello, pin, webview.label(), move |event| {
        let body = match event {
            client::HubEvent::Frame { data } => InvokeResponseBody::Raw(data),
            other => match serde_json::to_string(&other) {
                Ok(text) => InvokeResponseBody::Json(text),
                Err(_) => return, // plain text and numbers always convert
            },
        };
        let _ = events.send(body);
    })
}

/// Send one message to the hub on connection `id`.
#[tauri::command]
fn hub_send(id: u64, text: String) {
    client::send(id, text);
}

/// Close connection `id`.
#[tauri::command]
fn hub_close(id: u64) {
    client::close(id);
}

/// Start sending this screen on hub connection `id` (Beam). The student
/// page calls this only after its student pressed Allow.
#[tauri::command]
fn beam_start(id: u64) {
    beam::start(id);
}

/// Stop sending this screen.
#[tauri::command]
fn beam_stop() {
    beam::stop();
}

/// Beam control on this PC: `on` after the student allowed the assistant to
/// click and type over hub connection `id`, `off` when control ends. Input
/// from the hub is applied only between the two (see control.rs).
#[tauri::command]
fn beam_control(id: u64, on: bool) {
    if on { control::allow(id) } else { control::stop() }
}

/// The student allowed control: from now on this PC's keys, also the Windows
/// key, go to the student with Flare `flare` over hub connection `id`, until
/// the assistant taps Alt (see keylock.rs). `changes` hears when the keyboard
/// is locked (true) and when it is not.
#[tauri::command]
fn keylock_start(window: tauri::Window, id: u64, flare: u64, changes: Channel<bool>) -> Result<(), String> {
    #[cfg(windows)]
    let handle = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
    #[cfg(not(windows))]
    let handle = { let _ = window; 0 };
    keylock::start(id, flare, handle, move |locked| {
        let _ = changes.send(locked);
    })
}

/// Lock or unlock the keyboard, when the assistant clicks in or out of the picture.
#[tauri::command]
fn keylock_set(locked: bool) {
    keylock::set(locked);
}

/// Control ended: the keyboard works normally again.
#[tauri::command]
fn keylock_stop() {
    keylock::stop();
}

/// An assistant asked to see this screen: bring the window forward (the
/// student is probably in their code editor) and flash it in the taskbar.
#[tauri::command]
fn beam_attention(window: tauri::Window) {
    let _ = window.unminimize();
    let _ = window.set_focus();
    let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
}

/// Where the window was before it became the Beam bar.
struct BeforeBar {
    position: tauri::PhysicalPosition<i32>,
    size: tauri::PhysicalSize<u32>,
    maximized: bool,
}
static BEFORE_BAR: std::sync::Mutex<Option<BeforeBar>> = std::sync::Mutex::new(None);

/// Size of the Beam bar, in logical pixels: room for a hint or the control
/// question. The minimized bar only holds the status and its buttons.
const BAR_SIZE: (f64, f64) = (620.0, 220.0);
const MINI_BAR_SIZE: (f64, f64) = (420.0, 76.0);

/// While a Beam is on, the window becomes a small bar at the top of the
/// screen that stays above other windows, so the student always sees that
/// their screen is shared and can press Stop. `compact` makes it smaller still
/// (the student minimized it); Stop stays on it. `on: false` puts it back.
#[tauri::command]
fn beam_bar(window: tauri::Window, on: bool, compact: Option<bool>) -> Result<(), String> {
    let size = if compact.unwrap_or(false) { MINI_BAR_SIZE } else { BAR_SIZE };
    if on { bar_on(&window, size) } else { bar_off(&window) }.map_err(|e| format!("could not resize the window: {e}"))
}

fn bar_on(window: &tauri::Window, (width, height): (f64, f64)) -> tauri::Result<()> {
    let mut before = BEFORE_BAR.lock().unwrap_or_else(|e| e.into_inner());
    if before.is_none() {
        let maximized = window.is_maximized()?;
        if maximized {
            window.unmaximize()?;
        }
        *before = Some(BeforeBar { position: window.outer_position()?, size: window.inner_size()?, maximized });
    }
    window.set_minimizable(false)?;
    window.set_always_on_top(true)?;
    window.set_size(tauri::LogicalSize::new(width, height))?;
    // Top middle of the screen the window is on.
    if let Some(monitor) = window.current_monitor()? {
        let width = window.outer_size()?.width as i32;
        let x = monitor.position().x + (monitor.size().width as i32 - width) / 2;
        window.set_position(tauri::PhysicalPosition::new(x, monitor.position().y + 8))?;
    }
    Ok(())
}

fn bar_off(window: &tauri::Window) -> tauri::Result<()> {
    let Some(before) = BEFORE_BAR.lock().unwrap_or_else(|e| e.into_inner()).take() else { return Ok(()) };
    window.set_always_on_top(false)?;
    window.set_minimizable(true)?;
    window.set_size(before.size)?;
    window.set_position(before.position)?;
    if before.maximized {
        window.maximize()?;
    }
    Ok(())
}

/// Lab settings installed by the lab admins, so students cannot pick a role.
/// File: C:\ProgramData\Mercusoar\config.json
///   student PCs: { "role": "student", "pc": 7, "hub_address": "192.168.1.10" }
///   PC 1:        { "role": "assistant", "seat": "Front" }
///   PC 40:       { "role": "assistant", "seat": "Back", "hub_address": "192.168.1.10" }
/// "pc" is optional: without it the student types their PC number.
/// "hub_address" is optional for students: without it the app finds the hub
/// on the network by itself. With it, the app never searches.
/// "hub_fingerprint" (any PC) is the fingerprint shown on the front
/// assistant's screen. With it, the app only talks to that hub, so nobody on
/// the network can pretend to be the hub. Strongly advised on real lab PCs.
#[derive(Serialize, Deserialize)]
struct LabConfig {
    role: String,
    seat: Option<String>,
    pc: Option<u32>,
    hub_address: Option<String>,
    hub_fingerprint: Option<String>,
}

/// Returns the lab config, or None when there is no file (developer laptops),
/// in which case the app shows the role picker for testing.
#[tauri::command]
fn load_config() -> Result<Option<LabConfig>, String> {
    let base = std::env::var("PROGRAMDATA").unwrap_or_else(|_| r"C:\ProgramData".into());
    let path = std::path::Path::new(&base).join("Mercusoar").join("config.json");
    let Ok(text) = std::fs::read_to_string(&path) else { return Ok(None) };
    parse_config(&text).map(Some).map_err(|e| format!("{}: {e}", path.display()))
}

/// Check the config file's contents. Kept separate so it can be tested.
fn parse_config(text: &str) -> Result<LabConfig, String> {
    let config: LabConfig = serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?;
    match (config.role.as_str(), config.seat.as_deref()) {
        ("student", _) | ("assistant", Some("Front" | "Back")) => {}
        _ => return Err("role must be \"student\", or \"assistant\" with seat \"Front\" or \"Back\"".into()),
    }
    if config.role == "student" && config.seat.is_some() {
        return Err("\"seat\" is only for assistants".into());
    }
    if let Some(pc) = config.pc {
        if config.role != "student" || !(2..=39).contains(&pc) {
            return Err("\"pc\" is only for students and must be 2 to 39".into());
        }
    }
    if let Some(address) = &config.hub_address {
        if address != "localhost" && address.parse::<std::net::Ipv4Addr>().is_err() {
            return Err("\"hub_address\" must be an IPv4 address like 192.168.1.10".into());
        }
    }
    if config.hub_fingerprint.as_deref().is_some_and(|fp| secure::parse_fingerprint(fp).is_none()) {
        return Err("\"hub_fingerprint\" must be the 64-character fingerprint shown on the front assistant's screen".into());
    }
    Ok(config)
}

/// Best guess at this PC's address on the lab network.
/// "Connecting" a UDP socket sends no packets; it only makes Windows pick
/// the network card it would use, so we can read that card's address.
fn local_ip() -> String {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("10.255.255.255:1")?;
            s.local_addr()
        })
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".into())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // Without this, Windows hides keys from the keyboard lock (keylock.rs)
        // exactly while our own window is in front: the window library asks for
        // raw keyboard events, which Mercusoar does not use.
        .device_event_filter(tauri::DeviceEventFilter::Always)
        // A page that loads again (F5, Ctrl+R) can no longer reach the hub
        // connections of the page before it: close them, so they do not stay
        // on the hub as ghosts.
        .on_page_load(|webview, payload| {
            if payload.event() == tauri::webview::PageLoadEvent::Started {
                client::close_all_of(webview.label());
                // The new page knows nothing of a Beam: end it and restore the window.
                beam::stop();
                control::stop();
                keylock::stop();
                let _ = bar_off(&webview.window());
            }
        })
        .invoke_handler(tauri::generate_handler![start_hub, load_config, find_hubs, hub_open, hub_send, hub_close, export_logbook, open_export, beam_start, beam_stop, beam_bar, beam_attention, beam_control, keylock_start, keylock_set, keylock_stop, demo_start, demo_stop, demo_pcs])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::{explorer_arg, parse_config};

    #[test]
    fn the_export_path_is_quoted_for_explorer() {
        let path = std::path::Path::new(r"C:\Users\Lab PC, 1\Documents\Mercusoar\logbook.csv");
        assert_eq!(explorer_arg(path, false), r#""C:\Users\Lab PC, 1\Documents\Mercusoar\logbook.csv""#);
        assert_eq!(explorer_arg(path, true), r#"/select,"C:\Users\Lab PC, 1\Documents\Mercusoar\logbook.csv""#);
    }

    #[test]
    fn accepts_student_and_both_assistant_seats() {
        assert!(parse_config(r#"{"role":"student","hub_address":"192.168.1.10"}"#).is_ok());
        assert!(parse_config(r#"{"role":"assistant","seat":"Front"}"#).is_ok());
        assert!(parse_config(r#"{"role":"assistant","seat":"Back","hub_address":"192.168.1.10"}"#).is_ok());
        assert!(parse_config(r#"{"role":"student","pc":7,"hub_address":"192.168.1.10"}"#).is_ok());
        let fp = "3FA9 C10B 0000 1111 2222 3333 4444 5555 6666 7777 8888 9999 AAAA BBBB CCCC DDDD";
        let pinned = format!(r#"{{"role":"student","hub_address":"192.168.1.10","hub_fingerprint":"{fp}"}}"#);
        assert!(parse_config(&pinned).is_ok());
        let pinned = format!(r#"{{"role":"assistant","seat":"Back","hub_fingerprint":"{}"}}"#, fp.to_lowercase());
        assert!(parse_config(&pinned).is_ok());
    }

    #[test]
    fn rejects_bad_configs() {
        assert!(parse_config(r#"{"role":"assistant"}"#).is_err()); // no seat
        assert!(parse_config(r#"{"role":"assistant","seat":"Middle"}"#).is_err());
        assert!(parse_config(r#"{"role":"admin"}"#).is_err());
        assert!(parse_config("not json").is_err());
        assert!(parse_config(r#"{"role":"student","pc":1}"#).is_err()); // admin PC
        assert!(parse_config(r#"{"role":"student","pc":40}"#).is_err());
        assert!(parse_config(r#"{"role":"assistant","seat":"Front","pc":7}"#).is_err());
        assert!(parse_config(r#"{"role":"student","seat":"Front"}"#).is_err());
        assert!(parse_config(r#"{"role":"student","hub_address":"evil.example/x"}"#).is_err());
        assert!(parse_config(r#"{"role":"student","hub_address":"192.168.1.300"}"#).is_err());
        assert!(parse_config(r#"{"role":"student","hub_fingerprint":"3FA9 C10B"}"#).is_err());
        assert!(parse_config(r#"{"role":"student","hub_fingerprint":"not hex at all"}"#).is_err());
    }
}
