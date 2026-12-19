// Server backdrop: soft blobs in a server icon's colours, drawn behind the panels while that
// server is open (components/LavaBackdrop.tsx draws them). Opening a server, its blobs burst
// out of its rail button and drift in the middle of the window like a lava lamp; leaving, they
// are pulled back into the button. This file is the pure part: the saved setting, the palette
// and where every blob is at a given time. Storage is passed in for the tests.

import type { WidthStore } from "./panelWidth";

// ------------------------------------------------------------------ setting

/** Off, soft blurred blobs (the default), or dithered pixel art. */
export type Backdrop = "off" | "blur" | "pixel";

export const BACKDROP_KEY = "tincan.backdrop";

/** Settings > Appearance order. */
export const BACKDROPS: readonly Backdrop[] = ["off", "blur", "pixel"];

/** The saved backdrop; anything else is Blur, the default. */
export function parseBackdrop(raw: string | null): Backdrop {
  return raw === "off" || raw === "pixel" ? raw : "blur";
}

/** Reads the saved backdrop. Missing or throwing storage gives Blur. */
export function loadBackdrop(store: WidthStore | undefined): Backdrop {
  if (!store) return "blur";
  try {
    return parseBackdrop(store.getItem(BACKDROP_KEY));
  } catch {
    return "blur";
  }
}

/** Saves the backdrop; Blur, the default, is saved as no value. */
export function saveBackdrop(store: WidthStore | undefined, backdrop: Backdrop): void {
  if (!store) return;
  try {
    if (backdrop === "blur") store.removeItem(BACKDROP_KEY);
    else store.setItem(BACKDROP_KEY, backdrop);
  } catch {
    // Storage full or blocked: the choice still applies for this session.
  }
}

// ------------------------------------------------------------------ palette

/** 0 to 255 per channel. */
export type Rgb = readonly [number, number, number];

/** Blobs per server, and colours per palette: the biggest blob takes the first colour. */
export const BLOBS = 3;

const HUE_BUCKETS = 24;
/** Below this share of opaque pixels with colour, the icon counts as black and white. */
const MIN_CHROMA_SHARE = 0.04;
/** A second or third hue must weigh at least this share of the first to be used. */
const MIN_HUE_SHARE = 0.08;

function rgbToHsl(r: number, g: number, b: number): [number, number, number] {
  const rn = r / 255;
  const gn = g / 255;
  const bn = b / 255;
  const max = Math.max(rn, gn, bn);
  const min = Math.min(rn, gn, bn);
  const l = (max + min) / 2;
  const d = max - min;
  if (d === 0) return [0, 0, l];
  const s = d / (1 - Math.abs(2 * l - 1));
  let h: number;
  if (max === rn) h = ((gn - bn) / d + 6) % 6;
  else if (max === gn) h = (bn - rn) / d + 2;
  else h = (rn - gn) / d + 4;
  return [h / 6, s, l];
}

function hslToRgb(h: number, s: number, l: number): Rgb {
  const hh = (((h % 1) + 1) % 1) * 6;
  const c = (1 - Math.abs(2 * l - 1)) * s;
  const x = c * (1 - Math.abs((hh % 2) - 1));
  const m = l - c / 2;
  const [r, g, b] =
    hh < 1 ? [c, x, 0] : hh < 2 ? [x, c, 0] : hh < 3 ? [0, c, x] : hh < 4 ? [0, x, c] : hh < 5 ? [x, 0, c] : [c, 0, x];
  return [Math.round((r + m) * 255), Math.round((g + m) * 255), Math.round((b + m) * 255)];
}

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

/** Strong enough to show through the panels, never neon or muddy. */
export function liftColour([r, g, b]: Rgb): Rgb {
  const [h, s, l] = rgbToHsl(r, g, b);
  return hslToRgb(h, clamp(s, 0.5, 0.88), clamp(l, 0.48, 0.64));
}

/**
 * Three colours for the blobs from an image's RGBA bytes: its strongest hues, most used
 * first. An icon with one hue gets two neighbours of it; a black and white icon gets three
 * greys. Null when every pixel is transparent.
 */
