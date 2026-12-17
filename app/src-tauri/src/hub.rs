//! Mercusoar hub
//!
//! The hub is a small WebSocket server that runs on ONE admin PC (usually PC 1).
//! Every Mercusoar window in the lab connects to it:
//!   - student PCs send Flares (help requests),
//!   - both lab assistants receive the shared queue and claim / resolve Flares.
//!
//! The hub keeps the queue in memory on the admin PC, because student PCs are
//! wiped after every session.
//!
//! Privacy rule: students NEVER receive information about other students.
//! Only assistants see PC numbers.
//!
//! Messages are JSON objects with a "type" field. See `ClientMsg` for what clients
//! can send, and `broadcast()` for what the hub sends back.
//!
//! Connections from other PCs must use TLS (see `secure.rs`), so nobody else
//! on the network can read them. Plain WebSockets are only accepted from this
//! PC itself (127.0.0.1), where the traffic never leaves the computer; the
//! demo script uses that.
//!
//! Beam: the assistant who claimed a Flare can ask to see that student's
//! screen. Nothing is shown until the student says yes, and either side can
//! stop it at any time. Screen frames are binary WebSocket messages that the
//! hub passes on to that one assistant only; they are never stored.
//!
//! Beam control: while viewing, that assistant can ask to also click and
//! type on the student's PC. That needs a second yes from the student, and
//! either side can end it. Only then does the hub pass `beam_input` events on,
//! from that one assistant to that one student.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio::time::{timeout_at, Instant as Deadline};
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Bytes, Message};

use crate::control::Input;
use crate::logbook::{self, Logbook};
use crate::secure::{self, Binding, HubKey, HubLogin};

/// TCP port the hub listens on. Every PC must use the same port.
pub const PORT: u16 = 47800;

/// Longest question a student can type (characters).
const MAX_QUESTION_LEN: usize = 200;

// ----- Limits, so one misbehaving computer cannot take the hub down -----
/// Largest text message a client may send. Real messages are well under 1 KB.
const MAX_MESSAGE_BYTES: usize = 4 * 1024;
/// Largest screen frame a student PC may send during a Beam.
/// beam.rs keeps every frame under this.
pub const MAX_FRAME_BYTES: usize = 512 * 1024;
/// Screen frames per second passed on for one Beam. Extra frames are dropped.
/// beam.rs sends up to 20, and fewer while the screen does not change.
const MAX_FRAMES_PER_SEC: u32 = 25;
/// Binary messages per second one window may send before it is disconnected.
/// Counted apart from MAX_MESSAGES_PER_SEC, so a live screen never uses up
/// the budget for clicks; well above what beam.rs sends.
const MAX_BINARY_PER_SEC: u32 = 30;
/// Beam control events (mouse and keys) per second one assistant window may
/// send. Extra events are dropped, not punished: the app sends about 30
/// pointer moves a second plus clicks and keys.
const MAX_INPUTS_PER_SEC: u32 = 120;
/// Longest hint an assistant can send during a Beam (characters).
const MAX_HINT_LEN: usize = 300;
/// Open connections the hub accepts in total, and from one computer.
/// The hub PC itself (127.0.0.1) has no per-computer limit, for the demo script.
const MAX_CONNECTIONS: usize = 200;
const MAX_CONNECTIONS_PER_IP: usize = 4;
/// Time a new connection gets to finish the TLS and WebSocket handshakes,
/// and then again to say hello.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// Messages per second one window may send before it is disconnected.
const MAX_MESSAGES_PER_SEC: u32 = 20;
/// Messages waiting to be written to one window. A window that falls this far
/// behind (stopped reading) is disconnected and reconnects with fresh state.
const OUTBOX_SIZE: usize = 64;

/// Student PCs are 2-39. PC 1 (front) and PC 40 (back) are admin PCs.
/// Must match FIRST_STUDENT_PC / LAST_STUDENT_PC in src/types.ts.
const STUDENT_PCS: std::ops::RangeInclusive<u32> = 2..=39;

/// Wrong passcodes allowed from one computer before it is locked out.
/// The 1 s delay per wrong guess alone does not stop guessing, because a
/// script can open many connections at once.
const MAX_FAILED_AUTH: u32 = 5;
/// How long a computer stays locked out after its last wrong passcode.
const AUTH_LOCKOUT: Duration = Duration::from_secs(10 * 60);

/// One help request from one student PC.
#[derive(Clone, Serialize)]
struct Flare {
    id: u64,
    pc: u32,
    question: String,
    /// The lab task the student is stuck on (1 to 30), if they gave one.
    task: Option<u32>,
    created_ms: u64,
    /// Name of the assistant who clicked "I'll take it", e.g. "Front".
    claimed_by: Option<String>,
    /// Computer that sent it. Never sent to anyone.
    #[serde(skip)]
    ip: IpAddr,
}

/// Everything a client is allowed to send to the hub.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientMsg {
    // Sent once right after connecting, to say who this window is.
    HelloStudent { pc: u32 },
    // Assistants prove they know the session passcode shown on the hub PC,
    // without sending it: a SPAKE2 login (see `secure.rs`). The hub answers
    // with `auth_challenge`, and the assistant finishes with `assistant_confirm`.
    HelloAssistant { name: String, spake: String },
    AssistantConfirm { confirm: String },
    // Student actions. `task` is optional, so older apps still work.
    Flare {
        question: String,
        #[serde(default)]
        task: Option<u32>,
    },
    Cancel,
    // Assistant actions
    Claim { id: u64 },
    Release { id: u64 },
    Resolve { id: u64 },
    /// The question was shown on the projector ("Explain at the front").
    /// Only counted in the Logbook.
    Projected { id: u64 },
    // Beam. The assistant who claimed Flare `id` asks to see that screen,
    // and may send short hints while viewing it.
    BeamRequest { id: u64 },
    BeamHint { id: u64, text: String },
    /// The student's answer to `beam_ask`.
    BeamAnswer { allow: bool },
    /// Either side ends the Beam. Assistants say which Flare; students need not.
    BeamStop {
        #[serde(default)]
        id: Option<u64>,
    },
    // Beam control. The assistant viewing Flare `id` asks to also control
    // that PC; the student answers; either side gives control back (the
    // screen stays shared); while it is on, the assistant sends input.
    BeamControlRequest { id: u64 },
    BeamControlAnswer { allow: bool },
    BeamControlStop {
        #[serde(default)]
        id: Option<u64>,
    },
    BeamInput { id: u64, input: Input },
    /// The assistant's window has drawn every frame up to `seq`, or (`full`)
    /// missed one. Passed on to the student PC, which sends the next frame
    /// only then (see beam.rs), so old pictures never queue up.
    BeamAck { id: u64, seq: u32, full: bool },
}

enum Role {
    Unknown,
    /// Sent `hello_assistant`; waiting for its confirmation. Sees nothing yet.
    LoggingIn(String, Box<HubLogin>),
    Student(u32),
    Assistant(String),
}

impl Role {
    /// Has this window finished saying who it is?
    fn is_known(&self) -> bool {
        matches!(self, Role::Student(_) | Role::Assistant(_))
    }
}

struct Client {
    role: Role,
    /// Address of the computer this window runs on.
    ip: IpAddr,
    /// TLS channel binding of this connection. None for plain loopback
    /// connections, which therefore cannot log in as an assistant.
    binding: Option<Binding>,
    /// Messages pushed here are written to this client's WebSocket.
    tx: mpsc::Sender<Message>,
    /// Dropped together with the client, which tells its connection to close.
    _kick: oneshot::Sender<()>,
}

impl Client {
    /// Queue a message for this window. False if its outbox is full or closed.
    fn push(&self, text: String) -> bool {
        self.tx.try_send(Message::text(text)).is_ok()
    }
}

/// One student's screen being shown to one assistant window.
struct Beam {
    flare_id: u64,
    pc: u32,
    /// Assistant window that asked. Frames and updates go only here.
    viewer: u64,
    seat: String,
    /// Student window that was asked. Only it may answer and send frames.
    student: u64,
    /// False until the student says yes. No frames are passed on before.
    viewing: bool,
    /// Control, asked for and allowed separately from viewing.
    control: Control,
    /// Start of the current second, and frames passed on in it.
    frames: (Instant, u32),
}

/// Whether the assistant may click and type on the student's PC.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Control {
    Off,
    /// Asked; waiting for the student's second yes.
    Asking,
    On,
}

struct Hub {
    /// Secret an assistant must send to be treated as an assistant.
    /// Without it a tampered student app sees nothing and controls nothing.
    passcode: String,
    next_client_id: u64,
    next_flare_id: u64,
    clients: HashMap<u64, Client>,
    /// Wrong passcode attempts per computer: (count, time of the latest one).
    failed_auth: HashMap<IpAddr, (u32, Instant)>,
    /// Open Flares, oldest first. This order IS the fair queue.
    flares: Vec<Flare>,
    /// Beams being asked for or shown. At most one per PC and per seat.
    beams: Vec<Beam>,
    /// Record of every Flare on this PC. None if it could not be opened:
    /// the hub works the same without it.
    logbook: Option<Logbook>,
}

type SharedHub = Arc<Mutex<Hub>>;

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The two admin seats. Anything else in `hello_assistant` is rejected.
fn is_valid_seat(name: &str) -> bool {
    matches!(name, "Front" | "Back")
}

/// Make a short random passcode like "K7Q-4MZ".
/// Uses letters and digits that are hard to confuse (no 0/O, 1/I/L).
/// Randomness comes from the operating system's secure random generator.
fn new_passcode() -> Result<String, String> {
    const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
    // Bytes at or above this limit are skipped, so every letter is equally likely.
    let limit = (256 / ALPHABET.len() * ALPHABET.len()) as u8;
    let mut out = String::new();
    let mut picked = 0;
    while picked < 6 {
        let mut buf = [0u8; 16];
        getrandom::fill(&mut buf).map_err(|e| format!("no secure randomness: {e}"))?;
        for b in buf.into_iter().filter(|&b| b < limit) {
            if picked == 6 {
                break;
            }
            if picked == 3 {
                out.push('-');
            }
            out.push(ALPHABET[b as usize % ALPHABET.len()] as char);
            picked += 1;
        }
    }
    Ok(out)
}

impl Hub {
    fn new(passcode: String) -> Self {
        Hub {
            passcode,
            next_client_id: 0,
            next_flare_id: 0,
            clients: HashMap::new(),
            failed_auth: HashMap::new(),
            flares: Vec::new(),
            beams: Vec::new(),
            logbook: None,
        }
    }

    /// Write one change to the Logbook, if there is one. A failed write is
    /// reported and otherwise ignored: the queue matters more than the log.
    fn log(&self, write: impl FnOnce(&Logbook) -> Result<(), String>) {
        if let Some(Err(e)) = self.logbook.as_ref().map(write) {
            eprintln!("{e}");
        }
    }

