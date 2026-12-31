// Logos of the rating services, bundled with the app (`web/public/ratings/*.svg`, copied into the
// installation and embedded in the executable): loaded once from local files, reused for every
// title, no web request when the mouse moves.

import type { ReactNode } from "react";

export function RatingLogo({ source }: { source: string }): ReactNode {
  if (!/^[a-z]+$/.test(source)) return null;
  return (
    <img
      className={`hero-rate-logo ${source}`}
      src={`./ratings/${source}.svg`}
      alt=""
      draggable={false}
      loading="eager"
      decoding="async"
    />
  );
}
