// Details of a movie or series: artwork, info, genres, cast, seasons/episodes and the sources of
// the chosen title or episode (asked to the addons only when the user opens them).
// Settings → Fontes: the automatic choice of a source, trying the next sources when one fails to
// start, and playing the last link of a movie/episode again (no addon asked).

import { useEffect, useMemo, useRef, useState } from "react";
import { api, errorText } from "../api";
import { FavoriteButton } from "../components/FavoriteButton";
import { StreamList } from "../components/StreamList";
import { fallbackAfter, startDownload, viaTorbox, type ListedStream, type TorboxStates } from "../sources";
import { showToast } from "../toast";
import { TorrentStart } from "../components/TorrentStart";
import { clock, episodeCode, libraryItemFromDetails, playbackItem, remaining, useLibraryVersion } from "../library";
import { streamSource, usePlayer } from "../player/PlayerContext";
import { hasAired } from "../player/episodes";
import { useScreens } from "../screens";
import type { Details as DetailsData, HistoryEntry, MetaPreview, MetaRef, MetaVideo, SourceSettings, StreamEntry, TitleProgress, TmdbCompany, TmdbEntityKind } from "../types";
import { PosterCard } from "../components/PosterCard";
import { ExternalRatings } from "../components/ExternalRatings";
import { addonLabel, locale, t } from "../i18n";

interface Props {
  /** Type and id exactly as the catalog item gave them (validated by `metaRef`); `resume` when
   *  opened from Continue watching / history (selects that movie/episode and resumes). */
  item: MetaRef;
  onBack(): void;
  /** Opens another title (More like this, the movie's collection). */
  onOpen?(item: MetaPreview): void;
  /** Opens a person's, studio's or network's page (TMDB). */
  onEntity?(kind: TmdbEntityKind, id: number, name: string): void;
}

/** A horizontal row of titles (More like this, the collection). */
function TitleRow({ title, items, onOpen, testId }: { title: string; items: MetaPreview[]; onOpen?(item: MetaPreview): void; testId: string }) {
  if (items.length === 0 || !onOpen) return null;
  return (
    <section className="details-section row-section" data-testid={testId}>
      <header className="row-header"><h2>{title}</h2></header>
      <div className="row-track">
        {items.map((item) => <PosterCard key={`${item.contentType}/${item.id}`} item={item} onOpen={onOpen} />)}
      </div>
    </section>
  );
}

function Companies({ label, list, kind, onEntity }: { label: string; list: TmdbCompany[]; kind: TmdbEntityKind; onEntity?: Props["onEntity"] }) {
  if (list.length === 0) return null;
  return (
    <div className="fact tmdb-companies" data-testid={`tmdb-${kind}`}>
      <dt>{label}</dt>
      <dd>
        {list.map((c) =>
          c.id != null && onEntity ? (
            <button key={`${c.id}-${c.name}`} className="company-chip" onClick={() => onEntity(kind, c.id!, c.name)} title={c.name}>
              {c.logo ? <img src={c.logo} alt={c.name} /> : c.name}
            </button>
          ) : (
            <span key={c.name} className="company-chip">{c.logo ? <img src={c.logo} alt={c.name} /> : c.name}</span>
          ),
        )}
      </dd>
    </div>
  );
}

/** TMDB's status words. */
const STATUS: Record<string, string> = {
  Released: "Lançado", Ended: "Finalizada", "Returning Series": "Em exibição", Canceled: "Cancelada", "In Production": "Em produção",
  Planned: "Planejado", "Post Production": "Pós-produção", Rumored: "Rumor", Pilot: "Piloto",
};

/** "BR, US" (TMDB codes) as country names in the interface language; other texts as they are. */
function regionNames(value: string | null): string | null {
  if (!value || !/^[A-Z]{2}(, ?[A-Z]{2})*$/.test(value.trim())) return value;
  try {
    const names = new Intl.DisplayNames([locale()], { type: "region" });
    return value.split(",").map((c) => names.of(c.trim()) ?? c.trim()).join(", ");
  } catch {
    return value;
  }
}

/** "pt" (an ISO code) as the language name; other texts as they are. */
function languageName(value: string | null): string | null {
  if (!value || !/^[a-z]{2,3}$/.test(value.trim())) return value;
  try {
    const name = new Intl.DisplayNames([locale()], { type: "language" }).of(value.trim());
    return name ? name.charAt(0).toLocaleUpperCase(locale()) + name.slice(1) : value;
  } catch {
    return value;
  }
}

function episodeLabel(v: MetaVideo): string {
  return v.season != null && v.episode != null ? t("T{season} E{episode}", { season: v.season, episode: v.episode }) : "";
}

const SEASON_PREVIEW_MS = 500;

function seasonTitle(s: number): string {
  return s === 0 ? t("Especiais") : t("Temporada {season}", { season: s });
}

/** Season pills: a horizontal strip dragged sideways; resting the mouse 0.5 s on a season shows
 *  only that season's own artwork (video seasonPoster, else the addon `seasonPosters` map, else
 *  the series poster/backdrop — never an episode still). */
