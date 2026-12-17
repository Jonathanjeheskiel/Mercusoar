//! Beam on the student PC: sends this screen to the hub as small JPEG pictures.
//!
//! Only started after the student pressed Allow on the Beam request, and
//! stopped by the Stop bar, by the hub ending the Beam, or when the page
//! loads again. Frames go to the hub over the encrypted connection and are
//! never written to disk. View only: nothing here can move the mouse or type.
//!
//! What keeps the picture live, also on a slow network:
//! - **Only what changed is sent.** Typing a line sends that line, not the
//!   whole screen.
//! - **Old pictures never queue up.** The assistant's window confirms every
//!   frame it has drawn (`beam_ack`). At most WINDOW frames are on their way;
//!   until one is confirmed nothing new is captured, so the next frame always
//!   shows the screen as it is now.
//! - **Quality follows the network.** While a lot moves, frames are sent in a
//!   lower quality when confirmations come late. Once the screen is quiet, the
//!   same area is sent again, sharp enough to read code.
//!
//! One frame is (numbers little-endian):
//!   u8 FORMAT, u8 full (1 = forget the old picture), u32 seq,
//!   u16 delay in ms (capture until confirmed, of an earlier frame),
//!   u16 screen width, u16 screen height, u8 number of parts,
//!   per part: u16 x, u16 y, u16 width, u16 height, u32 JPEG size,
//!   then the JPEGs in the same order.
//! `src/beamScreen.ts` reads it.

use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use image::imageops::FilterType;
use image::{DynamicImage, RgbaImage};
use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
use serde::Deserialize;

use crate::client;
use crate::hub::MAX_FRAME_BYTES;

/// Up to 20 frames a second while something changes.
const FRAME_INTERVAL: Duration = Duration::from_millis(50);
/// Looking for changes less often while nothing happens, to spare the CPU.
const IDLE_INTERVAL: Duration = Duration::from_millis(100);
const IDLE_AFTER: Duration = Duration::from_secs(2);
/// Rest between two captures, also when a slow PC needs longer than
/// FRAME_INTERVAL for one, so its other programs keep running smoothly.
const MIN_REST: Duration = Duration::from_millis(10);
/// Sharp enough to read code. Screens wider than this are scaled down.
const MAX_WIDTH: u32 = 1920;

/// Frames sent but not yet confirmed. Two keep a fast network busy; on a slow
/// one (SLOW) just one, so the picture is as fresh as it can be.
const WINDOW: usize = 2;
const SLOW: Duration = Duration::from_millis(300);
/// A frame not confirmed for this long is lost: start over with a full one.
const ACK_TIMEOUT: Duration = Duration::from_secs(5);

/// Quality while much of the screen moves, best first.
const MOVING: [u8; 4] = [75, 60, 45, 30];
/// Quality for small changes, and for everything once the screen is quiet.
const SHARP: u8 = 80;
/// A frame confirmed later than this lowers the moving quality a step...
const LATE: Duration = Duration::from_millis(250);
/// ...and this many in a row, each faster than this, raise it a step.
const EARLY: Duration = Duration::from_millis(120);
const EARLY_STREAK: u32 = 10;
/// No large change for this long: sharpen what was sent in moving quality,
/// SHARPEN_ROWS at a time so a new change never waits long.
const QUIET: Duration = Duration::from_millis(300);
const SHARPEN_ROWS: u32 = 288;

const FORMAT: u8 = 2;
const HEADER_BYTES: usize = 13;
const PART_BYTES: usize = 12;
/// Separate changed areas in one frame (say, the editor and the clock).
const MAX_PARTS: usize = 8;

/// The assistant's window has drawn every frame up to `seq`, or (`full`)
/// missed one and needs the whole screen again.
struct Ack {
    seq: u32,
    full: bool,
    at: Instant,
}

/// The capture that is running, if any. At most one is. Dropping this closes
/// `acks`, which tells the capture to stop.
struct Running {
    conn: u64,
    acks: Sender<Ack>,
}
static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

fn running() -> MutexGuard<'static, Option<Running>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Start sending this screen on hub connection `conn`, replacing any
/// capture that is already running.
pub fn start(conn: u64) {
    start_with(conn, capture);
}

