//! Simulated students for a demo or a pitch, started from the hub PC's app,
//! so the installed app can fill the lab without a terminal or Node.js.
//! Same as scripts/demo-students.mjs: test data, not real students.
//!
//! Each one is a plain WebSocket to the hub on this PC (127.0.0.1), which the
//! hub accepts only from its own computer, so the traffic never leaves it.

use std::sync::Mutex;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;

use crate::hub;

/// Made-up demo Flares, not trial data: (task number, question).
const QUESTIONS: [(Option<u32>, &str); 8] = [
    (Some(3), "my CSS file is not loading"),
    (Some(2), "Why does my flexbox not center the div?"),
    (Some(4), "Error: Cannot read properties of undefined"),
    (Some(4), "How do I link the JavaScript file to the HTML?"),
    (None, "My form submits but the page reloads"),
    (None, "My page shows nothing at all"),
    (Some(5), "the image path is broken"),
    (Some(2), "What is the difference between id and class?"),
];
/// Time between two simulated Flares, so the queue order is visible.
const STAGGER: Duration = Duration::from_millis(1500);
/// At most this many at once.
pub const MAX_STUDENTS: usize = 12;

/// Simulated students running now: their PC and how to stop them.
static RUNNING: Mutex<Vec<(u32, oneshot::Sender<()>)>> = Mutex::new(Vec::new());

fn running() -> std::sync::MutexGuard<'static, Vec<(u32, oneshot::Sender<()>)>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// PCs that simulated students are using now.
pub fn pcs() -> Vec<u32> {
    running().iter().map(|(pc, _)| *pc).collect()
}

/// Start `count` simulated students on random free PCs (not in `avoid`,
/// e.g. real students who are online). Returns every simulated PC.
pub fn start(count: usize, avoid: &[u32]) -> Result<Vec<u32>, String> {
    let mut list = running();
    let taken: Vec<u32> = list.iter().map(|(pc, _)| *pc).chain(avoid.iter().copied()).collect();
    let mut free: Vec<u32> = (2..=39).filter(|pc| !taken.contains(pc)).collect();
    let count = count.min(MAX_STUDENTS.saturating_sub(list.len())).min(free.len());
    for i in 0..count {
        let mut byte = [0u8; 2];
        getrandom::fill(&mut byte).map_err(|e| format!("no randomness: {e}"))?;
        let pc = free.swap_remove(u16::from_le_bytes(byte) as usize % free.len());
        let (stop, stopped) = oneshot::channel();
        let (task, question) = QUESTIONS[(list.len() + i) % QUESTIONS.len()];
        tauri::async_runtime::spawn(student(pc, task, question, STAGGER * (i as u32 + 1), stopped));
        list.push((pc, stop));
    }
    Ok(list.iter().map(|(pc, _)| *pc).collect())
}

/// Stop every simulated student. Their Flares are cancelled, so the queue
/// is left with real students only. Returns how many were stopped.
pub fn stop() -> usize {
    let stopped: Vec<_> = running().drain(..).collect();
    let n = stopped.len();
    for (_, stop) in stopped {
        let _ = stop.send(());
    }
    n
}

/// One simulated student: joins as PC `pc`, sends its Flare after `wait`,
/// then stays online until stopped.
async fn student(pc: u32, task: Option<u32>, question: &'static str, wait: Duration, mut stop: oneshot::Receiver<()>) {
    let connect = async {
        let tcp = TcpStream::connect(("127.0.0.1", hub::PORT)).await.ok()?;
        let (ws, _) = tokio_tungstenite::client_async(format!("ws://127.0.0.1:{}", hub::PORT), tcp).await.ok()?;
        Some(ws)
    };
    let Some(ws) = connect.await else {
        eprintln!("demo: PC {pc} could not reach the hub on this PC");
        forget(pc);
        return;
    };
    let (mut out, mut incoming) = ws.split();
    if out.send(Message::text(json!({ "type": "hello_student", "pc": pc }).to_string())).await.is_err() {
        forget(pc);
        return;
    }
    let flare = json!({ "type": "flare", "question": question, "task": task }).to_string();
    let send_flare = tokio::time::sleep(wait);
    tokio::pin!(send_flare);
    let mut sent = false;
    loop {
        tokio::select! {
            _ = &mut send_flare, if !sent => {
                sent = true;
                if out.send(Message::text(flare.clone())).await.is_err() {
                    break;
                }
            }
            _ = &mut stop => {
                let _ = out.send(Message::text(r#"{"type":"cancel"}"#)).await;
                // Wait until the hub shows the Flare gone before closing.
                // Closing a socket with unread messages resets it, and the
                // hub could lose the cancel still on its way.
                let cancelled = async {
                    while let Some(Ok(msg)) = incoming.next().await {
                        if msg.to_text().is_ok_and(|t| t.contains(r#""type":"my_flare""#) && t.contains(r#""flare":null"#)) {
                            break;
                        }
                    }
                };
                let _ = tokio::time::timeout(Duration::from_secs(2), cancelled).await;
                let _ = out.close().await;
                return;
            }
            // Keep reading, so the hub never sees this window fall behind.
            msg = incoming.next() => {
                if !matches!(msg, Some(Ok(_))) {
                    break; // the hub stopped
                }
            }
        }
    }
    forget(pc);
}

/// A simulated student that ended on its own is no longer running.
fn forget(pc: u32) {
    running().retain(|(p, _)| *p != pc);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_demo_flare_has_a_question_and_a_lab_task() {
        for (task, question) in QUESTIONS {
            assert!(!question.trim().is_empty());
            assert!(task.is_none_or(|t| crate::logbook::TASKS.contains(&t)));
        }
    }
}
