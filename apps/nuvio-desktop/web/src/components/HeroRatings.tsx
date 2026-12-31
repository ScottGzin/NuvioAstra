// Hero info second line, like the original's featured title: age rating and status badges, then
// the MDBList ratings as logos with their values. Ratings come from the user's own MDBList key
// (nothing is shown when it is off or unknown); without MDBList the catalog's IMDb rating is shown
// in the same style.
//
// Every featured title is prefetched (age/status from details + MDBList ratings) and kept in a
// synchronous cache: when a slide changes (automatic advance or drag preview) the ratings are
// already there on the first render, never appearing little by little.

import { useEffect, useState } from "react";
import { api, onDataEpoch } from "../api";
import type { ExternalRating } from "../types";
import { RATING_LABELS } from "./MdbListSettings";
import { RatingLogo } from "./RatingLogos";
import { decimal, t } from "../i18n";

/** Same units as the details page: IMDb/MAL out of 10, Letterboxd out of 5, MetaCritic whole, the rest %. */
function text(r: ExternalRating): string {
  if (r.max === 10) return decimal(r.value, 1);
  if (r.max === 5) return `${decimal(r.value, 1)}/5`;
  return r.source === "metacritic" ? String(Math.round(r.value)) : `${Math.round(r.value)}%`;
}

export interface HeroRatingData {
  age: string;
  status: string;
  ratings: ExternalRating[];
}

const ratingsCache = new Map<string, HeroRatingData>();
const ratingsPending = new Map<string, Promise<HeroRatingData>>();
const ratingsSubs = new Map<string, Set<() => void>>();
const ratingsKey = (contentType: string, id: string) => `${contentType.trim()}/${id.trim()}`;
const EMPTY_RATINGS: ExternalRating[] = [];

function notifyRatings(key: string) {
  for (const listener of ratingsSubs.get(key) ?? []) listener();
}

function subscribeRatings(key: string, listener: () => void): () => void {
  let set = ratingsSubs.get(key);
  if (!set) {
    set = new Set();
    ratingsSubs.set(key, set);
  }
  set.add(listener);
  return () => {
    set!.delete(listener);
    if (!set!.size) ratingsSubs.delete(key);
  };
}

function clearRatingsCache() {
  ratingsCache.clear();
  ratingsPending.clear();
  for (const key of [...ratingsSubs.keys()]) notifyRatings(key);
}

onDataEpoch(() => clearRatingsCache());
if (typeof window !== "undefined") {
  window.addEventListener("nuvio:mdblist-changed", clearRatingsCache);
}

/** Loads (once) the age/status and ratings of a title for the hero; failures count as empty. */
export function prefetchHeroRatings(contentType: string, id: string): Promise<HeroRatingData> {
  const key = ratingsKey(contentType, id);
  const done = ratingsCache.get(key);
  if (done) return Promise.resolve(done);
  const running = ratingsPending.get(key);
  if (running) return running;
  let request: Promise<HeroRatingData>;
  request = Promise.allSettled([api.details(contentType, id), api.mdblistRatings(contentType, id)]).then(([details, ratings]) => {
    const data: HeroRatingData = {
      age: details.status === "fulfilled" ? details.value.meta.ageRating?.trim() ?? "" : "",
      status: details.status === "fulfilled" ? details.value.meta.status?.trim() ?? "" : "",
      ratings: ratings.status === "fulfilled" ? ratings.value : EMPTY_RATINGS,
    };
    if (ratingsPending.get(key) === request) {
      ratingsPending.delete(key);
      ratingsCache.set(key, data);
      notifyRatings(key);
    }
    return data;
  });
  ratingsPending.set(key, request);
  return request;
}

export function heroRatingsReady(contentType: string, id: string): boolean {
  return ratingsCache.has(ratingsKey(contentType, id));
}

export function HeroRatings({ contentType, id, fallbackImdb }: { contentType: string; id: string; fallbackImdb?: string | null }) {
  const key = ratingsKey(contentType, id);
  const [data, setData] = useState<HeroRatingData | null>(() => ratingsCache.get(key) ?? null);

  useEffect(() => {
    let alive = true;
    const sync = () => {
      if (!alive) return;
      const cached = ratingsCache.get(key) ?? null;
      setData(cached);
      // A cache clear (profile/addons/MDBList changes) asks for the data again.
      if (!cached) void prefetchHeroRatings(contentType, id);
    };
    const unsubscribe = subscribeRatings(key, sync);
    sync();
    return () => {
      alive = false;
      unsubscribe();
    };
  }, [key, contentType, id]);

  const ready = data !== null;
  const age = data?.age ?? "";
  const status = data?.status ?? "";
  let list = data?.ratings ?? EMPTY_RATINGS;
  if (ready && list.length === 0 && fallbackImdb) {
    const value = Number(fallbackImdb);
    if (Number.isFinite(value) && value > 0) list = [{ source: "imdb", value, max: 10, certified: false }];
  }
  const hasBadges = ready && (!!age || !!status);
  if (!ready || (!hasBadges && list.length === 0)) {
    return <div className="hero-ratings" data-ready={ready ? "true" : "false"} aria-hidden="true" />;
  }
  return (
    <div className="hero-ratings" data-ready="true" data-testid="hero-ratings">
      {age && <span className="hero-badge">{age}</span>}
      {status && <span className="hero-badge">{status}</span>}
      {hasBadges && list.length > 0 && <span className="hero-ratings-sep" aria-hidden="true" />}
      {list.map((r) => (
        <span
          key={r.source}
          className={`hero-rate hero-rate-${r.source} ${r.certified ? "certified" : ""}`}
          title={`${t(RATING_LABELS[r.source] ?? r.source)}${r.certified ? ` · ${t("certificado")}` : ""}`}
          data-source={r.source}
        >
          <RatingLogo source={r.source} />
          <span className="hero-rate-val">{text(r)}</span>
        </span>
      ))}
    </div>
  );
}
