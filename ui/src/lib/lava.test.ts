import { eq, ok, test } from "../test/harness";
import {
  BACKDROP_KEY,
  BLOBS,
  BURST_MS,
  BURST_STAGGER_MS,
  MAX_GROUPS,
  SUCK_MS,
  SUCK_STAGGER_MS,
  SWAP_DELAY_MS,
  blobAt,
  drift,
  enter,
  frame,
  leaveOthers,
  liftColour,
  loadBackdrop,
  paletteFromId,
  paletteFromPixels,
  parseBackdrop,
  prune,
  saveBackdrop,
  settled,
  type Group,
  type Rgb,
} from "./lava";
import type { WidthStore } from "./panelWidth";

function memStore(init: Record<string, string> = {}): WidthStore & { data: Record<string, string> } {
  const data = { ...init };
  return {
    data,
    getItem: (k) => (k in data ? (data[k] as string) : null),
    setItem: (k, v) => {
      data[k] = v;
    },
    removeItem: (k) => {
      delete data[k];
    },
  };
}

const throwing: WidthStore = {
  getItem: () => {
    throw new Error("blocked");
  },
  setItem: () => {
    throw new Error("full");
  },
  removeItem: () => {
    throw new Error("blocked");
  },
};

/** RGBA bytes: each [colour, pixel count, alpha]. */
function pixels(...runs: [Rgb, number, number?][]): Uint8ClampedArray {
  const n = runs.reduce((s, [, c]) => s + c, 0);
  const out = new Uint8ClampedArray(n * 4);
  let i = 0;
  for (const [[r, g, b], count, a = 255] of runs) {
    for (let k = 0; k < count; k++, i += 4) out.set([r, g, b, a], i);
  }
  return out;
}

/** Hue in degrees of a colour. */
function hue([r, g, b]: Rgb): number {
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  const d = max - min;
  if (d === 0) return 0;
  let h: number;
  if (max === r) h = ((g - b) / d + 6) % 6;
  else if (max === g) h = (b - r) / d + 2;
  else h = (r - g) / d + 4;
  return h * 60;
}

const hueGap = (a: number, b: number) => Math.min(Math.abs(a - b), 360 - Math.abs(a - b));
const near = (a: number, b: number, tol: number) => Math.abs(a - b) <= tol;

const SIZE = { w: 1600, h: 900 };
const ICON = { x: 32, y: 120 };
const ICON_B = { x: 32, y: 180 };
const PAL: Rgb[] = [
  [200, 60, 40],
  [40, 160, 200],
  [220, 180, 40],
];

test("backdrop: Blur unless Off or Pixelated was saved", () => {
  eq(parseBackdrop(null), "blur");
  eq(parseBackdrop(""), "blur");
  eq(parseBackdrop("Pixel"), "blur");
  eq(parseBackdrop("off"), "off");
  eq(parseBackdrop("pixel"), "pixel");
});

test("backdrop: load and save, Blur is saved as no key", () => {
  eq(loadBackdrop(undefined), "blur");
  eq(loadBackdrop(throwing), "blur");
  const s = memStore();
  saveBackdrop(s, "pixel");
  eq(s.data, { [BACKDROP_KEY]: "pixel" });
  eq(loadBackdrop(s), "pixel");
  saveBackdrop(s, "off");
  eq(loadBackdrop(s), "off");
  saveBackdrop(s, "blur");
  eq(s.data, {});
  // blocked or full storage is not an error
  saveBackdrop(throwing, "off");
  saveBackdrop(undefined, "off");
});

test("palette: the most used hue comes first, then the next ones", () => {
  const p = paletteFromPixels(pixels([[30, 90, 210], 600], [[230, 120, 40], 300], [[60, 180, 90], 100]));
  ok(p !== null, "a palette");
  eq(p?.length, 3);
  ok(hueGap(hue(p![0]), 220) < 15, `blue first, got ${hue(p![0])}`);
  ok(hueGap(hue(p![1]), 26) < 15, `orange second, got ${hue(p![1])}`);
  ok(hueGap(hue(p![2]), 138) < 15, `green third, got ${hue(p![2])}`);
});

