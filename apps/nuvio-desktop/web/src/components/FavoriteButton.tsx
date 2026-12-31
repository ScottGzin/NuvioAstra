// Save/remove a movie or series. The mark comes from the shared Library store, so the same title
// shows the same state on every screen; clicking never asks the addons anything.

import { memo, useState } from "react";
import { libraryItemFromPreview, toggleFavorite, useIsFavorite } from "../library";
import type { LibraryItem, MetaPreview } from "../types";
import { t } from "../i18n";

interface Props {
  item: MetaPreview | Omit<LibraryItem, "savedAtEpochMs">;
  /** `icon`: heart over a card. `pill`: labeled button. `round`: round icon button (Details hero). */
  variant?: "icon" | "pill" | "round";
}

export const FavoriteButton = memo(function FavoriteButton({ item, variant = "icon" }: Props) {
  const on = useIsFavorite(item.contentType, item.id);
  const [failed, setFailed] = useState(false);
  const label = on ? t("Remover da Biblioteca") : t("Salvar na Biblioteca");
  const click = (e: React.MouseEvent) => {
    e.stopPropagation();
    e.preventDefault();
    setFailed(false);
    const input = "landscapePoster" in item ? libraryItemFromPreview(item) : item;
    toggleFavorite(input).catch(() => setFailed(true));
  };
  return (
    <button
      className={`fav-btn ${variant} ${on ? "on" : ""} ${failed ? "failed" : ""}`}
      aria-pressed={on}
      aria-label={label}
      title={failed ? t("Não foi possível salvar. Tente de novo.") : label}
      data-testid="favorite"
      onClick={click}
    >
      {variant === "round" ? (
        <svg viewBox="0 0 24 24" width="20" height="20" aria-hidden fill={on ? "currentColor" : "none"} stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <path d="M6.5 4.5h11a1 1 0 0 1 1 1V20l-6.5-4.2L5.5 20V5.5a1 1 0 0 1 1-1Z" />
        </svg>
      ) : (
        <>
          <span aria-hidden>{on ? "♥" : "♡"}</span>
          {variant === "pill" && <span>{on ? t("Na Biblioteca") : t("Salvar")}</span>}
        </>
      )}
    </button>
  );
});
