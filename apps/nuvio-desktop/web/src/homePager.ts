// Page-by-page wheel scrolling for the Home screen. The rows live in their own scroll window
// (`home-window`) that starts below the hero area (at ~54% of the Home height, the "anchor"); the
// page sits above it. The active row is aligned to the top of that window, so rows that leave the
// window disappear at the anchor line instead of sliding over the hero text, and the next row
// peeks below. The page stays a native scroller (keyboard, tests, focus); only the wheel is
// intercepted. HoverPreview asks this module to page when the pointer is over the preview.
//
// Targets are measured from the live DOM at each step, so rows that load late or a resized window
// never leave the page on stale positions. Motion respects prefers-reduced-motion.

export const HOME_ANCHOR_RATIO = 0.52;

const WHEEL_THRESHOLD = 30; // a mouse notch is ~100; touchpads send many small deltas
const STEP_MS = 480;
const COOLDOWN_MS = 180;
const ACC_RESET_MS = 250;

let attached: { host: HTMLElement; scroller: HTMLElement; items: () => HTMLElement[] } | null = null;
let detach: (() => void) | null = null;
let frame = 0;
let animStart = 0;
let animTarget = 0;
let cooldownUntil = 0;
let acc = 0;
let accAt = 0;

const clamp = (v: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, v));
const easeOut = (t: number) => 1 - Math.pow(1 - t, 3);
const reducedMotion = () =>
  typeof matchMedia === "function" && matchMedia("(prefers-reduced-motion: reduce)").matches;

function setMetrics(host: HTMLElement) {
  // The hero-only first page is hidden while the rows sit one full window below the top: the lead
  // spacer (.home-rows padding-top) equals the visible height of the rows window.
  const anchor = Math.round(host.clientHeight * HOME_ANCHOR_RATIO);
  host.style.setProperty("--home-anchor", `${anchor}px`);
  host.style.setProperty("--home-lead", `${Math.max(0, host.clientHeight - anchor)}px`);
}

/** Soft fade at the top of the rows window (CSS --home-inset): the active row aligns below it. */
function insetOf(scroller: HTMLElement): number {
  const value = parseFloat(getComputedStyle(scroller).getPropertyValue("--home-inset"));
  return Number.isFinite(value) ? value : 44;
}

function visibleItems(): HTMLElement[] {
  if (!attached) return [];
  return attached.items().filter((el) => el.isConnected && el.getClientRects().length > 0);
}

/**
 * Scroll position of each page: 0 = hero only (rows below the window); then each row's header
 * aligned at the top of the scroll window, inside the fade (--home-inset).
 */
function targets(): number[] {
  if (!attached) return [];
  const sc = attached.scroller;
  const max = Math.max(0, sc.scrollHeight - sc.clientHeight);
  const top = sc.getBoundingClientRect().top;
  const inset = insetOf(sc);
  const rows = visibleItems().map((el) => clamp(sc.scrollTop + el.getBoundingClientRect().top - top - inset, 0, max));
  return [0, ...rows];
}

function currentPage(list: number[], scrollTop: number): number {
  let page = 0;
  for (let i = 0; i < list.length; i++) if (list[i] <= scrollTop + 4) page = i;
  return page;
}

/** Completes an animation whose frames stopped arriving (occluded window / throttled rAF). */
function finishStaleAnimation(now: number) {
  if (frame && now - animStart > STEP_MS + 400) {
    cancelAnimationFrame(frame);
    frame = 0;
    if (attached) {
      attached.scroller.scrollTop = animTarget;
      attached.scroller.dataset.homeAnimating = "";
    }
  }
}

function animateTo(scroller: HTMLElement, target: number) {
  if (frame) cancelAnimationFrame(frame);
  frame = 0;
  const from = scroller.scrollTop;
  if (reducedMotion() || Math.abs(target - from) < 1) {
    scroller.scrollTop = target;
    scroller.dataset.homeAnimating = "";
    cooldownUntil = performance.now() + COOLDOWN_MS;
    return;
  }
  animStart = performance.now();
  animTarget = target;
  scroller.dataset.homeAnimating = "1";
  const start = animStart;
  const tick = (now: number) => {
    const t = Math.min(1, (now - start) / STEP_MS);
    scroller.scrollTop = from + (target - from) * easeOut(t);
    if (t < 1) {
      frame = requestAnimationFrame(tick);
    } else {
      scroller.scrollTop = target;
      frame = 0;
      scroller.dataset.homeAnimating = "";
      cooldownUntil = performance.now() + COOLDOWN_MS;
    }
  };
  frame = requestAnimationFrame(tick);
}

