// Home hero layer: the info block (logo or title, type/genres/runtime/year line, rating badges
// from MDBList + age/status pills, synopsis) of the hero slide or of a title stuck by hover.
// The full-screen artwork itself is drawn by `HomeBackdrop`.
//
// The slides change by themselves every 4 seconds (`HERO_INTERVAL_MS`), paused while a hover lock
// is active or while dragging; the automatic change plays the same dissolve as a drag (current
// artwork/text fade out while the neighbour's fade in) before committing the next slide. Dragging
// sideways anywhere on the hero (the whole screen on the hero-only first page) previews the
// previous/next slide the same way. A drag never counts as a click; a plain click opens the shown
// title (when it has an action).

import { useEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";
import type { MetaPreview } from "../types";
import { previewFacts, type Atmo } from "../homeAtmo";
import { HeroRatings } from "./HeroRatings";
import { t } from "../i18n";

const DRAG_TO_CHANGE = 60; // px
const AUTO_FADE_MS = 700; // dissolve of the automatic slide change (same preview as a drag)

export const HERO_INTERVAL_MS = 4000;

interface Props {
  /** Featured titles; empty when the hero is off or has no sources. */
  items: MetaPreview[];
  /** Active slide (controlled by the Home, so the info and the backdrop change together). */
  index: number;
  onIndex(next: number): void;
  /** What the info block shows: the active hero slide or the title stuck by hover. */
  shown: Atmo | null;
  /** A hover lock is active: no autoplay, no drag; manual controls clear it in the Home. */
  locked: boolean;
  /** The user picked another slide by hand (drag). */
  onManual(): void;
}

export function HeroCarousel({ items, index, onIndex, shown, locked, onManual }: Props) {
  const [visible, setVisible] = useState(true);
  const [holding, setHolding] = useState(false);
  const [brokenLogo, setBrokenLogo] = useState<string | null>(null);
  const ref = useRef<HTMLElement>(null);
  const count = items.length;
  const idx = count > 0 ? ((index % count) + count) % count : 0;

  // On screen = intersecting the viewport and the page visible.
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    let intersecting = true;
    const update = () => setVisible(intersecting && document.visibilityState === "visible");
    const observer = new IntersectionObserver((entries) => {
      intersecting = entries.some((e) => e.isIntersecting);
      update();
    }, { threshold: 0.25 });
    observer.observe(el);
    document.addEventListener("visibilitychange", update);
    return () => {
      observer.disconnect();
      document.removeEventListener("visibilitychange", update);
    };
  }, []);

  const go = (delta: number) => {
    onManual();
    onIndex((idx + delta + count) % count);
  };

  // Drag sideways to preview and change slides (never while locked; a drag never counts as a click).
  const drag = useRef<{ x: number; id: number; moved: boolean } | null>(null);
  const dragged = useRef(false);
  const autoAnim = useRef<number | null>(null);
  const autoBusy = useRef(false);
  const canDrag = count > 1 && !locked;
  const host = () => ref.current?.closest<HTMLElement>(".home") ?? null;
  const applyDrag = (dx: number) => {
    const el = ref.current;
    const home = host();
    if (!el || !home) return;
    const rtl = document.documentElement.dir === "rtl";
    const t = Math.max(0, Math.min(1, Math.abs(dx) / ((el.clientWidth || 1) * 0.45)));
    home.style.setProperty("--hero-t", t.toFixed(3));
    home.style.setProperty("--hero-s", String(dx < 0 ? -1 : 1));
    if (t === 0) {
      home.classList.remove("dragging", "drag-next", "drag-prev");
    } else {
      const forward = (dx < 0) !== rtl;
      home.classList.add("dragging");
      home.classList.toggle("drag-next", forward);
      home.classList.toggle("drag-prev", !forward);
    }
  };
  const cancelAuto = () => {
    if (autoAnim.current != null) cancelAnimationFrame(autoAnim.current);
    autoAnim.current = null;
    if (autoBusy.current) {
      autoBusy.current = false;
      setHolding(false);
      applyDrag(0);
    }
  };
  // Automatic change: animate the drag preview to its end (the same dissolve of the current
  // artwork/text into the neighbour), then commit the next slide at once, clearing the preview.
  const runAuto = () => {
    if (autoBusy.current || drag.current || locked || count <= 1) return;
    const el = ref.current;
    if (!el) return;
    const rtl = document.documentElement.dir === "rtl";
    const sign = rtl ? 1 : -1; // next slide: drag left in LTR, right in RTL
    const full = Math.max(1, (el.clientWidth || 1) * 0.45);
    const start = performance.now();
    autoBusy.current = true;
    setHolding(true);
    const finish = () => {
      autoAnim.current = null;
      autoBusy.current = false;
      // Reset the fade amount, then commit the next slide synchronously before the browser can
      // paint (rAF updates are not flushed like pointer events): otherwise one frame of the old
      // slide (at --hero-t 0) would flash right after the dissolve. The drag classes stay until
      // the commit is on the DOM and are cleared right before the next paint, like a drag end.
      host()?.style.setProperty("--hero-t", "0");
      flushSync(() => {
        setHolding(false);
        onIndex((idx + 1) % count);
      });
      requestAnimationFrame(() => applyDrag(0));
    };
    const tick = (now: number) => {
      const p = Math.min(1, (now - start) / AUTO_FADE_MS);
      const eased = p * p * (3 - 2 * p);
      applyDrag(sign * full * eased);
      if (p < 1) autoAnim.current = requestAnimationFrame(tick);
      else finish();
    };
    autoAnim.current = requestAnimationFrame(tick);
  };

  // A new timer for every slide: changing by hand restarts the 4 seconds.
  useEffect(() => {
    if (count <= 1 || !visible || locked || holding) return;
    const timer = window.setTimeout(runAuto, HERO_INTERVAL_MS);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [idx, count, visible, locked, holding]);

  // A hover lock or leaving the screen cancels an automatic dissolve still in progress.
  useEffect(() => {
    if ((locked || !visible) && autoBusy.current) cancelAuto();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [locked, visible]);
  useEffect(() => () => {
    if (autoAnim.current != null) cancelAnimationFrame(autoAnim.current);
    autoAnim.current = null;
    autoBusy.current = false;
    const home = host();
    home?.classList.remove("dragging", "drag-next", "drag-prev");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const isControl = (target: EventTarget | null) =>
    !!(target as Element | null)?.closest?.("button, a, input, textarea, select, .card, .cw-card, .folder-card, .ui-select");
  const onPointerDown = (e: React.PointerEvent<HTMLElement>) => {
    if (e.button !== 0 || !canDrag || autoBusy.current || isControl(e.target)) return;
    drag.current = { x: e.clientX, id: e.pointerId, moved: false };
    dragged.current = false;
  };
  const onPointerMove = (e: React.PointerEvent<HTMLElement>) => {
    const d = drag.current;
    if (!d || d.id !== e.pointerId) return;
    const dx = e.clientX - d.x;
    if (!d.moved && Math.abs(dx) <= 6) return;
    if (!d.moved) {
      d.moved = true;
      try {
        e.currentTarget.setPointerCapture(e.pointerId);
      } catch {
        /* synthetic pointer or already released */
      }
      setHolding(true);
    }
    applyDrag(dx);
  };
  const endDrag = (e: React.PointerEvent<HTMLElement>) => {
    const d = drag.current;
    drag.current = null;
    if (!d || d.id !== e.pointerId || !d.moved) return;
    dragged.current = true;
    setHolding(false);
    const dx = e.clientX - d.x;
    const rtl = document.documentElement.dir === "rtl";
    const changes = canDrag && Math.abs(dx) >= DRAG_TO_CHANGE;
    if (changes) {
      // Keep the drag classes while React commits the new slide, so the previous title never
      // snaps back for a frame: reset the fade amount first, switch the slide, then clear them
      // right before the next paint.
      host()?.style.setProperty("--hero-t", "0");
      go((dx < 0) !== rtl ? 1 : -1);
      requestAnimationFrame(() => applyDrag(0));
    } else {
      applyDrag(0);
    }
  };
  const openShown = () => {
    if (dragged.current) {
      dragged.current = false;
      return;
    }
    shown?.open?.();
  };

  const logo = shown?.logo && brokenLogo !== shown.key ? shown.logo : null;
  const prevItem = count > 1 ? items[(idx - 1 + count) % count] : null;
  const nextItem = count > 1 ? items[(idx + 1) % count] : null;
  const ghost = (item: MetaPreview | null, which: "next" | "prev") => item ? (
    <div key={`ghost-${which}-${item.contentType}/${item.id}`} className={`hero-info ghost ${which}`} aria-hidden="true">
      {item.logo ? <img className="hero-logo" src={item.logo} alt="" draggable={false} /> : <h1>{item.name}</h1>}
      <div className="meta-line">{previewFacts(item)}</div>
      <HeroRatings contentType={item.contentType} id={item.id} fallbackImdb={item.imdbRating} />
      {item.description && <p className="hero-desc">{item.description}</p>}
    </div>
  ) : null;

  return (
    <section
      className={`hero hero-carousel hero-layer ${shown?.open ? "clickable" : ""}`}
      data-index={idx}
      data-hero-key={count > 0 ? `${items[idx].contentType}/${items[idx].id}` : ""}
      data-locked={locked ? "true" : undefined}
      ref={ref}
      aria-roledescription="carrossel"
      aria-label="Destaques"
      onClick={openShown}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={endDrag}
      onPointerCancel={endDrag}
      onDragStart={(e) => e.preventDefault()}
    >
      {shown && (
        <div
          className={`hero-info ${shown.open ? "clickable" : ""}`}
          key={shown.key}
          data-testid="hero-info"
          data-atmo-key={shown.key}
          role={shown.open ? "button" : undefined}
          tabIndex={shown.open ? 0 : -1}
          aria-label={shown.open ? `${t("Ver detalhes")}: ${shown.name}` : shown.name}
          onKeyDown={(e) => {
            if (shown.open && (e.key === "Enter" || e.key === " ")) {
              e.preventDefault();
              shown.open();
            }
          }}
        >
          {logo ? (
            <img className="hero-logo" src={logo} alt={shown.name} draggable={false} onError={() => setBrokenLogo(shown.key)} />
          ) : (
            <h1>{shown.name}</h1>
          )}
          {shown.facts && <div className="meta-line">{shown.facts}</div>}
          {shown.preview && <HeroRatings contentType={shown.preview.contentType} id={shown.preview.id} fallbackImdb={shown.preview.imdbRating} />}
          {shown.desc && <p className="hero-desc">{shown.desc}</p>}
        </div>
      )}
      {ghost(nextItem, "next")}
      {ghost(prevItem, "prev")}
    </section>
  );
}
