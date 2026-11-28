// Poster hover preview: after the mouse rests on a card for the chosen time (2 s by default), the
// card itself grows into a landscape block, in place: the wide artwork with the logo (or the name),
// then year, runtime, rating, genres and the synopsis below, all in one block, like a TV home
// screen. It opens from the card's own position (to the left when there is no room to the right)
// and covers the neighbours; clicking it opens the title. Nothing is fetched for it. Continue
// watching cards do not use it.
//
// Closing plays the opening backwards (it shrinks back into the card). The mouse wheel over the
// preview scrolls the page under it, as if the preview were not there; the preview moves with its
// card and stays open while the pointer is still on it. Opening, a light reflection sweeps once
// across the artwork.

import { useEffect, useState } from "react";
import type { MetaPreview } from "../types";
import { t } from "../i18n";

/** `rect`: where the card is now; `start`: where it was when the preview opened, with the
 * preview's place then (`box`): scrolling moves the preview by exactly as much as the card. */
type Box = { width: number; height: number; toRight: boolean; left: number; top: number };
type Shown = { item: MetaPreview; rect: DOMRect; start: DOMRect; box: Box; el: Element | null; open(): void } | null;
const listeners = new Set<(s: Shown) => void>();
let shown: Shown = null;

function emit(next: Shown) {
  shown = next;
  for (const l of listeners) l(next);
}

/** `el`: the card's picture (followed while the page scrolls). `open`: what a click on the preview does. */
export function showHoverPreview(item: MetaPreview, el: Element, open: () => void) {
  const rect = el.getBoundingClientRect();
  emit({ item, rect, start: rect, box: layout(rect), el, open });
}

/** The preview's place now: where it opened, moved as much as the card has moved since. */
function placeOf(s: NonNullable<Shown>): Box {
  return { ...s.box, left: s.box.left + (s.rect.left - s.start.left), top: s.box.top + (s.rect.top - s.start.top) };
}

export function hideHoverPreview(id?: string) {
  if (!shown || (id && shown.item.id !== id)) return;
  emit(null);
}

const MIN_WIDTH = 320;
const MAX_WIDTH = 560;
const BODY = 150; // room kept for the text under the picture
const EDGE = 92; // the sidebar (closed) and a margin
const CLOSE_MS = 200;

/** The page (or row) that scrolls under a point, ignoring the preview itself. */
function scrollerAt(x: number, y: number): HTMLElement | null {
  const under = document.elementsFromPoint(x, y).find((el) => !el.closest(".hover-preview"));
  for (let el = under as HTMLElement | null; el; el = el.parentElement) {
    const style = getComputedStyle(el);
    if (/(auto|scroll)/.test(style.overflowY) && el.scrollHeight > el.clientHeight) return el;
  }
  return document.scrollingElement as HTMLElement | null;
}

/** Where the preview opens for a card's picture. */
function layout(rect: DOMRect): Box {
  // 16:9, as tall as the card's picture, opening toward the side that has room.
  const width = Math.round(Math.min(MAX_WIDTH, Math.max(MIN_WIDTH, Math.max(rect.width, rect.height * 16 / 9))));
  const height = Math.round(width * 9 / 16);
  const toRight = rect.left + width <= window.innerWidth - 12;
  const left = Math.max(EDGE, toRight ? rect.left : rect.right - width);
  const top = Math.max(8, Math.min(rect.top + (rect.height - height) / 2, window.innerHeight - height - BODY - 8));
  return { width, height, toRight, left, top };
}

let pointer = { x: -1, y: -1 };

// Smooth wheel scrolling of the page under the preview (the browser's own smoothing does not run
// when the wheel turns over the preview), timed like the browser's: each notch glides for about
// 300 ms with a soft ease-out; notches in a row extend the same glide instead of restarting it.
const GLIDE_MS = 320;
const glide = { el: null as HTMLElement | null, from: 0, to: 0, start: 0, frame: 0 };
const easeOut = (t: number) => 1 - Math.pow(1 - t, 3);
function glideBy(el: HTMLElement, dy: number) {
  const max = el.scrollHeight - el.clientHeight;
  const now = performance.now();
  const running = glide.frame !== 0 && glide.el === el;
  glide.from = el.scrollTop;
  glide.to = Math.max(0, Math.min(max, (running ? glide.to : el.scrollTop) + dy));
  glide.start = now;
  glide.el = el;
  if (glide.frame) return;
  const step = (time: number) => {
    const target = glide.el;
    if (!target) return;
    const t = Math.min(1, (time - glide.start) / GLIDE_MS);
    target.scrollTop = glide.from + (glide.to - glide.from) * easeOut(t);
    glide.frame = t < 1 ? requestAnimationFrame(step) : 0;
  };
  glide.frame = requestAnimationFrame(step);
}

