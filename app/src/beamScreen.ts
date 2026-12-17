import { useMemo, useRef, useState } from "react";

// Draws the student's screen from the frames of beam.rs, which describes their
// format. A frame holds only the parts of the screen that changed, so every
// frame has to be drawn, in order, over the ones before it.

const FORMAT = 2;
const HEADER_BYTES = 13;
const PART_BYTES = 12;
// beam.rs never sends more. A tampered student app could otherwise ask for a
// canvas of many gigabytes and freeze this window.
const MAX_WIDTH = 1920;
const MAX_HEIGHT = 8192;

type Part = { x: number; y: number; w: number; h: number; jpeg: Blob };
type Frame = { full: boolean; seq: number; delay: number; w: number; h: number; parts: Part[] };

/** Read one frame, or null if it makes no sense (e.g. another Mercusoar version). */
export function readFrame(data: ArrayBuffer): Frame | null {
  if (data.byteLength < HEADER_BYTES) return null;
  const v = new DataView(data);
  if (v.getUint8(0) !== FORMAT) return null;
  const w = v.getUint16(8, true);
  const h = v.getUint16(10, true);
  const count = v.getUint8(12);
  let at = HEADER_BYTES + PART_BYTES * count;
  if (!w || !h || w > MAX_WIDTH || h > MAX_HEIGHT || data.byteLength < at) return null;
  const parts: Part[] = [];
  for (let i = 0; i < count; i++) {
    const p = HEADER_BYTES + PART_BYTES * i;
    const [x, y, pw, ph] = [0, 2, 4, 6].map((o) => v.getUint16(p + o, true));
    const size = v.getUint32(p + 8, true);
    if (x + pw > w || y + ph > h || at + size > data.byteLength) return null;
    parts.push({ x, y, w: pw, h: ph, jpeg: new Blob([new Uint8Array(data, at, size)], { type: "image/jpeg" }) });
    at += size;
  }
  return { full: v.getUint8(1) === 1, seq: v.getUint32(2, true), delay: v.getUint16(6, true), w, h, parts };
}

/** Frame `seq` is drawn; or, with `full`, one is missing and all of it is needed again. */
export type Confirm = (seq: number, full: boolean) => void;

/**
 * The live picture of one Beam. It is one canvas outside React, so a frame
 * costs no re-render, and the picture survives minimizing and expanding.
 */
export function useBeamScreen() {
  /** True once there is a picture to show. */
  const [ready, setReady] = useState(false);
  /** Capture on the student PC until drawn here, in ms. Updated once a second. */
  const [delay, setDelay] = useState<number | null>(null);
  /** True if the student PC sends frames this version cannot read. */
  const [otherVersion, setOtherVersion] = useState(false);
  const canvas = useMemo(() => document.createElement("canvas"), []);
  const state = useRef({ lastSeq: null as number | null, run: 0, queue: Promise.resolve(), delayAt: 0 });

  async function draw(data: ArrayBuffer, run: number, confirm: Confirm) {
    const s = state.current;
    const frame = readFrame(data);
    if (run !== s.run) return;
    if (!frame) {
      setOtherVersion(true);
      return;
    }
    if (!frame.full && (s.lastSeq === null || frame.seq !== s.lastSeq + 1)) {
      confirm(frame.seq, true);
      return;
    }
    let pictures: ImageBitmap[];
    try {
      pictures = await Promise.all(frame.parts.map((p) => createImageBitmap(p.jpeg)));
    } catch {
      if (run === s.run) confirm(frame.seq, true); // a damaged picture
      return;
    }
    if (run === s.run) {
      if (canvas.width !== frame.w || canvas.height !== frame.h) {
        canvas.width = frame.w;
        canvas.height = frame.h;
      }
      const ctx = canvas.getContext("2d", { alpha: false });
      frame.parts.forEach((p, i) => ctx?.drawImage(pictures[i], p.x, p.y, p.w, p.h));
      s.lastSeq = frame.seq;
      confirm(frame.seq, false);
      setReady(true);
      const now = performance.now();
      if (frame.delay > 0 && now - s.delayAt >= 1000) {
        s.delayAt = now;
        setDelay(frame.delay);
      }
    }
    pictures.forEach((p) => p.close());
  }

  /** Draw one frame after the ones before it, then confirm it. */
  function push(data: ArrayBuffer, confirm: Confirm) {
    const s = state.current;
    const run = s.run;
    s.queue = s.queue.then(() => draw(data, run, confirm)).catch(() => undefined);
  }

  /** Forget the picture (the Beam ended, or a new one starts). */
  function reset() {
    const s = state.current;
    s.run += 1; // frames still being decoded belong to the old Beam
    s.lastSeq = null;
    s.delayAt = 0;
    canvas.width = 1;
    canvas.height = 1;
    setReady(false);
    setDelay(null);
    setOtherVersion(false);
  }

  return { canvas, ready, delay, otherVersion, push, reset };
}