test("palette: transparent pixels and a white ground are not colours", () => {
  const p = paletteFromPixels(pixels([[255, 255, 255], 800], [[0, 255, 0], 600, 0], [[200, 40, 160], 100]));
  ok(hueGap(hue(p![0]), 312) < 15, `magenta from the logo, got ${hue(p![0])}`);
  eq(paletteFromPixels(pixels([[0, 255, 0], 50, 0])), null, "all transparent");
});

test("palette: one hue gets two neighbours of it", () => {
  const p = paletteFromPixels(pixels([[200, 40, 40], 400]))!;
  eq(p.length, 3);
  ok(hueGap(hue(p[0]), 0) < 10, "red");
  ok(hueGap(hue(p[1]), hue(p[0])) > 15 && hueGap(hue(p[1]), hue(p[0])) < 40, "a nearby hue");
  ok(hueGap(hue(p[2]), hue(p[0])) > 15 && hueGap(hue(p[2]), hue(p[0])) < 40, "another nearby hue");
});

test("palette: a black and white icon gives greys", () => {
  const p = paletteFromPixels(pixels([[10, 10, 10], 500], [[240, 240, 240], 500], [[220, 30, 30], 10]))!;
  for (const [r, g, b] of p) ok(Math.max(r, g, b) - Math.min(r, g, b) < 30, `grey, got ${r},${g},${b}`);
});

test("palette: colours are lifted so they show, dark and pale ones alike", () => {
  for (const c of [
    [20, 5, 5],
    [250, 235, 235],
    [120, 110, 100],
  ] as Rgb[]) {
    const [r, g, b] = liftColour(c);
    const l = (Math.max(r, g, b) + Math.min(r, g, b)) / 2 / 255;
    ok(l >= 0.47 && l <= 0.65, `lightness in range, got ${l}`);
    ok(Math.max(r, g, b) - Math.min(r, g, b) > 60, `has colour, got ${r},${g},${b}`);
  }
});

test("palette: a server with no icon gets its own steady colours", () => {
  eq(paletteFromId("abc"), paletteFromId("abc"));
  eq(paletteFromId("abc").length, BLOBS);
  ok(JSON.stringify(paletteFromId("abc")) !== JSON.stringify(paletteFromId("abd")), "differs per server");
});

function opened(now = 0): Group[] {
  return enter([], "a", PAL, ICON, now);
}

test("scene: a burst starts at the rail button and ends in the drift", () => {
  const g = opened(1000)[0]!;
  const start = blobAt(g, 0, 1000, SIZE);
  ok(near(start.x, ICON.x, 0.01) && near(start.y, ICON.y, 0.01), "starts at the button");
  ok(start.r < 1, "starts as a point");
  const t = 1000 + BURST_MS + (BLOBS - 1) * BURST_STAGGER_MS;
  for (let i = 0; i < BLOBS; i++) eq(blobAt(g, i, t, SIZE), drift(i, g.seed, t, SIZE), `blob ${i} drifts`);
  const later = blobAt(g, 2, 1000 + BURST_STAGGER_MS, SIZE);
  ok(later.r < 1, "later blobs wait their turn");
});

test("scene: blobs drift in the window, big and slow", () => {
  for (let t = 0; t < 120_000; t += 2_500) {
    for (let i = 0; i < BLOBS; i++) {
      const b = drift(i, 12345, t, SIZE);
      ok(b.x > 0.1 * SIZE.w && b.x < 0.9 * SIZE.w, `x in the middle, got ${b.x}`);
      ok(b.y > 0 && b.y < SIZE.h, `y in the window, got ${b.y}`);
      ok(b.r > 150, `big, got ${b.r}`);
    }
  }
  const a = drift(0, 7, 10_000, SIZE);
  const b = drift(0, 7, 10_033, SIZE);
  ok(Math.hypot(a.x - b.x, a.y - b.y) < 2, "a frame moves a pixel or two");
});

