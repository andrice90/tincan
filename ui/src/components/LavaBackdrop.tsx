// Server backdrop (lib/lava.ts, docs/design.md "Server backdrop"): a WebGL canvas behind the
// panels. Blur draws the blobs at 1/8 of the window and lets the browser smooth them up to
// size, so the falloff in the shader is the blur. Pixelated draws them at 1/3 with an ordered
// dither and keeps the pixels square. One loop, no React state per frame: 15 frames a second
// while the blobs only drift (8 when the window is in the background), every frame while
// they burst or leave, none while the window is hidden. With no WebGL the backdrop stays off.

import { useEffect, useRef } from "react";
import {
  MAX_BLOBS,
  enter,
  frame,
  leaveOthers,
  paletteFromId,
  paletteFromPixels,
  prune,
  settled,
  type Backdrop,
  type DrawnBlob,
  type Group,
  type Point,
  type Rgb,
  type Size,
} from "../lib/lava";
import { useStore } from "../store/store";

const VERTEX = `
attribute vec2 a_pos;
void main() { gl_Position = vec4(a_pos, 0.0, 1.0); }
`;

// Each blob is a stretched, turned Gaussian; colours mix by weight. Blur: the summed field
// eases to an alpha. Pixelated: the field steps to four shades through an 8x8 Bayer dither,
// and each pixel takes one blob's colour, picked by weight through a second dither.
const FRAGMENT = `
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif
#define MAX_BLOBS ${MAX_BLOBS}
uniform vec2 u_size;
uniform float u_texel;
uniform int u_count;
uniform vec4 u_blob[MAX_BLOBS];
uniform vec4 u_shape[MAX_BLOBS];
uniform vec3 u_colour[MAX_BLOBS];
uniform float u_pixel;

float bayer2(vec2 a) { a = floor(a); return fract(a.x * 0.5 + a.y * a.y * 0.75); }
float bayer4(vec2 a) { return bayer2(0.5 * a) * 0.25 + bayer2(a); }
float bayer8(vec2 a) { return bayer4(0.5 * a) * 0.25 + bayer2(a); }

void main() {
  vec2 p = vec2(gl_FragCoord.x, u_size.y - gl_FragCoord.y) * u_texel;
  float sum = 0.0;
  vec3 col = vec3(0.0);
  for (int i = 0; i < MAX_BLOBS; i++) {
    if (i >= u_count) break;
    vec4 b = u_blob[i];
    vec4 s = u_shape[i];
    vec2 d = p - b.xy;
    d = vec2(s.x * d.x + s.y * d.y, s.x * d.y - s.y * d.x) * s.zw;
    float g = b.w * exp(-2.2 * dot(d, d) / max(b.z * b.z, 1.0));
    sum += g;
    col += u_colour[i] * g;
  }
  if (sum < 0.003) { gl_FragColor = vec4(0.0); return; }
  col /= sum;
  float dither = bayer8(gl_FragCoord.xy);
  if (u_pixel < 0.5) {
    float a = clamp(1.0 - exp(-2.4 * sum) + (dither - 0.5) / 255.0, 0.0, 1.0);
    gl_FragColor = vec4(col * a, a);
    return;
  }
  float level = min(floor(smoothstep(0.1, 1.15, sum) * 4.0 + dither), 4.0);
  if (level < 1.0) { gl_FragColor = vec4(0.0); return; }
  float pick = bayer8(gl_FragCoord.yx + vec2(5.0, 2.0)) * sum;
  vec3 base = col;
  float acc = 0.0;
  for (int i = 0; i < MAX_BLOBS; i++) {
    if (i >= u_count) break;
    vec4 b = u_blob[i];
    vec4 s = u_shape[i];
    vec2 d = p - b.xy;
    d = vec2(s.x * d.x + s.y * d.y, s.x * d.y - s.y * d.x) * s.zw;
    acc += b.w * exp(-2.2 * dot(d, d) / max(b.z * b.z, 1.0));
    if (acc >= pick) { base = u_colour[i]; break; }
  }
  gl_FragColor = vec4(min(base * (0.45 + 0.17 * level), 1.0), 1.0);
}
`;

