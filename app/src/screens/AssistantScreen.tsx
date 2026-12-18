import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import ConfirmInline from "../components/ConfirmInline";
import ConnectionBadge from "../components/ConnectionBadge";
import LabChart from "../components/LabChart";
import Logo from "../components/Logo";
import BeamPanel, { BeamView } from "../components/BeamPanel";
import { useBeamScreen } from "../beamScreen";
import ProjectorView from "../components/ProjectorView";
import { Flare, HubMessage } from "../protocol";
import { Seat } from "../types";
import { useHub } from "../useHub";

type Props = {
  seat: Seat;
  hostHub: boolean;
  hubAddress: string;
  passcode: string;
  onExit: () => void;
};

type HubInfo = { address: string; passcode: string; fingerprint: string; logbook_error: string | null };
/** Result of export_logbook in lib.rs. */
type LogbookExport = { path: string; flares: number };

export default function AssistantScreen({ seat, hostHub, hubAddress, passcode, onExit }: Props) {
  // When this PC hosts the hub, start it first and use its passcode.
  const [hubInfo, setHubInfo] = useState<HubInfo | null>(null);
  const [hubError, setHubError] = useState("");
  const [showPasscode, setShowPasscode] = useState(false);
  const [copied, setCopied] = useState(false);
  // Logbook export (hub PC only)
  const [exported, setExported] = useState<LogbookExport | null>(null);
  const [exportError, setExportError] = useState("");
  const [exporting, setExporting] = useState(false);

  function exportLogbook() {
    setExporting(true);
    setExportError("");
    invoke<LogbookExport>("export_logbook")
      .then(setExported)
      .catch((e) => {
        setExported(null);
        setExportError(`Could not export: ${e}`);
      })
      .finally(() => setExporting(false));
  }

  /** Opens the file that was just exported, or its folder. */
  function openExport(inFolder: boolean) {
    setExportError("");
    invoke("open_export", { inFolder }).catch((e) => setExportError(String(e)));
  }

  function copyFingerprint(text: string) {
    navigator.clipboard
      .writeText(text)
      .then(() => setCopied(true))
      .catch(() => setCopied(false)); // the text stays selectable by hand
  }

  // Simulated students for a demo or pitch (hub PC only): their PCs.
  const [demoPcs, setDemoPcs] = useState<number[]>([]);
  const [demoError, setDemoError] = useState("");

  function addDemoStudents() {
    setDemoError("");
    // Keep away from real students who are online or have a Flare.
    const avoid = [...new Set([...online, ...flares.map((f) => f.pc)])].filter((pc) => !demoPcs.includes(pc));
    invoke<number[]>("demo_start", { count: 5, avoid })
      .then(setDemoPcs)
      .catch((e) => setDemoError(String(e)));
  }

  function removeDemoStudents() {
    setDemoError("");
    invoke("demo_stop")
      .then(() => setDemoPcs([]))
      .catch((e) => setDemoError(String(e)));
  }

  useEffect(() => {
    if (!hostHub) return;
    invoke<number[]>("demo_pcs").then(setDemoPcs).catch(() => undefined);
    invoke<HubInfo>("start_hub")
      .then(setHubInfo)
      .catch((e) => setHubError(String(e)));
  }, [hostHub]);

  const address = hostHub ? (hubInfo ? "127.0.0.1" : null) : hubAddress;
  const code = hostHub ? (hubInfo?.passcode ?? "") : passcode;

  // Hub data
  const [flares, setFlares] = useState<Flare[]>([]);
  const [online, setOnline] = useState<number[]>([]);
  const clockOffset = useRef(0); // hub clock minus our clock, for fair wait times

  // Beam: the student screen this assistant asked to see, and its live picture.
  const [beam, setBeam] = useState<BeamView | null>(null);
  const beamScreen = useBeamScreen();

  function onMessage(msg: HubMessage) {
    if (msg.type === "state") {
      setFlares(msg.flares);
      setOnline(msg.online);
      clockOffset.current = msg.now_ms - Date.now();
    }
    if (msg.type === "beam_state") {
      setBeam((b) =>
        b && b.id === msg.id
          ? { ...b, state: msg.state, reason: msg.reason, ...(msg.state !== "viewing" && { control: "off" as const }) }
          : b,
      );
      if (msg.state !== "viewing") beamScreen.reset();
    }
    if (msg.type === "beam_control") {
      setBeam((b) =>
        b && b.id === msg.id
          ? { ...b, control: msg.state, controlReason: msg.reason, samePc: msg.same_pc ?? false }
          : b,
      );
    }
  }

  function onFrame(frame: ArrayBuffer) {
    if (!beam) return;
    const id = beam.id;
    beamScreen.push(frame, (seq, full) => send({ type: "beam_ack", id, seq, full }));
  }

  const { status, send, rejectReason, problem, connectionId } = useHub(
    address,
    code ? { type: "hello_assistant", name: seat, passcode: code } : null,
    onMessage,
    onFrame,
  );

  // The hub ends a Beam when this window's connection drops.
  useEffect(() => {
    if (status !== "connected") {
      setBeam((b) =>
        b && (b.state === "asking" || b.state === "viewing")
          ? { ...b, state: "ended", reason: "The connection to the hub was lost.", control: "off" }
          : b,
      );
      beamScreen.reset();
    }
  }, [status]);

  const beamActive = beam !== null && (beam.state === "asking" || beam.state === "viewing");

  function startBeam(f: Flare) {
    beamScreen.reset();
    setBeam({ id: f.id, pc: f.pc, task: f.task, state: "asking", reason: null, control: "off", controlReason: null, samePc: false });
    send({ type: "beam_request", id: f.id });
  }

  // Re-render every second so wait times count up.
  const [, setTick] = useState(0);
  useEffect(() => {
    const t = window.setInterval(() => setTick((n) => n + 1), 1000);
    return () => window.clearInterval(t);
  }, []);
  const hubNow = Date.now() + clockOffset.current;

  // `at` changes on every click, so clicking the same seat again scrolls again.
  const [selected, setSelected] = useState<{ id: number; at: number } | null>(null);
  const [projected, setProjected] = useState<string | null>(null);

  const waiting = flares.filter((f) => f.claimed_by === null).length;

  return (
    <main className="screen">
      <header className="topbar">
        <span className="brand-small">
          <Logo size={24} /> Mercusoar
        </span>
        <span className="topbar-right">
          <span className="pc-pill">{seat} assistant</span>
          <ConnectionBadge status={status} />
          <button className="btn-link" onClick={onExit}>Exit</button>
        </span>
      </header>

      {hubError && (
        <p className="banner banner-error" role="alert">Could not start the hub: {hubError}</p>
      )}
      {problem && status !== "connected" && status !== "rejected" && (
        <p className="banner banner-error" role="alert">
          Can't connect to the hub: {problem}
        </p>
      )}
      {status === "rejected" && (
        <p className="banner banner-error" role="alert">
          Could not log in: {rejectReason || "wrong passcode"}. Exit and type the passcode shown on the front
          assistant's screen.
        </p>
      )}

      {hubInfo && (
        <div className="hub-strip">
          <span>
            Hub address <strong className="mono">{hubInfo.address.split(":")[0]}</strong>
          </span>
          <span>
            Assistant passcode{" "}
            <strong className="mono">{showPasscode ? hubInfo.passcode : "•••-•••"}</strong>
            <button className="btn-link" onClick={() => setShowPasscode((s) => !s)}>
              {showPasscode ? "Hide" : "Show"}
            </button>
          </span>
          <span className="muted">Only give the passcode to the other lab assistant.</span>
          <details className="hub-fingerprint">
            <summary>Hub fingerprint for the lab config</summary>
            <p>
              <code className="mono fingerprint">{hubInfo.fingerprint}</code>
              <button className="btn-link" onClick={() => copyFingerprint(hubInfo.fingerprint)}>
                {copied ? "Copied" : "Copy"}
              </button>
            </p>
            <p className="muted">
              Put this in <code>hub_fingerprint</code> in every lab PC's config, so they only connect to this hub. It
              stays the same as long as this PC keeps its hub key.
            </p>
          </details>
          <div className="logbook-strip">
            {hubInfo.logbook_error ? (
              <span className="error">Logbook is off: {hubInfo.logbook_error}. Flares still work.</span>
            ) : (
              <span className="muted">Logbook on: every Flare is recorded on this PC.</span>
            )}
            <button className="btn-small" onClick={exportLogbook} disabled={exporting}>
              {exporting ? "Exporting…" : "Export Logbook (CSV)"}
            </button>
            {exported && (
              <>
                <span title={exported.path}>
                  Saved {exported.flares} Flare{exported.flares === 1 ? "" : "s"} in Documents\Mercusoar
                </span>
                <button className="btn-small" onClick={() => openExport(false)}>
                  Open file
                </button>
                <button className="btn-small" onClick={() => openExport(true)}>
                  Show in folder
                </button>
              </>
            )}
            {exportError && <span className="error">{exportError}</span>}
          </div>
          <div className="logbook-strip">
            {demoPcs.length > 0 ? (
              <>
                <span>
                  Simulated students on PC {demoPcs.slice().sort((a, b) => a - b).join(", ")}{" "}
                  <span className="muted">(test data, also in the Logbook)</span>
                </span>
                <button className="btn-small" onClick={addDemoStudents} disabled={demoPcs.length >= 12}>
                  Add 5 more
                </button>
                <button className="btn-small" onClick={removeDemoStudents}>
                  Remove simulated students
                </button>
              </>
            ) : (
              <>
                <span className="muted">For a demo: fill the lab with simulated students that send Flares.</span>
                <button className="btn-small" onClick={addDemoStudents}>
                  Add 5 simulated students
                </button>
              </>
            )}
            {demoError && <span className="error">{demoError}</span>}
          </div>
        </div>
      )}

      <div className="assistant-layout">
        <section className="card" aria-labelledby="chart-title">
          <h2 id="chart-title">Lab Chart</h2>
          <LabChart flares={flares} online={online} onSelect={(id) => setSelected({ id, at: Date.now() })} />
        </section>

        <section className="card queue-card" aria-labelledby="queue-title">
          <h2 id="queue-title">
            Queue <span className="muted">{flares.length} open · {waiting} waiting</span>
          </h2>
          {flares.length === 0 ? (
            <p className="empty">No Flares right now. Calm seas.</p>
          ) : (
            <ol className="queue">
              {flares.map((f, i) => (
                <QueueItem
                  key={f.id}
                  flare={f}
                  position={i + 1}
                  waitMs={hubNow - f.created_ms}
                  mySeat={seat}
                  selectKey={selected?.id === f.id ? selected.at : null}
                  onClaim={() => send({ type: "claim", id: f.id })}
                  onRelease={() => send({ type: "release", id: f.id })}
                  onResolve={() => send({ type: "resolve", id: f.id })}
                  canBeam={!beamActive && online.includes(f.pc)}
                  onBeam={() => startBeam(f)}
                  onProject={() => {
                    send({ type: "projected", id: f.id });
                    setProjected(f.question);
                  }}
                />
              ))}
            </ol>
          )}
        </section>
      </div>

      {projected !== null && (
        <ProjectorView question={projected} onClose={() => setProjected(null)} />
      )}
      {beam !== null && (
        <BeamPanel
          beam={beam}
          canvas={beamScreen.ready ? beamScreen.canvas : null}
          delay={beamScreen.delay}
          otherVersion={beamScreen.otherVersion}
          onHint={(text) => send({ type: "beam_hint", id: beam.id, text })}
          onStop={() => send({ type: "beam_stop", id: beam.id })}
          onResolve={() => send({ type: "resolve", id: beam.id })}
          onRequestControl={() => {
            setBeam({ ...beam, controlReason: null });
            send({ type: "beam_control_request", id: beam.id });
          }}
          onStopControl={() => send({ type: "beam_control_stop", id: beam.id })}
          connectionId={connectionId}
          onInput={(input) => send({ type: "beam_input", id: beam.id, input })}
          onClose={() => {
            setBeam(null);
            beamScreen.reset();
          }}
        />
      )}
    </main>
  );
}