/// Same as `start`, with the pictures `capture` returns.
pub(crate) fn start_with(conn: u64, capture: impl FnMut() -> Result<RgbaImage, String> + Send + 'static) {
    let (acks, confirmed) = mpsc::channel();
    *running() = Some(Running { conn, acks });
    // Capturing and encoding block for tens of milliseconds, so they get their
    // own thread instead of the async runtime.
    std::thread::spawn(move || run(conn, &confirmed, capture));
}

/// Stop sending this screen. Does nothing if no Beam is running.
pub fn stop() {
    running().take();
}

/// A message from the hub on connection `conn`. Returns true if it was a
/// `beam_ack`, which the page does not need to see.
pub fn handle_from_hub(conn: u64, text: &str) -> bool {
    // Cheap test first: almost every message is something else.
    if !text.contains("\"beam_ack\"") {
        return false;
    }
    #[derive(Deserialize)]
    struct Confirmed {
        #[serde(rename = "type")]
        kind: String,
        seq: u32,
        full: bool,
    }
    let Ok(Confirmed { kind, seq, full }) = serde_json::from_str(text) else { return false };
    if kind != "beam_ack" {
        return false;
    }
    if let Some(r) = running().as_ref().filter(|r| r.conn == conn) {
        let _ = r.acks.send(Ack { seq, full, at: Instant::now() });
    }
    true
}

