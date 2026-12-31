// What the Home full-screen backdrop and its fixed info block show: the current hero slide, a
// title (or collection folder) stuck by resting the mouse on a card for a second, or the
// Continue watching entry. The same "atmosphere" object feeds the backdrop and the info block.

import { api, dataEpoch, onDataEpoch } from "./api";
import { episodeCode } from "./library";
import { t } from "./i18n";
import type { CollectionView, FolderView, HistoryEntry, MetaDetails, MetaPreview } from "./types";

export interface Atmo {
  /** Stable identity: `type/id` (title), `cw:<key>`, `folder:<collection>/<folder>`. */
  key: string;
  /** Wide artwork shown full screen (a still image, never a video). */
  art: string | null;
  /** Artwork must be blurred (kept for explicit callers; Continue watching uses the title backdrop). */
  blur?: boolean;
  /** Source catalog item of a title (hero slide or locked card): fuels the ratings row. */
  preview?: MetaPreview;
  logo: string | null;
  name: string;
  /** One line under the title: year/rating/genres, or episode code and name while details load. */
  facts: string;
  desc: string | null;
  /** Click on the info block; null for Continue watching (informative only). */
  open: (() => void) | null;
  /** Continue watching waiting for the title's full details (art, logo, synopsis, ratings). */
  pendingTitle?: { contentType: string; id: string };
}

/** Handlers the Home gives its cards: entering/leaving a card with the atmosphere it shows. */
export interface HomeHover {
  enter(atmo: Atmo): void;
  leave(atmo: Atmo): void;
}

/** Resting the mouse on a card this long swaps the backdrop (same time as the hover preview). */
export const ATMO_HOVER_MS = 500;

const VIDEO = /\.(mp4|webm|m4v|mov)(\?|#|$)/i;

/** "Filme" / "Série" / "Anime" (the original's type label), for the hero info line. */
export function kindLabel(contentType: string): string {
  const kind = contentType.toLowerCase();
  if (kind === "movie") return t("Filme");
  if (kind === "series" || kind === "tv" || kind === "show") return t("Série");
  if (kind === "anime") return "Anime";
  return contentType;
}

/** Info line of a title, like the original's hero: type · genres · runtime · year. */
export function previewFacts(item: MetaPreview): string {
  return [kindLabel(item.contentType), item.genres.slice(0, 3).join(", "), item.runtime ?? "", item.releaseInfo ?? ""].filter(Boolean).join(" · ");
}

export function atmoFromItem(item: MetaPreview, open: () => void): Atmo {
  return {
    key: `${item.contentType}/${item.id}`,
    art: item.landscapePoster ?? item.banner ?? item.poster ?? null,
    preview: item,
    logo: item.logo ?? null,
    name: item.name,
    facts: previewFacts(item),
    desc: item.description ?? null,
    open,
  };
}

/** Catalog-shaped preview from the full details, so the hero info can render its facts/ratings. */
export function previewFromDetails(m: MetaDetails): MetaPreview {
  return {
    id: m.id, contentType: m.contentType, name: m.name, poster: m.poster, banner: m.background,
    logo: m.logo, posterShape: "Poster", description: m.description, releaseInfo: m.releaseInfo,
    imdbRating: m.imdbRating, genres: m.genres, landscapePoster: m.background, runtime: m.runtime,
  };
}

// Full title details for Continue watching (shared with Details through `api.details`), kept
// synchronously once loaded so a hover shows the official art/info immediately. Cleared with the
// data epoch (profile/addons change).
const titleDetails = new Map<string, MetaDetails>();
const titleRequests = new Map<string, Promise<MetaDetails | null>>();
const titleKey = (contentType: string, id: string) => `${contentType}/${id}`;
onDataEpoch(() => {
  titleDetails.clear();
  titleRequests.clear();
});

export function cachedTitleDetails(contentType: string, id: string): MetaDetails | null {
  return titleDetails.get(titleKey(contentType, id)) ?? null;
}

/** Loads the title's full details (addon + TMDB when available); failures stay uncached. */
export function loadTitleDetails(contentType: string, id: string): Promise<MetaDetails | null> {
  const key = titleKey(contentType, id);
  const cached = titleDetails.get(key);
  if (cached) return Promise.resolve(cached);
  const running = titleRequests.get(key);
  if (running) return running;
  const epoch = dataEpoch();
  let request: Promise<MetaDetails | null>;
  request = (async () => {
    try {
      let details = await api.details(contentType, id);
      if (!details.enriched) {
        try {
          details = await api.detailsEnriched(contentType, id);
        } catch {
          /* the addon's details stay when TMDB is off or does not know it */
        }
      }
      if (epoch !== dataEpoch()) return null;
      titleDetails.set(key, details.meta);
      return details.meta;
    } catch {
      return null;
    }
  })().finally(() => {
    if (titleRequests.get(key) === request) titleRequests.delete(key);
  });
  titleRequests.set(key, request);
  return request;
}

/** The continue-watching atmosphere with the title's official backdrop, logo, synopsis and ratings. */
export function atmoWithDetails(atmo: Atmo, details: MetaDetails): Atmo {
  const preview = previewFromDetails(details);
  return {
    ...atmo,
    art: details.background ?? atmo.art ?? details.poster ?? null,
    blur: false,
    preview,
    logo: details.logo ?? null,
    name: details.name || atmo.name,
    facts: previewFacts(preview),
    desc: details.description ?? null,
    pendingTitle: undefined,
  };
}

export function atmoFromContinue(entry: HistoryEntry, details?: MetaDetails | null): Atmo {
  const key = `cw:${entry.key}`;
  if (details) {
    return atmoWithDetails(
      {
        key,
        art: entry.background ?? entry.poster ?? null,
        logo: null,
        name: entry.title,
        facts: "",
        desc: null,
        open: null,
      },
      details,
    );
  }
  // Before the details answer (or if the addon has none): the saved title art, never the blurred
  // unwatched episode picture; the Home upgrades it to the official details as soon as they load.
  const preview: MetaPreview = {
    id: entry.metaId, contentType: entry.metaType, name: entry.title, poster: entry.poster,
    banner: entry.background, logo: null, posterShape: "Poster", description: null, releaseInfo: null,
    imdbRating: null, genres: [], landscapePoster: entry.background, runtime: null,
  };
  return {
    key,
    art: entry.background ?? entry.poster ?? null,
    preview,
    logo: null,
    name: entry.title,
    facts: [episodeCode(entry), entry.episodeTitle].filter(Boolean).join(" · "),
    desc: null,
    open: null,
    pendingTitle: { contentType: entry.metaType, id: entry.metaId },
  };
}

/** Still cover of a folder: the still image when there is one, never a video file. */
function folderStill(collection: CollectionView, folder: FolderView): string | null {
  const ok = (url: string | null | undefined): url is string => !!url && !VIDEO.test(url);
  if (ok(folder.stillImage)) return folder.stillImage;
  if (ok(folder.image)) return folder.image;
  return folder.backdrop ?? collection.backdrop ?? null;
}

export function atmoFromFolder(collection: CollectionView, folder: FolderView, open: () => void): Atmo {
  return {
    key: `folder:${collection.id}/${folder.id}`,
    art: folderStill(collection, folder),
    logo: folder.logo ?? null,
    name: folder.title,
    facts: collection.title,
    desc: null,
    open,
  };
}