    /// Apply one message from client `cid` to the hub state.
    /// Returns false if the connection should be closed (wrong passcode).
    fn handle(&mut self, cid: u64, msg: ClientMsg) -> bool {
        match msg {
            ClientMsg::HelloStudent { pc } => {
                let Some(c) = self.clients.get(&cid) else { return false };
                // A window picks its role once; it cannot switch later.
                if !matches!(c.role, Role::Unknown) {
                    return true;
                }
                let ip = c.ip;
                if !STUDENT_PCS.contains(&pc) {
                    self.reject(cid, "That is not a student PC number.");
                    return false;
                }
                if let Some(reason) = self.pc_taken(pc, ip) {
                    self.reject(cid, &reason);
                    return false;
                }
                let Some(c) = self.clients.get_mut(&cid) else { return false };
                c.role = Role::Student(pc);
            }
            ClientMsg::HelloAssistant { name, spake } => {
                let Some(c) = self.clients.get(&cid) else { return false };
                if !matches!(c.role, Role::Unknown) {
                    return true;
                }
                let (ip, binding) = (c.ip, c.binding);
                let Some(binding) = binding else {
                    self.reject(cid, "Assistants must use an encrypted connection.");
                    return false;
                };
                if self.is_locked_out(ip) {
                    self.reject(cid, "Too many wrong passcodes from this PC. Try again in 10 minutes.");
                    return false;
                }
                // Every login counts as a wrong guess until it is confirmed:
                // whoever started it learns from our answer whether their one
                // guess was right, even if they never send a confirmation.
                self.record_failed_auth(ip);
                let answer = HubLogin::answer(&self.passcode, &binding, &spake).filter(|_| is_valid_seat(&name));
                let Some((login, reply, confirm)) = answer else {
                    self.reject(cid, "Wrong passcode");
                    return false;
                };
                let Some(c) = self.clients.get_mut(&cid) else { return false };
                c.role = Role::LoggingIn(name, Box::new(login));
                c.push(json!({ "type": "auth_challenge", "spake": reply, "confirm": confirm }).to_string());
            }
            ClientMsg::AssistantConfirm { confirm } => {
                let Some(c) = self.clients.get_mut(&cid) else { return false };
                let Role::LoggingIn(_, login) = &c.role else { return true };
                if !login.check(&confirm) {
                    // Already counted as a wrong guess in hello_assistant.
                    self.reject(cid, "Wrong passcode");
                    return false;
                }
                let Role::LoggingIn(name, _) = std::mem::replace(&mut c.role, Role::Unknown) else { return false };
                c.role = Role::Assistant(name);
                c.push(json!({ "type": "auth_ok" }).to_string());
                let ip = c.ip;
                self.failed_auth.remove(&ip);
            }
            ClientMsg::Flare { question, task } => {
                let Some(pc) = self.student_pc(cid) else { return true };
                let Some(ip) = self.clients.get(&cid).map(|c| c.ip) else { return true };
                let question: String = question.trim().chars().take(MAX_QUESTION_LEN).collect();
                // A Flare must say what the student is stuck on, so the
                // assistant knows before walking over. The app checks this
                // too; this stops an older or tampered app.
                if question.is_empty() {
                    return true;
                }
                // A task number outside the lab's tasks is dropped, not refused.
                let task = task.filter(|t| logbook::TASKS.contains(t));
                // One open Flare per PC: sending again just updates the question
                // and keeps the student's place in the queue.
                let (id, created_ms) = if let Some(f) = self.flares.iter_mut().find(|f| f.pc == pc) {
                    f.question = question.clone();
                    f.task = task;
                    (f.id, f.created_ms)
                } else {
                    self.next_flare_id += 1;
                    let (id, created_ms) = (self.next_flare_id, now_ms());
                    self.flares.push(Flare {
                        id,
                        pc,
                        question: question.clone(),
                        task,
                        created_ms,
                        claimed_by: None,
                        ip,
                    });
                    (id, created_ms)
                };
                self.log(|log| log.flare_sent(id, pc, task, &question, created_ms));
            }
            ClientMsg::Cancel => {
                if let Some(pc) = self.student_pc(cid) {
                    let now = now_ms();
                    let ids: Vec<u64> = self.flares.iter().filter(|f| f.pc == pc).map(|f| f.id).collect();
                    for &id in &ids {
                        self.log(|log| log.cancelled(id, now));
                        self.end_beams_of(id, "The student cancelled the Flare.");
                    }
                    self.flares.retain(|f| f.pc != pc);
                }
            }
            ClientMsg::Claim { id } => {
                let Some(name) = self.assistant_name(cid) else { return true };
                // Only claim if nobody else has it yet, so two assistants
                // never walk to the same student.
                if let Some(f) = self.flares.iter_mut().find(|f| f.id == id) {
                    if f.claimed_by.is_none() {
                        f.claimed_by = Some(name.clone());
                        self.log(|log| log.claimed(id, &name, now_ms()));
                    }
                }
            }
            // Only the assistant who claimed a Flare can release or resolve it,
            // so one assistant cannot undo the other's work by mistake.
            ClientMsg::Release { id } => {
                let Some(name) = self.assistant_name(cid) else { return true };
                if let Some(f) = self.flares.iter_mut().find(|f| f.id == id && f.claimed_by.as_ref() == Some(&name)) {
                    f.claimed_by = None;
                    self.log(|log| log.released(id));
                    self.end_beams_of(id, "The Flare was released.");
                }
            }
            ClientMsg::Resolve { id } => {
                let Some(name) = self.assistant_name(cid) else { return true };
                if let Some(pos) =
                    self.flares.iter().position(|f| f.id == id && f.claimed_by.as_ref() == Some(&name))
                {
                    let pc = self.flares.remove(pos).pc;
                    self.log(|log| log.resolved(id, now_ms()));
                    self.end_beams_of(id, "The Flare was resolved.");
                    // Tell that student their question was answered.
                    self.send_to_pc(pc, json!({ "type": "resolved" }));
                }
            }
            ClientMsg::Projected { id } => {
                if self.assistant_name(cid).is_some() && self.flares.iter().any(|f| f.id == id) {
                    self.log(|log| log.projected(id));
                }
            }
            ClientMsg::BeamRequest { id } => {
                let Some(seat) = self.assistant_name(cid) else { return true };
                match self.beam_target(id, &seat) {
                    Err(reason) => self.push_to(cid, beam_state(id, "ended", Some(reason))),
                    Ok((pc, student)) => {
                        self.push_to(student, json!({ "type": "beam_ask", "assistant": seat }));
                        self.push_to(cid, beam_state(id, "asking", None));
                        let frames = (Instant::now(), 0);
                        let control = Control::Off;
                        self.beams.push(Beam { flare_id: id, pc, viewer: cid, seat, student, viewing: false, control, frames });
                    }
                }
            }
            ClientMsg::BeamAnswer { allow } => {
                let Some(i) = self.beams.iter().position(|b| b.student == cid && !b.viewing) else { return true };
                if allow {
                    let b = &mut self.beams[i];
                    b.viewing = true;
                    let (viewer, id) = (b.viewer, b.flare_id);
                    self.push_to(viewer, beam_state(id, "viewing", None));
                    self.log(|log| log.beam_viewed(id));
                } else {
                    self.end_beam(i, "declined", "The student said no.");
                }
            }
            ClientMsg::BeamHint { id, text } => {
                let text: String = text.trim().chars().take(MAX_HINT_LEN).collect();
                let beam = self.beams.iter().find(|b| b.viewer == cid && b.flare_id == id && b.viewing);
                if let (Some(b), false) = (beam, text.is_empty()) {
                    self.push_to(b.student, json!({ "type": "beam_hint", "text": text }));
                }
            }
            ClientMsg::BeamStop { id } => {
                let mine = |b: &Beam| b.student == cid || (b.viewer == cid && id.is_none_or(|id| id == b.flare_id));
                if let Some(i) = self.beams.iter().position(mine) {
                    let reason =
                        if self.beams[i].student == cid { "The student stopped sharing." } else { "Stopped." };
                    self.end_beam(i, "ended", reason);
                }
            }
            ClientMsg::BeamControlRequest { id } => {
                let Some(b) = self.beams.iter_mut().find(|b| b.viewer == cid && b.flare_id == id && b.viewing) else {
                    return true;
                };
                if b.control == Control::Off {
                    b.control = Control::Asking;
                    let (student, seat) = (b.student, b.seat.clone());
                    self.push_to(student, json!({ "type": "beam_control_ask", "assistant": seat }));
                    self.push_to(cid, beam_control(id, "asking", None));
                }
            }
            ClientMsg::BeamControlAnswer { allow } => {
                let Some(b) = self.beams.iter_mut().find(|b| b.student == cid && b.control == Control::Asking) else {
                    return true;
                };
                let (viewer, id) = (b.viewer, b.flare_id);
                if allow {
                    b.control = Control::On;
                    // On one computer (a demo on one laptop) the assistant's
                    // own pointer is the one being moved, so the app warns.
                    let mut on = beam_control(id, "on", None);
                    on["same_pc"] = json!(self.same_computer(viewer, cid));
                    self.push_to(viewer, on);
                    self.log(|log| log.beam_controlled(id));
                } else {
                    b.control = Control::Off;
                    self.push_to(viewer, beam_control(id, "off", Some("The student said no to control.")));
                }
            }
            ClientMsg::BeamControlStop { id } => {
                let mine = |b: &Beam| b.student == cid || (b.viewer == cid && id.is_none_or(|id| id == b.flare_id));
                let Some(b) = self.beams.iter_mut().find(|b| mine(b) && b.control != Control::Off) else { return true };
                b.control = Control::Off;
                let (student, viewer, flare_id) = (b.student, b.viewer, b.flare_id);
                let reason = if student == cid { "The student took back control." } else { "You gave back control." };
                self.push_to(student, json!({ "type": "beam_control_end", "reason": reason }));
                self.push_to(viewer, beam_control(flare_id, "off", Some(reason)));
            }
            // Sent many times a second; the reader loop passes them to
            // `forward_input` instead, without updating everyone.
            ClientMsg::BeamInput { id, input } => self.forward_input(cid, id, input),
            ClientMsg::BeamAck { id, seq, full } => self.forward_ack(cid, id, seq, full),
        }
        true
    }

    /// Do windows `a` and `b` run on the same computer?
    fn same_computer(&self, a: u64, b: u64) -> bool {
        match (self.clients.get(&a), self.clients.get(&b)) {
            (Some(a), Some(b)) => a.ip == b.ip || (a.ip.is_loopback() && b.ip.is_loopback()),
            _ => false,
        }
    }

    /// Pass one mouse or keyboard event from assistant window `cid` to the
    /// student whose PC it controls. Dropped unless that student allowed
    /// control of this Beam, and unless the event makes sense.
    fn forward_input(&self, cid: u64, id: u64, input: Input) {
        let Some(b) = self.beams.iter().find(|b| b.viewer == cid && b.flare_id == id && b.control == Control::On) else {
            return;
        };
        if input.is_valid() {
            self.push_to(b.student, json!({ "type": "beam_input", "input": input }));
        }
    }

    /// Tell the student whose screen window `cid` is viewing that a frame was drawn.
    fn forward_ack(&self, cid: u64, id: u64, seq: u32, full: bool) {
        if let Some(b) = self.beams.iter().find(|b| b.viewer == cid && b.flare_id == id && b.viewing) {
            self.push_to(b.student, json!({ "type": "beam_ack", "seq": seq, "full": full }));
        }
    }