export function paletteFromPixels(data: ArrayLike<number>): Rgb[] | null {
  const weight = new Float64Array(HUE_BUCKETS);
  const sumR = new Float64Array(HUE_BUCKETS);
  const sumG = new Float64Array(HUE_BUCKETS);
  const sumB = new Float64Array(HUE_BUCKETS);
  let opaque = 0;
  let chromatic = 0;
  let greyR = 0;
  let greyG = 0;
  let greyB = 0;
  for (let i = 0; i + 3 < data.length; i += 4) {
    if ((data[i + 3] as number) < 128) continue;
    opaque++;
    const r = data[i] as number;
    const g = data[i + 1] as number;
    const b = data[i + 2] as number;
    const [h, s, l] = rgbToHsl(r, g, b);
    if (s < 0.2 || l < 0.1 || l > 0.92) {
      greyR += r;
      greyG += g;
      greyB += b;
      continue;
    }
    chromatic++;
    const k = Math.min(HUE_BUCKETS - 1, Math.floor(h * HUE_BUCKETS));
    // vivid mid tones count most
    const w = s * (1 - Math.abs(l - 0.5));
    weight[k] += w;
    sumR[k] += r * w;
    sumG[k] += g * w;
    sumB[k] += b * w;
  }
  if (opaque === 0) return null;

  if (chromatic < opaque * MIN_CHROMA_SHARE) {
    const n = opaque - chromatic;
    const [h, s] = rgbToHsl(greyR / n, greyG / n, greyB / n);
    const tint = Math.min(s, 0.08);
    return [hslToRgb(h, tint, 0.72), hslToRgb(h, tint, 0.56), hslToRgb(h, tint, 0.44)];
  }

  const at = (k: number) => (k + HUE_BUCKETS) % HUE_BUCKETS;
  const near = (k: number) => [at(k - 1), k, at(k + 1)];
  const taken = new Uint8Array(HUE_BUCKETS);
  const picks: Rgb[] = [];
  let first = 0;
  while (picks.length < BLOBS) {
    let best = -1;
    let bestW = 0;
    for (let k = 0; k < HUE_BUCKETS; k++) {
      if (taken[k]) continue;
      const w = near(k).reduce((sum, j) => sum + (weight[j] as number), 0);
      if (w > bestW) {
        best = k;
        bestW = w;
      }
    }
    if (best < 0 || (picks.length > 0 && bestW < first * MIN_HUE_SHARE)) break;
    if (picks.length === 0) first = bestW;
    let w = 0;
    let r = 0;
    let g = 0;
    let b = 0;
    for (const j of near(best)) {
      w += weight[j] as number;
      r += sumR[j] as number;
      g += sumG[j] as number;
      b += sumB[j] as number;
    }
    picks.push(liftColour([r / w, g / w, b / w]));
    for (let d = -2; d <= 2; d++) taken[at(best + d)] = 1;
  }

  // One or two hues: fill with neighbours of the main one.
  const [h0, s0, l0] = rgbToHsl(...(picks[0] as Rgb));
  const fill: [number, number][] = [
    [0.07, 0.08],
    [-0.07, -0.08],
  ];
  for (let i = 0; picks.length < BLOBS; i++) {
    const [dh, dl] = fill[i] as [number, number];
    picks.push(hslToRgb(h0 + dh, s0, clamp(l0 + dl, 0.4, 0.66)));
  }
  return picks;
}

