import { useEffect, useId, useRef } from "react";

type Props = {
  /** What will happen, in one short question. */
  question: string;
  /** What the person loses, so they can decide. */
  detail?: string;
  confirmLabel: string;
  keepLabel: string;
  onConfirm: () => void;
  onKeep: () => void;
  size?: "small" | "normal";
};

/**
 * Error prevention for actions that can't be undone (Nielsen heuristic 5).
 * Replaces the button in place instead of opening a window, so the person keeps
 * their context. Focus lands on the safe choice and Escape keeps things as they were,
 * so a double click or a stray Enter never confirms by accident.
 */
export default function ConfirmInline(p: Props) {
  const keepRef = useRef<HTMLButtonElement>(null);
  const id = useId();

  useEffect(() => {
    keepRef.current?.focus();
  }, []);

  const btn = p.size === "small" ? "btn-small" : "btn-secondary";
  return (
    <div
      className={`confirm-inline ${p.size === "small" ? "confirm-small" : ""}`}
      role="alertdialog"
      aria-labelledby={`${id}-q`}
      aria-describedby={p.detail ? `${id}-d` : undefined}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.stopPropagation();
          p.onKeep();
        }
      }}
    >
      <p className="confirm-q" id={`${id}-q`}>{p.question}</p>
      {p.detail && <p className="confirm-d" id={`${id}-d`}>{p.detail}</p>}
      <div className="confirm-actions">
        <button ref={keepRef} className={btn} onClick={p.onKeep}>
          {p.keepLabel}
        </button>
        <button className={`${btn} btn-danger`} onClick={p.onConfirm}>
          {p.confirmLabel}
        </button>
      </div>
    </div>
  );
}