    /// Check that assistant `seat` may Beam Flare `id`. Returns the PC and
    /// the student window to ask, or why not.
    fn beam_target(&self, id: u64, seat: &str) -> Result<(u32, u64), &'static str> {
        let Some(f) = self.flares.iter().find(|f| f.id == id && f.claimed_by.as_deref() == Some(seat)) else {
            return Err("Take this Flare first.");
        };
        if self.beams.iter().any(|b| b.seat == seat) {
            return Err("You are already looking at another screen. Stop that one first.");
        }
        if self.beams.iter().any(|b| b.pc == f.pc) {
            return Err("Someone is already looking at this screen.");
        }
        let student = self.clients.iter().find(|(_, c)| matches!(c.role, Role::Student(p) if p == f.pc));
        student.map(|(&cid, _)| (f.pc, cid)).ok_or("This PC is offline.")
    }

    /// End Beam `i` and tell both sides. `state` is what the assistant sees:
    /// "declined" or "ended".
    fn end_beam(&mut self, i: usize, state: &str, reason: &str) {
        let b = self.beams.remove(i);
        self.push_to(b.student, json!({ "type": "beam_end", "reason": reason }));
        self.push_to(b.viewer, beam_state(b.flare_id, state, Some(reason)));
    }

    /// End any Beam of Flare `id` (it was resolved, released or cancelled).
    fn end_beams_of(&mut self, id: u64, reason: &str) {
        while let Some(i) = self.beams.iter().position(|b| b.flare_id == id) {
            self.end_beam(i, "ended", reason);
        }
    }

    /// Pass one screen frame from student window `cid` to the assistant
    /// viewing it. Dropped unless that student said yes to a Beam, and when
    /// it comes too fast or the assistant's window is behind: frames are only
    /// a live view, nothing is lost by skipping one.
    fn forward_frame(&mut self, cid: u64, frame: Bytes) {
        let Some(b) = self.beams.iter_mut().find(|b| b.student == cid && b.viewing) else { return };
        if b.frames.0.elapsed() >= Duration::from_secs(1) {
            b.frames = (Instant::now(), 0);
        }
        if b.frames.1 >= MAX_FRAMES_PER_SEC {
            return;
        }
        b.frames.1 += 1;
        if let Some(viewer) = self.clients.get(&b.viewer) {
            // Keep half the outbox free for queue updates, so a slow window
            // is not disconnected because of frames.
            if viewer.tx.capacity() > OUTBOX_SIZE / 2 {
                let _ = viewer.tx.try_send(Message::Binary(frame));
            }
        }
    }

    /// Remove a window. When the last window of an assistant seat closes, its
    /// claimed Flares go back to waiting, so the other assistant can take them
    /// instead of seeing "taken" forever.
    fn disconnect(&mut self, cid: u64) {
        let Some(c) = self.clients.remove(&cid) else { return };
        while let Some(i) = self.beams.iter().position(|b| b.viewer == cid || b.student == cid) {
            let reason = if self.beams[i].student == cid {
                "The student's PC went offline."
            } else {
                "The assistant's window closed."
            };
            self.end_beam(i, "ended", reason);
        }
        let Role::Assistant(name) = c.role else { return };
        let still_here = self.clients.values().any(|c| matches!(&c.role, Role::Assistant(n) if *n == name));
        if !still_here {
            let mut released = Vec::new();
            for f in self.flares.iter_mut().filter(|f| f.claimed_by.as_ref() == Some(&name)) {
                f.claimed_by = None;
                released.push(f.id);
            }
            for id in released {
                self.log(|log| log.released(id));
            }
        }
    }

    /// Tell a client why it is being disconnected.
    fn reject(&self, cid: u64, message: &str) {
        if let Some(c) = self.clients.get(&cid) {
            c.push(json!({ "type": "auth_error", "message": message }).to_string());
        }
    }

    /// Wrong guesses are forgotten AUTH_LOCKOUT after the latest one, so a
    /// locked-out PC waits the full 10 minutes after its last guess.
    fn is_locked_out(&mut self, ip: IpAddr) -> bool {
        match self.failed_auth.get(&ip) {
            Some(&(_, latest)) if latest.elapsed() >= AUTH_LOCKOUT => {
                self.failed_auth.remove(&ip);
                false
            }
            Some(&(count, _)) => count >= MAX_FAILED_AUTH,
            None => false,
        }
    }

    fn record_failed_auth(&mut self, ip: IpAddr) {
        let entry = self.failed_auth.entry(ip).or_insert((0, Instant::now()));
        entry.0 += 1;
        entry.1 = Instant::now();
    }

    /// Stops one student from posing as another PC (to read or cancel that
    /// PC's Flare). While a PC number is online or has an open Flare, it
    /// belongs to the computer that used it, and that computer cannot use a
    /// second PC number at the same time. Typing the wrong number by mistake
    /// is fixed by pressing Exit and starting again.
    ///
    /// Windows on the hub PC itself (127.0.0.1) are exempt, so the demo script
    /// and single-laptop testing keep working.
    fn pc_taken(&self, pc: u32, ip: IpAddr) -> Option<String> {
        if ip.is_loopback() {
            return None;
        }
        let students = self.clients.values().filter_map(|c| match c.role {
            Role::Student(p) => Some((p, c.ip)),
            _ => None,
        });
        let flares = self.flares.iter().map(|f| (f.pc, f.ip));
        for (p, owner) in students.chain(flares) {
            if p == pc && owner != ip {
                return Some(format!("PC {pc} is already in use by another computer. Check your PC number."));
            }
            if p != pc && owner == ip {
                return Some(format!("This computer is already signed in as PC {p}."));
            }
        }
        None
    }

    fn student_pc(&self, cid: u64) -> Option<u32> {
        match self.clients.get(&cid)?.role {
            Role::Student(pc) => Some(pc),
            _ => None,
        }
    }

    fn assistant_name(&self, cid: u64) -> Option<String> {
        match &self.clients.get(&cid)?.role {
            Role::Assistant(name) => Some(name.clone()),
            _ => None,
        }
    }

    /// Send one message to one window, if it is still connected.
    fn push_to(&self, cid: u64, value: serde_json::Value) {
        if let Some(c) = self.clients.get(&cid) {
            c.push(value.to_string());
        }
    }

    fn send_to_pc(&self, pc: u32, value: serde_json::Value) {
        let text = value.to_string();
        for c in self.clients.values() {
            if matches!(c.role, Role::Student(p) if p == pc) {
                c.push(text.clone());
            }
        }
    }

    /// Send every client its own view of the current state.
    /// Windows that stopped reading are disconnected.
    fn broadcast(&mut self) {
        let now = now_ms();
        let online: Vec<u32> = self
            .clients
            .values()
            .filter_map(|c| match c.role {
                Role::Student(pc) => Some(pc),
                _ => None,
            })
            .collect();

        // Assistants see the whole queue and which PCs are online.
        let assistant_view =
            json!({ "type": "state", "now_ms": now, "flares": self.flares, "online": online })
                .to_string();

        let mut stuck = Vec::new();
        for (&cid, c) in &self.clients {
            let sent = match &c.role {
                Role::Assistant(_) => c.push(assistant_view.clone()),
                Role::Student(pc) => {
                    // Students only see their OWN Flare and their place in line.
                    let mine = self.flares.iter().position(|f| f.pc == *pc).map(|i| {
                        let f = &self.flares[i];
                        json!({
                            "question": f.question,
                            "task": f.task,
                            "position": i + 1,
                            "claimed_by": f.claimed_by,
                        })
                    });
                    let view = json!({ "type": "my_flare", "flare": mine });
                    c.push(view.to_string())
                }
                Role::Unknown | Role::LoggingIn(..) => true,
            };
            if !sent {
                stuck.push(cid);
            }
        }
        for cid in stuck {
            self.disconnect(cid);
        }
    }
}

/// A `beam_state` update for the assistant who asked for a Beam.
fn beam_state(id: u64, state: &str, reason: Option<&str>) -> serde_json::Value {
    json!({ "type": "beam_state", "id": id, "state": state, "reason": reason })
}

/// A `beam_control` update for that assistant: "asking", "on" or "off".
fn beam_control(id: u64, state: &str, reason: Option<&str>) -> serde_json::Value {
    json!({ "type": "beam_control", "id": id, "state": state, "reason": reason })
}

/// Start listening on every network interface, signing with `key` and
/// recording Flares in `logbook` (if any). Returns the session passcode once
/// the port is open, then keeps accepting connections in the background.
pub async fn start(key: &HubKey, logbook: Option<Logbook>) -> Result<String, String> {
    start_on(PORT, key, logbook).await.map(|(passcode, _)| passcode)
}

/// Same as `start`, on any port (0 = pick a free one). Returns the passcode
/// and the port actually used.
async fn start_on(port: u16, key: &HubKey, logbook: Option<Logbook>) -> Result<(String, u16), String> {
    let listener = TcpListener::bind(("0.0.0.0", port))
        .await
        .map_err(|e| format!("could not open port {port}: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();

    let passcode = new_passcode()?;
    let tls = secure::hub_tls(key)?;
    let mut state = Hub::new(passcode.clone());
    state.logbook = logbook;
    let hub: SharedHub = Arc::new(Mutex::new(state));
    let limits = Arc::new(ConnLimits::default());
    tauri::async_runtime::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, addr)) => {
                    // Over the limit: drop the connection right away.
                    let Some(slot) = limits.try_take(addr.ip()) else { continue };
                    tauri::async_runtime::spawn(serve(stream, addr, hub.clone(), tls.clone(), slot));
                }
                // e.g. out of sockets: back off instead of spinning at 100% CPU.
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    });
    Ok((passcode, port))
}

/// Counts open connections, in total and per computer.
#[derive(Default)]
struct ConnLimits {
    open: std::sync::Mutex<(usize, HashMap<IpAddr, usize>)>,
}

/// One open connection. Frees its place when dropped.
struct ConnSlot {
    limits: Arc<ConnLimits>,
    ip: IpAddr,
}

impl ConnLimits {
    fn try_take(self: &Arc<Self>, ip: IpAddr) -> Option<ConnSlot> {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        let (total, per_ip) = &mut *open;
        let mine = per_ip.get(&ip).copied().unwrap_or(0);
        if *total >= MAX_CONNECTIONS || (!ip.is_loopback() && mine >= MAX_CONNECTIONS_PER_IP) {
            return None;
        }
        *total += 1;
        per_ip.insert(ip, mine + 1);
        Some(ConnSlot { limits: self.clone(), ip })
    }
}

impl Drop for ConnSlot {
    fn drop(&mut self) {
        let mut open = self.limits.open.lock().unwrap_or_else(|e| e.into_inner());
        let (total, per_ip) = &mut *open;
        *total -= 1;
        if let Some(n) = per_ip.get_mut(&self.ip) {
            *n -= 1;
            if *n == 0 {
                per_ip.remove(&self.ip);
            }
        }
    }
}

/// Browsers attach an Origin header to WebSocket connections. Without this
/// check, any web page opened on a lab PC (or on the hub PC) could connect to
/// the hub in the background and act as a student. Only the Mercusoar window
/// is allowed. Clients without an Origin header (not a browser, e.g. the demo
/// script) are let through; they still have to follow every hub rule.
fn origin_allowed(origin: Option<&str>) -> bool {
    let Some(origin) = origin else { return true };
    // Mercusoar's own window: Windows uses http://tauri.localhost,
    // macOS and Linux use tauri://localhost.
    if matches!(origin, "http://tauri.localhost" | "https://tauri.localhost" | "tauri://localhost") {
        return true;
    }
    // `npm run tauri dev` serves the window from the Vite dev server.
    cfg!(debug_assertions) && origin.starts_with("http://") && origin.ends_with(":1420")
}

/// Every TLS connection starts with a handshake record, whose first byte is 22.
const TLS_HANDSHAKE: u8 = 0x16;

/// Set up encryption for one new connection, then serve it.
/// Unencrypted connections are only accepted from this PC itself.
/// `slot` keeps this connection counted until the function returns.
async fn serve(stream: TcpStream, addr: SocketAddr, hub: SharedHub, tls: TlsAcceptor, slot: ConnSlot) {
    // Send small messages (clicks, confirmed frames) at once, not bundled.
    let _ = stream.set_nodelay(true);
    // One deadline for all handshakes, so a silent connection cannot hold its slot.
    let deadline = Deadline::now() + HELLO_TIMEOUT;
    let mut first = [0u8; 1];
    let Ok(Ok(1)) = timeout_at(deadline, stream.peek(&mut first)).await else { return };

    if first[0] == TLS_HANDSHAKE {
        let Ok(Ok(stream)) = timeout_at(deadline, tls.accept(stream)).await else { return };
        let Ok(binding) = secure::binding(stream.get_ref().1) else { return };
        handle_connection(stream, addr, Some(binding), deadline, hub, slot).await;
    } else if addr.ip().is_loopback() {
        handle_connection(stream, addr, None, deadline, hub, slot).await;
    }
    // Anything else is a plain connection from another PC: refused.
}