function step(dir: 1 | -1) {
  if (!attached) return;
  const sc = attached.scroller;
  const list = targets();
  if (list.length < 2) return;
  const cur = currentPage(list, sc.scrollTop);
  const next = clamp(cur + dir, 0, list.length - 1);
  if (next === cur) return;
  const target = list[next];
  if (Math.abs(sc.scrollTop - target) < 1) return;
  sc.dataset.homePage = String(next);
  animateTo(sc, target);
}

/** True when the wheel target belongs to something that scrolls vertically on its own (a menu). */
function hasOwnScroller(start: EventTarget | null, stop: HTMLElement): boolean {
  for (let el = start as Element | null; el && el !== stop; el = el.parentElement) {
    if (el.scrollHeight > el.clientHeight + 1) {
      const oy = getComputedStyle(el).overflowY;
      if (oy === "auto" || oy === "scroll") return true;
    }
  }
  return false;
}

/**
 * Installs the pager: `host` is the Home area (its height sets `--home-anchor`), `scroller` is the
 * rows scroll window and `items` returns the visible rows in DOM order (queried live). Returns the
 * cleanup.
 */
export function installHomePager(host: HTMLElement, scroller: HTMLElement, items: () => HTMLElement[]): () => void {
  detach?.();
  attached = { host, scroller, items };
  acc = 0;
  accAt = 0;
  cooldownUntil = 0;
  setMetrics(host);
  scroller.dataset.homePage = "0";

  const resize = new ResizeObserver(() => {
    if (attached?.host === host) setMetrics(host);
  });
  resize.observe(host);

  const onWheel = (e: WheelEvent) => {
    if (attached?.host !== host) return;
    if (!scroller.getClientRects().length) return; // Home hidden under Details/Folder/another tab
    if (e.ctrlKey || e.shiftKey || e.deltaY === 0 || Math.abs(e.deltaX) > Math.abs(e.deltaY)) return;
    const target = e.target as Node | null;
    // Inside the rows window, leave menus/popups with their own vertical scroll alone. Anywhere
    // else over the Home (the hero area, the backdrop) also pages.
    if (target && scroller.contains(target) && hasOwnScroller(e.target, scroller)) return;
    e.preventDefault();
    homePagerWheel(e.deltaY);
  };
  // The listener lives on the whole Home area: the hero layer sits above the rows window and the
  // wheel must page from there too.
  host.addEventListener("wheel", onWheel, { passive: false });

  const mine = () => {
    host.removeEventListener("wheel", onWheel);
    resize.disconnect();
    if (frame) cancelAnimationFrame(frame);
    frame = 0;
    if (attached?.scroller === scroller) attached = null;
    if (detach === mine) detach = null;
  };
  detach = mine;
  return mine;
}

/** Shared wheel entry (scroller listener and HoverPreview): accumulates and steps once per gesture. */
export function homePagerWheel(deltaY: number): boolean {
  if (!attached) return false;
  const now = performance.now();
  finishStaleAnimation(now);
  if (frame || now < cooldownUntil) return true;
  acc = now - accAt > ACC_RESET_MS ? deltaY : acc + deltaY;
  accAt = now;
  if (Math.abs(acc) < WHEEL_THRESHOLD) return true;
  const dir: 1 | -1 = acc > 0 ? 1 : -1;
  acc = 0;
  step(dir);
  return true;
}

/** Direct step (the hero's "scroll" button): one page down (1) or up (-1). */
export function homePagerStep(dir: 1 | -1): boolean {
  if (!attached) return false;
  acc = 0;
  finishStaleAnimation(performance.now());
  if (!frame) step(dir);
  return true;
}

export function homePagerAttachedTo(el: Element | null): boolean {
  return !!attached && !!el && (attached.scroller === el || attached.scroller.contains(el));
}

/** True when a pager is installed and its Home rows window is on screen. */
export function homePagerActive(): boolean {
  return !!attached && attached.scroller.getClientRects().length > 0;
}
