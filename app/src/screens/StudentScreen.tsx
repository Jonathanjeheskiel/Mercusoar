import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import ConfirmInline from "../components/ConfirmInline";
import ConnectionBadge from "../components/ConnectionBadge";
import Logo from "../components/Logo";
import { ControlState, FIRST_TASK, HubMessage, LAST_TASK, MyFlare } from "../protocol";
import { useHub } from "../useHub";

const MAX_QUESTION = 200; // same limit as the hub

type Props = { pc: number; hubAddress: string; onExit: () => void };

/**
 * Beam on this PC: an assistant asked to see the screen, or is seeing it.
 * While sharing, the assistant may also ask to control it (a second yes),
 * and the student may minimize the bar.
 */
type Beam =
  | { phase: "asking"; assistant: string }
  | { phase: "sharing"; assistant: string; hint: string | null; control: ControlState; compact: boolean };

/** End control on this PC: no more clicks or keys from the assistant. */
function stopControlHere() {
  void invoke("beam_control", { id: 0, on: false });
}

/** Stop sending the screen and give the window back its normal size. */
function stopSharing() {
  stopControlHere();
  void invoke("beam_stop");
  void invoke("beam_bar", { on: false });
}

/** Size the sharing bar: full, or minimized to its status and Stop. */
function sizeBar(compact: boolean) {
  void invoke("beam_bar", { on: true, compact });
}

