//! The app's own connection to the hub.
//!
//! It lives in Rust, not in the web page, because the connection is
//! encrypted with the hub's self-signed session certificate (see `secure.rs`),
//! which a web view's WebSocket would refuse. The page opens a connection
//! with `hub_open`, sends with `hub_send` and closes with `hub_close`;
//! everything the hub says comes back as `HubEvent`s, in order.
//! During a Beam, screen frames travel the same connection as binary messages.
//! Beam control input (`beam_input`) and confirmed frames (`beam_ack`) are
//! handled here, in Rust, and never reach the page.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

use crate::secure::Fingerprint;
use crate::{beam, control, hub, secure};

/// Time to reach the hub and finish all handshakes.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Largest message accepted from the hub. A full lab's state is about 15 KB.
const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
/// Messages waiting to be sent. Clicks are far fewer than this; screen frames
/// may only fill half, so a slow network never holds up a click.
const OUTBOX_SIZE: usize = 64;

/// Who this window is. Sent once, right after connecting.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Hello {
    HelloStudent { pc: u32 },
    /// The passcode stays on this PC: it is only used for the SPAKE2 login.
    HelloAssistant { name: String, passcode: String },
}

/// What the page hears about one connection.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HubEvent {
    /// Connected, and the hello was sent.
    Open,
    /// One message from the hub (JSON text).
    Message { text: String },
    /// One screen frame of the student this assistant is viewing (Beam), as
    /// beam.rs made it. The page gets the bare bytes (see `hub_open`).
    Frame { data: Vec<u8> },
    /// The connection ended or could not be made. Always the last event.
    /// `reason` says why it could not be made, in words for the screen.
    Closed { reason: Option<String> },
}

type Ws = WebSocketStream<TlsStream<TcpStream>>;

/// How `connect` ended, when the hub was reached.
enum Connected {
    /// Logged in (or a student): pass messages both ways.
    Ready(Box<Ws>),
    /// Refused during the login. Holds the `auth_error` message for the page.
    Refused(String),
}

/// Shown when the hub cannot prove it knows the passcode. This app cannot
/// tell a typo from a fake hub, so it names both.
const NOT_THE_HUB: &str = "Wrong passcode, or this is not the real hub";

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// One open connection.
struct Entry {
    /// The window (webview label) that opened it. When that window's page
    /// loads again (F5, Ctrl+R), its connections are closed, because the new
    /// page cannot reach them and would open its own.
    owner: String,
    /// Where `hub_send` puts messages. Dropping it closes the connection.
    tx: mpsc::Sender<Message>,
}

/// Open connections by id.
static OPEN: LazyLock<Mutex<HashMap<u64, Entry>>> = LazyLock::new(Default::default);

fn open_connections() -> MutexGuard<'static, HashMap<u64, Entry>> {
    OPEN.lock().unwrap_or_else(|e| e.into_inner())
}

/// "192.168.1.10" or "localhost" -> the hub's socket address.
fn hub_address(address: &str) -> Result<SocketAddr, String> {
    let ip = match address.trim() {
        "localhost" => Ipv4Addr::LOCALHOST,
        other => other.parse().map_err(|_| format!("\"{other}\" is not an IPv4 address"))?,
    };
    Ok(SocketAddr::from((ip, hub::PORT)))
}

/// Start connecting to the hub at `address` in the background, for the
/// window `owner`. With `pin`, only the hub whose key has that fingerprint is
/// accepted. Returns the connection's id at once; `on_event` reports what
/// happens.
pub fn open(
    address: &str,
    hello: Hello,
    pin: Option<Fingerprint>,
    owner: &str,
    on_event: impl Fn(HubEvent) + Send + Sync + 'static,
) -> Result<u64, String> {
    open_at(hub_address(address)?, hello, pin, owner, on_event)
}

fn open_at(
    addr: SocketAddr,
    hello: Hello,
    pin: Option<Fingerprint>,
    owner: &str,
    on_event: impl Fn(HubEvent) + Send + Sync + 'static,
) -> Result<u64, String> {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = mpsc::channel(OUTBOX_SIZE);
    open_connections().insert(id, Entry { owner: owner.to_string(), tx });
    tauri::async_runtime::spawn(async move {
        match connect(addr, hello, pin).await {
            Ok(Connected::Ready(ws)) => {
                on_event(HubEvent::Open);
                pump(id, *ws, rx, &on_event).await;
                control::stop_if(id);
            }
            Ok(Connected::Refused(text)) => {
                on_event(HubEvent::Open);
                on_event(HubEvent::Message { text });
            }
            Err(reason) => {
                eprintln!("hub connection to {addr} failed: {reason}");
                open_connections().remove(&id);
                on_event(HubEvent::Closed { reason: Some(reason) });
                return;
            }
        }
        open_connections().remove(&id);
        on_event(HubEvent::Closed { reason: None });
    });
    Ok(id)
}