/** A server's own string hash, for its colours without an icon and its drift. */
export function seedOf(id: string): number {
  let h = 2166136261;
  for (let i = 0; i < id.length; i++) {
    h ^= id.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}

/** Colours for a server with no icon: three neighbouring hues picked from its id. */
export function paletteFromId(id: string): Rgb[] {
  const h = (seedOf(id) % 360) / 360;
  return [hslToRgb(h, 0.6, 0.52), hslToRgb(h + 0.1, 0.58, 0.48), hslToRgb(h - 0.11, 0.55, 0.56)];
}

// ------------------------------------------------------------------ scene

export interface Point {
  x: number;
  y: number;
}

export interface Size {
  w: number;
  h: number;
}

/** One blob at one moment, in CSS px of the window. */
export interface BlobState {
  x: number;
  y: number;
  /** Radius; the blob fades out past it. */
  r: number;
  /** Rotation of its long axis, in radians. */
  angle: number;
  /** Long axis over short axis, 1 or more. */
  aspect: number;
  /** 0 to 1. */
  alpha: number;
}

export interface DrawnBlob extends BlobState {
  colour: Rgb;
}

/** One server's blobs, from their burst until they are pulled back in. */
export interface Group {
  serverId: string;
  palette: readonly Rgb[];
  /** The rail button they burst out of. */
  origin: Point;
  /** The rail button they go back into once the server is left. */
  sink: Point;
  seed: number;
  /** When the burst starts, in ms (performance.now). */
  bornAt: number;
  /** When the pull back started; null while the server is open. */
  leftAt: number | null;
}

/** The burst, per blob. */
export const BURST_MS = 1700;
/** Each later blob bursts this much after the one before. */
export const BURST_STAGGER_MS = 150;
/** The pull back, per blob. */
export const SUCK_MS = 650;
export const SUCK_STAGGER_MS = 60;
/** Switching servers, the new burst starts this long after the old pull back. */
export const SWAP_DELAY_MS = 320;
/** Under reduced motion the blobs never move: they fade in and out over this. */
export const FADE_MS = 300;
/** Groups kept at once (rapid clicks through the rail); the oldest leaving ones go first. */
export const MAX_GROUPS = 4;
export const MAX_BLOBS = MAX_GROUPS * BLOBS;

/** Where each blob drifts around, as shares of the window; r is a share of its mean side. */
const ANCHORS: readonly { x: number; y: number; r: number }[] = [
  { x: 0.4, y: 0.42, r: 0.3 },
  { x: 0.66, y: 0.62, r: 0.25 },
  { x: 0.56, y: 0.24, r: 0.2 },
];

/** How far each blob's burst path curves off the straight line, as a share of its length. */
const BOWS = [0.18, -0.1, 0.08];

/** A repeatable 0 to 1 number per seed and slot. */
function rand(seed: number, k: number): number {
  let h = Math.imul(seed ^ Math.imul(k + 1, 0x9e3779b1), 0x85ebca6b);
  h ^= h >>> 13;
  h = Math.imul(h, 0xc2b2ae35);
  h ^= h >>> 16;
  return (h >>> 0) / 4294967296;
}

const TAU = Math.PI * 2;

/**
 * Blob i's place in its slow drift at time t (ms): each wanders around its anchor on two
 * slow waves per axis, more up and down than across, and swells, turns and stretches.
 * Every server drifts its own way (seed).
 */
export function drift(i: number, seed: number, t: number, size: Size): BlobState {
  const a = ANCHORS[i % ANCHORS.length] as { x: number; y: number; r: number };
  const q = (k: number) => rand(seed, i * 16 + k);
  const s = t / 1000;
  const wave = (period: number, phase: number) => Math.sin((TAU * s) / period + TAU * phase);
  const px = 30 + 20 * q(0);
  const py = 22 + 16 * q(1);
  const x = a.x + (q(2) - 0.5) * 0.1 + 0.13 * wave(px, q(3)) + 0.05 * wave(px * 0.41, q(4));
  const y = a.y + (q(5) - 0.5) * 0.1 + 0.17 * wave(py, q(6)) + 0.04 * wave(py * 0.53, q(7));
  const unit = Math.sqrt(size.w * size.h);
  return {
    x: x * size.w,
    y: y * size.h,
    r: unit * a.r * (1 + 0.1 * wave(17 + 8 * q(8), q(9))),
    angle: TAU * (s / (50 + 30 * q(10)) + q(11)),
    aspect: 1.3 + 0.25 * wave(19 + 9 * q(12), q(13)),
    alpha: 1,
  };
}

const easeOut = (p: number) => 1 - (1 - p) ** 3;
const easeIn = (p: number) => p ** 3;
/** Grows a little past 1 near the end, then settles. */
const easeOutBack = (p: number) => {
  const c = 1.4;
  return 1 + (c + 1) * (p - 1) ** 3 + c * (p - 1) ** 2;
};
const unit01 = (v: number) => clamp(v, 0, 1);

/** Blob i as if its server stays open: bursting out of the origin, then drifting. */
function staying(g: Group, i: number, now: number, size: Size, still: boolean): BlobState {
  if (still) {
    const home = drift(i, g.seed, 0, size);
    return { ...home, alpha: unit01((now - g.bornAt) / FADE_MS) };
  }
  const home = drift(i, g.seed, now, size);
  const p = unit01((now - g.bornAt - i * BURST_STAGGER_MS) / BURST_MS);
  if (p >= 1) return home;
  // From the rail button out to the blob's place, each on its own gentle curve.
  const dx = home.x - g.origin.x;
  const dy = home.y - g.origin.y;
  const e = easeOut(p);
  const bow = Math.sin(Math.PI * p) * (BOWS[i % BOWS.length] as number);
  return {
    ...home,
    x: g.origin.x + dx * e - dy * bow,
    y: g.origin.y + dy * e + dx * bow,
    r: home.r * Math.max(0, easeOutBack(p)),
    alpha: unit01(p * 5),
  };
}

/** Blob i of a group at a time (ms), staying or being pulled back into its sink. */
export function blobAt(g: Group, i: number, now: number, size: Size, still = false): BlobState {
  const live = staying(g, i, now, size, still);
  if (g.leftAt === null || now < g.leftAt) return live;
  if (still) return { ...live, alpha: live.alpha * (1 - unit01((now - g.leftAt) / FADE_MS)) };
  const e = easeIn(unit01((now - g.leftAt - i * SUCK_STAGGER_MS) / SUCK_MS));
  // Spiral in: the offset from the sink turns as it shrinks.
  const turn = e * 1.1 * (i % 2 === 0 ? 1 : -1);
  const ox = live.x - g.sink.x;
  const oy = live.y - g.sink.y;
  const k = 1 - e;
  return {
    ...live,
    x: g.sink.x + (ox * Math.cos(turn) - oy * Math.sin(turn)) * k,
    y: g.sink.y + (ox * Math.sin(turn) + oy * Math.cos(turn)) * k,
    r: live.r * k,
  };
}

/** Every blob to draw, oldest group first. */
export function frame(groups: readonly Group[], now: number, size: Size, still = false): DrawnBlob[] {
  const out: DrawnBlob[] = [];
  for (const g of groups) {
    for (let i = 0; i < BLOBS; i++) {
      const b = blobAt(g, i, now, size, still);
      if (b.r > 0.5 && b.alpha > 0.001) out.push({ ...b, colour: g.palette[i % g.palette.length] as Rgb });
    }
  }
  return out.slice(-MAX_BLOBS);
}

/** When a group's pull back is over. */
function goneAt(g: Group, still: boolean): number {
  if (g.leftAt === null) return Infinity;
  return g.leftAt + (still ? FADE_MS : SUCK_MS + (BLOBS - 1) * SUCK_STAGGER_MS);
}

/** Drops the groups that are back in their rail button. */
export function prune(groups: readonly Group[], now: number, still = false): Group[] {
  return groups.filter((g) => now < goneAt(g, still));
}

/** True when nothing bursts or leaves, so the backdrop only drifts (or, still, never changes). */
export function settled(groups: readonly Group[], now: number, still = false): boolean {
  const burst = still ? FADE_MS : BURST_MS + (BLOBS - 1) * BURST_STAGGER_MS;
  return groups.every((g) => g.leftAt === null && now >= g.bornAt + burst);
}

/**
 * Pulls back every open group except `keepId`'s (null: all of them) into its server's rail
 * button now. `sinkOf` gives where the button is now; null keeps where they came from.
 */
export function leaveOthers(
  groups: readonly Group[],
  keepId: string | null,
  now: number,
  sinkOf: (serverId: string) => Point | null,
): Group[] {
  return groups.map((g) =>
    g.leftAt === null && g.serverId !== keepId ? { ...g, leftAt: now, sink: sinkOf(g.serverId) ?? g.origin } : g,
  );
}

/**
 * Opens a server's blobs out of its rail button. If they are already open, only takes the new
 * palette. Right after another server's blobs were pulled back, waits SWAP_DELAY_MS after that.
 */
export function enter(
  groups: readonly Group[],
  serverId: string,
  palette: readonly Rgb[],
  origin: Point,
  now: number,
): Group[] {
  if (groups.some((g) => g.serverId === serverId && g.leftAt === null)) {
    return groups.map((g) => (g.serverId === serverId && g.leftAt === null ? { ...g, palette } : g));
  }
  const lastLeft = Math.max(-Infinity, ...groups.map((g) => g.leftAt ?? -Infinity));
  const bornAt = Math.max(now, lastLeft + SWAP_DELAY_MS);
  const next: Group[] = [
    ...groups,
    { serverId, palette, origin, sink: origin, seed: seedOf(serverId), bornAt, leftAt: null },
  ];
  // Too many at once: drop the oldest leaving groups.
  while (next.length > MAX_GROUPS) {
    const k = next.findIndex((g) => g.leftAt !== null);
    next.splice(k < 0 ? 0 : k, 1);
  }
  return next;
}
