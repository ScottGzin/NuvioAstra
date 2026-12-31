// Ratings of a title on the details page (`MetaExternalRating` rows of the original), as one tidy
// line of the services' real marks with their values (same logos and units as the Home hero).
// Falls back to the catalog's IMDb rating when MDBList is off, has no key or does not know it.

import { useEffect, useState } from "react";
import { api } from "../api";
import type { ExternalRating } from "../types";
import { RATING_LABELS } from "./MdbListSettings";
import { RatingLogo } from "./RatingLogos";
import { decimal, t } from "../i18n";

/** IMDb and MyAnimeList out of 10, Letterboxd out of 5, the others as a percentage. */
function shown(r: ExternalRating): string {
  if (r.max === 10) return decimal(r.value, 1);
  if (r.max === 5) return `${decimal(r.value, 1)}/5`;
  return r.source === "metacritic" ? String(Math.round(r.value)) : `${Math.round(r.value)}%`;
}

export function ExternalRatings({ contentType, id, fallbackImdb }: { contentType: string; id: string; fallbackImdb?: string | null }) {
  const [list, setList] = useState<ExternalRating[]>([]);

  useEffect(() => {
    let cancelled = false;
    setList([]);
    api.mdblistRatings(contentType, id).then((r) => !cancelled && setList(r), () => {});
    return () => {
      cancelled = true;
    };
  }, [contentType, id]);

  let ratings = list;
  if (ratings.length === 0 && fallbackImdb) {
    const value = Number(fallbackImdb);
    if (Number.isFinite(value) && value > 0) ratings = [{ source: "imdb", value, max: 10, certified: false }];
  }
  if (ratings.length === 0) return null;
  return (
    <div className="external-ratings" data-testid="external-ratings">
      {ratings.map((r) => (
        <span key={r.source} className={`ext-rating ext-${r.source} ${r.certified ? "certified" : ""}`} title={`${t(RATING_LABELS[r.source] ?? r.source)}${r.certified ? ` — ${t("certificado")}` : ""}`} data-source={r.source}>
          <RatingLogo source={r.source} />
          <span className="ext-value">{shown(r)}</span>
        </span>
      ))}
    </div>
  );
}
