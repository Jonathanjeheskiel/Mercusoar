import { useState } from "react";
import { BeamPhase, MAX_HINT } from "../protocol";

/** The Beam this assistant asked for, as the assistant screen keeps it. */
export type BeamView = {
  /** Flare id. */
  id: number;
  pc: number;
  task: number | null;
  state: BeamPhase;
  /** Why it ended or was refused, from the hub. */
  reason: string | null;
};

type Zoom = "fit" | "100" | "150";

type Props = {
  beam: BeamView;
  /** Latest screen frame, base64 JPEG. */
  frame: string | null;
  onHint: (text: string) => void;
  onStop: () => void;
  onResolve: () => void;
  onClose: () => void;
};

/**
 * Beam: a student's screen, live, over the whole window so code is readable.
 * View only. Frames are kept in memory for display and never saved.
 */
export default function BeamPanel({ beam, frame, onHint, onStop, onResolve, onClose }: Props) {
  const [zoom, setZoom] = useState<Zoom>("fit");
  const [hint, setHint] = useState("");
  const [lastHint, setLastHint] = useState<string | null>(null);
  const live = beam.state === "viewing";
  const open = beam.state === "asking" || live;

  function sendHint(e: React.FormEvent) {
    e.preventDefault();
    const text = hint.trim();
    if (!text) return;
    onHint(text);
    setLastHint(text);
    setHint("");
  }

  return (
    <div className="beam-panel" role="dialog" aria-modal="true" aria-labelledby="beam-title">
      <header className="beam-head">
        <h2 id="beam-title">
          PC {beam.pc}
          {beam.task !== null && <span className="task-tag">Task {beam.task}</span>}
          <span className={`beam-status beam-${beam.state}`}>{statusText(beam)}</span>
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

      <div className={`beam-screen zoom-${zoom}`}>
        {live && frame ? (
          <img src={`data:image/jpeg;base64,${frame}`} alt={`Live screen of PC ${beam.pc}`} />
        ) : (
          <p className="beam-wait">{waitText(beam)}</p>
        )}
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

function statusText(beam: BeamView) {
  switch (beam.state) {
    case "asking":
      return "Waiting for the student";
    case "viewing":
      return "Viewing";
    case "declined":
      return "Declined";
    case "ended":
      return "Ended";
  }
}

function waitText(beam: BeamView) {
  switch (beam.state) {
    case "asking":
      return `Asked PC ${beam.pc} to share their screen. Nothing is shown until the student presses Allow.`;
    case "viewing":
      return "Waiting for the first picture…";
    case "declined":
      return "The student said no. Walk over, or ask again later.";
    case "ended":
      return beam.reason ?? "The Beam ended.";
  }
}
