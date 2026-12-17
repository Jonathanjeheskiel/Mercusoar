// The "dictionary" of messages between the screens and the hub (hub.rs).
// Field names must match the Rust side exactly.

/** One open help request, as assistants see it. */
export type Flare = {
  id: number;
  pc: number;
  question: string;
  /** The lab task the student is stuck on (1 to 30), if they gave one. */
  task: number | null;
  created_ms: number;
  claimed_by: string | null;
};

/** A student's view of their own Flare. Never contains other students' info. */
export type MyFlare = {
  question: string;
  task: number | null;
  position: number;
  claimed_by: string | null;
};

/** Task numbers a student can pick (logbook::TASKS in Rust). */
export const FIRST_TASK = 1;
export const LAST_TASK = 30;

/** Longest Beam hint an assistant can send (MAX_HINT_LEN in hub.rs). */
export const MAX_HINT = 300;

/** Where an assistant's Beam request stands. */
export type BeamPhase = "asking" | "viewing" | "declined" | "ended";

/** Beam control: whether the assistant may click and type on the student's PC. */
export type ControlState = "off" | "asking" | "on";

/**
 * One mouse or keyboard event for the controlled PC (Input in control.rs).
 * x and y are fractions (0 to 1) of the shared screen. Wheel: 120 is one
 * notch, positive dy scrolls down. Key codes are KeyboardEvent.code values.
 */
export type BeamInput =
  | { kind: "move"; x: number; y: number }
  | { kind: "button"; button: "left" | "right" | "middle"; down: boolean; x: number; y: number }
  | { kind: "wheel"; dx: number; dy: number }
  | { kind: "key"; code: string; down: boolean };

/** Messages the hub sends to us. */
export type HubMessage =
  | { type: "state"; now_ms: number; flares: Flare[]; online: number[] } // assistants only
  | { type: "my_flare"; flare: MyFlare | null } // students only
  | { type: "resolved" } // students: your Flare was answered
  | { type: "auth_ok" }
  | { type: "auth_error"; message: string }
  // Beam, students: an assistant asks to see this screen; a hint; it ended.
  | { type: "beam_ask"; assistant: string }
  | { type: "beam_hint"; text: string }
  | { type: "beam_end"; reason: string }
  // Beam control, students: an assistant asks to control this PC; it ended.
  | { type: "beam_control_ask"; assistant: string }
  | { type: "beam_control_end"; reason: string }
  // Beam, assistants: where my request for Flare `id` stands.
  | { type: "beam_state"; id: number; state: BeamPhase; reason: string | null }
  // Beam control, assistants: where my request to control Flare `id`'s PC stands.
  // same_pc: the student window runs on this same computer (a one-laptop demo).
  | { type: "beam_control"; id: number; state: ControlState; reason: string | null; same_pc?: boolean };

/**
 * Who this window is. The connection in Rust (client.rs) uses it once after
 * connecting. For assistants it runs a SPAKE2 login with the passcode; the
 * passcode itself never leaves this PC.
 */
export type Hello =
  | { type: "hello_student"; pc: number }
  | { type: "hello_assistant"; name: string; passcode: string };

/** Messages we send to the hub. */
export type ClientMessage =
  | { type: "flare"; question: string; task?: number }
  | { type: "cancel" }
  | { type: "claim"; id: number }
  | { type: "release"; id: number }
  | { type: "resolve"; id: number }
  | { type: "projected"; id: number } // shown at the front; counted in the Logbook
  // Beam (assistants): ask to see the screen of a Flare I claimed, send a hint, stop.
  | { type: "beam_request"; id: number }
  | { type: "beam_hint"; id: number; text: string }
  // Beam (students): answer the request; stop sharing.
  | { type: "beam_answer"; allow: boolean }
  | { type: "beam_stop"; id?: number }
  // Beam control (assistants): ask to control, send input. (Students): answer.
  // Either side gives control back with beam_control_stop.
  | { type: "beam_control_request"; id: number }
  | { type: "beam_control_answer"; allow: boolean }
  | { type: "beam_control_stop"; id?: number }
  | { type: "beam_input"; id: number; input: BeamInput }
  // Beam (assistants): frame `seq` is drawn, or (full) one is missing. The
  // student PC waits for this before it sends more (beamScreen.ts, beam.rs).
  | { type: "beam_ack"; id: number; seq: number; full: boolean };