/// Send one message (JSON text) on connection `id`. Dropped if it is not open,
/// like a WebSocket that is not connected.
pub fn send(id: u64, text: String) {
    if let Some(entry) = open_connections().get(&id) {
        let _ = entry.tx.try_send(Message::text(text));
    }
}

/// Send one screen frame on connection `id`. Skipped when the network is
/// behind. False once the connection is closed, so the capture can stop.
pub fn send_binary(id: u64, frame: Vec<u8>) -> bool {
    let open = open_connections();
    let Some(entry) = open.get(&id) else { return false };
    if entry.tx.is_closed() {
        return false;
    }
    if entry.tx.capacity() > OUTBOX_SIZE / 2 {
        let _ = entry.tx.try_send(Message::binary(frame));
    }
    true
}

/// Is connection `id` still there?
pub fn is_open(id: u64) -> bool {
    open_connections().get(&id).is_some_and(|entry| !entry.tx.is_closed())
}

/// Close connection `id`. A `Closed` event follows.
pub fn close(id: u64) {
    open_connections().remove(&id);
}

/// Close every connection that window `owner` opened. Called when its page
/// loads again, so a reload does not leave a ghost student or assistant on
/// the hub (holding its PC number and one of the PC's 4 connections).
pub fn close_all_of(owner: &str) {
    open_connections().retain(|_, entry| entry.owner != owner);
}

/// Connect with TLS, open the WebSocket and say who this window is.
/// Assistants also log in here, before the page hears "open".
async fn connect(addr: SocketAddr, hello: Hello, pin: Option<Fingerprint>) -> Result<Connected, String> {
    let work = async {
        let tcp = TcpStream::connect(addr).await.map_err(|e| unreachable_reason(addr, &e))?;
        let _ = tcp.set_nodelay(true);
        let tls = secure::client_tls(pin)?
            .connect(ServerName::IpAddress(addr.ip().into()), tcp)
            .await
            .map_err(|e| encryption_reason(&e, pin.is_some()))?;
        let binding = secure::binding(tls.get_ref().1)?;

        let request = format!("wss://{addr}").into_client_request().map_err(|e| e.to_string())?;
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE_BYTES))
            .max_frame_size(Some(MAX_MESSAGE_BYTES));
        let (mut ws, _) = tokio_tungstenite::client_async_with_config(request, tls, Some(config))
            .await
            .map_err(|e| e.to_string())?;

        match hello {
            Hello::HelloStudent { pc } => {
                let hello = json!({ "type": "hello_student", "pc": pc });
                ws.send(Message::text(hello.to_string())).await.map_err(|e| e.to_string())?;
                Ok(Connected::Ready(Box::new(ws)))
            }
            Hello::HelloAssistant { name, passcode } => log_in(ws, name, &passcode, &binding).await,
        }
    };
    timeout(CONNECT_TIMEOUT, work)
        .await
        .map_err(|_| format!("The hub at {} did not answer in time. Check the network.", addr.ip()))?
}

/// Why the hub's PC could not be reached, in words for the screen.
fn unreachable_reason(addr: SocketAddr, e: &std::io::Error) -> String {
    let ip = addr.ip();
    match e.kind() {
        std::io::ErrorKind::ConnectionRefused => {
            format!("Nothing answers at {ip}: the hub is not started yet, or this is the wrong address.")
        }
        _ => format!("Cannot reach {ip} ({e}). Check that both PCs are on the same network and the firewall allows Mercusoar."),
    }
}

/// Shown when the lab config pins a fingerprint and the hub has another key.
pub const PIN_MISMATCH: &str = "This hub's fingerprint does not match hub_fingerprint in the lab config, so this PC \
                                will not connect. Either this is not the real hub, or the hub PC got a new key: \
                                ask the lab assistant to check the fingerprint on the hub's screen.";

/// Why the TLS handshake failed, in words for the screen.
fn encryption_reason(e: &std::io::Error, pinned: bool) -> String {
    let bad_cert = e
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
        .is_some_and(|inner| matches!(inner, rustls::Error::InvalidCertificate(_)));
    if pinned && bad_cert {
        PIN_MISMATCH.to_string()
    } else {
        format!("Could not set up encryption with the hub ({e}). Both PCs need the same Mercusoar version.")
    }
}