export function HoverPreview() {
  // The preview shown, and whether it is closing (kept on screen while it shrinks back).
  const [view, setView] = useState<{ shown: NonNullable<Shown>; closing: boolean } | null>(shown ? { shown, closing: false } : null);
  useEffect(() => {
    const setValue = (next: Shown) => setView((v) => (next ? { shown: next, closing: false } : v ? { ...v, closing: true } : null));
    listeners.add(setValue);
    const hide = () => emit(null);
    // Scrolling: the preview stays attached to its card's row (moved in the same frame, directly,
    // no re-render, and never held inside the window); it closes when the pointer is no longer on
    // it or the card leaves the visible part of the page.
    const scrolled = () => {
      const now = shown;
      if (!now) return;
      if (!now.el || !now.el.isConnected) return emit(null);
      const rect = now.el.getBoundingClientRect();
      now.rect = rect;
      const box = placeOf(now);
      const page = (now.el.closest(".screen") as HTMLElement | null)?.getBoundingClientRect();
      if (page && (rect.bottom < page.top + 4 || rect.top > page.bottom - 4)) return emit(null);
      const node = document.querySelector<HTMLElement>(".hover-preview:not(.closing)");
      const bottom = box.top + (node?.offsetHeight ?? box.height + BODY);
      const inBox = pointer.x >= box.left && pointer.x <= box.left + box.width && pointer.y >= box.top && pointer.y <= bottom;
      const inCard = pointer.x >= rect.left && pointer.x <= rect.right && pointer.y >= rect.top && pointer.y <= rect.bottom;
      if (!inBox && !inCard) return emit(null);
      if (node) {
        node.style.left = `${box.left}px`;
        node.style.top = `${box.top}px`;
      }
    };
    const track = (e: MouseEvent) => { pointer = { x: e.clientX, y: e.clientY }; };
    // The mouse is over something else than that card or its preview (a missed mouseleave never
    // leaves it open).
    const moved = (e: MouseEvent) => {
      if (!shown) return;
      const target = e.target as Element | null;
      if (target?.closest?.(".hover-preview")) return;
      const card = target?.closest?.(".card[data-id]") as HTMLElement | null;
      if (card?.dataset.id !== shown.item.id) emit(null);
    };
    window.addEventListener("scroll", scrolled, true);
    window.addEventListener("blur", hide);
    window.addEventListener("mousemove", track, true);
    window.addEventListener("mousemove", moved, true);
    document.documentElement.addEventListener("mouseleave", hide);
    return () => {
      listeners.delete(setValue);
      window.removeEventListener("scroll", scrolled, true);
      window.removeEventListener("blur", hide);
      window.removeEventListener("mousemove", track, true);
      window.removeEventListener("mousemove", moved, true);
      document.documentElement.removeEventListener("mouseleave", hide);
    };
  }, []);
  useEffect(() => {
    if (!view?.closing) return;
    const timer = window.setTimeout(() => setView((v) => (v?.closing ? null : v)), CLOSE_MS);
    return () => window.clearTimeout(timer);
  }, [view]);
  if (!view) return null;
  const { item, rect, open } = view.shown;
  const closing = view.closing;
  const wheel = (e: React.WheelEvent) => {
    pointer = { x: e.clientX, y: e.clientY };
    const page = scrollerAt(e.clientX, e.clientY);
    if (!page) return;
    const unit = e.deltaMode === 1 ? 40 : e.deltaMode === 2 ? page.clientHeight : 1;
    if (e.deltaY) glideBy(page, e.deltaY * unit);
    if (e.deltaX) page.scrollLeft += e.deltaX * unit;
  };
  const art = item.landscapePoster ?? item.banner ?? item.poster;
  const { width, height, toRight, left, top } = placeOf(view.shown);
  const facts = [item.imdbRating && `IMDb ${item.imdbRating}`, item.releaseInfo, item.runtime].filter(Boolean).join("  ·  ");
  const style = {
    left,
    top,
    width,
    "--hp-from": String(Math.min(1, rect.width / width)),
    transformOrigin: toRight ? "left center" : "right center",
  } as React.CSSProperties;
  return (
    <div
      className={`hover-preview ${closing ? "closing" : ""}`}
      style={style}
      role="button"
      tabIndex={-1}
      aria-label={item.name}
      onClick={() => { emit(null); open(); }}
      onWheel={wheel}
      data-testid="hover-preview"
      data-closing={closing || undefined}
    >
      <div className="hover-preview-art" style={{ height }}>
        {art && <img src={art} alt="" draggable={false} />}
        <div className="hover-preview-shade" />
        {item.logo ? <img className="hover-preview-logo" src={item.logo} alt={item.name} /> : <div className="hover-preview-name">{item.name}</div>}
      </div>
      <div className="hover-preview-body">
        {facts && <div className="hover-preview-facts">{facts}</div>}
        {item.genres.length > 0 && <div className="hover-preview-genres">{item.genres.slice(0, 4).join(" · ")}</div>}
        {item.description ? <p>{item.description}</p> : <p className="muted">{t("Sem sinopse.")}</p>}
      </div>
    </div>
  );
}