export default function StudentScreen({ pc, hubAddress, onExit }: Props) {
  const [myFlare, setMyFlare] = useState<MyFlare | null>(null);
  const [justResolved, setJustResolved] = useState(false);
  const [question, setQuestion] = useState("");
  const [task, setTask] = useState("");
  /** Set when Send was pressed with an empty question. */
  const [needQuestion, setNeedQuestion] = useState(false);
  const questionRef = useRef<HTMLTextAreaElement>(null);
  const [beam, setBeam] = useState<Beam | null>(null);

  function onMessage(msg: HubMessage) {
    if (msg.type === "my_flare") setMyFlare(msg.flare);
    if (msg.type === "resolved") setJustResolved(true);
    if (msg.type === "beam_ask") {
      setBeam({ phase: "asking", assistant: msg.assistant });
      void invoke("beam_attention"); // the student may be in another window
    }
    // A hint or a control question opens a minimized bar, so it is seen.
    if (msg.type === "beam_hint" || msg.type === "beam_control_ask") {
      if (beam?.phase === "sharing" && beam.compact) sizeBar(false);
      const change = msg.type === "beam_hint" ? { hint: msg.text } : { control: "asking" as const };
      setBeam((b) => (b?.phase === "sharing" ? { ...b, ...change, compact: false } : b));
    }
    if (msg.type === "beam_control_end") {
      stopControlHere();
      setBeam((b) => (b?.phase === "sharing" ? { ...b, control: "off" } : b));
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
      sizeBar(false);
      setBeam({ phase: "sharing", assistant: beam.assistant, hint: null, control: "off", compact: false });
    } else {
      setBeam(null);
    }
  }

  function stopBeam() {
    send({ type: "beam_stop" });
    stopSharing();
    setBeam(null);
  }

  /** The second yes: the assistant may click and type on this PC. */
  async function answerControl(allow: boolean) {
    if (beam?.phase !== "sharing" || beam.control !== "asking") return;
    const id = connectionId();
    const yes = allow && id !== null;
    // Accept input here before the hub starts passing it on.
    if (yes) await invoke("beam_control", { id, on: true }).catch(() => undefined);
    send({ type: "beam_control_answer", allow: yes });
    setBeam((b) => (b?.phase === "sharing" ? { ...b, control: yes ? "on" : "off" } : b));
  }

  function stopControl() {
    send({ type: "beam_control_stop" });
    stopControlHere();
    setBeam((b) => (b?.phase === "sharing" ? { ...b, control: "off" } : b));
  }

  function setCompact(compact: boolean) {
    if (beam?.phase !== "sharing") return;
    sizeBar(compact);
    setBeam((b) => (b?.phase === "sharing" ? { ...b, compact } : b));
  }

  // The task number is optional; when typed it must be a lab task.
  const taskNumber = Number(task);
  const taskValid = task === "" || (Number.isInteger(taskNumber) && taskNumber >= FIRST_TASK && taskNumber <= LAST_TASK);

  function sendFlare(e: React.FormEvent) {
    e.preventDefault();
    if (!taskValid) return;
    // The hub ignores a Flare without a question (spaces don't count).
    const text = question.trim();
    if (!text) {
      setNeedQuestion(true);
      questionRef.current?.focus();
      return;
    }
    send({ type: "flare", question: text, ...(task !== "" && { task: taskNumber }) });
    setJustResolved(false);
    setNeedQuestion(false);
    setQuestion("");
    setTask("");
  }

  // While sharing, the window is a small bar on top of everything (beam_bar).
  if (beam?.phase === "sharing") {
    return (
      <BeamBar
        beam={beam}
        onStop={stopBeam}
        onAnswerControl={(allow) => void answerControl(allow)}
        onStopControl={stopControl}
        onCompact={setCompact}
      />
    );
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
            <form className="flare-form" onSubmit={sendFlare} noValidate>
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
                What are you stuck on?
              </label>
              <textarea
                id="question"
                ref={questionRef}
                rows={3}
                maxLength={MAX_QUESTION}
                required
                value={question}
                onChange={(e) => {
                  setQuestion(e.target.value);
                  if (e.target.value.trim()) setNeedQuestion(false);
                }}
                placeholder="e.g. my CSS file is not loading"
                aria-invalid={needQuestion}
                aria-describedby={needQuestion ? "question-help" : undefined}
              />
              {needQuestion && (
                <p id="question-help" className="error">
                  Type a few words about what you're stuck on, so the assistant knows before walking over.
                </p>
              )}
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

type Sharing = Extract<Beam, { phase: "sharing" }>;

type BarProps = {
  beam: Sharing;
  onStop: () => void;
  onAnswerControl: (allow: boolean) => void;
  onStopControl: () => void;
  onCompact: (compact: boolean) => void;
};

/**
 * Shown (as a small always-on-top window) while the screen is shared. Stop is
 * always on it, minimized or not, so the student can end the Beam at once.
 */
function BeamBar({ beam, onStop, onAnswerControl, onStopControl, onCompact }: BarProps) {
  const { assistant, hint, control } = beam;
  const controlled = control === "on";

  if (beam.compact) {
    return (
      <main className={`beam-bar beam-bar-mini ${controlled ? "beam-bar-control" : ""}`} role="status">
        <div className="beam-bar-row">
          <span className="beam-dot" aria-hidden="true" />
          <strong>{controlled ? `${assistant} has control` : "Screen shared"}</strong>
          <button className="btn-small" onClick={() => onCompact(false)}>
            Show
          </button>
          <button className="btn-stop" onClick={onStop}>
            Stop
          </button>
        </div>
      </main>
    );
  }

  return (
    <main className={`beam-bar ${controlled ? "beam-bar-control" : ""}`} role="status">
      <div className="beam-bar-row">
        <span className="beam-dot" aria-hidden="true" />
        <strong>
          {controlled
            ? `The ${assistant} assistant is controlling your PC`
            : `The ${assistant} assistant is viewing your screen`}
        </strong>
        <button className="btn-small" onClick={() => onCompact(true)} title="Make this bar smaller. Stop stays on it.">
          Minimize
        </button>
        <button className="btn-stop" onClick={onStop}>
          Stop
        </button>
      </div>
      {control === "asking" ? (
        <div className="beam-control-ask" role="alertdialog" aria-labelledby="control-ask-title">
          <p id="control-ask-title">
            <strong>They also want to use your mouse and keyboard.</strong>{" "}
            <span className="muted">Until you press Stop control. You can still use yours.</span>
          </p>
          <div className="beam-actions">
            <button className="btn-flare btn-compact" onClick={() => onAnswerControl(true)}>
              Allow control
            </button>
            <button className="btn-secondary btn-compact" onClick={() => onAnswerControl(false)}>
              No thanks
            </button>
          </div>
        </div>
      ) : controlled ? (
        <div className="beam-control-on">
          <p className="help">They can click and type on this PC.</p>
          <button className="btn-secondary btn-compact" onClick={onStopControl}>
            Stop control
          </button>
        </div>
      ) : null}
      {hint ? (
        <p className="beam-hint" aria-live="polite">
          <span className="muted">Hint from {assistant}:</span> {hint}
        </p>
      ) : (
        control === "off" && (
          <p className="help">They can only look. Scroll or open files to show them what they need.</p>
        )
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
  // Flares before this one, in the same order the assistants see.
  const ahead = flare.position - 1;
  return (
    <div className="status-block">
      <div className="queue-head-student">
        {/* Same number as #N on the assistants' queue, so both sides can match it. */}
        <p className={`queue-number ${helping ? "ok" : "wait"}`} aria-label={`Queue number ${flare.position}`}>
          <span className="queue-number-label">Queue</span>
          <strong>#{flare.position}</strong>
        </p>
        <p className={`status-eyebrow ${helping ? "ok" : "wait"}`}>
          {helping ? "Help is on the way" : "Flare sent"}
        </p>
      </div>
      <h1>
        {helping
          ? `The ${flare.claimed_by} assistant is helping you`
          : ahead === 0
            ? "You're next in line"
            : `${ahead} ${ahead === 1 ? "Flare" : "Flares"} ahead of you`}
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
