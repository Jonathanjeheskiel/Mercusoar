import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { BeamInput, BeamPhase, ControlState, MAX_HINT } from "../protocol";

/** The Beam this assistant asked for, as the assistant screen keeps it. */
export type BeamView = {
  /** Flare id. */
  id: number;
  pc: number;
  task: number | null;
  state: BeamPhase;
  /** Why it ended or was refused, from the hub. */
  reason: string | null;
  /** Beam control: may this assistant click and type on that PC? */
  control: ControlState;
  /** Why control was refused or given back, from the hub. */
  controlReason: string | null;
  /** The student's window runs on this same computer (a one-laptop demo). */
  samePc: boolean;
};

type Zoom = "fit" | "100" | "150";
type Button = "left" | "middle" | "right";

type Props = {
  beam: BeamView;
  /** The live picture (beamScreen.ts), null until the first frame. */
  canvas: HTMLCanvasElement | null;
  /** How old the picture is when it appears, in ms, once known. */
  delay: number | null;
  /** The student PC runs a Mercusoar version whose picture cannot be read here. */
  otherVersion: boolean;
  onHint: (text: string) => void;
  onStop: () => void;
  onResolve: () => void;
  onClose: () => void;
  onRequestControl: () => void;
  onStopControl: () => void;
  onInput: (input: BeamInput) => void;
};

/** Pointer moves sent per second while in control (the hub allows more). */
const MOVES_PER_SEC = 30;
const BUTTONS: Record<number, Button> = { 0: "left", 1: "middle", 2: "right" };

/**
 * Beam: a student's screen, live, over the whole window so code is readable.
 * It can be minimized to a live thumbnail in the corner while the assistant
 * uses the queue. With the student's second yes, the assistant's clicks,
 * scrolling and keys on the screen go to that PC (Beam control).
 * Frames are kept in memory for display and never saved.
 */
