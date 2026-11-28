// Home hero (`HomeHeroSection`): up to 8 featured titles that change by themselves every 8 seconds
// (`HERO_AUTO_SCROLL_INTERVAL_MS`), with arrows and dots to change by hand; a manual change restarts
// the count. Slides cross-fade; only the current one and its neighbours load their artwork. The
// timer stops while the hero is off screen (scrolled away, another screen open, window minimized).
//
// Full screen: the hero is as tall as the Home page's visible area. Scrolling down, the artwork moves
// up slower than the page (it seems to fold upward) and the text fades, uncovering the rows below.
// The scroll only writes a CSS variable (`--hero-p`, 0 to 1): React does not re-render.
//
// The whole hero opens the title shown (click, or Enter when focused); dragging it sideways with
// the mouse changes the title, as in the original: the pictures cross-fade in place while the text
// slides out and the other title's text slides in. The drag only writes CSS variables (`--hero-t`,
// how far, and `--hero-s`, which side); the auto-advance waits while dragging.

const DRAG_TO_CHANGE = 60; // px

import { useCallback, useEffect, useRef, useState } from "react";
import type { MetaPreview } from "../types";
import { t } from "../i18n";

export const HERO_INTERVAL_MS = 8000;

interface Props {
  items: MetaPreview[];
  onOpen(item: MetaPreview): void;
}

const art = (item: MetaPreview) => item.landscapePoster ?? item.banner ?? item.poster;

