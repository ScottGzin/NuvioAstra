// Full-screen backdrop of the Home: the image of the title being shown (hero slide, hover-locked
// title or collection folder) under the whole screen, behind the rows, with a crossfade once the
// new image has loaded. Without an image (or with the hero turned off and nothing shown) the CSS
// keeps the app theme gradient. `data-atmo-key` / `data-atmo-art` / `data-atmo-fit` expose the
// current atmosphere.
//
// Small or non-wide artwork (collection covers, portrait/square images) is not stretched edge to
// edge: it is contained at the centre over a blurred, saturated copy of itself, so it stays clear
// instead of showing huge pixels, with no extra download.
//
// During a hero drag the neighbour slides' artwork is rendered here (`prevArt`/`nextArt`). When the
// drag ends and the slide changes, the new artwork was that neighbour: it is already decoded, so
// it replaces the old one at once in a layout effect (before the paint), with no fade back over
// the previous artwork (that was the blink between titles).

import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";

interface Props {
  art: string | null;
  atmoKey: string | null;
  /** The artwork belongs to an unwatched episode and must stay blurred (setting). */
  blur?: boolean;
  /** Artwork of the previous/next hero slide, shown while dragging the hero sideways. */
  prevArt?: string | null;
  nextArt?: string | null;
  children?: ReactNode;
}

type Layer = { url: string; soft: boolean; fade: boolean };

const FADE_MS = 650;

/** Artwork without a wide shape (or too small for the screen) is shown contained over a blur. */
function softFor(w: number, h: number): boolean {
  if (!w || !h) return false;
  return w / h < 1.25 || w < window.innerWidth * 0.5;
}

export function HomeBackdrop({ art, atmoKey, blur = false, prevArt = null, nextArt = null, children }: Props) {
  const [shown, setShown] = useState<Layer | null>(null);
  const [outgoing, setOutgoing] = useState<string | null>(null);
  const loaded = useRef(new Map<string, { w: number; h: number }>());
  const prevNeighbors = useRef<{ prev: string | null; next: string | null }>({ prev: null, next: null });
  const shownRef = useRef<Layer | null>(null);
  shownRef.current = shown;

  const remember = (url: string | null, w: number, h: number) => {
    if (url && w && h) loaded.current.set(url, { w, h });
  };
  const capture = (url: string | null) => (el: HTMLImageElement | null) => {
    if (el?.complete && el.naturalWidth) remember(url, el.naturalWidth, el.naturalHeight);
  };

  useLayoutEffect(() => {
    const old = shownRef.current;
    const wasNeighbor = !!art && (art === prevNeighbors.current.prev || art === prevNeighbors.current.next);
    prevNeighbors.current = { prev: prevArt, next: nextArt };
    if (art && old?.url === art) return;
    if (!art) {
      // Nothing shown at all: back to the theme gradient. A shown title/folder without artwork
      // keeps the previous image.
      if (!atmoKey) {
        setShown(null);
        setOutgoing(null);
      }
      return;
    }
    const known = loaded.current.get(art);
    if (known) {
      // Already decoded (usually the neighbour shown while dragging): switch at once, without
      // fading over the old artwork.
      setOutgoing(wasNeighbor ? null : old?.url ?? null);
      setShown({ url: art, soft: softFor(known.w, known.h), fade: !wasNeighbor });
      return;
    }
    let alive = true;
    const image = new Image();
    image.onload = () => {
      if (!alive) return;
      loaded.current.set(art, { w: image.naturalWidth, h: image.naturalHeight });
      setOutgoing(shownRef.current?.url ?? null);
      setShown({ url: art, soft: softFor(image.naturalWidth, image.naturalHeight), fade: true });
    };
    image.onerror = () => {
      /* keep the image that is already on screen */
    };
    image.src = art;
    return () => {
      alive = false;
      image.onload = image.onerror = null;
    };
  }, [art, atmoKey, prevArt, nextArt]);

  // Drop the outgoing image once the crossfade is over.
  useEffect(() => {
    if (!outgoing) return;
    const timer = window.setTimeout(() => setOutgoing(null), FADE_MS + 60);
    return () => window.clearTimeout(timer);
  }, [outgoing, shown]);

  return (
    <div
      className={`home-backdrop ${blur ? "blurred" : ""}`}
      data-atmo-key={atmoKey ?? ""}
      data-atmo-art={shown?.url ?? ""}
      data-atmo-fit={shown ? (shown.soft ? "contain" : "cover") : ""}
      data-atmo-blur={blur ? "true" : "false"}
    >
      {outgoing && <img className="home-backdrop-art prev" src={outgoing} alt="" draggable={false} aria-hidden />}
      {shown?.soft && (
        <img
          className="home-backdrop-art ambient"
          key={`amb-${shown.url}`}
          src={shown.url}
          alt=""
          draggable={false}
          aria-hidden
          onLoad={(e) => remember(shown.url, e.currentTarget.naturalWidth, e.currentTarget.naturalHeight)}
        />
      )}
      {shown && (
        <img
          className={`home-backdrop-art cur ${shown.soft ? "contain" : ""} ${shown.fade ? "" : "instant"}`}
          key={`cur-${shown.url}`}
          src={shown.url}
          alt=""
          draggable={false}
          aria-hidden
          ref={capture(shown.url)}
          onLoad={(e) => remember(shown.url, e.currentTarget.naturalWidth, e.currentTarget.naturalHeight)}
        />
      )}
      {nextArt && shown?.url !== nextArt && (
        <img
          className="home-backdrop-art neighbor next"
          src={nextArt}
          alt=""
          draggable={false}
          aria-hidden
          ref={capture(nextArt)}
          onLoad={(e) => remember(nextArt, e.currentTarget.naturalWidth, e.currentTarget.naturalHeight)}
        />
      )}
      {prevArt && shown?.url !== prevArt && (
        <img
          className="home-backdrop-art neighbor prev"
          src={prevArt}
          alt=""
          draggable={false}
          aria-hidden
          ref={capture(prevArt)}
          onLoad={(e) => remember(prevArt, e.currentTarget.naturalWidth, e.currentTarget.naturalHeight)}
        />
      )}
      <div className="home-backdrop-shade" aria-hidden />
      {children}
    </div>
  );
}
