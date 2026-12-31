// Home: hero + catalog and collection rows, in the user's saved order (Rust applies the original's
// home settings). Catalog rows load lazily as they approach the viewport; collection rows show
// their folders at once.
//
// "Home cinema": a full-screen fixed backdrop shows the atmosphere (hero slide, a title/folder
// stuck by resting the mouse 0.5 s on a card, or a Continue watching entry); the hero info block
// sits at the middle-left on the hero-only first page and moves to the middle of the hero area
// once the rows are up; the rows live in their own scroll window that starts at ~52% of the Home
// height (`homePager.ts` turns the wheel into one-row page steps). The hero is built once per
// Home load, so coming back to Home keeps the same featured titles.

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, dataEpoch, errorText, onDataEpoch, onLateAddons } from "../api";
import { CatalogRow } from "../components/CatalogRow";
import { CollectionRow } from "../components/CollectionRow";
import { ContinueWatchingRow } from "../components/ContinueWatching";
import { HeroCarousel } from "../components/HeroCarousel";
import { prefetchHeroRatings } from "../components/HeroRatings";
import { HomeBackdrop } from "../components/HomeBackdrop";
import { onHoverPreviewClose } from "../components/HoverPreview";
import { atmoFromItem, atmoWithDetails, cachedTitleDetails, loadTitleDetails, ATMO_HOVER_MS, type Atmo, type HomeHover } from "../homeAtmo";
import { installHomePager } from "../homePager";
import type { CollectionView, FolderView, HistoryEntry, HomeRow, HomeView, MetaPreview } from "../types";
import { addonLabel, localizeCatalogTitle, t } from "../i18n";

interface Props {
  onOpen(item: MetaPreview): void;
  onResume(entry: HistoryEntry): void;
  /** Continue watching set to open the details page. */
  onOpenEntry?(entry: HistoryEntry): void;
  onOpenFolder(collection: CollectionView, folder: FolderView): void;
}

const HERO_ITEM_LIMIT = 8;
const HERO_WAIT_MS = 3500;
const EMPTY: MetaPreview[] = [];

let viewCache: HomeView | null = null;
let heroCache: MetaPreview[] | null = null;
// Rows depend on the profile's addons and Home settings.
onDataEpoch(() => {
  viewCache = null;
  heroCache = null;
});

function shuffle<T>(list: T[]): T[] {
  const out = [...list];
  for (let i = out.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    [out[i], out[j]] = [out[j], out[i]];
  }
  return out;
}

/** Titles per Home row; the "+" at the end opens the whole catalog. */
const ROW_LIMIT = 20;

