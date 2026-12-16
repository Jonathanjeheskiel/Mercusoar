import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import ConfirmInline from "../components/ConfirmInline";
import ConnectionBadge from "../components/ConnectionBadge";
import Logo from "../components/Logo";
import { FIRST_TASK, HubMessage, LAST_TASK, MyFlare } from "../protocol";
import { useHub } from "../useHub";

const MAX_QUESTION = 200; // same limit as the hub

type Props = { pc: number; hubAddress: string; onExit: () => void };

/** Beam on this PC: an assistant asked to see the screen, or is seeing it. */
type Beam =
  | { phase: "asking"; assistant: string }
  | { phase: "sharing"; assistant: string; hint: string | null };

/** Stop sending the screen and give the window back its normal size. */
function stopSharing() {
  void invoke("beam_stop");
  void invoke("beam_bar", { on: false });
}

export default function StudentScreen({ pc, hubAddress, onExit }: Props) {
  const [myFlare, setMyFlare] = useState<MyFlare | null>(null);
  const [justResolved, setJustResolved] = useState(false);
  const [question, setQuestion] = useState("");
  const [task, setTask] = useState("");
  const [beam, setBeam] = useState<Beam | null>(null);

  function onMessage(msg: HubMessage) {
    if (msg.type === "my_flare") setMyFlare(msg.flare);
    if (msg.type === "resolved") setJustResolved(true);
    if (msg.type === "beam_ask") {
      setBeam({ phase: "asking", assistant: msg.assistant });
      void invoke("beam_attention"); // the student may be in another window
    }
    if (msg.type === "beam_hint") {
      setBeam((b) => (b?.phase === "sharing" ? { ...b, hint: msg.text } : b));
    }
    if (msg.type === "beam_end") {
      stopSharing();
      setBeam(null);
    }
  }

  const { status, send, rejectReason, problem, connectionId } = useHub(
    hubAddress,
    { type: "hello_student", pc },
    onMessage,
  );
  const connected = status === "connected";

  // The hub ends a Beam when the connection drops, so stop here too.
  useEffect(() => {
    if (!connected) {
      stopSharing();
      setBeam(null);
    }
  }, [connected]);
  // Leaving this screen (Exit) always stops sharing.
  useEffect(() => stopSharing, []);

  function answerBeam(allow: boolean) {
    if (beam?.phase !== "asking") return;
    const id = connectionId();
    send({ type: "beam_answer", allow });
    if (allow && id !== null) {
      void invoke("beam_start", { id });
      void invoke("beam_bar", { on: true });
      setBeam({ phase: "sharing", assistant: beam.assistant, hint: null });
    } else {
      setBeam(null);
    }
  }

  function stopBeam() {
    send({ type: "beam_stop" });
    stopSharing();
    setBeam(null);
  }

  // The task number is optional; when typed it must be a lab task.
  const taskNumber = Number(task);
  const taskValid = task === "" || (Number.isInteger(taskNumber) && taskNumber >= FIRST_TASK && taskNumber <= LAST_TASK);

  function sendFlare(e: React.FormEvent) {
    e.preventDefault();
    if (!taskValid) return;
    send({ type: "flare", question: question.trim(), ...(task !== "" && { task: taskNumber }) });
    setJustResolved(false);
    setQuestion("");
    setTask("");
  }

  // While sharing, the window is a small bar on top of everything (beam_bar).
  if (beam?.phase === "sharing") {
    return <BeamBar assistant={beam.assistant} hint={beam.hint} onStop={stopBeam} />;
  }

  return (
    <main className="screen">
      <header className="topbar">
        <span className="brand-small">
          <Logo size={24} /> Mercusoar
        </span>
        <span className="topbar-right">
          <span className="pc-pill">PC {pc}</span>
          <ConnectionBadge status={status} />
          <button className="btn-link" onClick={onExit}>Exit</button>
        </span>
      </header>

      {problem && status !== "connected" && status !== "rejected" && (
        <p className="banner banner-error" role="alert">
          Can't connect to the hub: {problem}
        </p>
      )}
      {status === "rejected" && (
        <p className="banner banner-error" role="alert">
          {rejectReason || "The hub refused this PC."} Press Exit to start again, or tell the lab assistant.
        </p>
      )}

      <section className="student-center">
        <div className="card student-card" aria-live="polite">
          {beam?.phase === "asking" ? (
            <BeamConsent assistant={beam.assistant} onAnswer={answerBeam} />
          ) : myFlare ? (
            <FlareStatus flare={myFlare} onCancel={() => send({ type: "cancel" })} />
          ) : justResolved ? (
            <div className="status-block">
              <p className="status-eyebrow ok">Resolved</p>
              <h1>Glad you're unstuck!</h1>
              <p className="help">An assistant marked your Flare as answered.</p>
              <button className="btn-secondary" onClick={() => setJustResolved(false)}>
                Ask another question
              </button>
            </div>
          ) : (
            <form className="flare-form" onSubmit={sendFlare}>
              <h1>Stuck? Send a Flare.</h1>
              <p className="help">
                A lab assistant will help you. Your classmates won't know who asked.
              </p>
              <label htmlFor="task" className="field-label">
                Task number <span className="muted">(optional)</span>
              </label>
              <input
                id="task"
                className="task-input"
                type="number"
                inputMode="numeric"
                min={FIRST_TASK}
                max={LAST_TASK}
                value={task}
                onChange={(e) => setTask(e.target.value)}
                placeholder="e.g. 3"
                aria-invalid={!taskValid}
                aria-describedby="task-help"
              />
              {!taskValid && (
                <p id="task-help" className="error">
                  Tasks go from {FIRST_TASK} to {LAST_TASK}. Leave it empty if you are not sure.
                </p>
              )}
              <label htmlFor="question" className="field-label">
                What are you stuck on? <span className="muted">(optional)</span>
              </label>
              <textarea
                id="question"
                rows={3}
                maxLength={MAX_QUESTION}
                value={question}
                onChange={(e) => setQuestion(e.target.value)}
                placeholder="e.g. my CSS file is not loading"
              />
              <p className="char-count">{question.length}/{MAX_QUESTION}</p>
              <button type="submit" className="btn-flare" disabled={!connected || !taskValid}>
                Send a Flare
              </button>
              {!connected && status !== "rejected" && <p className="help">Waiting for the hub connection…</p>}
            </form>
          )}
        </div>
        <p className="privacy-note">
          Only the lab assistants can see your PC number. Classmates never see who asked.
        </p>
      </section>
    </main>
  );
}