/// Capture, send, and wait for confirmations until the Beam or the connection ends.
fn run(conn: u64, acks: &Receiver<Ack>, mut capture: impl FnMut() -> Result<RgbaImage, String>) {
    let mut session = Session::new(Instant::now());
    let mut next = Instant::now();
    loop {
        // Take in what is confirmed already, then wait for the right moment.
        loop {
            match acks.try_recv() {
                Ok(ack) => {
                    session.confirm(&ack);
                    continue;
                }
                Err(TryRecvError::Disconnected) => return, // stopped
                Err(TryRecvError::Empty) => {}
            }
            let now = Instant::now();
            session.forget_lost(now);
            let wait = if session.may_send() { next.saturating_duration_since(now) } else { IDLE_INTERVAL };
            if wait.is_zero() {
                break;
            }
            match acks.recv_timeout(wait) {
                Ok(ack) => session.confirm(&ack),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        if !client::is_open(conn) {
            return;
        }

        let started = Instant::now();
        match capture().and_then(|shot| session.frame(&shot, started)) {
            Ok(Some(frame)) => {
                if !client::send_binary(conn, frame) {
                    return; // the connection is gone
                }
            }
            Ok(None) => {} // nothing changed
            // e.g. the Windows secure desktop (UAC prompt) is showing: try again.
            Err(e) => eprintln!("beam: {e}"),
        }
        let idle = started.duration_since(session.last_change) > IDLE_AFTER;
        let interval = if idle { IDLE_INTERVAL } else { FRAME_INTERVAL };
        next = (started + interval).max(Instant::now() + MIN_REST);
    }
}

/// A picture of the primary monitor (where the lab's tools are open).
fn capture() -> Result<RgbaImage, String> {
    let monitors = xcap::Monitor::all().map_err(|e| format!("no monitors: {e}"))?;
    let primary = monitors.iter().find(|m| m.is_primary().unwrap_or(false)).or(monitors.first());
    let monitor = primary.ok_or("no monitors found")?;
    monitor.capture_image().map_err(|e| format!("screen capture failed: {e}"))
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

impl Rect {
    fn area(self) -> u64 {
        self.w as u64 * self.h as u64
    }

    /// The smallest rectangle around both.
    fn around(self, other: Rect) -> Rect {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        let right = (self.x + self.w).max(other.x + other.w);
        let bottom = (self.y + self.h).max(other.y + other.h);
        Rect { x, y, w: right - x, h: bottom - y }
    }
}

/// How the captured screen is scaled to the picture that is sent.
/// Areas start and end on multiples of `step`, which land on whole pixels of
/// the scaled picture, so parts fit together without seams.
struct Scale {
    from: (u32, u32),
    to: (u32, u32),
    step: (u32, u32),
}

impl Scale {
    fn new(w: u32, h: u32) -> Scale {
        let to_w = w.min(MAX_WIDTH);
        let to_h = (h as u64 * to_w as u64 / w as u64).max(1) as u32;
        // At least 16, the block size of a JPEG with halved colour.
        let step = |from: u32, to: u32| {
            let whole = from / gcd(from, to);
            whole * 16u32.div_ceil(whole)
        };
        Scale { from: (w, h), to: (to_w, to_h), step: (step(w, to_w), step(h, to_h)) }
    }

    /// Where `r` of the screen is in the picture that is sent.
    fn map(&self, r: Rect) -> Rect {
        let x = |v: u32| (v as u64 * self.to.0 as u64 / self.from.0 as u64) as u32;
        let y = |v: u32| (v as u64 * self.to.1 as u64 / self.from.1 as u64) as u32;
        Rect { x: x(r.x), y: y(r.y), w: x(r.x + r.w) - x(r.x), h: y(r.y + r.h) - y(r.y) }
    }
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// One Beam, as the student PC keeps it.
struct Session {
    /// What the assistant sees, as captured here. None: needs a full frame.
    shown: Option<RgbaImage>,
    /// The area the assistant sees in moving quality only.
    blurry: Option<Rect>,
    seq: u32,
    /// Frames not confirmed yet: number and time of capture.
    in_flight: VecDeque<(u32, Instant)>,
    /// Time from capture until confirmed, of the last confirmed frame.
    delay: Duration,
    /// Current step in MOVING, since when, and early confirmations in a row.
    level: usize,
    level_since: Instant,
    early: u32,
    last_change: Instant,
    last_large_change: Instant,
}

impl Session {
    fn new(now: Instant) -> Session {
        Session {
            shown: None,
            blurry: None,
            seq: 0,
            in_flight: VecDeque::new(),
            delay: Duration::ZERO,
            level: 0,
            level_since: now,
            early: 0,
            last_change: now,
            last_large_change: now,
        }
    }

    fn may_send(&self) -> bool {
        self.in_flight.len() < if self.delay > SLOW { 1 } else { WINDOW }
    }

    fn confirm(&mut self, ack: &Ack) {
        while let Some(&(seq, captured)) = self.in_flight.front() {
            if seq > ack.seq {
                break;
            }
            self.in_flight.pop_front();
            self.delay = ack.at.saturating_duration_since(captured);
            if self.delay > LATE {
                self.early = 0;
                // Frames sent before the last step say nothing about it.
                if captured >= self.level_since {
                    self.set_level((self.level + 1).min(MOVING.len() - 1), ack.at);
                }
            } else if self.delay < EARLY {
                self.early += 1;
                if self.early >= EARLY_STREAK {
                    self.set_level(self.level.saturating_sub(1), ack.at);
                }
            }
        }
        if ack.full {
            self.shown = None;
        }
    }

    fn set_level(&mut self, level: usize, now: Instant) {
        self.level = level;
        self.level_since = now;
        self.early = 0;
    }

    /// Start over if a frame was never confirmed.
    fn forget_lost(&mut self, now: Instant) {
        if self.in_flight.front().is_some_and(|&(_, sent)| now.saturating_duration_since(sent) > ACK_TIMEOUT) {
            self.in_flight.clear();
            self.shown = None;
            self.set_level(MOVING.len() - 1, now);
        }
    }

    /// The frame that brings the assistant's picture up to date with `shot`,
    /// or None if it already is. What does not fit in one frame is left for
    /// the next one, because `shown` only takes over what was sent.
    fn frame(&mut self, shot: &RgbaImage, now: Instant) -> Result<Option<Vec<u8>>, String> {
        let (w, h) = shot.dimensions();
        let full = self.shown.as_ref().is_none_or(|s| s.dimensions() != (w, h));
        if full {
            // Start from a picture that differs from `shot` in every pixel.
            let inverse = shot.as_raw().iter().map(|byte| !byte).collect();
            self.shown = RgbaImage::from_raw(w, h, inverse);
            self.blurry = None;
        }
        let shown = self.shown.as_mut().ok_or("no picture")?;
        let scale = Scale::new(w, h);

        let changed = changes(shown, shot, scale.step);
        // Up to an eighth of the screen is cheap enough to send sharp at once.
        let small = changed.iter().map(|r| r.area()).sum::<u64>() * 8 <= w as u64 * h as u64;
        if !changed.is_empty() {
            self.last_change = now;
        }
        if !small {
            self.last_large_change = now;
        }
        let mut todo: Vec<(Rect, bool)> = changed.into_iter().map(|r| (r, small)).collect();
        if let Some(b) = self.blurry
            && now.saturating_duration_since(self.last_large_change) >= QUIET
            && self.in_flight.is_empty()
        {
            let rows = SHARPEN_ROWS.next_multiple_of(scale.step.1).min(b.h);
            todo.push((Rect { h: rows, ..b }, true));
        }

        let mut parts: Vec<(Rect, Vec<u8>)> = Vec::new();
        let mut room = MAX_FRAME_BYTES - HEADER_BYTES - PART_BYTES * (MAX_PARTS + 1);
        for (mut area, sharp) in todo {
            let mut quality = if sharp { SHARP } else { MOVING[self.level] };
            let jpeg = loop {
                let jpeg = encode(shot, area, &scale, quality, sharp)?;
                if jpeg.len() <= room {
                    break Some(jpeg);
                }
                if !parts.is_empty() {
                    break None; // goes into the next frame
                }
                // Send the top half now; the rest goes into the next frame.
                let half = (area.h / 2).next_multiple_of(scale.step.1);
                if half < area.h {
                    area.h = half;
                } else if quality > 10 {
                    quality = 10;
                } else {
                    return Err("the screen does not fit in one frame".into());
                }
            };
            let Some(jpeg) = jpeg else { break };
            room -= jpeg.len();
            copy(shown, shot, area);
            self.blurry = match self.blurry {
                blurry if !sharp => Some(blurry.map_or(area, |b| b.around(area))),
                // The top of the blurry area is sharp now.
                Some(b) if area.x <= b.x && area.x + area.w >= b.x + b.w && area.y <= b.y && area.y + area.h > b.y => {
                    let rest = (b.y + b.h).saturating_sub(area.y + area.h);
                    (rest > 0).then_some(Rect { y: area.y + area.h, h: rest, ..b })
                }
                blurry => blurry,
            };
            parts.push((scale.map(area), jpeg));
        }
        if parts.is_empty() {
            return Ok(None);
        }

        self.seq = self.seq.wrapping_add(1);
        self.in_flight.push_back((self.seq, now));
        Ok(Some(pack(self.seq, full, self.delay, scale.to, &parts)))
    }
}

/// Put one frame together (see the top of this file).
fn pack(seq: u32, full: bool, delay: Duration, size: (u32, u32), parts: &[(Rect, Vec<u8>)]) -> Vec<u8> {
    let jpegs: usize = parts.iter().map(|(_, jpeg)| jpeg.len()).sum();
    let mut out = Vec::with_capacity(HEADER_BYTES + PART_BYTES * parts.len() + jpegs);
    // Every side is at most 65535: JPEG itself has no larger pictures.
    let u16s = |values: &[u32]| values.iter().flat_map(|v| (*v as u16).to_le_bytes()).collect::<Vec<u8>>();
    out.extend([FORMAT, full as u8]);
    out.extend(seq.to_le_bytes());
    out.extend(u16s(&[delay.as_millis().min(u16::MAX as u128) as u32, size.0, size.1]));
    out.push(parts.len() as u8);
    for (r, jpeg) in parts {
        out.extend(u16s(&[r.x, r.y, r.w, r.h]));
        out.extend((jpeg.len() as u32).to_le_bytes());
    }
    for (_, jpeg) in parts {
        out.extend(jpeg);
    }
    out
}

/// The areas where two pictures of the same size differ, top to bottom, at
/// most MAX_PARTS. Changes on nearby rows are taken together.
fn changes(old: &RgbaImage, new: &RgbaImage, step: (u32, u32)) -> Vec<Rect> {
    let (w, h) = new.dimensions();
    let row = w as usize * 4;
    let cell = step.0 as usize * 4;
    let mut found: Vec<Rect> = Vec::new();
    for y in (0..h).step_by(step.1 as usize) {
        let rows = step.1.min(h - y);
        let (mut left, mut right) = (usize::MAX, 0);
        for line in y as usize..(y + rows) as usize {
            let a = &old.as_raw()[line * row..(line + 1) * row];
            let b = &new.as_raw()[line * row..(line + 1) * row];
            if a == b {
                continue;
            }
            for (i, (a, b)) in a.chunks(cell).zip(b.chunks(cell)).enumerate() {
                if a != b {
                    left = left.min(i);
                    right = right.max(i + 1);
                }
            }
        }
        if right == 0 {
            continue;
        }
        let x = left as u32 * step.0;
        let here = Rect { x, y, w: (right as u32 * step.0).min(w) - x, h: rows };
        let no_more = found.len() == MAX_PARTS;
        match found.last_mut() {
            Some(last) if no_more || y - (last.y + last.h) <= 2 * step.1 => *last = last.around(here),
            _ => found.push(here),
        }
    }
    found
}

/// Copy `area` of `from` into `to`, two pictures of the same size.
fn copy(to: &mut RgbaImage, from: &RgbaImage, area: Rect) {
    let width = from.width() as usize;
    let to: &mut [u8] = to;
    for y in area.y as usize..(area.y + area.h) as usize {
        let start = (y * width + area.x as usize) * 4;
        let range = start..start + area.w as usize * 4;
        to[range.clone()].copy_from_slice(&from.as_raw()[range]);
    }
}

/// `area` of `shot`, scaled, as a JPEG. Sharp ones keep full colour detail, so
/// coloured code stays crisp; the others halve it, which is smaller and faster.
fn encode(shot: &RgbaImage, area: Rect, scale: &Scale, quality: u8, sharp: bool) -> Result<Vec<u8>, String> {
    let width = shot.width() as usize;
    let mut pixels = Vec::with_capacity(area.area() as usize * 4);
    for y in area.y as usize..(area.y + area.h) as usize {
        let start = (y * width + area.x as usize) * 4;
        pixels.extend_from_slice(&shot.as_raw()[start..start + area.w as usize * 4]);
    }
    let to = scale.map(area);
    if (to.w, to.h) != (area.w, area.h) {
        // Through DynamicImage, because that is compiled inside `image`, which
        // is optimized even in debug builds (see Cargo.toml).
        let part = RgbaImage::from_raw(area.w, area.h, pixels).ok_or("wrong picture size")?;
        let part = DynamicImage::ImageRgba8(part);
        // `thumbnail_exact` is a little softer, but 6 times as fast: scaling a
        // whole 2560 x 1600 screen the other way takes 0.2 seconds.
        let scaled = if sharp {
            part.resize_exact(to.w, to.h, FilterType::Triangle)
        } else {
            part.thumbnail_exact(to.w, to.h)
        };
        pixels = scaled.into_rgba8().into_raw();
    }
    let side = |v: u32| u16::try_from(v).map_err(|_| "the screen is too large");
    let mut jpeg = Vec::new();
    let mut encoder = Encoder::new(&mut jpeg, quality);
    encoder.set_sampling_factor(if sharp { SamplingFactor::F_1_1 } else { SamplingFactor::F_2_2 });
    encoder
        .encode(&pixels, side(to.w)?, side(to.h)?, ColorType::Rgba)
        .map_err(|e| format!("could not encode the screen: {e}"))?;
    Ok(jpeg)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Something like a code editor: dark background, rows of light "text" of
    /// different lengths. `scrolled` moves the text up.
    pub(crate) fn screen_like(width: u32, height: u32, scrolled: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            let y = y + scrolled;
            let (line, column) = (y / 18, x / 9);
            let text = y % 18 < 12 && x % 9 < 6 && column < line * 37 % 90 && (column * 7 + line * 13) % 11 > 3;
            if text { image::Rgba([220, 220, 200, 255]) } else { image::Rgba([30, 30, 40, 255]) }
        })
    }

    pub(crate) struct Seen {
        pub seq: u32,
        pub full: bool,
        pub size: (u32, u32),
        pub parts: Vec<(u32, u32, RgbaImage)>,
    }

    /// Read a frame the way the assistant's window does.
    pub(crate) fn unpack(frame: &[u8]) -> Seen {
        let u16_at = |i: usize| u16::from_le_bytes([frame[i], frame[i + 1]]) as u32;
        let u32_at = |i: usize| u32::from_le_bytes(frame[i..i + 4].try_into().unwrap());
        assert!(frame.len() <= MAX_FRAME_BYTES, "{} bytes", frame.len());
        assert_eq!(frame[0], FORMAT);
        let count = frame[12] as usize;
        let mut data = HEADER_BYTES + PART_BYTES * count;
        let mut parts = Vec::new();
        for i in 0..count {
            let at = HEADER_BYTES + PART_BYTES * i;
            let size = u32_at(at + 8) as usize;
            let jpeg = &frame[data..data + size];
            data += size;
            let part = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).unwrap().into_rgba8();
            assert_eq!(part.dimensions(), (u16_at(at + 4), u16_at(at + 6)));
            parts.push((u16_at(at), u16_at(at + 2), part));
        }
        assert_eq!(data, frame.len());
        Seen { seq: u32_at(2), full: frame[1] == 1, size: (u16_at(8), u16_at(10)), parts }
    }

    /// A Beam with the assistant's picture next to it.
    struct Pair {
        session: Session,
        now: Instant,
        picture: RgbaImage,
    }

    impl Pair {
        fn new() -> Pair {
            let now = Instant::now();
            Pair { session: Session::new(now), now, picture: RgbaImage::new(1, 1) }
        }

        /// Send `shot`, and have it drawn and confirmed `delay` later.
        fn step(&mut self, shot: &RgbaImage, delay: Duration) -> Option<Seen> {
            let frame = self.session.frame(shot, self.now).unwrap();
            let seen = frame.map(|f| unpack(&f));
            self.now += delay;
            if let Some(seen) = &seen {
                if seen.full {
                    self.picture = RgbaImage::new(seen.size.0, seen.size.1);
                }
                for (x, y, part) in &seen.parts {
                    image::imageops::replace(&mut self.picture, part, *x as i64, *y as i64);
                }
                self.session.confirm(&Ack { seq: seen.seq, full: false, at: self.now });
            }
            seen
        }

        /// Send `shot` until there is nothing left to send. Returns the frames it took.
        fn settle(&mut self, shot: &RgbaImage) -> usize {
            for sent in 0..60 {
                self.now += QUIET;
                if self.step(shot, Duration::from_millis(30)).is_none() {
                    return sent;
                }
            }
            panic!("never settles");
        }

        /// Average difference per colour value between `shot` and what the assistant sees.
        fn error(&self, shot: &RgbaImage) -> f64 {
            assert_eq!(self.picture.dimensions(), shot.dimensions());
            let sum: u64 = self.picture.iter().zip(shot.iter()).map(|(a, b)| a.abs_diff(*b) as u64).sum();
            sum as f64 / shot.len() as f64
        }
    }

    #[test]
    fn the_assistant_ends_up_with_the_same_sharp_picture() {
        let mut pair = Pair::new();
        let first = screen_like(1366, 768, 0);
        assert!(pair.step(&first, Duration::from_millis(30)).unwrap().full);
        pair.settle(&first);
        assert!(pair.session.blurry.is_none());
        assert!(pair.error(&first) < 4.0, "{}", pair.error(&first));

        // Scroll, then type in two places. Nothing old stays behind.
        for scrolled in [18, 40, 61] {
            assert!(!pair.step(&screen_like(1366, 768, scrolled), Duration::from_millis(30)).unwrap().full);
        }
        let mut last = screen_like(1366, 768, 61);
        image::imageops::replace(&mut last, &screen_like(200, 20, 5), 300, 100);
        image::imageops::replace(&mut last, &screen_like(60, 14, 3), 1300, 750);
        pair.settle(&last);
        assert!(pair.error(&last) < 4.0, "{}", pair.error(&last));
    }

    #[test]
    fn a_small_change_sends_a_small_part() {
        let mut pair = Pair::new();
        let mut screen = screen_like(1920, 1080, 0);
        pair.settle(&screen);
        for x in 700..720 {
            screen.put_pixel(x, 500, image::Rgba([255, 0, 0, 255]));
        }
        screen.put_pixel(1900, 1070, image::Rgba([255, 0, 0, 255]));
        let frame = pair.session.frame(&screen, pair.now).unwrap().unwrap();
        assert!(frame.len() < 5_000, "{} bytes", frame.len());
        let seen = unpack(&frame);
        assert!(!seen.full);
        assert_eq!(seen.parts.len(), 2, "the text and the clock are sent apart");
        assert!(pair.session.frame(&screen, pair.now).unwrap().is_none(), "it is not sent twice");
    }

    #[test]
    fn nothing_new_is_sent_until_the_assistant_has_drawn_it() {
        let now = Instant::now();
        let mut session = Session::new(now);
        for n in 1..=WINDOW as u32 {
            assert!(session.may_send());
            session.frame(&screen_like(640, 480, n), now).unwrap().unwrap();
        }
        assert!(!session.may_send());
        session.confirm(&Ack { seq: 1, full: false, at: now + Duration::from_millis(40) });
        assert!(session.may_send());
        // Never confirmed: start over with a full picture.
        session.frame(&screen_like(640, 480, 9), now).unwrap().unwrap();
        assert!(!session.may_send());
        session.forget_lost(now + ACK_TIMEOUT + Duration::from_secs(1));
        assert!(session.may_send());
        assert!(unpack(&session.frame(&screen_like(640, 480, 9), now).unwrap().unwrap()).full);
    }

    #[test]
    fn an_assistant_that_missed_a_frame_gets_a_full_one() {
        let mut pair = Pair::new();
        let screen = screen_like(640, 480, 0);
        pair.settle(&screen);
        pair.session.confirm(&Ack { seq: 0, full: true, at: pair.now });
        assert!(pair.step(&screen, Duration::from_millis(30)).unwrap().full);
    }

    #[test]
    fn quality_follows_the_network() {
        let mut pair = Pair::new();
        let mut scrolled = 0;
        let mut scroll = |pair: &mut Pair, delay: u64| {
            scrolled += 7;
            pair.step(&screen_like(640, 480, scrolled), Duration::from_millis(delay)).unwrap();
        };
        for _ in 0..6 {
            scroll(&mut pair, 400);
        }
        assert_eq!(pair.session.level, MOVING.len() - 1);
        assert!(pair.session.may_send());
        pair.session.in_flight.push_back((99, pair.now));
        assert!(!pair.session.may_send(), "one frame at a time on a slow network");
        pair.session.in_flight.clear();
        for _ in 0..EARLY_STREAK * 3 {
            scroll(&mut pair, 40);
        }
        assert_eq!(pair.session.level, 0);
    }

    #[test]
    fn a_wide_screen_is_scaled_to_1920_without_gaps() {
        for (w, h, to) in [(2560, 1440, 1080), (2880, 1800, 1200), (2256, 1504, 1280), (3440, 1440, 803)] {
            let scale = Scale::new(w, h);
            assert_eq!(scale.to, (1920, to));
            let whole = Rect { x: 0, y: 0, w, h };
            assert_eq!(scale.map(whole), Rect { x: 0, y: 0, w: 1920, h: to });
            // Steps land on whole pixels.
            assert_eq!(scale.step.0 as u64 * 1920 % w as u64, 0);
            assert!(scale.step.1 >= h || scale.step.1 as u64 * to as u64 % h as u64 == 0);
        }
        let mut pair = Pair::new();
        let screen = screen_like(2560, 1440, 0);
        pair.settle(&screen);
        assert_eq!(pair.picture.dimensions(), (1920, 1080));
        let mut typed = screen.clone();
        image::imageops::replace(&mut typed, &screen_like(100, 20, 5), 1000, 700);
        let seen = pair.step(&typed, Duration::from_millis(30)).unwrap();
        assert_eq!(seen.parts.len(), 1);
        assert!(seen.parts[0].2.width() < 200);
    }

    #[test]
    fn a_very_busy_screen_still_gets_across() {
        // Noise is the hardest picture to compress; real screens are far easier.
        let mut seed = 1u32;
        let noise = RgbaImage::from_fn(1920, 1080, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [r, g, b, _] = seed.to_le_bytes();
            image::Rgba([r, g, b, 255])
        });
        let mut pair = Pair::new();
        assert!(pair.settle(&noise) > 1, "it takes more than one frame"); // unpack checks each one's size
        assert!(pair.session.shown.as_ref() == Some(&noise));
    }
}