export function Home({ onOpen, onResume, onOpenEntry, onOpenFolder }: Props) {
  const [view, setView] = useState<HomeView | null>(viewCache);
  const [error, setError] = useState<string | null>(null);
  const [hero, setHero] = useState<MetaPreview[] | null>(heroCache);
  const [generation, setGeneration] = useState(0);
  const rows = view?.rows ?? null;

  // The hero index lives here (controlled): the slide, its info and the backdrop change in the
  // same render, so a drag never flashes the previous title. Atmosphere: the hero slide or the
  // title/folder stuck by hover.
  const [heroIndex, setHeroIndex] = useState(0);
  const [locked, setLocked] = useState<Atmo | null>(null);
  const [heroOnly, setHeroOnly] = useState(true); // page 0: only the hero, rows still below the window
  const lockedRef = useRef<Atmo | null>(null);
  const pending = useRef<{ key: string; timer: number; atmo: Atmo } | null>(null);
  const homeRef = useRef<HTMLDivElement>(null);
  const windowRef = useRef<HTMLDivElement>(null);

  // Settings → Início changes (order, visibility, titles, hero) and collections received from the
  // account reload the rows.
  useEffect(
    () =>
      api.onHomeSettingsChanged(() => {
        viewCache = null;
        heroCache = null;
        setHero(null);
        setGeneration((g) => g + 1);
      }),
    [],
  );

  // Addons that answered late: the rows are read again in place (the old ones stay until then).
  useEffect(() => onLateAddons(() => {
    viewCache = null;
    setGeneration((g) => g + 1);
  }), []);

  useEffect(() => {
    if (viewCache) return;
    const epoch = dataEpoch();
    let replaced = false;
    api.homeRows().then(
      (v) => {
        // Answer for the previous profile/addons, or for the layout before a newer change (a sync
        // often ends while the first answer is still waiting for the addons).
        if (replaced || epoch !== dataEpoch()) return;
        viewCache = v;
        setView(v);
      },
      (e) => !replaced && setError(errorText(e)),
    );
    return () => {
      replaced = true;
    };
  }, [generation]);

  useEffect(() => {
    if (!view || !view.heroEnabled || heroCache) return;
    const epoch = dataEpoch();
    const sources = view.heroSources;
    const pages: MetaPreview[][] = sources.map(() => []);
    let done = false;
    let alive = true;
    let revealTimer = 0;
    let revealed = false;
    const finish = () => {
      if (done || epoch !== dataEpoch()) return;
      done = true;
      const seen = new Set<string>();
      const candidates = pages.flat().filter((i) => {
        const key = `${i.contentType}:${i.id}`;
        if (seen.has(key) || !(i.landscapePoster || i.banner)) return false;
        seen.add(key);
        return true;
      });
      const list = shuffle(candidates).slice(0, HERO_ITEM_LIMIT);
      const reveal = () => {
        if (!alive || revealed || epoch !== dataEpoch()) return;
        revealed = true;
        window.clearTimeout(revealTimer);
        heroCache = list;
        setHero(list);
      };
      if (!list.length) {
        reveal();
        return;
      }
      // Warm the age/status and ratings of every featured title (shared synchronous cache with
      // HeroRatings, so automatic changes and drag previews show them at once). The hero waits
      // for them (at most 1.2 s, so a slow ratings service never holds the screen) and then
      // appears already complete instead of building the ratings in front of the user.
      const loads = list.map((item) => prefetchHeroRatings(item.contentType, item.id));
      void Promise.all(loads).then(reveal, reveal);
      revealTimer = window.setTimeout(reveal, 1200);
    };
    const timer = window.setTimeout(finish, HERO_WAIT_MS);
    Promise.allSettled(
      sources.map((key, i) => api.catalogPage(key, null).then((p) => { pages[i] = p.items; })),
    ).then(finish);
    return () => {
      done = true;
      alive = false;
      window.clearTimeout(timer);
      if (revealTimer) window.clearTimeout(revealTimer);
    };
  }, [view]);

  const heroOn = !!(view?.heroEnabled && view.heroSources.length > 0);
  const heroList = heroOn ? (hero ?? EMPTY) : EMPTY;
  const heroCount = heroList.length;
  const heroSafe = heroCount > 0 ? ((heroIndex % heroCount) + heroCount) % heroCount : 0;
  const heroItem = heroCount > 0 ? heroList[heroSafe] : null;

  // One 0.5-second hover timer for the whole Home. Leaving a card cancels only its own pending
  // timer; a lock already reached stays until another card locks, or the hero controls are used.
  const cancelPending = useCallback((key?: string) => {
    const p = pending.current;
    if (!p || (key !== undefined && p.key !== key)) return;
    window.clearTimeout(p.timer);
    pending.current = null;
  }, []);

  // Continue watching starts with the saved card art while the full title details load; when they
  // arrive the pending/locked atmosphere is upgraded in place (official backdrop, logo, synopsis,
  // ratings) without restarting the 0.5 s timer.
  const resolveDetails = useCallback((atmo: Atmo) => {
    const ref = atmo.pendingTitle;
    if (!ref) return;
    const apply = (meta: NonNullable<ReturnType<typeof cachedTitleDetails>>) => {
      const p = pending.current;
      if (p?.key === atmo.key) {
        p.atmo = atmoWithDetails(p.atmo, meta);
        return;
      }
      const cur = lockedRef.current;
      if (cur?.key === atmo.key) {
        const full = atmoWithDetails(cur, meta);
        lockedRef.current = full;
        setLocked(full);
      }
    };
    const cached = cachedTitleDetails(ref.contentType, ref.id);
    if (cached) {
      apply(cached);
      return;
    }
    void loadTitleDetails(ref.contentType, ref.id).then((meta) => {
      if (meta) apply(meta);
    });
  }, []);

  const arm = useCallback((atmo: Atmo) => {
    if (lockedRef.current?.key === atmo.key) {
      resolveDetails(atmo);
      return;
    }
    if (pending.current?.key === atmo.key) return;
    cancelPending();
    const ref = atmo.pendingTitle;
    const cached = ref ? cachedTitleDetails(ref.contentType, ref.id) : null;
    const resolved = cached ? atmoWithDetails(atmo, cached) : atmo;
    const timer = window.setTimeout(() => {
      const p = pending.current;
      pending.current = null;
      if (!p) return;
      lockedRef.current = p.atmo;
      setLocked(p.atmo);
    }, ATMO_HOVER_MS);
    pending.current = { key: resolved.key, timer, atmo: resolved };
    if (ref && !cached) resolveDetails(resolved);
  }, [cancelPending, resolveDetails]);

  const leave = useCallback((atmo: Atmo) => cancelPending(atmo.key), [cancelPending]);

  const clearLock = useCallback(() => {
    cancelPending();
    lockedRef.current = null;
    setLocked(null);
  }, [cancelPending]);

  // The hover preview closing before the lock (the pointer left card and preview) cancels the timer.
  useEffect(() => onHoverPreviewClose((item) => cancelPending(`${item.contentType}/${item.id}`)), [cancelPending]);
  useEffect(() => () => {
    if (pending.current) window.clearTimeout(pending.current.timer);
  }, []);

  const homeHover = useMemo<HomeHover>(() => ({ enter: arm, leave }), [arm, leave]);

  // One wheel gesture = one row: the rows window scrolls page by page.
  const hasRows = rows !== null && rows.length > 0;
  useEffect(() => {
    const host = homeRef.current, scroller = windowRef.current;
    if (!hasRows || !host || !scroller) return;
    return installHomePager(host, scroller, () =>
      Array.from(scroller.querySelectorAll<HTMLElement>(".home-rows > section.row-section")),
    );
  }, [hasRows, generation]);

  // Hero-only first page (the rows sit one window below): the hero info block centres on the
  // screen there and moves up to the middle of the hero area once the rows are up (CSS). Coming
  // back to this page (scrollTop 0) releases any hover lock from the rows, so the full-screen
  // hero shows the automatic featured titles configured by the user again (and autoplay resumes).
  useEffect(() => {
    const scroller = windowRef.current;
    if (!hasRows || !scroller) return;
    let frame = 0;
    const update = () => {
      frame = 0;
      const only = scroller.scrollTop <= 4;
      if (only) clearLock();
      setHeroOnly((prev) => (prev === only ? prev : only));
    };
    const onScroll = () => {
      if (!frame) frame = requestAnimationFrame(update);
    };
    scroller.addEventListener("scroll", onScroll, { passive: true });
    update();
    return () => {
      scroller.removeEventListener("scroll", onScroll);
      if (frame) cancelAnimationFrame(frame);
    };
  }, [hasRows, clearLock]);

  const heroAtmo = useMemo(
    () => (heroOn && heroItem ? atmoFromItem(heroItem, () => onOpen(heroItem)) : null),
    [heroOn, heroItem, onOpen],
  );
  const shown = locked ?? heroAtmo;
  // Neighbour artwork for the hero drag preview (only while no title is locked).
  const heroIdx = heroItem ? heroSafe : -1;
  const artOf = (item: MetaPreview | undefined) => (item ? item.landscapePoster ?? item.banner ?? item.poster ?? null : null);
  const canSlide = heroOn && heroCount > 1 && heroIdx >= 0 && locked === null;
  const dragPrev = canSlide ? artOf(heroList[(heroIdx - 1 + heroCount) % heroCount]) : null;
  const dragNext = canSlide ? artOf(heroList[(heroIdx + 1) % heroCount]) : null;

  // "Ver todos": the catalog opens in the folder screen as a one-catalog grid (pages load as it scrolls).
  const seeAll = (row: HomeRow) => {
    const title = localizeCatalogTitle(row.title);
    onOpenFolder(
      { id: `catalog_${row.key}`, title: addonLabel(row.addonName), backdrop: null, pinToTop: false, viewMode: "TABBED_GRID", showAllTab: false, folders: [] },
      {
        id: row.key, title, image: null, stillImage: null, emoji: null, shape: "poster", hideTitle: false, backdrop: null, logo: null,
        sources: [{ key: row.key, genre: null, label: title, addonName: row.addonName, contentType: row.contentType, supportsPagination: row.supportsPagination }],
        skippedSources: 0,
      },
    );
  };

  if (error) return <div className="screen-message">{t("Não foi possível ler os addons:")} {error}</div>;
  if (!rows) return <div className="screen-message">{t("Carregando catálogos…")}</div>;
  if (!rows.length) return <div className="screen-message">{t("Nenhum catálogo disponível. Ative ou adicione um addon em Configurações → Addons para ver catálogos na tela inicial.")}</div>;

  return (
    <div className={`home ${heroOnly ? "hero-only" : ""} ${heroOnly && shown?.open ? "hero-clickable" : ""}`} ref={homeRef}>
      <HomeBackdrop art={shown?.art ?? null} atmoKey={shown?.key ?? null} blur={!!shown?.blur} prevArt={dragPrev} nextArt={dragNext} />
      {(heroOn || locked) && (
        <div className="home-hero">
          <HeroCarousel
            items={heroList}
            index={heroSafe}
            onIndex={setHeroIndex}
            shown={shown}
            locked={locked !== null}
            onManual={clearLock}
          />
        </div>
      )}
      <div
        className="home-window"
        ref={windowRef}
        onClick={(e) => {
          // Hero-only page: a click anywhere on the empty rows area opens the featured title.
          const sc = windowRef.current;
          if (!sc || sc.scrollTop > 4) return;
          const target = e.target as Element;
          if (target.closest(".card, button, a, input, .ui-select")) return;
          shown?.open?.();
        }}
      >
        <div className="home-rows">
          <ContinueWatchingRow onResume={onResume} onOpenEntry={onOpenEntry} homeHover={homeHover} />
          {rows.map((row) =>
            row.collection ? (
              <CollectionRow key={`${generation}:${row.key}`} title={row.title} collection={row.collection} onOpenFolder={onOpenFolder} homeHover={homeHover} />
            ) : (
              <CatalogRow key={`${generation}:${row.key}`} row={row} onOpen={onOpen} limit={ROW_LIMIT} onSeeAll={seeAll} homeHover={homeHover} />
            ),
          )}
        </div>
      </div>
    </div>
  );
}