function SeasonTabs({ seasons, season, onPick, videos, seasonPosters, poster, backdrop }: { seasons: number[]; season: number | null; onPick(season: number): void; videos: MetaVideo[]; seasonPosters?: Record<string, string>; poster: string | null; backdrop: string | null }) {
  const [preview, setPreview] = useState<{ season: number; left: number; top: number } | null>(null);
  const timer = useRef(0);
  const cancel = () => {
    window.clearTimeout(timer.current);
    timer.current = 0;
  };
  useEffect(() => cancel, []);
  const hide = () => {
    cancel();
    setPreview(null);
  };
  const artFor = (s: number) => {
    const list = videos.filter((v) => v.season === s);
    const seasonArt = list.find((v) => v.seasonPoster?.trim())?.seasonPoster
      ?? seasonPosters?.[String(s)]?.trim()
      ?? null;
    const portrait = !!(seasonArt || poster);
    return { img: seasonArt ?? poster ?? backdrop ?? null, portrait };
  };
  const enter = (s: number, el: HTMLElement) => {
    cancel();
    const r = el.getBoundingClientRect();
    const { portrait } = artFor(s);
    const W = portrait ? 132 : 230, H = portrait ? 198 : 129;
    timer.current = window.setTimeout(() => {
      let left = r.left + r.width / 2 - W / 2;
      left = Math.max(12, Math.min(window.innerWidth - W - 12, left));
      const top = r.top > H + 24 ? r.top - H - 12 : Math.min(window.innerHeight - H - 12, r.bottom + 12);
      setPreview({ season: s, left, top });
    }, SEASON_PREVIEW_MS);
  };
  const count = preview ? videos.filter((v) => v.season === preview.season).length : 0;
  const art = preview ? artFor(preview.season) : null;
  return (
    <div className="season-tabs-wrap">
      <div className="season-tabs" role="tablist" aria-label={t("Temporadas")}>
        {seasons.map((s) => (
          <button
            key={s}
            role="tab"
            aria-selected={season === s}
            className={`season-tab ${season === s ? "active" : ""}`}
            data-season={s}
            onClick={() => { hide(); onPick(s); }}
            onPointerEnter={(e) => { if (e.pointerType !== "touch") enter(s, e.currentTarget); }}
            onPointerLeave={hide}
            onPointerCancel={hide}
            onBlur={hide}
          >
            {seasonTitle(s)}
          </button>
        ))}
      </div>
      {preview && art && (
        <div
          className={`season-preview ${art.portrait ? "portrait" : "landscape"}`}
          style={{ left: preview.left, top: preview.top }}
          role="tooltip"
          data-testid="season-preview"
          data-season={preview.season}
        >
          <div className="season-preview-art">
            {art.img ? <img src={art.img} alt="" draggable={false} /> : <span>{seasonTitle(preview.season)}</span>}
          </div>
          {count > 0 && <span className="season-preview-count">{t("{n} episódios", { n: count })}</span>}
        </div>
      )}
    </div>
  );
}

/** "More like this" as a poster grid like the reference: metadata and rating over the artwork. */
function MoreLikeThis({ items, onOpen }: { items: MetaPreview[]; onOpen?: (item: MetaPreview) => void }) {
  return (
    <div className="mlt-grid" data-testid="more-like-this">
      {items.map((item) => {
        const meta = [item.releaseInfo, item.genres[0]].filter(Boolean).join(" | ");
        const art = item.poster ?? item.landscapePoster ?? item.banner;
        return (
          <button
            key={`${item.contentType}/${item.id}`}
            className="mlt-card"
            data-id={item.id}
            data-content-type={item.contentType}
            onClick={() => onOpen?.(item)}
            title={item.name}
          >
            <div className="mlt-art">
              {art ? <img src={art} alt="" loading="lazy" decoding="async" draggable={false} /> : <span className="card-fallback">{item.name}</span>}
              <div className="mlt-shade" aria-hidden />
              <div className="mlt-meta">
                <span className="mlt-meta-label">{meta}</span>
                {item.imdbRating && <span className="mlt-score">{item.imdbRating}</span>}
              </div>
            </div>
            <div className="mlt-title">{item.name}</div>
          </button>
        );
      })}
    </div>
  );
}

function PlayGlyph() {
  return <svg viewBox="0 0 24 24" width="18" height="18" aria-hidden fill="currentColor"><path d="M8 5.2v13.6L19 12 8 5.2Z" /></svg>;
}
function ReplayGlyph() {
  return <svg viewBox="0 0 24 24" width="20" height="20" aria-hidden fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M4 12a8 8 0 1 0 2.3-5.6" /><path d="M4 4.5v5h5" /></svg>;
}
function TrailerGlyph() {
  return <svg viewBox="0 0 24 24" width="20" height="20" aria-hidden fill="none" stroke="currentColor" strokeWidth="2" strokeLinejoin="round"><rect x="3" y="4.5" width="18" height="15" rx="3" /><path d="M10 9.2v5.6l4.8-2.8L10 9.2Z" fill="currentColor" stroke="none" /></svg>;
}
function ShuffleGlyph() {
  return <svg viewBox="0 0 24 24" width="20" height="20" aria-hidden fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M4 7h3.2c4.8 0 5.8 10 10.6 10H20" /><path d="m17 14.5 3 2.5-3 2.5" /><path d="M4 17h3.2c1.7 0 2.9-1.2 4-2.8" /><path d="M13.2 9.8C14.3 8.2 15.5 7 17.8 7H20" /><path d="m17 4.5 3 2.5-3 2.5" /></svg>;
}
function CheckGlyph() {
  return <svg viewBox="0 0 24 24" width="20" height="20" aria-hidden fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round"><circle cx="12" cy="12" r="8.5" /><path d="m8.2 12.2 2.5 2.5 5-5.2" /></svg>;
}