/// The assistant login (see `secure.rs`): send our SPAKE2 message, check the
/// hub's answer proves it knows the passcode, then send our confirmation.
/// The hub's `auth_ok` arrives later, through `pump`.
async fn log_in(mut ws: Ws, name: String, passcode: &str, binding: &secure::Binding) -> Result<Connected, String> {
    let (login, spake) = secure::AssistantLogin::start(passcode, binding);
    let hello = json!({ "type": "hello_assistant", "name": name, "spake": spake });
    ws.send(Message::text(hello.to_string())).await.map_err(|e| e.to_string())?;
    loop {
        let text = match ws.next().await {
            Some(Ok(Message::Text(text))) => text.to_string(),
            Some(Ok(_)) => continue,
            _ => return Err("the hub closed the connection during login".into()),
        };
        let Ok(msg) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
        match msg["type"].as_str() {
            Some("auth_error") => return Ok(Connected::Refused(text)),
            Some("auth_challenge") => {
                let reply = msg["spake"].as_str().unwrap_or_default();
                let hub_confirm = msg["confirm"].as_str().unwrap_or_default();
                let Some(confirm) = login.finish(reply, hub_confirm) else {
                    // Say nothing more to a hub that may be fake; just leave.
                    let refused = json!({ "type": "auth_error", "message": NOT_THE_HUB });
                    return Ok(Connected::Refused(refused.to_string()));
                };
                let confirm = json!({ "type": "assistant_confirm", "confirm": confirm });
                ws.send(Message::text(confirm.to_string())).await.map_err(|e| e.to_string())?;
                return Ok(Connected::Ready(Box::new(ws)));
            }
            _ => {}
        }
    }
}

/// Pass messages both ways on connection `id` until either side closes.
/// Sending and receiving do not wait for each other: while a screen frame is
/// still going out on a slow network, the assistant's clicks keep coming in.
async fn pump(id: u64, ws: Ws, mut outbox: mpsc::Receiver<Message>, on_event: &(impl Fn(HubEvent) + Sync)) {
    let (mut ws_out, mut ws_in) = ws.split();
    let send = async {
        while let Some(msg) = outbox.recv().await {
            if ws_out.send(msg).await.is_err() {
                return;
            }
        }
        // Closed by the page. Say goodbye, but do not wait long.
        let _ = timeout(Duration::from_secs(1), ws_out.close()).await;
    };
    let receive = async {
        while let Some(Ok(msg)) = ws_in.next().await {
            match msg {
                Message::Text(text) => {
                    if !control::handle_from_hub(id, &text) && !beam::handle_from_hub(id, &text) {
                        on_event(HubEvent::Message { text: text.to_string() });
                    }
                }
                Message::Binary(data) => on_event(HubEvent::Frame { data: data.to_vec() }),
                _ => {}
            }
        }
    };
    tokio::select! {
        _ = send => {}
        _ = receive => {}
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn hub_address_accepts_ipv4_and_localhost_only() {
        assert_eq!(hub_address("192.168.1.10").unwrap(), "192.168.1.10:47800".parse().unwrap());
        assert_eq!(hub_address("localhost").unwrap(), "127.0.0.1:47800".parse().unwrap());
        assert!(hub_address("evil.example").is_err());
        assert!(hub_address("192.168.1.300").is_err());
        assert!(hub_address("192.168.001.010").is_err()); // leading zeros
    }

    /// Open a connection the way the app does, and collect its events.
    pub(crate) fn open_test(port: u16, hello: Hello) -> (u64, mpsc::UnboundedReceiver<HubEvent>) {
        open_pinned(port, hello, None)
    }

    /// Same as `open_test`, for a PC whose lab config pins `pin`.
    pub(crate) fn open_pinned(
        port: u16,
        hello: Hello,
        pin: Option<Fingerprint>,
    ) -> (u64, mpsc::UnboundedReceiver<HubEvent>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let id = open_at(addr, hello, pin, "test", move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        (id, rx)
    }

    #[tokio::test]
    async fn a_reloaded_window_closes_only_its_own_connections() {
        // A port that accepts TCP but never answers, so both stay connecting.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = silent.local_addr().unwrap();
        let hello = || Hello::HelloStudent { pc: 5 };
        let mine = open_at(addr, hello(), None, "reloaded", |_| {}).unwrap();
        let other = open_at(addr, hello(), None, "other", |_| {}).unwrap();
        close_all_of("reloaded");
        let open = open_connections();
        assert!(!open.contains_key(&mine));
        assert!(open.contains_key(&other));
    }

    #[tokio::test]
    async fn reports_closed_when_no_hub_runs() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (_, mut events) = open_test(port, Hello::HelloStudent { pc: 5 });
        let first = timeout(Duration::from_secs(5), events.recv()).await.unwrap();
        let Some(HubEvent::Closed { reason: Some(reason) }) = first else { panic!("expected a reason, got {first:?}") };
        assert!(reason.contains("127.0.0.1"), "{reason}");
    }
}
