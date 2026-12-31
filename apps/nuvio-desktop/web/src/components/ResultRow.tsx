// A horizontal row of already loaded titles (Search results), with the same look as the Home
// rows: one line of posters, dragged with the mouse (no arrow buttons).

import type { MetaPreview } from "../types";
import { PosterCard } from "./PosterCard";
import { addonLabel, localizeCatalogTitle } from "../i18n";

interface Props {
  title: string;
  addonName: string;
  items: MetaPreview[];
  onOpen(item: MetaPreview): void;
}

export function ResultRow({ title, addonName, items, onOpen }: Props) {
  return (
    <section className="row-section">
      <header className="row-header">
        <h2>{localizeCatalogTitle(title)}</h2>
        <span className="muted small">{addonLabel(addonName)}</span>
      </header>
      <div className="row-track">
        {items.map((item) => <PosterCard key={`${item.contentType}/${item.id}`} item={item} onOpen={onOpen} />)}
      </div>
    </section>
  );
}
