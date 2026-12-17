import { useEffect, useRef, useState } from "react";
import { Channel, invoke } from "@tauri-apps/api/core";
import { ClientMessage, Hello, HubMessage } from "./protocol";

export type ConnectionStatus = "connecting" | "connected" | "disconnected" | "rejected";

/**
 * What the Rust side reports about one connection (HubEvent in client.rs).
 * Beam screen frames (assistants) come as bare bytes instead.
 */
type HubEvent =
  | { kind: "open" }
  | { kind: "message"; text: string }
  | { kind: "closed"; reason: string | null }; // reason: why it could not connect

/**
 * Keeps one encrypted connection to the hub open.
 * The connection itself lives in Rust (client.rs), because it uses TLS with
 * the hub's session certificate, which the web view's WebSocket would refuse.
 * - Sends `hello` every time it (re)connects, so the hub knows who we are.
 * - Calls `onMessage` for every message the hub sends, and `onFrame` for
 *   every Beam screen frame (assistants viewing a student's screen).
 * - Reconnects every 2 seconds if the connection drops (e.g. hub restarted),
 *   except after a wrong passcode.
 *
 * Pass `address = null` to wait (e.g. while the hub is still starting).
 */
export function useHub(
  address: string | null,
  hello: Hello | null,
  onMessage: (msg: HubMessage) => void,
  onFrame?: (frame: ArrayBuffer) => void,
) {
  const [status, setStatus] = useState<ConnectionStatus>("connecting");
  /** Why the hub refused this window, e.g. "Wrong passcode". */
  const [rejectReason, setRejectReason] = useState("");
  /**
   * Why the last attempt could not connect, e.g. a fingerprint that does not
   * match the lab config. Kept while retrying, cleared once connected.
   */
  const [problem, setProblem] = useState("");
  /** Id of the open connection, null while there is none. */
  const connectionRef = useRef<number | null>(null);

  // Keep the latest callback without reconnecting when it changes.
  const onMessageRef = useRef(onMessage);
  onMessageRef.current = onMessage;
  const onFrameRef = useRef(onFrame);
  onFrameRef.current = onFrame;

  const helloText = hello ? JSON.stringify(hello) : null;

  useEffect(() => {
    if (!address || !helloText) return;
    let stopped = false;
    let retryTimer: number | undefined;
    /** The current connection attempt. Events from older ones are ignored. */
    let attempt: { id: number | null; open: boolean } | null = null;

    function connect() {
      setStatus("connecting");
      const mine = { id: null as number | null, open: false };
      attempt = mine;
      const current = () => !stopped && attempt === mine;

      const events = new Channel<HubEvent | ArrayBuffer>();
      events.onmessage = (event) => {
        if (!current()) return;
        if (event instanceof ArrayBuffer) {
          onFrameRef.current?.(event);
        } else if (event.kind === "open") {
          mine.open = true;
          connectionRef.current = mine.id; // null if the id has not arrived yet
          setStatus("connected");
          setProblem("");
        } else if (event.kind === "message") {
          let msg: HubMessage;
          try {
            msg = JSON.parse(event.text) as HubMessage;
          } catch {
            return; // ignore anything that is not valid JSON
          }
          if (msg.type === "auth_error") {
            stopped = true; // retrying with the same hello is pointless
            connectionRef.current = null;
            setStatus("rejected");
            setRejectReason(msg.message);
          }
          onMessageRef.current(msg);
        } else {
          if (event.reason) setProblem(event.reason);
          retryLater();
        }
      };

      invoke<number>("hub_open", { address, hello: JSON.parse(helloText!), events })
        .then((id) => {
          mine.id = id;
          if (!current()) void invoke("hub_close", { id });
          else if (mine.open) connectionRef.current = id;
        })
        .catch((e) => {
          // e.g. an address that is not IPv4, or a broken lab config
          if (!current()) return;
          setProblem(String(e));
          retryLater();
        });
    }

    function retryLater() {
      connectionRef.current = null;
      setStatus("disconnected");
      retryTimer = window.setTimeout(connect, 2000);
    }

    connect();
    return () => {
      stopped = true;
      window.clearTimeout(retryTimer);
      connectionRef.current = null;
      if (attempt?.id != null) void invoke("hub_close", { id: attempt.id });
    };
  }, [address, helloText]);

  function send(msg: ClientMessage) {
    const id = connectionRef.current;
    if (id !== null) void invoke("hub_send", { id, text: JSON.stringify(msg) });
  }

  /** Id of the open connection (for beam_start), or null. */
  function connectionId() {
    return connectionRef.current;
  }

  return { status, send, rejectReason, problem, connectionId };
}