/// Serve one connected window until it disconnects.
/// `_slot` keeps this connection counted until the function returns.
async fn handle_connection<S>(
    stream: S,
    addr: SocketAddr,
    binding: Option<Binding>,
    deadline: Deadline,
    hub: SharedHub,
    _slot: ConnSlot,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let check_origin = |req: &Request, res: Response| -> Result<Response, ErrorResponse> {
        let origin = req.headers().get("origin").and_then(|v| v.to_str().ok());
        if origin_allowed(origin) {
            Ok(res)
        } else {
            let mut deny = ErrorResponse::new(Some("origin not allowed".into()));
            *deny.status_mut() = StatusCode::FORBIDDEN;
            Err(deny)
        }
    };
    // Room for one screen frame. Text messages are held to MAX_MESSAGE_BYTES
    // in the reader loop below.
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME_BYTES))
        .max_frame_size(Some(MAX_FRAME_BYTES));
    let handshake = tokio_tungstenite::accept_hdr_async_with_config(stream, check_origin, Some(config));
    let Ok(Ok(ws)) = timeout_at(deadline, handshake).await else { return };
    let (mut ws_out, mut ws_in) = ws.split();

    // Register the client with a channel we can push messages into.
    let (tx, mut rx) = mpsc::channel::<Message>(OUTBOX_SIZE);
    let (kick, mut kicked) = oneshot::channel::<()>();
    let cid = {
        let mut h = hub.lock().await;
        h.next_client_id += 1;
        let cid = h.next_client_id;
        h.clients.insert(cid, Client { role: Role::Unknown, ip: addr.ip(), binding, tx, _kick: kick });
        cid
    };

    // Writer task: forward queued messages to the socket.
    let mut writer = tauri::async_runtime::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if ws_out.send(msg).await.is_err() {
                break;
            }
        }
    });

    // A window must say who it is soon after connecting.
    let hello_deadline = tokio::time::sleep(HELLO_TIMEOUT);
    tokio::pin!(hello_deadline);
    let mut identified = false;
    let mut window_start = Instant::now();
    let mut in_window = 0u32;
    let mut binary_in_window = 0u32;
    let mut inputs_in_window = 0u32;

    // Reader loop: apply each incoming message, then update everyone.
    loop {
        let msg = tokio::select! {
            msg = ws_in.next() => msg,
            _ = &mut hello_deadline, if !identified => break,
            _ = &mut kicked => break, // removed by the hub (stopped reading)
        };
        let Some(Ok(msg)) = msg else { break };

        if window_start.elapsed() >= Duration::from_secs(1) {
            window_start = Instant::now();
            in_window = 0;
            binary_in_window = 0;
            inputs_in_window = 0;
        }
        // Flooding: the app reconnects on its own if this was a glitch.
        if let Message::Binary(frame) = msg {
            binary_in_window += 1;
            if binary_in_window > MAX_BINARY_PER_SEC {
                break;
            }
            hub.lock().await.forward_frame(cid, frame);
            continue;
        }
        let text = match msg {
            Message::Text(text) if text.len() <= MAX_MESSAGE_BYTES => text,
            Message::Text(_) => break, // only screen frames may be this big
            _ => continue,
        };
        let parsed = serde_json::from_str::<ClientMsg>(&text);
        // Beam control input has its own budget, and changes nothing anyone
        // else sees, so it skips the update to every window.
        // One per frame, so it has the same limit as the frames themselves.
        if let Ok(ClientMsg::BeamAck { id, seq, full }) = parsed {
            binary_in_window += 1;
            if binary_in_window <= MAX_BINARY_PER_SEC {
                hub.lock().await.forward_ack(cid, id, seq, full);
            }
            continue;
        }
        if let Ok(ClientMsg::BeamInput { id, input }) = parsed {
            inputs_in_window += 1;
            if inputs_in_window <= MAX_INPUTS_PER_SEC {
                hub.lock().await.forward_input(cid, id, input);
            }
            continue;
        }
        in_window += 1;
        if in_window > MAX_MESSAGES_PER_SEC {
            break;
        }
        let Ok(parsed) = parsed else { continue };
        let mut h = hub.lock().await;
        let keep_open = h.handle(cid, parsed);
        identified = h.clients.get(&cid).is_some_and(|c| c.role.is_known());
        h.broadcast();
        drop(h);
        if !keep_open {
            // Rejected (e.g. wrong passcode): wait a moment before closing, so
            // guessing passcodes one by one would take far too long.
            tokio::time::sleep(Duration::from_secs(1)).await;
            break;
        }
    }

    // Disconnected. The student's Flare (if any) stays in the queue on purpose,
    // so a crash or network blip does not lose their place.
    let mut h = hub.lock().await;
    h.disconnect(cid); // drops this client's sender, so the writer finishes
    h.broadcast();
    drop(h);
    // Let queued messages (e.g. "Wrong passcode") go out first, but do not
    // wait forever on a window that stopped reading.
    if tokio::time::timeout(Duration::from_secs(2), &mut writer).await.is_err() {
        writer.abort();
    }
}

// ===== Tests =====
// Run with: cargo test   (inside app/src-tauri)
// These check the hub's rules directly, without a real network.
#[cfg(test)]
mod tests {
    use super::*;

    /// Add a fake connected window and return its id plus its inbox.
    fn connect(hub: &mut Hub) -> (u64, mpsc::Receiver<Message>) {
        connect_from(hub, "127.0.0.1")
    }

    /// Same as `connect`, from a given computer address.
    fn connect_from(hub: &mut Hub, ip: &str) -> (u64, mpsc::Receiver<Message>) {
        let (tx, rx) = mpsc::channel(OUTBOX_SIZE);
        let (kick, _) = oneshot::channel();
        hub.next_client_id += 1;
        let cid = hub.next_client_id;
        let binding = Some(TEST_BINDING);
        hub.clients.insert(cid, Client { role: Role::Unknown, ip: ip.parse().unwrap(), binding, tx, _kick: kick });
        (cid, rx)
    }

    /// Stands in for one TLS session's channel binding.
    const TEST_BINDING: Binding = [42; secure::BINDING_LEN];

