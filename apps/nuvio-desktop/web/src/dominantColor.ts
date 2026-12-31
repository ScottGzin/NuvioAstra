// Dominant colour of a title's artwork, used for the hover border of cards and of the preview.
// The WebView cannot read the pixels of cross-origin images, so Rust fetches the bytes
// (`image_bytes`, images up to 6 MB, http/https only) and the colour is sampled here from a tiny
// 24x24 copy. Results are cached per URL for the session; null means "keep the app accent".

import { invoke } from "./tauri";

const cache = new Map<string, string | null>();
const pending = new Map<string, Promise<string | null>>();
const queued = new Set<string>();
const queue: string[] = [];
let active = 0;
const AT_ONCE = 2;

/** Background warm-up for cards near the screen: the colour is ready before the mouse arrives. */
export function queueColor(url: string | null | undefined) {
  if (!url || !(url.startsWith("https://") || url.startsWith("http://"))) return;
  if (cache.has(url) || pending.has(url) || queued.has(url)) return;
  queued.add(url);
  queue.push(url);
  pump();
}

function pump() {
  while (active < AT_ONCE && queue.length) {
    const url = queue.shift()!;
    active += 1;
    void dominantColor(url).finally(() => {
      active -= 1;
      pump();
    });
  }
}

export function dominantColor(url: string | null | undefined): Promise<string | null> {
  if (!url || !(url.startsWith("https://") || url.startsWith("http://"))) return Promise.resolve(null);
  const known = cache.get(url);
  if (known !== undefined) return Promise.resolve(known);
  const running = pending.get(url);
  if (running) return running;
  const job = compute(url)
    .catch(() => null)
    .then((color) => {
      cache.set(url, color);
      pending.delete(url);
      return color;
    });
  pending.set(url, job);
  return job;
}

function rgbToHsl(r: number, g: number, b: number): [number, number, number] {
  const max = Math.max(r, g, b), min = Math.min(r, g, b);
  const l = (max + min) / 2;
  if (max === min) return [0, 0, l];
  const d = max - min;
  const s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
  let h = 0;
  if (max === r) h = ((g - b) / d + (g < b ? 6 : 0)) / 6;
  else if (max === g) h = ((b - r) / d + 2) / 6;
  else h = ((r - g) / d + 4) / 6;
  return [h, s, l];
}

function hslToHex(h: number, s: number, l: number): string {
  const hue = (p: number, q: number, t: number) => {
    let x = t;
    if (x < 0) x += 1;
    if (x > 1) x -= 1;
    if (x < 1 / 6) return p + (q - p) * 6 * x;
    if (x < 1 / 2) return q;
    if (x < 2 / 3) return p + (q - p) * (2 / 3 - x) * 6;
    return p;
  };
  const q = l < 0.5 ? l * (1 + s) : l + s - l * s;
  const p = 2 * l - q;
  const to = (v: number) => Math.round(Math.max(0, Math.min(1, v)) * 255).toString(16).padStart(2, "0");
  return `#${to(hue(p, q, h + 1 / 3))}${to(hue(p, q, h))}${to(hue(p, q, h - 1 / 3))}`;
}

async function compute(url: string): Promise<string | null> {
  if (!(window as { __TAURI__?: unknown }).__TAURI__) return null;
  const data = await invoke<ArrayBuffer>("image_bytes", { url });
  const blob = new Blob([data]);
  const bitmap = await createImageBitmap(blob);
  try {
    const size = 24;
    const canvas = document.createElement("canvas");
    canvas.width = size;
    canvas.height = size;
    const ctx = canvas.getContext("2d", { willReadFrequently: true });
    if (!ctx) return null;
    ctx.drawImage(bitmap, 0, 0, size, size);
    const px = ctx.getImageData(0, 0, size, size).data;
    const buckets = new Map<number, { r: number; g: number; b: number; w: number }>();
    for (let i = 0; i < px.length; i += 4) {
      if (px[i + 3] < 128) continue;
      const r = px[i] / 255, g = px[i + 1] / 255, b = px[i + 2] / 255;
      const max = Math.max(r, g, b), min = Math.min(r, g, b);
      const l = (max + min) / 2;
      if (l < 0.1 || l > 0.94) continue;
      const d = max - min;
      const s = d === 0 ? 0 : d / (1 - Math.abs(2 * l - 1));
      if (s < 0.14) continue; // greys, blacks and whites do not define the hue
      const w = (0.25 + s) * (0.35 + 2 * l * (1 - l));
      const key = ((px[i] >> 5) << 6) | ((px[i + 1] >> 5) << 3) | (px[i + 2] >> 5);
      const cur = buckets.get(key);
      if (cur) {
        cur.r += r * w; cur.g += g * w; cur.b += b * w; cur.w += w;
      } else {
        buckets.set(key, { r: r * w, g: g * w, b: b * w, w });
      }
    }
    let best: { r: number; g: number; b: number; w: number } | null = null;
    for (const bucket of buckets.values()) if (!best || bucket.w > best.w) best = bucket;
    if (!best) return null;
    const [h, s, l] = rgbToHsl(best.r / best.w, best.g / best.w, best.b / best.w);
    // Lift very dark/grey averages so the border reads on the dark interface.
    return hslToHex(h, Math.min(0.95, Math.max(0.55, s)), Math.min(0.68, Math.max(0.5, l)));
  } finally {
    bitmap.close();
  }
}