export default function BeamPanel(props: Props) {
  const { beam, canvas, delay, otherVersion, onHint, onStop, onResolve, onClose, onRequestControl, onStopControl, onInput } = props;
  const [zoom, setZoom] = useState<Zoom>("fit");
  const [hint, setHint] = useState("");
  const [lastHint, setLastHint] = useState<string | null>(null);
  const [minimized, setMinimized] = useState(false);
  const live = beam.state === "viewing";
  const open = beam.state === "asking" || live;
  const controlling = live && beam.control === "on" && !minimized;

  const screenRef = useRef<HTMLDivElement>(null);
  // What this assistant holds down on the student's PC, to let go of it all
  // when control ends or the screen loses focus, so nothing stays stuck.
  const held = useRef({ keys: new Set<string>(), buttons: new Set<Button>(), x: 0.5, y: 0.5 });
  const lastMove = useRef(0);
  // Moves are sent at most MOVES_PER_SEC; the latest one always goes out, so
  // the student's pointer ends where the assistant's pointer stopped.
  const latestMove = useRef<{ x: number; y: number } | null>(null);
  const moveTimer = useRef<number | null>(null);
  const inputRef = useRef(onInput);
  inputRef.current = onInput;

  function releaseAll() {
    const h = held.current;
    h.keys.forEach((code) => inputRef.current({ kind: "key", code, down: false }));
    h.buttons.forEach((button) => inputRef.current({ kind: "button", button, down: false, x: h.x, y: h.y }));
    h.keys.clear();
    h.buttons.clear();
  }

  // Control on: keys go to the screen at once. Control off: let go of everything.
  useEffect(() => {
    if (!controlling) return;
    screenRef.current?.focus();
    return () => {
      if (moveTimer.current !== null) window.clearTimeout(moveTimer.current);
      moveTimer.current = null;
      releaseAll();
    };
  }, [controlling]);

  // The wheel needs a listener that may cancel scrolling (React's is passive).
  useEffect(() => {
    const el = screenRef.current;
    if (!controlling || !el) return;
    function wheel(e: WheelEvent) {
      e.preventDefault();
      // Lines or pages to pixels, then pixels to Windows wheel units (120 a notch).
      const scale = e.deltaMode === 1 ? 40 : e.deltaMode === 2 ? 800 : 1;
      const units = (d: number) => Math.max(-1200, Math.min(1200, Math.round(((d * scale) / 100) * 120)));
      const dx = units(e.deltaX);
      const dy = units(e.deltaY);
      if (dx || dy) inputRef.current({ kind: "wheel", dx, dy });
    }
    el.addEventListener("wheel", wheel, { passive: false });
    return () => el.removeEventListener("wheel", wheel);
  }, [controlling]);

  /** Where the pointer is on the student's screen, as fractions, or null if off it. */
  function at(e: { clientX: number; clientY: number }) {
    const r = canvas?.getBoundingClientRect();
    if (!r || !r.width || !r.height) return null;
    const x = (e.clientX - r.left) / r.width;
    const y = (e.clientY - r.top) / r.height;
    if (x < 0 || x > 1 || y < 0 || y > 1) return null;
    held.current.x = x;
    held.current.y = y;
    return { x, y };
  }

  function mouseMove(e: React.MouseEvent) {
    if (!controlling) return;
    const p = at(e);
    if (!p) return;
    latestMove.current = p;
    if (moveTimer.current !== null) return; // already due; it sends the latest
    const wait = Math.max(0, lastMove.current + 1000 / MOVES_PER_SEC - performance.now());
    moveTimer.current = window.setTimeout(() => {
      moveTimer.current = null;
      lastMove.current = performance.now();
      if (latestMove.current) inputRef.current({ kind: "move", ...latestMove.current });
    }, wait);
  }

  function mouseButton(e: React.MouseEvent, down: boolean) {
    if (!controlling) return;
    const button = BUTTONS[e.button];
    const p = at(e);
    if (!button || !p) return;
    e.preventDefault();
    if (down) {
      held.current.buttons.add(button);
      screenRef.current?.focus();
    } else {
      held.current.buttons.delete(button);
    }
    onInput({ kind: "button", button, down, ...p });
  }

  function key(e: React.KeyboardEvent, down: boolean) {
    if (!controlling || !e.code) return;
    e.preventDefault();
    if (down) held.current.keys.add(e.code);
    else held.current.keys.delete(e.code);
    onInput({ kind: "key", code: e.code, down });
  }

  function sendHint(e: React.FormEvent) {
    e.preventDefault();
    const text = hint.trim();
    if (!text) return;
    onHint(text);
    setLastHint(text);
    setHint("");
  }

  const picture = live && canvas ? <LiveScreen canvas={canvas} label={`Live screen of PC ${beam.pc}`} /> : null;

  if (minimized) {
    return (
      <aside className="beam-mini" aria-label={`Beam of PC ${beam.pc}, minimized`}>
        <p className="beam-mini-head">
          <strong>PC {beam.pc}</strong>
          <span className={`beam-status beam-${beam.state}`}>{statusText(beam)}</span>
        </p>
        <button className="beam-mini-screen" onClick={() => setMinimized(false)} aria-label="Show the screen again">
          {picture ?? <span className="beam-wait">{waitText(beam, otherVersion)}</span>}
        </button>
        <div className="beam-mini-actions">
          <button className="btn-small" onClick={() => setMinimized(false)}>
            Expand
          </button>
          {open ? (
            <button className="btn-small btn-danger" onClick={onStop}>
              Stop
            </button>
          ) : (
            <button className="btn-small" onClick={onClose}>
              Close
            </button>
          )}
        </div>
      </aside>
    );
  }

  return (
    <div className="beam-panel" role="dialog" aria-modal="true" aria-labelledby="beam-title">
      <header className="beam-head">
        <h2 id="beam-title">
          PC {beam.pc}
          {beam.task !== null && <span className="task-tag">Task {beam.task}</span>}
          <span className={`beam-status beam-${controlling ? "control" : beam.state}`}>{statusText(beam)}</span>
          {live && delay !== null && (
            <span className="beam-delay" title="Time from the student's screen to yours">
              {delay} ms delay
            </span>
          )}
        </h2>
        {live && (
          <div className="beam-zoom" role="group" aria-label="Zoom">
            {(["fit", "100", "150"] as Zoom[]).map((z) => (
              <button
                key={z}
                className={`btn-small ${zoom === z ? "btn-amber" : ""}`}
                aria-pressed={zoom === z}
                onClick={() => setZoom(z)}
              >
                {z === "fit" ? "Fit" : `${z}%`}
              </button>
            ))}
          </div>
        )}
        {live &&
          (beam.control === "on" ? (
            <button className="btn-small btn-teal" onClick={onStopControl}>
              Give back control
            </button>
          ) : (
            <button
              className="btn-small"
              onClick={onRequestControl}
              disabled={beam.control === "asking"}
              title="Ask the student to let you click and type on their PC"
            >
              {beam.control === "asking" ? "Asking for control…" : "Request control"}
            </button>
          ))}
        <button className="btn-small" onClick={() => setMinimized(true)} title="Shrink to a corner and use the queue">
          Minimize
        </button>
        {open ? (
          <button className="btn-stop" onClick={onStop}>
            Stop
          </button>
        ) : (
          <button className="btn-small" onClick={onClose} autoFocus>
            Close
          </button>
        )}
      </header>

      {live && controlling && (
        <p className="beam-control-note">
          Your clicks, scrolling and keys go to PC {beam.pc} while the screen has focus. Click the screen to type.
        </p>
      )}
      {live && controlling && beam.samePc && (
        <p className="beam-control-note error" role="note">
          PC {beam.pc} runs on this same computer, so moving over the picture moves your own pointer. Show control with
          the student on another laptop.
        </p>
      )}
      {live && beam.control === "off" && beam.controlReason && (
        <p className="beam-control-note muted">{beam.controlReason}</p>
      )}

      <div
        ref={screenRef}
        className={`beam-screen zoom-${zoom} ${controlling ? "controlling" : ""}`}
        tabIndex={controlling ? 0 : -1}
        aria-label={controlling ? `Screen of PC ${beam.pc}. Keys and clicks go to that PC.` : undefined}
        onMouseMove={mouseMove}
        onMouseDown={(e) => mouseButton(e, true)}
        onMouseUp={(e) => mouseButton(e, false)}
        onMouseLeave={() => {
          // A drag that leaves the picture would otherwise stay pressed.
          const h = held.current;
          h.buttons.forEach((button) => onInput({ kind: "button", button, down: false, x: h.x, y: h.y }));
          h.buttons.clear();
        }}
        onContextMenu={(e) => controlling && e.preventDefault()}
        onKeyDown={(e) => key(e, true)}
        onKeyUp={(e) => key(e, false)}
        onBlur={() => controlling && releaseAll()}
      >
        {picture ?? <p className="beam-wait">{waitText(beam, otherVersion)}</p>}
      </div>

      {live && (
        <form className="beam-hint-form" onSubmit={sendHint}>
          <label htmlFor="beam-hint" className="field-label">
            Hint for the student <span className="muted">(only PC {beam.pc} sees it)</span>
          </label>
          <div className="beam-hint-row">
            <input
              id="beam-hint"
              maxLength={MAX_HINT}
              value={hint}
              onChange={(e) => setHint(e.target.value)}
              placeholder="e.g. Scroll down to line 40 in style.css"
            />
            <span className="char-count">
              {hint.length}/{MAX_HINT}
            </span>
            <button type="submit" className="btn-small btn-amber" disabled={!hint.trim()}>
              Send hint
            </button>
            <button type="button" className="btn-small btn-teal" onClick={onResolve}>
              Resolved
            </button>
          </div>
          {lastHint && <p className="help">Sent: “{lastHint}”</p>}
        </form>
      )}
    </div>
  );
}

/** Puts the live canvas, which lives outside React, in the page. */
function LiveScreen({ canvas, label }: { canvas: HTMLCanvasElement; label: string }) {
  const ref = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    ref.current?.appendChild(canvas);
    return () => canvas.remove();
  }, [canvas]);
  return <span className="beam-live" ref={ref} role="img" aria-label={label} />;
}

function statusText(beam: BeamView) {
  switch (beam.state) {
    case "asking":
      return "Waiting for the student";
    case "viewing":
      return beam.control === "on"
        ? "In control"
        : beam.control === "asking"
          ? "Waiting for control approval"
          : "Viewing";
    case "declined":
      return "Declined";
    case "ended":
      return "Ended";
  }
}

function waitText(beam: BeamView, otherVersion: boolean) {
  switch (beam.state) {
    case "asking":
      return `Asked PC ${beam.pc} to share their screen. Nothing is shown until the student presses Allow.`;
    case "viewing":
      return otherVersion
        ? `PC ${beam.pc} has another version of Mercusoar. Install the same version on both PCs.`
        : "Waiting for the first picture…";
    case "declined":
      return "The student said no. Walk over, or ask again later.";
    case "ended":
      return beam.reason ?? "The Beam ended.";
  }
}