type DetailsTab = "episodes" | "cast" | "more" | "details";

export function Details({ item, onBack, onOpen, onEntity }: Props) {
  const { contentType, id } = item;
  const player = usePlayer();
  const [data, setData] = useState<DetailsData | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [season, setSeason] = useState<number | null>(null);
  const [selected, setSelected] = useState<MetaVideo | "movie" | null>(null);
  const [tab, setTab] = useState<DetailsTab | null>(null);
  /** The title whose long synopsis is open in full. */
  const [openDesc, setOpenDesc] = useState<string | null>(null);
  // "Recarregar" of the sources panel: counts clicks for the title/episode shown (0 for another one).
  const [reload, setReload] = useState({ at: "", n: 0 });
  const [reloading, setReloading] = useState(false);
  const [fromStart, setFromStart] = useState(false);
  /** Torrent source being started by the P2P engine (before the player opens). */
  const [torrent, setTorrent] = useState<StreamEntry | null>(null);
  const [trailerBusy, setTrailerBusy] = useState(false);
  const [progress, setProgress] = useState<TitleProgress | null>(null);
  const version = useLibraryVersion();
  const sources = useRef<HTMLElement>(null);
  const [sourceSettings, setSourceSettings] = useState<SourceSettings | null>(null);
  const screens = useScreens();
  const [trailerLanguage, setTrailerLanguage] = useState("original");
  const localizedTrailer = trailerLanguage !== "original";
  /** The sources panel's list in order (for "Tentar outra fonte se falhar"). */
  const listed = useRef<{ list: ListedStream[]; torbox: TorboxStates }>({ list: [], torbox: {} });
  /** A source that is starting while the next ones wait in case it fails. */
  const attempt = useRef<{ key: string; next: StreamEntry[]; loaded: boolean; timer: number } | null>(null);

  useEffect(() => {
    api.settingsGet().then((v) => {
      setSourceSettings(v.settings.sources);
      setTrailerLanguage(v.settings.trailer?.language ?? "original");
    }, () => {});
  }, []);

  // Saved progress of this title (NextGen data only; refreshed after each save).
  useEffect(() => {
    let cancelled = false;
    api.libraryTitleProgress(id).then((p) => !cancelled && setProgress(p), () => {});
    return () => {
      cancelled = true;
    };
  }, [id, version]);

  useEffect(() => {
    let cancelled = false;
    setData(null);
    setError(null);
    setSelected(null);
    api.details(contentType, id).then(
      (d) => {
        if (cancelled) return;
        setData(d);
        // Then completed from TMDB (when it is set up); the addon's details stay if it fails.
        if (!d.enriched) api.detailsEnriched(contentType, id).then((e) => !cancelled && setData(e), () => {});
        const resume = item.resume;
        const target = resume && d.seasons.length > 0
          ? d.meta.videos.find((v) => (resume.videoId && v.id === resume.videoId) || (v.season === resume.season && v.episode === resume.episode))
          : undefined;
        setSeason(target?.season ?? d.seasons.find((s) => s > 0) ?? d.seasons[0] ?? null);
        if (resume) setSelected(d.seasons.length > 0 ? target ?? null : "movie");
      },
      (e) => !cancelled && setError(errorText(e)),
    );
    return () => {
      cancelled = true;
    };
    // `item.resume` is read once per title (the component is keyed by type/id).
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [contentType, id]);

  useEffect(() => {
    // The panel is sticky on the right: keep it in view (series: chosen far down the episode list).
    if (selected) sources.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
  }, [selected]);

  const episodes = useMemo(
    () => (data?.meta.videos ?? []).filter((v) => v.season === season).sort((a, b) => (a.episode ?? 0) - (b.episode ?? 0)),
    [data, season],
  );
  const isSeries = (data?.seasons.length ?? 0) > 0;

  /** Progress of the movie or of one episode (each episode has its own). */
  const entryFor = (target: MetaVideo | "movie" | null): HistoryEntry | undefined => {
    if (!target || !progress) return undefined;
    return target === "movie"
      ? progress.entries.find((e) => e.season == null && e.episode == null)
      : progress.entries.find((e) => e.season === target.season && e.episode === target.episode);
  };
  const selectedEntry = entryFor(selected);
  const resumeAt = !fromStart && selectedEntry?.inProgress ? selectedEntry.positionMs : null;

  const choose = (target: MetaVideo | "movie", start = false) => {
    setFromStart(start);
    setSelected(target);
    void reuseLastLink(target, start);
  };

  /** "Marcar como assistido" (`markWatched` / `unmarkWatched`): a movie, an episode or a season. */
  const setWatched = async (targets: (MetaVideo | "movie")[], watched: boolean) => {
    if (!data) return;
    const m = data.meta;
    await api.librarySetWatched(
      { contentType: m.contentType, id: m.id, name: m.name, poster: m.poster, releaseInfo: m.releaseInfo },
      targets.map((v) => (v === "movie" ? { season: null, episode: null, videoId: m.id } : { season: v.season, episode: v.episode, videoId: v.id })),
      watched,
    ).catch((e) => window.alert(errorText(e)));
  };

  /** "Episódio aleatório" (`RandomEpisodePicker` of the original): an aired episode of a regular
   *  season, unwatched ones first, not repeating until every candidate was picked (this session). */
  const randomEpisode = () => {
    if (!data) return;
    const aired = data.meta.videos.filter((v) => v.season != null && v.season > 0 && v.episode != null && hasAired(v.released));
    if (!aired.length) return;
    const watched = new Set((progress?.entries ?? []).filter((e) => e.completed).map((e) => `${e.season}:${e.episode}`));
    const key = `nuvio.shuffle.${data.meta.id}`;
    let used: string[] = [];
    try {
      used = JSON.parse(sessionStorage.getItem(key) ?? "[]");
    } catch {
      used = [];
    }
    const current = selected && selected !== "movie" ? selected.id : null;
    const unwatched = aired.filter((v) => !watched.has(`${v.season}:${v.episode}`));
    const base = unwatched.length ? unwatched : aired;
    let pool = base.filter((v) => !used.includes(v.id) && v.id !== current);
    if (!pool.length) {
      used = [];
      pool = base.filter((v) => v.id !== current);
      if (!pool.length) pool = base;
    }
    const pick = pool[Math.floor(Math.random() * pool.length)];
    try {
      sessionStorage.setItem(key, JSON.stringify([...used, pick.id]));
    } catch {
      /* not remembered */
    }
    setSeason(pick.season);
    choose(pick);
  };

  /** "Reutilizar último link": plays the link this movie/episode last played from, if fresh. */
  const reuseLastLink = async (target: MetaVideo | "movie", fromBeginning: boolean) => {
    if (!data || !sourceSettings?.reuseLastLink) return;
    const video = target === "movie" ? null : target;
    const item = playbackItem(data.meta, video);
    if (!(await api.lastLinkHas(item).catch(() => false))) return;
    const entry = entryFor(target);
    const at = !fromBeginning && entry?.inProgress ? entry.positionMs / 1000 : null;
    void player.play(() => api.lastLinkPlay(at, item), {
      title: data.meta.name,
      subtitle: video ? `${episodeLabel(video)} · ${video.title}` : data.meta.releaseInfo ?? undefined,
      view: "full",
      episode: video ? { meta: data.meta, video } : undefined,
      movie: video ? undefined : data.meta,
    });
  };

  /** Trailer in the app's player; closing it returns here. Not saved to history or progress.
   *  With "Idioma dos trailers" set, YouTube is searched for that language first; without a fitting
   *  video the addon's trailer plays. */
  const playTrailer = async () => {
    if (!data || (!data.trailer && !localizedTrailer)) return;
    setTrailerBusy(true);
    const addonTrailer = data.trailer;
    const start = async () => {
      if (localizedTrailer) {
        try {
          return await api.trailerPlayLocalized(data.meta.name, data.meta.releaseInfo ?? null);
        } catch (e) {
          if (!addonTrailer) throw new Error(t("Nenhum trailer nesse idioma foi encontrado no YouTube."));
          console.info("trailer: sem versão no idioma escolhido", errorText(e));
        }
      }
      return api.trailerPlay(addonTrailer!.key);
    };
    await player.play(start, { title: data.meta.name, subtitle: addonTrailer && !localizedTrailer ? t("Trailer · {name}", { name: addonTrailer.name }) : t("Trailer"), view: "full" });
    setTrailerBusy(false);
  };

  const downloadRequest = (stream: StreamEntry) => {
    const video = selected && selected !== "movie" ? selected : null;
    return {
      key: stream.key, title: data!.meta.name, subtitle: video ? `${episodeLabel(video)} · ${video.title}` : null,
      poster: data!.meta.poster, season: video?.season ?? null, episode: video?.episode ?? null, playback: playbackItem(data!.meta, video),
    };
  };

  const [preparing, setPreparing] = useState<string | null>(null);

  const play = async (stream: StreamEntry, prepared = false, torbox: TorboxStates = {}, chain: StreamEntry[] | null = null) => {
    if (!data) return;
    const video = selected && selected !== "movie" ? selected : null;
    if (stream.kind === "external") {
      api.streamOpenExternal(stream.key).catch((e) => window.alert(errorText(e)));
      return;
    }
    // Sources tried next if this one does not start (Settings → Fontes).
    const s = sourceSettings;
    const next = s?.fallbackOnFailure ? chain ?? fallbackAfter(listed.current.list, stream.key, listed.current.torbox, s.fallbackMaxSources - 1) : [];
    window.clearTimeout(attempt.current?.timer);
    attempt.current = null;
    let direct = stream.kind === "direct";
    if (!prepared && stream.kind !== "direct") {
      setPreparing(stream.key);
      try {
        direct = await viaTorbox(stream, torbox, { season: video?.season ?? null, episode: video?.episode ?? null });
      } catch (e) {
        setPreparing(null);
        window.alert(errorText(e));
        return;
      }
      setPreparing(null);
    }
    if (stream.kind === "torrent" && !prepared && !direct) {
      setTorrent(stream);
      return;
    }
    const subtitle = video ? `${episodeLabel(video)} · ${video.title}` : data.meta.releaseInfo ?? undefined;
    const start = resumeAt !== null ? resumeAt / 1000 : null;
    const begin = stream.kind === "youTube"
      ? () => api.streamPlayYoutube(stream.key, start, playbackItem(data.meta, video))
      : () => api.playStream(stream.key, start, playbackItem(data.meta, video));
    if (next.length) {
      const timer = window.setTimeout(() => {
        if (attempt.current?.key === stream.key && !attempt.current.loaded) failed(stream.key);
      }, (s?.fallbackStartupTimeoutSeconds ?? 15) * 1000);
      attempt.current = { key: stream.key, next, loaded: false, timer };
    }
    void player
      .play(begin, {
        title: data.meta.name,
        subtitle,
        view: "full",
        episode: video ? { meta: data.meta, video } : undefined,
        movie: video ? undefined : data.meta,
        torrent: stream.kind === "torrent" && !direct,
        source: streamSource(stream),
        download: downloadRequest(stream),
      })
      .then((ok) => {
        // A torrent whose player could not open: its P2P session ends too.
        if (!ok && stream.kind === "torrent" && !direct) void api.torrentStop();
        if (!ok) failed(stream.key);
      });
  };

  /** The source did not start: the next one of the chain, if any. */
  const failed = (key: string) => {
    const current = attempt.current;
    if (!current || current.key !== key) return;
    window.clearTimeout(current.timer);
    attempt.current = null;
    const [next, ...rest] = current.next;
    if (!next) return;
    showToast(t("A fonte não abriu. Tentando a próxima: {name}", { name: next.name || t("Fonte") }));
    void play(next, false, listed.current.torbox, rest);
  };

  // Started (loaded) or failed (error) while waiting with a fallback chain.
  useEffect(() => {
    const current = attempt.current;
    if (!current) return;
    if (player.snapshot?.error) failed(current.key);
    else if (player.snapshot?.loaded) {
      window.clearTimeout(current.timer);
      attempt.current = null;
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [player.snapshot?.error, player.snapshot?.loaded]);
  useEffect(() => {
    // The user closed the player: nothing more is tried.
    if (!player.session && attempt.current) {
      window.clearTimeout(attempt.current.timer);
      attempt.current = null;
    }
  }, [player.session]);

  if (error) {
    return (
      <div className="screen-message">
        <button className="back" onClick={onBack}>←</button> {t("Não foi possível abrir os detalhes:")} {error}
      </div>
    );
  }
  if (!data) return <div className="screen-message">{t("Carregando detalhes…")}</div>;
  const m = data.meta;
  const shownId = selected === "movie" ? m.id : selected?.id ?? "";
  const movieEntry = entryFor("movie");
  const resumeVideo = progress?.resume ? m.videos.find((v) => v.season === progress.resume!.season && v.episode === progress.resume!.episode) : undefined;

  const seasonAired = episodes.filter((v) => hasAired(v.released));
  const seasonWatched = seasonAired.length > 0 && seasonAired.every((v) => entryFor(v)?.completed);
  const regularSeasons = data.seasons.filter((s) => s > 0);
  const seasonCount = regularSeasons.length || data.seasons.length;
  const seasonsLabel = seasonCount <= 1 ? t("Temporada {season}", { season: 1 }) : t("{n} temporadas", { n: seasonCount });
  const aired = m.videos.filter((v) => hasAired(v.released));
  const firstEpisode = [...(aired.length ? aired : m.videos)].sort(
    (a, b) => ((a.season || 1) - (b.season || 1)) || ((a.episode ?? 0) - (b.episode ?? 0)),
  )[0] ?? null;

  const facts = (
    [
      [t("Direção"), m.director.join(", ")],
      [t("Roteiro"), m.writer.join(", ")],
      [t("Classificação"), m.ageRating],
      [t("Situação"), m.status && t(STATUS[m.status] ?? m.status)],
      [t("País"), regionNames(m.country)],
      [t("Idioma"), languageName(m.language)],
      [t("Prêmios"), m.awards],
      [t("Site"), m.website],
    ] as const
  ).filter(([, v]) => v);
  const hasCompanies = (data.extras?.companies.length ?? 0) > 0 || (data.extras?.networks.length ?? 0) > 0;
  const collectionItems = data.extras?.collection ?? [];
  const moreItems = data.extras?.moreLikeThis ?? [];
  const tabs: { id: DetailsTab; label: string }[] = [];
  if (isSeries) tabs.push({ id: "episodes", label: t("Episódios") });
  if (screens.detailsShowCast && m.cast.length > 0) tabs.push({ id: "cast", label: t("Elenco") });
  if (collectionItems.length > 0 || moreItems.length > 0) tabs.push({ id: "more", label: t("Mais como este") });
  tabs.push({ id: "details", label: t("Detalhes") });
  const activeTab: DetailsTab = tab && tabs.some((x) => x.id === tab) ? tab : tabs[0].id;
  const longDesc = (m.description?.length ?? 0) > 260;
  const descOpen = openDesc === m.id;

  return (
    <div className={`details details-bg-${screens.detailsBackground}`} data-id={m.id} data-content-type={m.contentType}>
      {screens.detailsBackground !== "none" && <div className="details-backdrop" style={m.background ? { backgroundImage: `url("${m.background}")` } : undefined} />}
      <div className="details-body">
        <button className="back" onClick={onBack} aria-label={t("Voltar")}>←</button>
        <div className={`details-layout ${selected ? "with-sources" : ""}`}>
        <div className="details-main">
        <header className="details-head dt-hero">
          <div className="details-info">
            {m.logo ? <img className="details-logo" src={m.logo} alt={m.name} /> : <h1>{m.name}</h1>}
            <div className="meta-line dt-meta">
              {m.releaseInfo && <span>{m.releaseInfo}</span>}
              {isSeries && seasonCount > 0 && <span className="dt-seasons">{seasonsLabel}</span>}
              {m.runtime && <span>{m.runtime}</span>}
              {m.ageRating && <span className="dt-age">{m.ageRating}</span>}
            </div>
            <ExternalRatings contentType={m.contentType} id={m.id} fallbackImdb={m.imdbRating} />
            {m.genres.length > 0 && <div className="dt-genres-line">{m.genres.slice(0, 5).join(" · ")}</div>}
            {m.description && (
              <div className="dt-desc-wrap">
                <p className={`details-desc ${longDesc && !descOpen ? "clamped" : ""}`}>{m.description}</p>
                {longDesc && (
                  <button className="link dt-more" onClick={() => setOpenDesc(descOpen ? null : m.id)}>
                    {descOpen ? t("Mostrar menos") : t("Ler mais")}
                  </button>
                )}
              </div>
            )}
            <div className="details-actions dt-actions">
              {!isSeries && (movieEntry?.inProgress ? (
                <>
                  <button className="primary dt-play" data-testid="watch" onClick={() => choose("movie")}>
                    <span className="dt-play-icon"><PlayGlyph /></span>
                    <span className="dt-play-text"><b>{t("Continuar")}</b><small>{clock(movieEntry.positionMs)}</small></span>
                  </button>
                  <button className="dt-round" data-testid="watch-from-start" title={t("Assistir do início")} aria-label={t("Assistir do início")} onClick={() => choose("movie", true)}><ReplayGlyph /></button>
                </>
              ) : (
                <button className="primary dt-play" data-testid="watch" onClick={() => choose("movie", true)}>
                  <span className="dt-play-icon"><PlayGlyph /></span>
                  <span className="dt-play-text"><b>{t("Assistir")}</b>{m.runtime && <small>{m.runtime}</small>}</span>
                </button>
              ))}
              {isSeries && resumeVideo && progress?.resume && (
                <button className="primary dt-play" data-testid="resume-episode" onClick={() => { setSeason(resumeVideo.season); choose(resumeVideo); }}>
                  <span className="dt-play-icon"><PlayGlyph /></span>
                  <span className="dt-play-text"><b>{t("Continuar")} {episodeCode(progress.resume)}</b><small>{clock(progress.resume.positionMs)}</small></span>
                </button>
              )}
              {isSeries && !(resumeVideo && progress?.resume) && firstEpisode && (
                <button className="primary dt-play" data-testid="watch" onClick={() => { setSeason(firstEpisode.season); choose(firstEpisode); }}>
                  <span className="dt-play-icon"><PlayGlyph /></span>
                  <span className="dt-play-text"><b>{t("Assistir")} {episodeLabel(firstEpisode)}</b>{m.runtime && <small>{m.runtime}</small>}</span>
                </button>
              )}
              {(data.trailer || localizedTrailer) && (
                <button className="dt-round" data-testid="watch-trailer" disabled={trailerBusy} onClick={() => void playTrailer()} title={trailerBusy ? t("Carregando trailer…") : t("Assistir trailer")} aria-label={trailerBusy ? t("Carregando trailer…") : t("Assistir trailer")}>
                  {trailerBusy ? <span className="spinner" aria-hidden /> : <TrailerGlyph />}
                </button>
              )}
              {isSeries && (
                <button className="dt-round" data-testid="random-episode" title={t("Escolhe um episódio já lançado, de preferência um que você ainda não viu, sem repetir até passar por todos.")} aria-label={t("🔀 Episódio aleatório")} onClick={randomEpisode}>
                  <ShuffleGlyph />
                </button>
              )}
              {!isSeries && (
                <button className={`dt-round ${movieEntry?.completed ? "on" : ""}`} data-testid="mark-watched" aria-pressed={!!movieEntry?.completed} title={movieEntry?.completed ? t("Desmarcar como assistido") : t("Marcar como assistido")} aria-label={movieEntry?.completed ? t("Desmarcar como assistido") : t("Marcar como assistido")} onClick={() => void setWatched(["movie"], !movieEntry?.completed)}>
                  <CheckGlyph />
                </button>
              )}
              <FavoriteButton item={libraryItemFromDetails(m)} variant="round" />
            </div>
            {!isSeries && movieEntry && !movieEntry.completed && movieEntry.fraction > 0 && (
              <div className="dt-progress" data-testid="movie-progress">
                <div className="progress inline"><div style={{ width: `${Math.max(2, movieEntry.fraction * 100)}%` }} /></div>
                <span>{[t("{time} assistidos", { time: clock(movieEntry.positionMs) }), remaining(movieEntry)].filter(Boolean).join(" · ")}</span>
              </div>
            )}
            {!isSeries && movieEntry?.completed && <div className="dt-progress done" data-testid="movie-progress">{t("✓ Assistido")}</div>}
          </div>
        </header>

        {player.error && <div className="row-error">{t("Falha ao reproduzir:")} {player.error}</div>}

        <div className="dt-tabs-wrap">
          <div className="dt-tabs" role="tablist" aria-label={t("Detalhes")}>
            {tabs.map((x) => (
              <button key={x.id} role="tab" aria-selected={activeTab === x.id} className={`dt-tab ${activeTab === x.id ? "active" : ""}`} data-tab={x.id} onClick={() => setTab(x.id)}>
                {x.label}
              </button>
            ))}
          </div>
          <div className="dt-tab-panel" role="tabpanel" data-tab={activeTab}>
            {activeTab === "episodes" && isSeries && (
              <section className="dt-episodes" data-testid="episodes-section">
                <div className="dt-season-bar">
                  <SeasonTabs seasons={data.seasons} season={season} onPick={setSeason} videos={m.videos} seasonPosters={m.seasonPosters} poster={m.poster} backdrop={m.background} />
                  <div className="dt-episodes-side">
                    <span className="muted small">{t("{n} episódios", { n: episodes.length })}</span>
                    {seasonAired.length > 0 && (
                      <button className={`chip season-watched ${seasonWatched ? "active" : ""}`} data-testid="mark-season" onClick={() => void setWatched(seasonAired, !seasonWatched)}>
                        {seasonWatched ? t("Desmarcar temporada") : t("✓ Marcar temporada como assistida")}
                      </button>
                    )}
                  </div>
                </div>
                <div className={`episodes episodes-${screens.detailsEpisodeStyle}`} data-testid="episodes-row">
                  {episodes.map((v) => {
                    const e = entryFor(v);
                    const spoiler = screens.detailsBlurUnwatched && !e?.completed;
                    return (
                      <div key={v.id} className={`episode-wrap ${spoiler ? "spoiler" : ""} ${e?.completed ? "seen" : ""}`}>
                        <button
                          className={`episode-watched ${e?.completed ? "on" : ""}`}
                          aria-label={e?.completed ? t("Desmarcar como assistido") : t("Marcar como assistido")}
                          title={e?.completed ? t("Desmarcar como assistido") : t("Marcar como assistido")}
                          disabled={!hasAired(v.released)}
                          onClick={() => void setWatched([v], !e?.completed)}
                          data-testid="episode-watched"
                        >
                          ✓
                        </button>
                        <button className={`episode ${selected !== "movie" && selected?.id === v.id ? "active" : ""}`} onClick={() => choose(v)} data-episode={`${v.season}:${v.episode}`}>
                          <div className="episode-thumb">
                            {v.thumbnail && <img src={v.thumbnail} alt="" loading="lazy" decoding="async" />}
                            <span className="episode-num">{episodeLabel(v)}</span>
                            <span className="episode-play" aria-hidden>▶</span>
                            {e && !e.completed && e.fraction > 0 && <div className="progress"><div style={{ width: `${Math.max(2, e.fraction * 100)}%` }} /></div>}
                          </div>
                          <div className="episode-text">
                            <div className="episode-title">{v.title || episodeLabel(v)}</div>
                            <div className="episode-meta muted small">
                              {v.released && <span>{new Date(v.released).toLocaleDateString(locale(), { day: "2-digit", month: "short", year: "numeric", timeZone: "UTC" })}</span>}
                              {e && (
                                <span className="episode-progress" data-testid="episode-progress">
                                  {e.completed ? t("✓ Assistido") : t("{time} assistidos", { time: clock(e.positionMs) }) + (remaining(e) ? ` · ${remaining(e)}` : "")}
                                </span>
                              )}
                            </div>
                            {v.overview && <div className="episode-overview">{v.overview}</div>}
                          </div>
                        </button>
                      </div>
                    );
                  })}
                </div>
              </section>
            )}

            {activeTab === "cast" && (
              <section className="dt-cast" data-testid="cast-tab">
                <div className="cast">
                  {m.cast.slice(0, 30).map((p) => {
                    const body = (
                      <>
                        <div className="person-photo">{p.photo ? <img src={p.photo} alt="" loading="lazy" /> : p.name.slice(0, 1)}</div>
                        <div className="person-name">{p.name}</div>
                        {p.role && <div className="person-role">{t(p.role)}</div>}
                      </>
                    );
                    return p.tmdbId != null && onEntity ? (
                      <button key={`${p.name}-${p.role ?? ""}`} className="person person-link" onClick={() => onEntity("person", p.tmdbId!, p.name)} data-person={p.tmdbId}>{body}</button>
                    ) : (
                      <div key={`${p.name}-${p.role ?? ""}`} className="person">{body}</div>
                    );
                  })}
                </div>
              </section>
            )}

            {activeTab === "more" && (
              <section className="dt-more" data-testid="more-tab">
                <TitleRow title={data.extras?.collectionName ?? t("Coleção")} items={collectionItems} onOpen={onOpen} testId="tmdb-collection" />
                {moreItems.length > 0 && <MoreLikeThis items={moreItems} onOpen={onOpen} />}
              </section>
            )}

            {activeTab === "details" && (
              <section className="dt-about dt-tab-about" data-testid="about">
                <div className="dt-about-card">
                  {m.poster && <img className="details-poster" src={m.poster} alt="" />}
                  <div className="dt-about-text">
                    {screens.detailsShowInfo && facts.length > 0 && (
                      <dl className="facts">
                        {facts.map(([k, v]) => (
                          <div key={k} className="fact"><dt>{k}</dt><dd>{v}</dd></div>
                        ))}
                      </dl>
                    )}
                    {hasCompanies && (
                      <dl className="facts production-facts production" data-testid="production">
                        <Companies label={t("Estúdios")} list={data.extras?.companies ?? []} kind="company" onEntity={onEntity} />
                        <Companies label={t("Canais")} list={data.extras?.networks ?? []} kind="network" onEntity={onEntity} />
                      </dl>
                    )}
                    <div className="dt-source muted small">{t("Detalhes por")} {addonLabel(data.addonName)}</div>
                  </div>
                </div>
              </section>
            )}
          </div>
        </div>
        </div>

        {selected && (
          <aside className="sources-panel" ref={sources} aria-label={t("Fontes")} data-testid="sources-panel">
            <header className="sources-header">
              <div>
                <h2>{t("Fontes")}</h2>
                <div className="muted small">
                  {selected === "movie" ? m.name : `${episodeLabel(selected)} · ${selected.title}`}
                  {resumeAt !== null && <span data-testid="resume-note"> · {t("continua de {time}", { time: clock(resumeAt) })}</span>}
                </div>
              </div>
              <div className="sources-actions">
                <button
                  className={`icon-btn sources-reload ${reloading ? "busy" : ""}`}
                  aria-label={t("Recarregar fontes")}
                  title={t("Recarregar fontes")}
                  onClick={() => setReload((r) => ({ at: shownId, n: (r.at === shownId ? r.n : 0) + 1 }))}
                  data-testid="sources-reload"
                >
                  <svg viewBox="0 0 24 24" width="16" height="16" aria-hidden fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                    <path d="M20 11a8 8 0 1 0-2.3 5.7" />
                    <path d="M20 4v7h-7" />
                  </svg>
                </button>
                <button className="icon-btn" aria-label={t("Fechar fontes")} onClick={() => setSelected(null)}>✕</button>
              </div>
            </header>
            <div className="sources-body">
              {preparing && <div className="muted small torbox-preparing" role="status"><span className="spinner" aria-hidden /> {t("Abrindo pelo serviço debrid…")}</div>}
              <StreamList
                contentType={m.contentType}
                id={selected === "movie" ? m.id : selected.id}
                onPlay={(stream, torbox) => void play(stream, false, torbox)}
                onDownload={(stream) => void startDownload(downloadRequest(stream))}
                reload={reload.at === shownId ? reload.n : 0}
                onLoading={setReloading}
                onList={(list, torbox) => { listed.current = { list, torbox }; }}
                showBadges={sourceSettings?.showBadges ?? true}
                auto={sourceSettings && sourceSettings.autoPlayMode !== "MANUAL" && !player.session
                  ? { mode: sourceSettings.autoPlayMode, regex: sourceSettings.autoPlayRegex, addons: sourceSettings.autoPlaySelectedAddons, timeoutSeconds: sourceSettings.autoPlayTimeoutSeconds }
                  : null}
                onAuto={(stream, torbox) => {
                  showToast(t("Fonte escolhida automaticamente: {name}", { name: stream.name || t("Fonte") }));
                  void play(stream, false, torbox);
                }}
              />
            </div>
          </aside>
        )}
        </div>
      </div>
      {torrent && (
        <TorrentStart
          stream={torrent}
          onCancel={() => setTorrent(null)}
          onReady={() => {
            const s = torrent;
            setTorrent(null);
            void play(s, true);
          }}
        />
      )}
    </div>
  );
}