test("scene: leaving pulls the blobs back into the button from where they are", () => {
  const born = 0;
  const leftAt = 900; // mid burst
  const groups = leaveOthers(opened(born), null, leftAt, () => ICON);
  const g = groups[0]!;
  eq(g.leftAt, leftAt);
  // no jump when the pull back starts
  const staying = blobAt(opened(born)[0]!, 0, leftAt, SIZE);
  eq(blobAt(g, 0, leftAt, SIZE), staying);
  const end = leftAt + SUCK_MS + (BLOBS - 1) * SUCK_STAGGER_MS;
  for (let i = 0; i < BLOBS; i++) {
    const b = blobAt(g, i, end, SIZE);
    ok(near(b.x, ICON.x, 0.01) && near(b.y, ICON.y, 0.01), `blob ${i} back in the button`);
    eq(b.r, 0, `blob ${i} gone`);
  }
  eq(prune(groups, end - 1).length, 1, "kept until the last blob is in");
  eq(prune(groups, end).length, 0, "then dropped");
});

test("scene: leaving goes to where the button is now", () => {
  const g = leaveOthers(opened(), null, 5000, () => ICON_B)[0]!;
  const b = blobAt(g, 0, 5000 + SUCK_MS, SIZE);
  ok(near(b.x, ICON_B.x, 0.01) && near(b.y, ICON_B.y, 0.01), "the button's new place");
  const gone = leaveOthers(opened(), null, 5000, () => null)[0]!;
  eq(gone.sink, ICON, "a removed server's blobs go back where they came from");
});

test("scene: switching servers pulls the old ones back, then the new ones burst", () => {
  let groups = opened(0);
  groups = leaveOthers(groups, "b", 4000, () => ICON);
  groups = enter(groups, "b", PAL, ICON_B, 4000);
  eq(groups.length, 2);
  eq(groups[0]?.leftAt, 4000);
  eq(groups[1]?.leftAt, null);
  eq(groups[1]?.bornAt, 4000 + SWAP_DELAY_MS, "new burst waits for the pull back");
  // opening an open server only takes the new palette
  const again = enter(groups, "b", [PAL[2]!, PAL[1]!, PAL[0]!], ICON_B, 4100);
  eq(again.length, 2);
  eq(again[1]?.palette[0], PAL[2]);
  eq(again[1]?.bornAt, 4000 + SWAP_DELAY_MS);
});

test("scene: going to direct messages leaves nothing", () => {
  let groups = leaveOthers(opened(0), null, 3000, () => ICON);
  ok(!settled(groups, 3000), "busy while leaving");
  groups = prune(groups, 3000 + SUCK_MS + BLOBS * SUCK_STAGGER_MS);
  eq(groups, []);
  eq(frame(groups, 4000, SIZE), []);
});

test("scene: settled once every burst ends", () => {
  const groups = opened(0);
  ok(!settled(groups, BURST_MS), "last blob still bursting");
  ok(settled(groups, BURST_MS + (BLOBS - 1) * BURST_STAGGER_MS), "all drifting");
});

test("scene: rapid clicks keep at most a few groups, the newest ones", () => {
  let groups: Group[] = [];
  for (let k = 0; k < 8; k++) {
    groups = leaveOthers(groups, `s${k}`, k * 50, () => ICON);
    groups = enter(groups, `s${k}`, PAL, ICON, k * 50);
  }
  eq(groups.length, MAX_GROUPS);
  eq(groups.at(-1)?.serverId, "s7");
  eq(groups.filter((g) => g.leftAt === null).length, 1, "one open server");
  ok(frame(groups, 2000, SIZE).length <= MAX_GROUPS * BLOBS, "within the shader's blob count");
});

test("scene: reduced motion fades in and out where the blobs rest", () => {
  const g = opened(0)[0]!;
  const a = blobAt(g, 0, 0, SIZE, true);
  eq(a.alpha, 0);
  const b = blobAt(g, 0, 10_000, SIZE, true);
  const c = blobAt(g, 0, 50_000, SIZE, true);
  eq(b, c, "no drift");
  eq(b.alpha, 1);
  const left = leaveOthers([g], null, 60_000, () => ICON)[0]!;
  const d = blobAt(left, 0, 60_150, SIZE, true);
  eq([d.x, d.y, d.r], [b.x, b.y, b.r], "stays put while it fades");
  ok(d.alpha > 0.3 && d.alpha < 0.7, "half faded");
});