/** CSS px per canvas pixel at devicePixelRatio 1. */
const TEXEL: Record<Exclude<Backdrop, "off">, number> = { blur: 8, pixel: 3 };
/**
 * Frame gaps while the blobs only drift: they move about 25 px a second on a soft field, so
 * 15 frames a second are enough (8 in the background). A timer waits between them, not rAF.
 */
const DRIFT_MS = 66;
const DRIFT_BACKGROUND_MS = 125;

function compile(gl: WebGLRenderingContext, type: number, src: string): WebGLShader | null {
  const sh = gl.createShader(type);
  if (!sh) return null;
  gl.shaderSource(sh, src);
  gl.compileShader(sh);
  if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) {
    console.warn("backdrop shader:", gl.getShaderInfoLog(sh));
    return null;
  }
  return sh;
}

/** The canvas and its one shader. */
class Renderer {
  private readonly blob = new Float32Array(MAX_BLOBS * 4);
  private readonly shape = new Float32Array(MAX_BLOBS * 4);
  private readonly colour = new Float32Array(MAX_BLOBS * 3);
  private texel = 1;

  private constructor(
    private readonly canvas: HTMLCanvasElement,
    private readonly gl: WebGLRenderingContext,
    private readonly loc: Record<string, WebGLUniformLocation | null>,
  ) {}

  static create(canvas: HTMLCanvasElement): Renderer | null {
    const gl = canvas.getContext("webgl", {
      alpha: true,
      premultipliedAlpha: true,
      antialias: false,
      depth: false,
      stencil: false,
      powerPreference: "low-power",
    });
    if (!gl) return null;
    const vs = compile(gl, gl.VERTEX_SHADER, VERTEX);
    const fs = compile(gl, gl.FRAGMENT_SHADER, FRAGMENT);
    const prog = gl.createProgram();
    if (!vs || !fs || !prog) return null;
    gl.attachShader(prog, vs);
    gl.attachShader(prog, fs);
    gl.linkProgram(prog);
    if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
      console.warn("backdrop program:", gl.getProgramInfoLog(prog));
      return null;
    }
    gl.useProgram(prog);
    // one triangle over the whole canvas
    gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
    const pos = gl.getAttribLocation(prog, "a_pos");
    gl.enableVertexAttribArray(pos);
    gl.vertexAttribPointer(pos, 2, gl.FLOAT, false, 0, 0);
    const names = ["u_size", "u_texel", "u_count", "u_blob", "u_shape", "u_colour", "u_pixel"];
    const loc = Object.fromEntries(names.map((n) => [n, gl.getUniformLocation(prog, n)]));
    gl.clearColor(0, 0, 0, 0);
    return new Renderer(canvas, gl, loc);
  }

  /**
   * Fits the canvas to the window. A canvas pixel is a whole number of device pixels, so
   * Pixelated stays crisp at any scaling; the canvas may run past the window by part of one.
   */
  resize(mode: Exclude<Backdrop, "off">): void {
    const dpr = window.devicePixelRatio || 1;
    const device = Math.max(1, Math.round(TEXEL[mode] * dpr));
    this.texel = device / dpr;
    const w = Math.ceil(window.innerWidth / this.texel);
    const h = Math.ceil(window.innerHeight / this.texel);
    if (this.canvas.width !== w) this.canvas.width = w;
    if (this.canvas.height !== h) this.canvas.height = h;
    this.canvas.style.width = `${w * this.texel}px`;
    this.canvas.style.height = `${h * this.texel}px`;
    const { gl, loc } = this;
    gl.viewport(0, 0, w, h);
    gl.uniform2f(loc.u_size ?? null, w, h);
    gl.uniform1f(loc.u_texel ?? null, this.texel);
    gl.uniform1f(loc.u_pixel ?? null, mode === "pixel" ? 1 : 0);
  }

  draw(blobs: readonly DrawnBlob[]): void {
    const { gl, loc } = this;
    gl.clear(gl.COLOR_BUFFER_BIT);
    if (blobs.length === 0) return;
    const n = Math.min(blobs.length, MAX_BLOBS);
    for (let i = 0; i < n; i++) {
      const b = blobs[i] as DrawnBlob;
      const stretch = Math.sqrt(b.aspect);
      this.blob.set([b.x, b.y, b.r, b.alpha], i * 4);
      this.shape.set([Math.cos(b.angle), Math.sin(b.angle), 1 / stretch, stretch], i * 4);
      this.colour.set([b.colour[0] / 255, b.colour[1] / 255, b.colour[2] / 255], i * 3);
    }
    gl.uniform1i(loc.u_count ?? null, n);
    gl.uniform4fv(loc.u_blob ?? null, this.blob);
    gl.uniform4fv(loc.u_shape ?? null, this.shape);
    gl.uniform3fv(loc.u_colour ?? null, this.colour);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  }
}