function formatWait(ms: number) {
  const s = Math.max(0, Math.floor(ms / 1000));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

type ItemProps = {
  flare: Flare;
  position: number;
  waitMs: number;
  mySeat: Seat;
  /** Set when this item was picked on the Lab Chart; changes on every pick. */
  selectKey: number | null;
  onClaim: () => void;
  onRelease: () => void;
  onResolve: () => void;
  onProject: () => void;
  /** False while another Beam is on, or when the PC is offline. */
  canBeam: boolean;
  onBeam: () => void;
};

function QueueItem(p: ItemProps) {
  const { flare } = p;
  const mine = flare.claimed_by === p.mySeat;
  const other = flare.claimed_by !== null && !mine;
  const ref = useRef<HTMLLIElement>(null);
  const [confirmRelease, setConfirmRelease] = useState(false);
  // If the Flare stops being ours (resolved elsewhere, cancelled), drop the question.
  useEffect(() => {
    if (!mine) setConfirmRelease(false);
  }, [mine]);

  // Clicking a seat on the Lab Chart scrolls to its queue entry.
  useEffect(() => {
    if (p.selectKey !== null) ref.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
  }, [p.selectKey]);

  return (
    <li ref={ref} className={`queue-item ${p.selectKey !== null ? "selected" : ""} ${flare.claimed_by ? "claimed" : ""}`}>
      <div className="queue-head">
        <span className="queue-pos">#{p.position}</span>
        <span className="queue-pc">PC {flare.pc}</span>
        {flare.task !== null && <span className="task-tag">Task {flare.task}</span>}
        <span className="queue-wait" title="Waiting time">{formatWait(p.waitMs)}</span>
        {flare.claimed_by && <span className="queue-claim">{mine ? "You" : flare.claimed_by}</span>}
      </div>
      <p className={flare.question ? "queue-question" : "queue-question muted"}>
        {flare.question || "No question typed"}
      </p>
      <div className="queue-actions">
        {flare.claimed_by === null && (
          <button className="btn-small btn-amber" onClick={p.onClaim}>I'll take it</button>
        )}
        {mine && confirmRelease && (
          <ConfirmInline
            size="small"
            question={`Release PC ${flare.pc}?`}
            detail="It goes back to the queue in the same place, and the student sees they're waiting again."
            keepLabel="Keep helping"
            confirmLabel="Release"
            onKeep={() => setConfirmRelease(false)}
            onConfirm={() => {
              setConfirmRelease(false);
              p.onRelease();
            }}
          />
        )}
        {mine && !confirmRelease && (
          <>
            <button className="btn-small btn-teal" onClick={p.onResolve}>Resolved</button>
            <button className="btn-small" onClick={() => setConfirmRelease(true)}>Release</button>
            <button
              className="btn-small"
              onClick={p.onBeam}
              disabled={!p.canBeam}
              title="Ask the student to share their screen with you"
            >
              See screen
            </button>
          </>
        )}
        {other && <span className="muted small">Taken by the {flare.claimed_by} assistant</span>}
        {flare.question && (
          <button className="btn-small" onClick={p.onProject}>Explain at the front</button>
        )}
      </div>
    </li>
  );
}