/** The student decides whether the assistant may see their screen. */
function BeamConsent({ assistant, onAnswer }: { assistant: string; onAnswer: (allow: boolean) => void }) {
  return (
    <div className="status-block beam-consent" role="alertdialog" aria-labelledby="beam-ask-title">
      <p className="status-eyebrow wait">Screen request</p>
      <h1 id="beam-ask-title">The {assistant} assistant wants to see your screen</h1>
      <p className="help">
        To help with your Flare, they would see your screen live until you press Stop. They can't click or type
        on your PC, and Mercusoar does not save your screen.
      </p>
      <div className="beam-actions">
        <button className="btn-flare" onClick={() => onAnswer(true)}>
          Allow
        </button>
        <button className="btn-secondary" onClick={() => onAnswer(false)}>
          No thanks
        </button>
      </div>
    </div>
  );
}

/** Shown (as a small always-on-top window) while the screen is shared. */
function BeamBar({ assistant, hint, onStop }: { assistant: string; hint: string | null; onStop: () => void }) {
  return (
    <main className="beam-bar" role="status">
      <div className="beam-bar-row">
        <span className="beam-dot" aria-hidden="true" />
        <strong>The {assistant} assistant is viewing your screen</strong>
        <button className="btn-stop" onClick={onStop}>
          Stop
        </button>
      </div>
      {hint ? (
        <p className="beam-hint" aria-live="polite">
          <span className="muted">Hint from {assistant}:</span> {hint}
        </p>
      ) : (
        <p className="help">They can only look. Scroll or open files to show them what they need.</p>
      )}
    </main>
  );
}

function FlareStatus({ flare, onCancel }: { flare: MyFlare; onCancel: () => void }) {
  const helping = flare.claimed_by !== null;
  const [confirming, setConfirming] = useState(false);
  // Once an assistant takes the Flare there is nothing to cancel, so drop the question.
  useEffect(() => {
    if (helping) setConfirming(false);
  }, [helping]);
  return (
    <div className="status-block">
      <p className={`status-eyebrow ${helping ? "ok" : "wait"}`}>
        {helping ? "Help is on the way" : "Flare sent"}
      </p>
      <h1>
        {helping
          ? `The ${flare.claimed_by} assistant is helping you`
          : flare.position === 1
            ? "You're next in line"
            : `You're #${flare.position} in line`}
      </h1>
      {flare.task !== null && <p className="task-tag">Task {flare.task}</p>}
      {flare.question ? (
        <p className="your-question">“{flare.question}”</p>
      ) : (
        <p className="help">No question typed. The assistant will ask you.</p>
      )}
      {!helping &&
        (confirming ? (
          <ConfirmInline
            question="Cancel your Flare?"
            detail={`You'll lose your place in line (#${flare.position}). A new Flare starts at the back.`}
            keepLabel="Keep my Flare"
            confirmLabel="Yes, cancel it"
            onKeep={() => setConfirming(false)}
            onConfirm={() => {
              setConfirming(false);
              onCancel();
            }}
          />
        ) : (
          <button className="btn-secondary" onClick={() => setConfirming(true)}>
            Cancel my Flare
          </button>
        ))}
    </div>
  );
}