export function HeroCarousel({ items, onOpen }: Props) {
  const [index, setIndex] = useState(0);
  const [visible, setVisible] = useState(true);
  const ref = useRef<HTMLElement>(null);
  const count = items.length;

  // Height = the scrolling page's visible height; scroll progress → `--hero-p`.
  useEffect(() => {
    const el = ref.current;
    const page = el?.closest<HTMLElement>(".screen");
    if (!el || !page) return;
    let frame = 0;
    const paint = () => {
      frame = 0;
      const h = page.clientHeight;
      if (!h) return;
      el.style.setProperty("--hero-h", `${h}px`);
      el.style.setProperty("--hero-p", String(Math.min(1, Math.max(0, page.scrollTop / h))));
    };
    const schedule = () => { if (!frame) frame = requestAnimationFrame(paint); };
    paint();
    const resize = new ResizeObserver(schedule);
    resize.observe(page);
    page.addEventListener("scroll", schedule, { passive: true });
    return () => {
      resize.disconnect();
      page.removeEventListener("scroll", schedule);
      if (frame) cancelAnimationFrame(frame);
    };
  }, []);

  const toRows = () => {
    const page = ref.current?.closest<HTMLElement>(".screen");
    const el = ref.current;
    if (page && el) page.scrollTo({ top: el.offsetTop + el.offsetHeight - 24, behavior: "smooth" });
  };

  // Drag sideways to change; a drag never counts as a click.
  const drag = useRef<{ x: number; id: number; moved: boolean } | null>(null);
  const dragged = useRef(false);
  const [holding, setHolding] = useState(false);
  const setDrag = (dx: number) => {
    const el = ref.current;
    if (!el) return;
    const width = el.clientWidth || 1;
    el.style.setProperty("--hero-t", String(Math.min(1, Math.abs(dx) / (width * 0.45))));
    el.style.setProperty("--hero-s", dx < 0 ? "-1" : "1");
  };
  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    drag.current = { x: e.clientX, id: e.pointerId, moved: false };
    dragged.current = false;
  };
  const onPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d || d.id !== e.pointerId) return;
    const dx = e.clientX - d.x;
    if (!d.moved && Math.abs(dx) > 6) {
      d.moved = true;
      e.currentTarget.setPointerCapture(e.pointerId);
      ref.current?.classList.add("dragging");
      setHolding(true);
    }
    if (d.moved) {
      setDrag(dx);
      ref.current?.classList.toggle("drag-left", dx < 0);
      ref.current?.classList.toggle("drag-right", dx > 0);
    }
  };
  const endDrag = (e: React.PointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    drag.current = null;
    if (!d || d.id !== e.pointerId || !d.moved) return;
    dragged.current = true;
    ref.current?.classList.remove("dragging", "drag-left", "drag-right");
    setHolding(false);
    setDrag(0);
    const dx = e.clientX - d.x;
    const rtl = document.documentElement.dir === "rtl";
    if (count > 1 && Math.abs(dx) >= DRAG_TO_CHANGE) go((dx < 0) !== rtl ? 1 : -1);
  };
  const openCurrent = () => {
    if (dragged.current) {
      dragged.current = false;
      return;
    }
    const item = items[index];
    if (item) onOpen(item);
  };

  const go = useCallback((delta: number) => setIndex((i) => (i + delta + count) % count), [count]);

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

  // A new timer for every slide: changing by hand restarts the 8 seconds.
  useEffect(() => {
    if (count <= 1 || !visible || holding) return;
    const timer = window.setTimeout(() => go(1), HERO_INTERVAL_MS);
    return () => window.clearTimeout(timer);
  }, [index, count, visible, holding, go]);

  useEffect(() => {
    if (index >= count) setIndex(0);
  }, [index, count]);

  if (!count) return null;
  const near = (i: number) => i === index || i === (index + 1) % count || i === (index - 1 + count) % count;

  return (
    <section className="hero hero-carousel hero-full" ref={ref} aria-roledescription="carrossel" aria-label="Destaques" data-index={index}>
      <div
        className="hero-stage"
        role="button"
        tabIndex={0}
        aria-label={items[index] ? `${t("Ver detalhes")}: ${items[index].name}` : t("Ver detalhes")}
        onClick={openCurrent}
        onKeyDown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); openCurrent(); } }}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={endDrag}
        onPointerCancel={endDrag}
        onDragStart={(e) => e.preventDefault()}
        data-testid="hero-stage"
      >
      {items.map((item, i) => (
        <div
          key={`${item.contentType}/${item.id}`}
          className={`hero-slide ${i === index ? "active" : ""} ${count > 1 && i === (index + 1) % count ? "hero-next" : ""} ${count > 1 && i === (index - 1 + count) % count ? "hero-prev" : ""}`}
          data-type={item.contentType}
          style={near(i) && art(item) ? { backgroundImage: `url("${art(item)}")` } : undefined}
          aria-hidden={i !== index}
        >
          <div className="hero-shade">
            {item.logo ? <img className="hero-logo" src={item.logo} alt={item.name} draggable={false} /> : <h1>{item.name}</h1>}
            <div className="meta-line">
              {[item.releaseInfo, item.imdbRating && `★ ${item.imdbRating}`, item.genres.slice(0, 3).join(" · ")].filter(Boolean).join("   ")}
            </div>
            {item.description && <p className="hero-desc">{item.description}</p>}
          </div>
        </div>
      ))}
      </div>
      <button className="hero-down" aria-label={t("Ver catálogos")} title={t("Ver catálogos")} onClick={toRows} data-testid="hero-down">
        <svg viewBox="0 0 24 24" aria-hidden><path d="M6 9l6 6 6-6" /></svg>
      </button>
      {count > 1 && (
        <>
          <button className="hero-arrow prev" aria-label="Destaque anterior" onClick={() => go(-1)}>
            <svg viewBox="0 0 24 24" aria-hidden><path d="M15 5l-7 7 7 7" /></svg>
          </button>
          <button className="hero-arrow next" aria-label={t("Próximo destaque")} onClick={() => go(1)}>
            <svg viewBox="0 0 24 24" aria-hidden><path d="M9 5l7 7-7 7" /></svg>
          </button>
          <div className="hero-dots" role="tablist" aria-label={t("Escolher destaque")}>
            {items.map((item, i) => (
              <button
                key={`${item.contentType}/${item.id}`}
                role="tab"
                aria-selected={i === index}
                aria-label={t("Destaque {index}: {name}", { index: i + 1, name: item.name })}
                className={`hero-dot ${i === index ? "active" : ""}`}
                onClick={() => setIndex(i)}
              >
                {i === index && visible && <span className="hero-dot-fill" key={index} />}
              </button>
            ))}
          </div>
        </>
      )}
    </section>
  );
}