    /// Everything a window has received so far, as JSON values.
    fn inbox(rx: &mut mpsc::Receiver<Message>) -> Vec<serde_json::Value> {
        let mut out = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            if let Message::Text(t) = msg {
                out.push(serde_json::from_str(&t).unwrap());
            }
        }
        out
    }

    /// Logs window `cid` in as the Front assistant, the way the app does.
    fn log_in(hub: &mut Hub, cid: u64, rx: &mut mpsc::Receiver<Message>, passcode: &str) -> bool {
        log_in_as(hub, cid, rx, "Front", passcode)
    }

    /// Runs the whole login for an assistant who typed `passcode`. Like an
    /// attacker, it sends its confirmation even if the hub's did not match,
    /// so the hub's own check is what is tested. False if the hub refused.
    fn log_in_as(hub: &mut Hub, cid: u64, rx: &mut mpsc::Receiver<Message>, name: &str, passcode: &str) -> bool {
        let (login, spake) = secure::AssistantLogin::start(passcode, &TEST_BINDING);
        if !hub.handle(cid, ClientMsg::HelloAssistant { name: name.into(), spake }) {
            return false;
        }
        let challenge = inbox(rx).into_iter().find(|m| m["type"] == "auth_challenge").unwrap();
        let confirm = login.confirm_without_checking(challenge["spake"].as_str().unwrap());
        hub.handle(cid, ClientMsg::AssistantConfirm { confirm })
    }

    #[test]
    fn passcode_looks_like_abc_def() {
        let p = new_passcode().unwrap();
        assert_eq!(p.len(), 7);
        assert_eq!(&p[3..4], "-");
        assert_ne!(p, new_passcode().unwrap());
    }

    #[test]
    fn guessing_passcodes_locks_the_pc_out() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        for _ in 0..MAX_FAILED_AUTH {
            let (cid, mut rx) = connect_from(&mut hub, "192.168.1.20");
            assert!(!log_in(&mut hub, cid, &mut rx, "AAA-AAA"));
        }
        // Even the right passcode is refused from that PC now...
        let (cid, mut rx) = connect_from(&mut hub, "192.168.1.20");
        assert!(!log_in(&mut hub, cid, &mut rx, "K7Q-4MZ"));
        assert!(hub.assistant_name(cid).is_none());
        assert!(inbox(&mut rx)[0]["message"].as_str().unwrap().contains("Too many"));
        // ...but the real assistant on another PC can still log in.
        let (back, mut rx) = connect_from(&mut hub, "192.168.1.40");
        assert!(log_in(&mut hub, back, &mut rx, "K7Q-4MZ"));
    }

    #[test]
    fn a_login_that_is_never_confirmed_counts_as_a_wrong_guess() {
        // Someone posing as an assistant learns from the hub's answer whether
        // their guess was right, so each answer must use up one guess.
        let mut hub = Hub::new("K7Q-4MZ".into());
        for _ in 0..MAX_FAILED_AUTH {
            let (cid, mut rx) = connect_from(&mut hub, "192.168.1.20");
            let (_, spake) = secure::AssistantLogin::start("AAA-AAA", &TEST_BINDING);
            assert!(hub.handle(cid, ClientMsg::HelloAssistant { name: "Front".into(), spake }));
            assert_eq!(inbox(&mut rx)[0]["type"], "auth_challenge");
            // Halfway through the login it sees nothing and controls nothing.
            hub.handle(cid, ClientMsg::Claim { id: 1 });
            assert!(hub.assistant_name(cid).is_none());
            hub.broadcast();
            assert!(inbox(&mut rx).is_empty());
            hub.disconnect(cid);
        }
        assert!(hub.is_locked_out("192.168.1.20".parse().unwrap()));
    }

    #[test]
    fn a_confirmation_without_a_login_is_ignored() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        let (cid, _rx) = connect(&mut hub);
        assert!(hub.handle(cid, ClientMsg::AssistantConfirm { confirm: "00".repeat(32) }));
        assert!(hub.assistant_name(cid).is_none());
    }

    #[test]
    fn lockout_lasts_from_the_last_wrong_guess() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        let ip: IpAddr = "192.168.1.20".parse().unwrap();
        // First wrong guess almost 10 minutes ago, the last one now: the
        // lockout must count from now, not end a few seconds later.
        let long_ago = Instant::now() - (AUTH_LOCKOUT - Duration::from_secs(2));
        hub.failed_auth.insert(ip, (MAX_FAILED_AUTH - 1, long_ago));
        hub.record_failed_auth(ip);
        assert!(hub.is_locked_out(ip));
        assert!(hub.failed_auth[&ip].1.elapsed() < Duration::from_secs(1));
        // Forgotten once the lockout time has passed since the last guess.
        hub.failed_auth.insert(ip, (MAX_FAILED_AUTH, Instant::now() - AUTH_LOCKOUT));
        assert!(!hub.is_locked_out(ip));
    }

    #[test]
    fn wrong_passcode_is_rejected_and_closes() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        let (cid, mut rx) = connect(&mut hub);
        assert!(!log_in(&mut hub, cid, &mut rx, "AAA-AAA"));
        assert!(hub.assistant_name(cid).is_none());
        assert_eq!(inbox(&mut rx)[0]["type"], "auth_error");
    }

    #[test]
    fn right_passcode_works_even_lowercase() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        let (cid, mut rx) = connect(&mut hub);
        assert!(log_in(&mut hub, cid, &mut rx, " k7q-4mz "));
        assert_eq!(hub.assistant_name(cid).as_deref(), Some("Front"));
        assert_eq!(inbox(&mut rx)[0]["type"], "auth_ok");
    }

    #[test]
    fn only_the_app_window_and_non_browsers_may_connect() {
        assert!(origin_allowed(None));
        assert!(origin_allowed(Some("http://tauri.localhost")));
        assert!(origin_allowed(Some("tauri://localhost")));
        assert!(!origin_allowed(Some("https://evil.example")));
        assert!(!origin_allowed(Some("http://tauri.localhost.evil.example")));
        assert!(!origin_allowed(Some("null")));
    }

    #[test]
    fn a_window_that_stops_reading_is_disconnected() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        let (slow, _never_read) = connect(&mut hub);
        let (ok, mut ok_rx) = connect(&mut hub);
        hub.handle(slow, ClientMsg::HelloStudent { pc: 3 });
        hub.handle(ok, ClientMsg::HelloStudent { pc: 4 });
        for _ in 0..=OUTBOX_SIZE {
            hub.broadcast();
            inbox(&mut ok_rx);
        }
        assert!(!hub.clients.contains_key(&slow));
        assert!(hub.clients.contains_key(&ok));
    }

    #[test]
    fn connection_limits_per_computer_and_total() {
        let limits = Arc::new(ConnLimits::default());
        let ip: IpAddr = "192.168.1.20".parse().unwrap();
        let slots: Vec<_> = (0..MAX_CONNECTIONS_PER_IP).map(|_| limits.try_take(ip).unwrap()).collect();
        assert!(limits.try_take(ip).is_none());
        drop(slots);
        assert!(limits.try_take(ip).is_some());
        // The hub PC can open many (demo script), up to the total limit.
        let local: IpAddr = "127.0.0.1".parse().unwrap();
        let many: Vec<_> = (0..MAX_CONNECTIONS).map_while(|_| limits.try_take(local)).collect();
        assert_eq!(many.len(), MAX_CONNECTIONS);
        assert!(limits.try_take(ip).is_none());
    }

    /// Runs the real hub on a free port and talks to it over WebSockets.
    #[tokio::test]
    async fn end_to_end_over_the_network() {
        use tokio_tungstenite::connect_async;
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;

        let (passcode, port) = start_on(0, &HubKey::generate().unwrap(), None).await.unwrap();
        let url = format!("ws://127.0.0.1:{port}");

        async fn next_json<S>(ws: &mut S) -> serde_json::Value
        where
            S: StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
        {
            loop {
                let msg = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.unwrap();
                if let Some(Ok(Message::Text(t))) = msg {
                    return serde_json::from_str(&t).unwrap();
                }
            }
        }

        // A web page in a browser is refused during the handshake.
        let mut req = url.as_str().into_client_request().unwrap();
        req.headers_mut().insert("origin", "https://evil.example".parse().unwrap());
        assert!(connect_async(req).await.is_err());

        // A student sends a Flare and sees its place in line.
        let (mut student, _) = connect_async(&url).await.unwrap();
        student.send(Message::text(r#"{"type":"hello_student","pc":5}"#)).await.unwrap();
        student.send(Message::text(r#"{"type":"flare","question":"Task 3"}"#)).await.unwrap();
        loop {
            let m = next_json(&mut student).await;
            if m["type"] == "my_flare" && !m["flare"].is_null() {
                assert_eq!(m["flare"]["position"], 1);
                break;
            }
        }

        // Without encryption, even the right passcode is refused.
        let (mut plain, _) = connect_async(&url).await.unwrap();
        let (_, spake) = secure::AssistantLogin::start(&passcode, &[0; secure::BINDING_LEN]);
        let hello = json!({ "type": "hello_assistant", "name": "Back", "spake": spake });
        plain.send(Message::text(hello.to_string())).await.unwrap();
        let refused = next_json(&mut plain).await;
        assert_eq!(refused["type"], "auth_error");
        assert!(refused["message"].as_str().unwrap().contains("encrypted"));

        // The assistant app logs in over TLS (passcode typed without the dash) and sees it.
        use crate::client::{tests::open_test, Hello, HubEvent};
        async fn next_event(events: &mut mpsc::UnboundedReceiver<HubEvent>) -> serde_json::Value {
            match tokio::time::timeout(Duration::from_secs(5), events.recv()).await.unwrap() {
                Some(HubEvent::Message { text }) => serde_json::from_str(&text).unwrap(),
                other => panic!("expected a message, got {other:?}"),
            }
        }
        let hello = Hello::HelloAssistant { name: "Back".into(), passcode: passcode.replace('-', "") };
        let (_, mut assistant) = open_test(port, hello);
        assert_eq!(assistant.recv().await, Some(HubEvent::Open));
        assert_eq!(next_event(&mut assistant).await["type"], "auth_ok");
        let state = next_event(&mut assistant).await;
        assert_eq!(state["flares"][0]["pc"], 5);
        assert_eq!(state["flares"][0]["question"], "Task 3");

        // A wrong passcode over TLS is refused.
        let hello = Hello::HelloAssistant { name: "Front".into(), passcode: "AAA-AAA".into() };
        let (_, mut wrong) = open_test(port, hello);
        assert_eq!(wrong.recv().await, Some(HubEvent::Open));
        assert_eq!(next_event(&mut wrong).await["type"], "auth_error");

        // An oversized message closes the connection.
        let (mut big, _) = connect_async(&url).await.unwrap();
        let _ = big.send(Message::text("x".repeat(MAX_MESSAGE_BYTES + 1))).await;
        let closed = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match big.next().await {
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                    _ => {}
                }
            }
        });
        assert!(closed.await.is_ok());
    }

    /// A screen frame goes from the student app, through the real hub, to
    /// the assistant app, only after the student said yes.
    #[tokio::test]
    async fn a_beam_frame_reaches_the_assistant_over_the_network() {
        use crate::client::{self, tests::open_test, Hello, HubEvent};

        let (passcode, port) = start_on(0, &HubKey::generate().unwrap(), None).await.unwrap();
        async fn next(events: &mut mpsc::UnboundedReceiver<HubEvent>) -> HubEvent {
            tokio::time::timeout(Duration::from_secs(5), events.recv()).await.unwrap().unwrap()
        }
        /// The next message of type `kind`, skipping others.
        async fn wait_for(events: &mut mpsc::UnboundedReceiver<HubEvent>, kind: &str) -> serde_json::Value {
            loop {
                if let HubEvent::Message { text } = next(events).await {
                    let msg: serde_json::Value = serde_json::from_str(&text).unwrap();
                    if msg["type"] == kind {
                        return msg;
                    }
                }
            }
        }

        let (student, mut s_events) = open_test(port, Hello::HelloStudent { pc: 7 });
        assert_eq!(next(&mut s_events).await, HubEvent::Open);
        client::send(student, r#"{"type":"flare","question":"blank page"}"#.into());
        wait_for(&mut s_events, "my_flare").await;

        let (assistant, mut a_events) = open_test(port, Hello::HelloAssistant { name: "Front".into(), passcode });
        assert_eq!(next(&mut a_events).await, HubEvent::Open);
        let id = loop {
            let state = wait_for(&mut a_events, "state").await;
            if let Some(id) = state["flares"][0]["id"].as_u64() {
                break id;
            }
        };
        client::send(assistant, json!({ "type": "claim", "id": id }).to_string());
        client::send(assistant, json!({ "type": "beam_request", "id": id }).to_string());
        assert_eq!(wait_for(&mut s_events, "beam_ask").await["assistant"], "Front");

        // Before the student says yes, frames go nowhere.
        assert!(client::send_binary(student, b"too early".to_vec()));
        client::send(student, r#"{"type":"beam_answer","allow":true}"#.into());
        assert_eq!(wait_for(&mut a_events, "beam_state").await["state"], "asking");
        assert_eq!(wait_for(&mut a_events, "beam_state").await["state"], "viewing");

        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];
        assert!(client::send_binary(student, jpeg.clone()));
        let frame = loop {
            if let HubEvent::Frame { data } = next(&mut a_events).await {
                break data;
            }
        };
        assert_eq!(frame, jpeg);

        // Once the connection is closed, the capture is told to stop.
        client::close(student);
        assert!(!client::send_binary(student, jpeg));
        assert_eq!(wait_for(&mut a_events, "beam_state").await["state"], "ended");
    }

    /// Relays the app's connections to the hub through a proxy that records
    /// every byte, like someone listening on the network, and checks that
    /// nothing readable gets through.
    /// The Beam stays live on a slow network: old pictures never queue up.
    /// (When every frame was a whole screen and nothing was confirmed, the
    /// picture here was several seconds old after 12 seconds, and getting older.)
    #[tokio::test(flavor = "multi_thread")]
    async fn a_beam_stays_live_on_a_slow_network() {
        use crate::beam::{self, tests::screen_like};
        use crate::client::{self, HubEvent};

        // 8 Mbit a second, and a screen that scrolls in every capture.
        let (assistant, mut a_events, student, id) = slow_lab(1_000_000).await;
        let pages: Vec<_> = (0..6).map(|n| screen_like(1920, 1080, n * 7)).collect();
        let taken = Arc::new(std::sync::Mutex::new(Vec::new()));
        let times = taken.clone();
        beam::start_with(student, move || {
            let mut times = times.lock().unwrap();
            times.push(Instant::now());
            Ok(pages[times.len() % pages.len()].clone())
        });

        let started = Instant::now();
        let mut ages = Vec::new();
        while started.elapsed() < Duration::from_secs(6) {
            let event = tokio::time::timeout(Duration::from_secs(3), a_events.recv()).await.expect("the Beam stalled");
            let Some(HubEvent::Frame { data }) = event else { continue };
            // Every capture here differs and fits, so frame N shows capture N.
            let seq = u32::from_le_bytes(data[2..6].try_into().unwrap());
            ages.push(taken.lock().unwrap()[seq as usize - 1].elapsed().as_millis());
            client::send(assistant, json!({ "type": "beam_ack", "id": id, "seq": seq, "full": false }).to_string());
        }
        beam::stop();
        println!("{} frames, ages in ms: {ages:?}", ages.len());
        ages.drain(..3); // the first ones find out how fast the network is
        assert!(ages.len() >= 15, "only {} frames in 6 seconds", ages.len());
        ages.sort();
        assert!(ages[ages.len() / 2] < 700, "usually {} ms old", ages[ages.len() / 2]);
        assert!(ages[ages.len() - 1] < 1500, "up to {} ms old", ages[ages.len() - 1]);
    }

    /// Front is viewing PC 7 over a network that carries `rate` bytes a second
    /// from the student to the hub. Returns the assistant's connection and
    /// events, the student's connection, and the Flare.
    async fn slow_lab(rate: usize) -> (u64, mpsc::UnboundedReceiver<crate::client::HubEvent>, u64, u64) {
        use crate::client::{Hello, HubEvent, tests::open_test};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        async fn wait_for(events: &mut mpsc::UnboundedReceiver<HubEvent>, kind: &str) -> serde_json::Value {
            loop {
                let event = tokio::time::timeout(Duration::from_secs(5), events.recv()).await.expect("no event in time");
                if let Some(HubEvent::Message { text }) = event {
                    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
                    if value["type"] == kind {
                        return value;
                    }
                }
            }
        }
        let (passcode, hub_port) = start_on(0, &HubKey::generate().unwrap(), None).await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let slow_port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (student, _) = listener.accept().await.unwrap();
            let hub = TcpStream::connect(("127.0.0.1", hub_port)).await.unwrap();
            let (mut from_student, mut to_student) = student.into_split();
            let (mut from_hub, mut to_hub) = hub.into_split();
            tokio::spawn(async move { tokio::io::copy(&mut from_hub, &mut to_student).await });
            let mut buf = vec![0u8; 16 * 1024];
            let mut free_at = Instant::now();
            while let Ok(n @ 1..) = from_student.read(&mut buf).await {
                // The network is busy with these bytes for n / rate seconds.
                // Timers wake up late by up to 16 ms; make up for that.
                let soonest = Instant::now() - Duration::from_millis(40);
                free_at = free_at.max(soonest) + Duration::from_secs_f64(n as f64 / rate as f64);
                tokio::time::sleep_until(free_at.into()).await;
                if to_hub.write_all(&buf[..n]).await.is_err() {
                    break;
                }
            }
        });

        let (s, mut s_events) = open_test(slow_port, Hello::HelloStudent { pc: 7 });
        let (a, mut a_events) = open_test(hub_port, Hello::HelloAssistant { name: "Front".into(), passcode });
        wait_for(&mut a_events, "auth_ok").await;
        wait_for(&mut s_events, "my_flare").await;
        crate::client::send(s, r#"{"type":"flare","question":"x"}"#.into());
        let id = loop {
            let state = wait_for(&mut a_events, "state").await;
            if let Some(id) = state["flares"][0]["id"].as_u64() {
                break id;
            }
        };
        crate::client::send(a, json!({ "type": "claim", "id": id }).to_string());
        crate::client::send(a, json!({ "type": "beam_request", "id": id }).to_string());
        wait_for(&mut s_events, "beam_ask").await;
        crate::client::send(s, r#"{"type":"beam_answer","allow":true}"#.into());
        while wait_for(&mut a_events, "beam_state").await["state"] != "viewing" {}
        (a, a_events, s, id)
    }

    #[tokio::test]
    async fn nothing_readable_on_the_network() {
        use crate::client::{self, tests::open_test, Hello, HubEvent};
        use tokio::io::AsyncWriteExt;

        let (passcode, hub_port) = start_on(0, &HubKey::generate().unwrap(), None).await.unwrap();
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = proxy.local_addr().unwrap().port();
        let seen = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let record = seen.clone();
        tokio::spawn(async move {
            while let Ok((app, _)) = proxy.accept().await {
                let hub = TcpStream::connect(("127.0.0.1", hub_port)).await.unwrap();
                let record = record.clone();
                tokio::spawn(async move {
                    let (app_in, app_out) = app.into_split();
                    let (hub_in, hub_out) = hub.into_split();
                    tokio::join!(tap(app_in, hub_out, record.clone()), tap(hub_in, app_out, record));
                });
            }
        });

        /// Copy one direction, recording the bytes.
        async fn tap(
            mut from: tokio::net::tcp::OwnedReadHalf,
            mut to: tokio::net::tcp::OwnedWriteHalf,
            record: Arc<std::sync::Mutex<Vec<u8>>>,
        ) {
            let mut buf = [0u8; 4096];
            loop {
                let n = tokio::io::AsyncReadExt::read(&mut from, &mut buf).await.unwrap_or(0);
                if n == 0 || to.write_all(&buf[..n]).await.is_err() {
                    break;
                }
                record.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        }

        async fn wait(rx: &mut mpsc::UnboundedReceiver<HubEvent>) -> HubEvent {
            tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.unwrap().unwrap()
        }

        let hello = Hello::HelloAssistant { name: "Front".into(), passcode: passcode.clone() };
        let (_, mut assistant) = open_test(proxy_port, hello);
        assert_eq!(wait(&mut assistant).await, HubEvent::Open);

        let (student, mut student_events) = open_test(proxy_port, Hello::HelloStudent { pc: 23 });
        assert_eq!(wait(&mut student_events).await, HubEvent::Open);
        client::send(student, r#"{"type":"flare","question":"my secret question"}"#.into());

        // The assistant receives the question through the proxy...
        loop {
            if let HubEvent::Message { text } = wait(&mut assistant).await {
                if text.contains("my secret question") {
                    break;
                }
            }
        }
        // ...but the proxy saw none of it.
        let seen = seen.lock().unwrap();
        let find = |needle: &str| seen.windows(needle.len()).any(|w| w == needle.as_bytes());
        assert!(seen.len() > 1000, "the proxy should have relayed the traffic");
        for secret in [passcode.as_str(), &passcode.replace('-', ""), "secret question", "hello_", "flare"] {
            assert!(!find(secret), "{secret:?} was readable on the network");
        }
    }

    /// A fake hub in the middle: it decrypts the app's connection with its
    /// own certificate, opens its own encrypted connection to the real hub and
    /// relays the login between them. The app must refuse it, because the
    /// two TLS sessions differ, and the passcode must not reach the fake hub.
    #[tokio::test]
    async fn a_fake_hub_in_the_middle_cannot_log_in_or_fool_the_assistant() {
        use crate::client::{tests::open_test, Hello, HubEvent};
        use rustls::pki_types::ServerName;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (passcode, hub_port) = start_on(0, &HubKey::generate().unwrap(), None).await.unwrap();
        let fake = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fake_port = fake.local_addr().unwrap().port();
        let seen = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let record = seen.clone();
        tokio::spawn(async move {
            let acceptor = secure::hub_tls(&HubKey::generate().unwrap()).unwrap();
            while let Ok((app, _)) = fake.accept().await {
                let app = acceptor.accept(app).await.unwrap();
                let hub = TcpStream::connect(("127.0.0.1", hub_port)).await.unwrap();
                let name = ServerName::IpAddress(IpAddr::from([127, 0, 0, 1]).into());
                let hub = secure::client_tls(None).unwrap().connect(name, hub).await.unwrap();
                let (app_in, app_out) = tokio::io::split(app);
                let (hub_in, hub_out) = tokio::io::split(hub);
                tokio::spawn(relay(app_in, hub_out, record.clone()));
                tokio::spawn(relay(hub_in, app_out, record.clone()));
            }
        });

        /// Copy decrypted bytes one way, recording them.
        async fn relay(
            mut from: impl AsyncRead + Unpin,
            mut to: impl AsyncWrite + Unpin,
            record: Arc<std::sync::Mutex<Vec<u8>>>,
        ) {
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = from.read(&mut buf).await {
                record.lock().unwrap().extend_from_slice(&buf[..n]);
                if to.write_all(&buf[..n]).await.is_err() {
                    break;
                }
            }
        }

        let hello = Hello::HelloAssistant { name: "Back".into(), passcode: passcode.clone() };
        let (_, mut events) = open_test(fake_port, hello);
        async fn wait(events: &mut mpsc::UnboundedReceiver<HubEvent>) -> Option<HubEvent> {
            tokio::time::timeout(Duration::from_secs(5), events.recv()).await.unwrap()
        }
        assert_eq!(wait(&mut events).await, Some(HubEvent::Open));
        let Some(HubEvent::Message { text }) = wait(&mut events).await else { panic!("expected a message") };
        let msg: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(msg["type"], "auth_error");
        assert!(msg["message"].as_str().unwrap().contains("not the real hub"));
        assert_eq!(wait(&mut events).await, Some(HubEvent::Closed { reason: None }));

        // The fake hub read the login in the clear, but the passcode is not in it.
        let seen = seen.lock().unwrap();
        assert!(seen.windows(5).any(|w| w == b"spake"), "the fake hub should have relayed the login");
        for secret in [passcode.as_str(), &passcode.replace('-', "")] {
            assert!(!seen.windows(secret.len()).any(|w| w == secret.as_bytes()));
        }
    }

    /// A PC whose lab config pins the hub's fingerprint reaches the real hub,
    /// but refuses a fake hub in the middle and a hub with another key, before
    /// sending anything (not even its PC number).
    #[tokio::test]
    async fn a_pinned_pc_only_talks_to_its_own_hub() {
        use crate::client::{self, tests::open_pinned, Hello, HubEvent};
        use tokio::io::AsyncWriteExt;

        let key = HubKey::generate().unwrap();
        let pin = Some(key.fingerprint());
        let (_, hub_port) = start_on(0, &key, None).await.unwrap();

        async fn first_event(port: u16, pin: Option<secure::Fingerprint>) -> HubEvent {
            let (_, mut events) = open_pinned(port, Hello::HelloStudent { pc: 9 }, pin);
            tokio::time::timeout(Duration::from_secs(5), events.recv()).await.unwrap().unwrap()
        }

        // The real hub: connected.
        assert_eq!(first_event(hub_port, pin).await, HubEvent::Open);

        // A hub with another key (a classmate's copy of Mercusoar): refused.
        let (_, other_port) = start_on(0, &HubKey::generate().unwrap(), None).await.unwrap();
        let pin_refused = HubEvent::Closed { reason: Some(client::PIN_MISMATCH.to_string()) };
        assert_eq!(first_event(other_port, pin).await, pin_refused);
        assert_eq!(first_event(other_port, None).await, HubEvent::Open); // unpinned PCs accept it

        // A fake hub in the middle with its own key, which forwards
        // everything it can read: refused before any of it is sent.
        let fake = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fake_port = fake.local_addr().unwrap().port();
        let got_data = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = got_data.clone();
        tokio::spawn(async move {
            let acceptor = secure::hub_tls(&HubKey::generate().unwrap()).unwrap();
            while let Ok((app, _)) = fake.accept().await {
                if let Ok(mut app) = acceptor.accept(app).await {
                    let mut buf = [0u8; 64];
                    if matches!(tokio::io::AsyncReadExt::read(&mut app, &mut buf).await, Ok(1..)) {
                        flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    let _ = app.shutdown().await;
                }
            }
        });
        assert_eq!(first_event(fake_port, pin).await, pin_refused);
        assert!(!got_data.load(std::sync::atomic::Ordering::SeqCst), "a pinned PC sent data to a fake hub");
    }

    #[test]
    fn only_the_claiming_assistant_can_release_or_resolve() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        let (front, mut r1) = connect(&mut hub);
        let (back, mut r2) = connect(&mut hub);
        let (s, _r3) = connect(&mut hub);
        assert!(log_in(&mut hub, front, &mut r1, "K7Q-4MZ"));
        assert!(log_in_as(&mut hub, back, &mut r2, "Back", "K7Q-4MZ"));
        hub.handle(s, ClientMsg::HelloStudent { pc: 12 });
        hub.handle(s, ClientMsg::Flare { question: "stuck".into(), task: None });
        let id = hub.flares[0].id;

        hub.handle(back, ClientMsg::Resolve { id }); // unclaimed: nothing happens
        assert_eq!(hub.flares.len(), 1);
        hub.handle(front, ClientMsg::Claim { id });
        hub.handle(back, ClientMsg::Release { id });
        hub.handle(back, ClientMsg::Resolve { id });
        assert_eq!(hub.flares[0].claimed_by.as_deref(), Some("Front"));
        hub.handle(front, ClientMsg::Resolve { id });
        assert!(hub.flares.is_empty());
    }

    #[test]
    fn claims_are_released_when_the_assistant_leaves() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        let (front, mut r1) = connect(&mut hub);
        let (s, _r2) = connect(&mut hub);
        assert!(log_in(&mut hub, front, &mut r1, "K7Q-4MZ"));
        hub.handle(s, ClientMsg::HelloStudent { pc: 12 });
        hub.handle(s, ClientMsg::Flare { question: "stuck".into(), task: None });
        let id = hub.flares[0].id;
        hub.handle(front, ClientMsg::Claim { id });
        hub.disconnect(front);
        assert!(hub.flares[0].claimed_by.is_none());
    }

    /// A hub that records into an in-memory Logbook.
    fn hub_with_logbook() -> Hub {
        let mut hub = Hub::new("K7Q-4MZ".into());
        hub.logbook = Some(Logbook::open_in_memory(now_ms()).unwrap());
        hub
    }

    fn logged(hub: &Hub) -> Vec<(u64, u32, Option<u32>, String, i64, i64)> {
        hub.logbook.as_ref().unwrap().summary()
    }

    #[test]
    fn every_change_to_a_flare_is_written_to_the_logbook() {
        let mut hub = hub_with_logbook();
        let (front, mut r1) = connect(&mut hub);
        let (s7, _r7) = connect_from(&mut hub, "192.168.1.7");
        let (s9, _r9) = connect_from(&mut hub, "192.168.1.9");
        assert!(log_in(&mut hub, front, &mut r1, "K7Q-4MZ"));
        hub.handle(s7, ClientMsg::HelloStudent { pc: 7 });
        hub.handle(s9, ClientMsg::HelloStudent { pc: 9 });
        hub.handle(s7, ClientMsg::Flare { question: "loop never ends".into(), task: Some(3) });
        hub.handle(s9, ClientMsg::Flare { question: "?".into(), task: Some(99) }); // not a task
        let (a, b) = (hub.flares[0].id, hub.flares[1].id);
        assert_eq!((hub.flares[0].task, hub.flares[1].task), (Some(3), None));

        hub.handle(front, ClientMsg::Claim { id: a });
        hub.handle(front, ClientMsg::Projected { id: a });
        hub.handle(front, ClientMsg::Release { id: a });
        hub.handle(front, ClientMsg::Claim { id: a });
        hub.handle(front, ClientMsg::Resolve { id: a });
        // Students cannot count projections.
        hub.handle(s9, ClientMsg::Projected { id: b });
        hub.handle(s9, ClientMsg::Cancel);

        assert_eq!(
            logged(&hub),
            vec![(a, 7, Some(3), "resolved".to_string(), 1, 1), (b, 9, None, "cancelled".to_string(), 0, 0)]
        );
    }

    #[test]
    fn claims_released_by_a_leaving_assistant_are_logged() {
        let mut hub = hub_with_logbook();
        let (front, mut r1) = connect(&mut hub);
        let (s, _r2) = connect_from(&mut hub, "192.168.1.12");
        assert!(log_in(&mut hub, front, &mut r1, "K7Q-4MZ"));
        hub.handle(s, ClientMsg::HelloStudent { pc: 12 });
        hub.handle(s, ClientMsg::Flare { question: "stuck".into(), task: None });
        let id = hub.flares[0].id;
        hub.handle(front, ClientMsg::Claim { id });
        hub.disconnect(front);
        assert_eq!(logged(&hub), vec![(id, 12, None, "open".to_string(), 1, 0)]);
    }

    #[test]
    fn a_flare_without_a_task_from_an_older_app_is_accepted() {
        let msg: ClientMsg = serde_json::from_str(r#"{"type":"flare","question":"hi"}"#).unwrap();
        assert!(matches!(msg, ClientMsg::Flare { task: None, .. }));
        let msg: ClientMsg = serde_json::from_str(r#"{"type":"flare","question":"hi","task":4}"#).unwrap();
        assert!(matches!(msg, ClientMsg::Flare { task: Some(4), .. }));
    }

    #[test]
    fn a_flare_without_a_question_is_ignored() {
        let mut hub = hub_with_logbook();
        let (s, _r) = connect_from(&mut hub, "192.168.1.12");
        hub.handle(s, ClientMsg::HelloStudent { pc: 12 });
        for blank in ["", "   ", "\n\t "] {
            assert!(hub.handle(s, ClientMsg::Flare { question: blank.into(), task: Some(2) }));
        }
        assert!(hub.flares.is_empty());
        assert!(logged(&hub).is_empty(), "a blank Flare is not logged either");
        // Editing a sent Flare cannot blank its question.
        hub.handle(s, ClientMsg::Flare { question: "blank page".into(), task: None });
        hub.handle(s, ClientMsg::Flare { question: " ".into(), task: None });
        assert_eq!(hub.flares[0].question, "blank page");
    }

    #[test]
    fn the_hub_works_without_a_logbook() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        let (s, _r) = connect_from(&mut hub, "192.168.1.12");
        hub.handle(s, ClientMsg::HelloStudent { pc: 12 });
        assert!(hub.handle(s, ClientMsg::Flare { question: "still queued".into(), task: Some(2) }));
        assert_eq!(hub.flares.len(), 1);
    }

    #[test]
    fn passcode_without_dash_works() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        let (cid, mut rx) = connect(&mut hub);
        assert!(log_in(&mut hub, cid, &mut rx, "k7q4mz"));
        assert_eq!(hub.assistant_name(cid).as_deref(), Some("Front"));
    }

    #[test]
    fn unknown_seat_name_is_rejected() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        let (cid, mut rx) = connect(&mut hub);
        assert!(!log_in_as(&mut hub, cid, &mut rx, &"x".repeat(10_000), "K7Q-4MZ"));
        assert!(hub.assistant_name(cid).is_none());
    }

    fn student_hello(hub: &mut Hub, ip: &str, pc: u32) -> (u64, bool) {
        let (cid, _rx) = connect_from(hub, ip);
        let ok = hub.handle(cid, ClientMsg::HelloStudent { pc });
        (cid, ok)
    }

    #[test]
    fn admin_and_out_of_range_pc_numbers_are_rejected() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        for pc in [0, 1, 40, 41, u32::MAX] {
            let (cid, ok) = student_hello(&mut hub, "192.168.1.20", pc);
            assert!(!ok, "PC {pc} should be rejected");
            assert!(hub.student_pc(cid).is_none());
        }
    }

    #[test]
    fn another_computer_cannot_pose_as_an_online_pc() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        let (real, ok) = student_hello(&mut hub, "192.168.1.7", 7);
        assert!(ok);
        hub.handle(real, ClientMsg::Flare { question: "secret".into(), task: None });

        let (fake, ok) = student_hello(&mut hub, "192.168.1.9", 7);
        assert!(!ok);
        hub.handle(fake, ClientMsg::Cancel);
        assert_eq!(hub.flares.len(), 1);

        // Still protected after the real PC disconnects, while its Flare is open.
        hub.clients.remove(&real);
        assert!(!student_hello(&mut hub, "192.168.1.9", 7).1);
        // The real PC can reconnect and keeps its place.
        assert!(student_hello(&mut hub, "192.168.1.7", 7).1);
    }

    #[test]
    fn one_computer_cannot_be_two_pcs_at_once() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        let (first, ok) = student_hello(&mut hub, "192.168.1.9", 9);
        assert!(ok);
        assert!(!student_hello(&mut hub, "192.168.1.9", 12).1);
        // After Exit (disconnect, no Flare) it may pick another number.
        hub.clients.remove(&first);
        assert!(student_hello(&mut hub, "192.168.1.9", 12).1);
    }

    #[test]
    fn hub_pc_itself_can_simulate_many_students() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        assert!(student_hello(&mut hub, "127.0.0.1", 5).1);
        assert!(student_hello(&mut hub, "127.0.0.1", 6).1);
    }

    #[test]
    fn student_cannot_become_assistant_later() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        let (cid, _rx) = connect(&mut hub);
        hub.handle(cid, ClientMsg::HelloStudent { pc: 7 });
        let (_, spake) = secure::AssistantLogin::start("K7Q-4MZ", &TEST_BINDING);
        hub.handle(cid, ClientMsg::HelloAssistant { name: "Front".into(), spake });
        assert!(hub.assistant_name(cid).is_none());
        assert_eq!(hub.student_pc(cid), Some(7));
    }

    #[test]
    fn students_cannot_claim_or_resolve() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        let (s, _rx) = connect(&mut hub);
        hub.handle(s, ClientMsg::HelloStudent { pc: 7 });
        hub.handle(s, ClientMsg::Flare { question: "help".into(), task: None });
        let id = hub.flares[0].id;
        hub.handle(s, ClientMsg::Claim { id });
        hub.handle(s, ClientMsg::Resolve { id });
        assert_eq!(hub.flares.len(), 1);
        assert!(hub.flares[0].claimed_by.is_none());
    }

    #[test]
    fn only_assistants_see_the_queue_and_pc_numbers() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        let (a, mut a_rx) = connect(&mut hub);
        let (s7, mut s7_rx) = connect(&mut hub);
        let (s9, _s9_rx) = connect(&mut hub);
        let (stranger, mut stranger_rx) = connect(&mut hub); // never said hello
        assert!(log_in(&mut hub, a, &mut a_rx, "K7Q-4MZ"));
        hub.handle(s7, ClientMsg::HelloStudent { pc: 7 });
        hub.handle(s9, ClientMsg::HelloStudent { pc: 9 });
        hub.handle(s9, ClientMsg::Flare { question: "first".into(), task: None });
        hub.handle(s7, ClientMsg::Flare { question: "second".into(), task: None });
        hub.broadcast();

        // Assistant sees both Flares with PC numbers, oldest first.
        let a_state = inbox(&mut a_rx).into_iter().find(|m| m["type"] == "state").unwrap();
        assert_eq!(a_state["flares"][0]["pc"], 9);
        assert_eq!(a_state["flares"][1]["pc"], 7);

        // Student 7 only sees its own Flare and place in line, no PC numbers.
        let s7_view = inbox(&mut s7_rx).pop().unwrap();
        assert_eq!(s7_view["type"], "my_flare");
        assert_eq!(s7_view["flare"]["position"], 2);
        assert!(!s7_view.to_string().contains("\"pc\""));

        // A window that never identified itself gets nothing.
        assert!(inbox(&mut stranger_rx).is_empty());
        let _ = stranger;
    }

    #[test]
    fn two_assistants_cannot_claim_the_same_flare() {
        let mut hub = Hub::new("K7Q-4MZ".into());
        let (front, mut r1) = connect(&mut hub);
        let (back, mut r2) = connect(&mut hub);
        let (s, _r3) = connect(&mut hub);
        assert!(log_in(&mut hub, front, &mut r1, "K7Q-4MZ"));
        assert!(log_in_as(&mut hub, back, &mut r2, "Back", "K7Q-4MZ"));
        hub.handle(s, ClientMsg::HelloStudent { pc: 12 });
        hub.handle(s, ClientMsg::Flare { question: "stuck".into(), task: None });
        let id = hub.flares[0].id;
        hub.handle(front, ClientMsg::Claim { id });
        hub.handle(back, ClientMsg::Claim { id });
        assert_eq!(hub.flares[0].claimed_by.as_deref(), Some("Front"));
    }

    // ----- Beam -----

    /// Front and Back logged in, student PC 7 with a Flare that Front claimed.
    struct BeamLab {
        hub: Hub,
        front: u64,
        front_rx: mpsc::Receiver<Message>,
        back: u64,
        back_rx: mpsc::Receiver<Message>,
        student: u64,
        student_rx: mpsc::Receiver<Message>,
        id: u64,
    }

    fn beam_lab() -> BeamLab {
        let mut hub = hub_with_logbook();
        let (front, mut front_rx) = connect(&mut hub);
        let (back, mut back_rx) = connect(&mut hub);
        let (student, student_rx) = connect_from(&mut hub, "192.168.1.7");
        assert!(log_in(&mut hub, front, &mut front_rx, "K7Q-4MZ"));
        assert!(log_in_as(&mut hub, back, &mut back_rx, "Back", "K7Q-4MZ"));
        hub.handle(student, ClientMsg::HelloStudent { pc: 7 });
        hub.handle(student, ClientMsg::Flare { question: "my page is blank".into(), task: Some(2) });
        let id = hub.flares[0].id;
        hub.handle(front, ClientMsg::Claim { id });
        let mut lab = BeamLab { hub, front, front_rx, back, back_rx, student, student_rx, id };
        lab.clear();
        lab
    }

    impl BeamLab {
        fn clear(&mut self) {
            inbox(&mut self.front_rx);
            inbox(&mut self.back_rx);
            inbox(&mut self.student_rx);
        }

        /// Front asks to Beam PC 7 and the student answers.
        fn start(&mut self, allow: bool) {
            self.hub.handle(self.front, ClientMsg::BeamRequest { id: self.id });
            self.hub.handle(self.student, ClientMsg::BeamAnswer { allow });
        }
    }

    /// Messages of one type a window received, ignoring the rest.
    fn of_type(rx: &mut mpsc::Receiver<Message>, kind: &str) -> Vec<serde_json::Value> {
        inbox(rx).into_iter().filter(|m| m["type"] == kind).collect()
    }

    /// Screen frames a window received.
    fn frames(rx: &mut mpsc::Receiver<Message>) -> Vec<Bytes> {
        let mut out = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            if let Message::Binary(b) = msg {
                out.push(b);
            }
        }
        out
    }

    #[test]
    fn only_the_assistant_who_took_the_flare_can_beam_it() {
        let mut lab = beam_lab();
        let id = lab.id;
        lab.hub.handle(lab.back, ClientMsg::BeamRequest { id });
        let refused = of_type(&mut lab.back_rx, "beam_state");
        assert_eq!(refused[0]["state"], "ended");
        assert!(refused[0]["reason"].as_str().unwrap().contains("Take this Flare"));
        // A student cannot ask either, not even for its own screen.
        lab.hub.handle(lab.student, ClientMsg::BeamRequest { id });
        assert!(lab.hub.beams.is_empty());
        assert!(of_type(&mut lab.student_rx, "beam_ask").is_empty());

        lab.hub.handle(lab.front, ClientMsg::BeamRequest { id });
        assert_eq!(of_type(&mut lab.student_rx, "beam_ask")[0]["assistant"], "Front");
        assert_eq!(of_type(&mut lab.front_rx, "beam_state")[0]["state"], "asking");
    }

    #[test]
    fn no_frames_are_passed_on_before_the_student_says_yes() {
        let mut lab = beam_lab();
        lab.hub.handle(lab.front, ClientMsg::BeamRequest { id: lab.id });
        lab.hub.forward_frame(lab.student, Bytes::from_static(b"jpeg"));
        assert!(frames(&mut lab.front_rx).is_empty());

        lab.hub.handle(lab.student, ClientMsg::BeamAnswer { allow: true });
        assert_eq!(of_type(&mut lab.front_rx, "beam_state")[0]["state"], "viewing");
        assert_eq!(lab.hub.logbook.as_ref().unwrap().beam_views(lab.id), 1);
        lab.hub.forward_frame(lab.student, Bytes::from_static(b"jpeg"));
        assert_eq!(frames(&mut lab.front_rx), vec![Bytes::from_static(b"jpeg")]);
        // Only the assistant who asked gets the screen.
        assert!(frames(&mut lab.back_rx).is_empty());
    }

    #[test]
    fn frames_from_anyone_else_are_dropped() {
        let mut lab = beam_lab();
        lab.start(true);
        let (other, _rx) = connect_from(&mut lab.hub, "192.168.1.9");
        lab.hub.handle(other, ClientMsg::HelloStudent { pc: 9 });
        for cid in [other, lab.back, lab.front] {
            lab.hub.forward_frame(cid, Bytes::from_static(b"fake"));
        }
        assert!(frames(&mut lab.front_rx).is_empty());
        assert!(frames(&mut lab.back_rx).is_empty());
    }

    #[test]
    fn frames_beyond_the_rate_limit_are_dropped() {
        let mut lab = beam_lab();
        lab.start(true);
        for _ in 0..MAX_FRAMES_PER_SEC * 3 {
            lab.hub.forward_frame(lab.student, Bytes::from_static(b"jpeg"));
        }
        assert_eq!(frames(&mut lab.front_rx).len(), MAX_FRAMES_PER_SEC as usize);
    }

    #[test]
    fn only_the_viewer_can_confirm_frames() {
        let mut lab = beam_lab();
        let id = lab.id;
        let ack = |seq| ClientMsg::BeamAck { id, seq, full: false };
        lab.hub.handle(lab.front, ack(1)); // not viewing yet
        lab.start(true);
        lab.hub.handle(lab.back, ack(2));
        lab.hub.handle(lab.student, ack(3));
        lab.hub.handle(lab.front, ack(4));
        let acks = of_type(&mut lab.student_rx, "beam_ack");
        assert_eq!(acks.len(), 1);
        assert_eq!(acks[0]["seq"], 4);
    }

    #[test]
    fn a_student_who_says_no_is_not_shown() {
        let mut lab = beam_lab();
        lab.start(false);
        assert!(lab.hub.beams.is_empty());
        assert_eq!(lab.hub.logbook.as_ref().unwrap().beam_views(lab.id), 0);
        let states: Vec<_> = of_type(&mut lab.front_rx, "beam_state").iter().map(|m| m["state"].clone()).collect();
        assert_eq!(states, ["asking", "declined"]);
        lab.hub.forward_frame(lab.student, Bytes::from_static(b"jpeg"));
        assert!(frames(&mut lab.front_rx).is_empty());
        // The assistant may ask again later.
        lab.start(true);
        assert!(lab.hub.beams[0].viewing);
    }

    #[test]
    fn every_way_a_beam_ends_tells_both_sides() {
        type End = fn(&mut BeamLab);
        let endings: [(&str, End); 7] = [
            ("assistant stops", |l| { l.hub.handle(l.front, ClientMsg::BeamStop { id: Some(l.id) }); }),
            ("student stops", |l| { l.hub.handle(l.student, ClientMsg::BeamStop { id: None }); }),
            ("resolved", |l| { l.hub.handle(l.front, ClientMsg::Resolve { id: l.id }); }),
            ("released", |l| { l.hub.handle(l.front, ClientMsg::Release { id: l.id }); }),
            ("cancelled", |l| { l.hub.handle(l.student, ClientMsg::Cancel); }),
            ("student leaves", |l| l.hub.disconnect(l.student)),
            ("assistant leaves", |l| l.hub.disconnect(l.front)),
        ];
        for (name, end) in endings {
            let mut lab = beam_lab();
            lab.start(true);
            lab.clear();
            end(&mut lab);
            assert!(lab.hub.beams.is_empty(), "{name}: the Beam is still on");
            if name != "student leaves" {
                assert_eq!(of_type(&mut lab.student_rx, "beam_end").len(), 1, "{name}: student not told");
            }
            if name != "assistant leaves" {
                let state = of_type(&mut lab.front_rx, "beam_state");
                assert_eq!(state.len(), 1, "{name}: assistant not told");
                assert_eq!(state[0]["state"], "ended", "{name}");
            }
            lab.hub.forward_frame(lab.student, Bytes::from_static(b"jpeg"));
            assert!(frames(&mut lab.front_rx).is_empty(), "{name}: frames still pass");
        }
    }

    #[test]
    fn hints_go_only_to_the_student_being_viewed() {
        let mut lab = beam_lab();
        let id = lab.id;
        lab.hub.handle(lab.front, ClientMsg::BeamRequest { id });
        // Not before the student says yes.
        lab.hub.handle(lab.front, ClientMsg::BeamHint { id, text: "too early".into() });
        assert!(of_type(&mut lab.student_rx, "beam_hint").is_empty());
        lab.hub.handle(lab.student, ClientMsg::BeamAnswer { allow: true });

        lab.hub.handle(lab.back, ClientMsg::BeamHint { id, text: "not mine".into() });
        lab.hub.handle(lab.front, ClientMsg::BeamHint { id, text: "   ".into() });
        lab.hub.handle(lab.front, ClientMsg::BeamHint { id, text: format!(" {} ", "x".repeat(1000)) });
        let hints = of_type(&mut lab.student_rx, "beam_hint");
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0]["text"].as_str().unwrap().len(), MAX_HINT_LEN);
    }

    #[test]
    fn one_beam_per_pc_and_per_assistant() {
        let mut lab = beam_lab();
        lab.start(true);
        // Front takes a second Flare but cannot look at two screens at once.
        let (s9, _rx) = connect_from(&mut lab.hub, "192.168.1.9");
        lab.hub.handle(s9, ClientMsg::HelloStudent { pc: 9 });
        lab.hub.handle(s9, ClientMsg::Flare { question: "stuck".into(), task: None });
        let second = lab.hub.flares[1].id;
        lab.hub.handle(lab.front, ClientMsg::Claim { id: second });
        lab.clear();
        lab.hub.handle(lab.front, ClientMsg::BeamRequest { id: second });
        let refused = of_type(&mut lab.front_rx, "beam_state");
        assert!(refused[0]["reason"].as_str().unwrap().contains("another screen"));
        assert_eq!(lab.hub.beams.len(), 1);
    }

    // ----- Beam control -----

    impl BeamLab {
        /// Front views PC 7, asks for control and the student answers.
        fn start_control(&mut self, allow: bool) {
            self.start(true);
            self.hub.handle(self.front, ClientMsg::BeamControlRequest { id: self.id });
            self.hub.handle(self.student, ClientMsg::BeamControlAnswer { allow });
        }

        fn input(&mut self, from: u64, input: Input) {
            self.hub.handle(from, ClientMsg::BeamInput { id: self.id, input });
        }
    }

    fn a_click() -> Input {
        Input::Button { button: crate::control::MouseButton::Left, down: true, x: 0.5, y: 0.5 }
    }

    #[test]
    fn control_needs_its_own_yes_after_viewing() {
        let mut lab = beam_lab();
        let id = lab.id;
        // Not before the screen is shared.
        lab.hub.handle(lab.front, ClientMsg::BeamRequest { id });
        lab.hub.handle(lab.front, ClientMsg::BeamControlRequest { id });
        assert!(of_type(&mut lab.student_rx, "beam_control_ask").is_empty());
        lab.hub.handle(lab.student, ClientMsg::BeamAnswer { allow: true });
        lab.clear();

        // Viewing does not allow control: input goes nowhere.
        lab.input(lab.front, a_click());
        assert!(of_type(&mut lab.student_rx, "beam_input").is_empty());

        // The other assistant cannot ask; the one viewing can.
        lab.hub.handle(lab.back, ClientMsg::BeamControlRequest { id });
        assert!(of_type(&mut lab.student_rx, "beam_control_ask").is_empty());
        lab.hub.handle(lab.front, ClientMsg::BeamControlRequest { id });
        assert_eq!(of_type(&mut lab.student_rx, "beam_control_ask")[0]["assistant"], "Front");
        assert_eq!(of_type(&mut lab.front_rx, "beam_control")[0]["state"], "asking");
        // Still nothing while the student has not answered.
        lab.input(lab.front, a_click());
        assert!(of_type(&mut lab.student_rx, "beam_input").is_empty());

        lab.hub.handle(lab.student, ClientMsg::BeamControlAnswer { allow: true });
        let on = of_type(&mut lab.front_rx, "beam_control");
        assert_eq!(on[0]["state"], "on");
        assert_eq!(on[0]["same_pc"], false, "the student is on another computer");
        assert_eq!(lab.hub.logbook.as_ref().unwrap().beam_controls(id), 1);
        lab.input(lab.front, a_click());
        let got = of_type(&mut lab.student_rx, "beam_input");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["input"], json!({ "kind": "button", "button": "left", "down": true, "x": 0.5, "y": 0.5 }));
    }

    #[test]
    fn a_student_who_says_no_to_control_is_still_only_viewed() {
        let mut lab = beam_lab();
        lab.start_control(false);
        let refused = of_type(&mut lab.front_rx, "beam_control");
        assert_eq!(refused.last().unwrap()["state"], "off");
        assert!(lab.hub.beams[0].viewing, "the screen stays shared");
        assert_eq!(lab.hub.logbook.as_ref().unwrap().beam_controls(lab.id), 0);
        lab.input(lab.front, a_click());
        assert!(of_type(&mut lab.student_rx, "beam_input").is_empty());
        // An answer nobody asked for changes nothing.
        lab.hub.handle(lab.student, ClientMsg::BeamControlAnswer { allow: true });
        assert_eq!(lab.hub.beams[0].control, Control::Off);
    }

    #[test]
    fn only_the_assistant_in_control_reaches_the_student() {
        let mut lab = beam_lab();
        lab.start_control(true);
        lab.clear();
        // Not the other assistant, not another student, not for another Flare.
        lab.input(lab.back, a_click());
        let (other, _rx) = connect_from(&mut lab.hub, "192.168.1.9");
        lab.hub.handle(other, ClientMsg::HelloStudent { pc: 9 });
        lab.input(other, a_click());
        lab.hub.handle(lab.front, ClientMsg::BeamInput { id: lab.id + 1, input: a_click() });
        // Not events that make no sense.
        lab.input(lab.front, Input::Move { x: 3.0, y: 0.5 });
        lab.input(lab.front, Input::Key { code: "NotAKey".into(), down: true });
        assert!(of_type(&mut lab.student_rx, "beam_input").is_empty());
        lab.input(lab.front, Input::Key { code: "KeyA".into(), down: true });
        assert_eq!(of_type(&mut lab.student_rx, "beam_input").len(), 1);
    }

    #[test]
    fn either_side_can_give_back_control_and_the_screen_stays_shared() {
        for student_stops in [true, false] {
            let mut lab = beam_lab();
            lab.start_control(true);
            lab.clear();
            if student_stops {
                lab.hub.handle(lab.student, ClientMsg::BeamControlStop { id: None });
            } else {
                lab.hub.handle(lab.front, ClientMsg::BeamControlStop { id: Some(lab.id) });
            }
            assert_eq!(of_type(&mut lab.student_rx, "beam_control_end").len(), 1);
            let state = of_type(&mut lab.front_rx, "beam_control");
            assert_eq!(state[0]["state"], "off");
            assert!(lab.hub.beams[0].viewing && lab.hub.beams[0].control == Control::Off);
            lab.input(lab.front, a_click());
            assert!(of_type(&mut lab.student_rx, "beam_input").is_empty());
            // Asking again needs a new yes.
            lab.hub.handle(lab.front, ClientMsg::BeamControlRequest { id: lab.id });
            assert_eq!(of_type(&mut lab.student_rx, "beam_control_ask").len(), 1);
        }
    }

    #[test]
    fn control_on_the_assistants_own_computer_is_flagged() {
        let mut lab = beam_lab();
        let (s9, mut s9_rx) = connect(&mut lab.hub); // 127.0.0.1, like the assistants
        lab.hub.handle(s9, ClientMsg::HelloStudent { pc: 9 });
        lab.hub.handle(s9, ClientMsg::Flare { question: "stuck".into(), task: None });
        let id = lab.hub.flares[1].id;
        lab.hub.handle(lab.back, ClientMsg::Claim { id });
        lab.hub.handle(lab.back, ClientMsg::BeamRequest { id });
        lab.hub.handle(s9, ClientMsg::BeamAnswer { allow: true });
        lab.hub.handle(lab.back, ClientMsg::BeamControlRequest { id });
        lab.hub.handle(s9, ClientMsg::BeamControlAnswer { allow: true });
        inbox(&mut s9_rx);
        assert_eq!(of_type(&mut lab.back_rx, "beam_control").last().unwrap()["same_pc"], true);
    }

    #[test]
    fn control_ends_with_the_beam() {
        let mut lab = beam_lab();
        lab.start_control(true);
        lab.hub.handle(lab.front, ClientMsg::Resolve { id: lab.id });
        assert!(lab.hub.beams.is_empty());
        assert_eq!(of_type(&mut lab.student_rx, "beam_end").len(), 1);
        lab.input(lab.front, a_click());
        assert!(of_type(&mut lab.student_rx, "beam_input").is_empty());
    }

    #[test]
    fn an_offline_pc_cannot_be_beamed() {
        let mut lab = beam_lab();
        lab.hub.disconnect(lab.student);
        lab.hub.handle(lab.front, ClientMsg::BeamRequest { id: lab.id });
        assert!(of_type(&mut lab.front_rx, "beam_state")[0]["reason"].as_str().unwrap().contains("offline"));
        assert!(lab.hub.beams.is_empty());
    }
}