/** The centre of a server's rail button, kept inside the rail when the rail is scrolled. */
function railSpot(serverId: string): Point | null {
  const rail = document.querySelector(".rail");
  const btn = rail?.querySelector(`[data-server-id="${CSS.escape(serverId)}"]`);
  if (!rail || !btn) return null;
  const r = btn.getBoundingClientRect();
  const box = rail.getBoundingClientRect();
  const half = r.height / 2;
  const y = Math.min(Math.max(r.top + half, box.top + half), box.bottom - half);
  return { x: r.left + r.width / 2, y };
}

const windowSize = (): Size => ({ w: window.innerWidth, h: window.innerHeight });

/** The scene and its frame loop. */
class Lava {
  private groups: Group[] = [];
  private raf = 0;
  private timer = 0;
  private dead = false;
  /** A server is open. */
  private open = false;
  private readonly still = window.matchMedia("(prefers-reduced-motion: reduce)");

  private constructor(
    private readonly canvas: HTMLCanvasElement,
    private readonly renderer: Renderer,
    private mode: Exclude<Backdrop, "off">,
  ) {
    renderer.resize(mode);
    window.addEventListener("resize", this.onResize);
    this.still.addEventListener("change", this.invalidate);
    canvas.addEventListener("webglcontextlost", this.onLost);
  }

  static create(canvas: HTMLCanvasElement, mode: Exclude<Backdrop, "off">): Lava | null {
    const renderer = Renderer.create(canvas);
    return renderer ? new Lava(canvas, renderer, mode) : null;
  }

  /** The open server, or null: every other server's blobs go back into their buttons. */
  target(serverId: string | null): void {
    if (this.dead) return;
    // the panels turn see-through with the burst and solid again with the pull back
    this.open = serverId !== null;
    this.markPanels();
    this.groups = leaveOthers(this.groups, serverId, performance.now(), railSpot);
    this.invalidate();
  }

  /** The open server's blobs burst out of its rail button, or take its new colours. */
  enter(serverId: string, palette: readonly Rgb[]): void {
    if (this.dead) return;
    const origin = railSpot(serverId) ?? { x: 32, y: window.innerHeight / 2 };
    this.groups = enter(this.groups, serverId, palette, origin, performance.now());
    this.invalidate();
  }

  setMode(mode: Exclude<Backdrop, "off">): void {
    if (this.dead || mode === this.mode) return;
    this.mode = mode;
    this.renderer.resize(mode);
    this.markPanels();
    this.invalidate();
  }

  /** data-lava on <html> (lava.css): the style while a server is open, else none. */
  private markPanels(): void {
    const root = document.documentElement;
    if (this.open) root.dataset.lava = this.mode;
    else delete root.dataset.lava;
  }

  dispose(): void {
    this.dead = true;
    cancelAnimationFrame(this.raf);
    clearTimeout(this.timer);
    window.removeEventListener("resize", this.onResize);
    this.still.removeEventListener("change", this.invalidate);
    this.canvas.removeEventListener("webglcontextlost", this.onLost);
    document.documentElement.removeAttribute("data-lava");
  }

  private readonly onResize = () => {
    this.renderer.resize(this.mode);
    this.invalidate();
  };

  /** The GPU went away: no backdrop until the app reloads, and solid panels. */
  private readonly onLost = () => this.dispose();

