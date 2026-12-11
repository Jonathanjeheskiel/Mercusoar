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
  // Beam, assistants: where my request for Flare `id` stands.
  | { type: "beam_state"; id: number; state: BeamPhase; reason: string | null };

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
  | { type: "beam_stop"; id?: number };