  private readonly invalidate = () => this.schedule();

  private schedule(): void {
    if (!this.raf && !this.dead) this.raf = requestAnimationFrame(this.tick);
  }

  private later(ms: number): void {
    clearTimeout(this.timer);
    this.timer = window.setTimeout(() => {
      this.timer = 0;
      this.schedule();
    }, ms);
  }

  private readonly tick = (now: number) => {
    this.raf = 0;
    const still = this.still.matches;
    this.groups = prune(this.groups, now, still);
    if (this.groups.length === 0) {
      this.renderer.draw([]);
      return;
    }
    this.renderer.draw(frame(this.groups, now, windowSize(), still));
    if (!settled(this.groups, now, still)) this.schedule();
    // reduced motion: nothing changes once the fade ends
    else if (!still) this.later(document.hasFocus() ? DRIFT_MS : DRIFT_BACKGROUND_MS);
  };
}

// ------------------------------------------------------------------ icon colours

const palettes = new Map<string, Promise<Rgb[] | null>>();

/**
 * The icon's colours, read once per URL. App icons come from the tincan scheme, another
 * origin: they load with CORS (the scheme allows any origin) under their own query, so a
 * copy cached without CORS headers is never reused. Null if the pixels can't be read.
 */
function iconPalette(url: string): Promise<Rgb[] | null> {
  let p = palettes.get(url);
  if (!p) {
    p = readIcon(url);
    palettes.set(url, p);
  }
  return p;
}

async function readIcon(url: string): Promise<Rgb[] | null> {
  const img = new Image();
  const inline = url.startsWith("data:") || url.startsWith("blob:");
  if (!inline) img.crossOrigin = "anonymous";
  img.src = inline ? url : `${url}${url.includes("?") ? "&" : "?"}palette`;
  try {
    await img.decode();
    const c = document.createElement("canvas");
    c.width = 48;
    c.height = 48;
    const ctx = c.getContext("2d", { willReadFrequently: true });
    if (!ctx) return null;
    ctx.drawImage(img, 0, 0, 48, 48);
    return paletteFromPixels(ctx.getImageData(0, 0, 48, 48).data);
  } catch {
    return null;
  }
}

async function paletteFor(serverId: string, icon: string | null): Promise<readonly Rgb[]> {
  return (icon && (await iconPalette(icon))) || paletteFromId(serverId);
}

// ------------------------------------------------------------------ component

export function LavaBackdrop() {
  const mode = useStore((s) => s.backdrop);
  const serverId = useStore((s) => (s.view.kind === "server" ? s.view.serverId : null));
  const icon = useStore((s) => (serverId ? (s.servers.find((x) => x.id === serverId)?.icon ?? null) : null));
  const icons = useStore((s) => s.servers.map((x) => x.icon ?? "").join("\n"));
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const lavaRef = useRef<Lava | null>(null);
  const on = mode !== "off";

  useEffect(() => {
    const canvas = canvasRef.current;
    if (mode === "off" || !canvas) return;
    const lava = Lava.create(canvas, mode);
    if (!lava) return;
    lavaRef.current = lava;
    return () => {
      lava.dispose();
      lavaRef.current = null;
    };
    // the mode only matters at creation; later changes go through setMode below
  }, [on]);

  useEffect(() => {
    if (mode !== "off") lavaRef.current?.setMode(mode);
  }, [mode]);

  useEffect(() => {
    const lava = lavaRef.current;
    if (!lava) return;
    lava.target(serverId);
    if (!serverId) return;
    let current = true;
    void paletteFor(serverId, icon).then((palette) => {
      if (current) lavaRef.current?.enter(serverId, palette);
    });
    return () => {
      current = false;
    };
  }, [on, serverId, icon]);

  // Read every server's colours ahead, so a click bursts at once.
  useEffect(() => {
    if (!on) return;
    for (const url of icons.split("\n")) if (url) void iconPalette(url);
  }, [on, icons]);

  if (!on) return null;
  return (
    <div className="lava" data-mode={mode} aria-hidden="true">
      <canvas ref={canvasRef} />
    </div>
  );
}
