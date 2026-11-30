// A vertical list whose rows are reordered by pressing and dragging them (arrows stay for keyboard
// users). While dragging, the held row follows the pointer and the others slide out of its way; on
// release the new order is reported. Inputs, buttons and switches inside a row keep working.

import { useRef, useState, type ReactNode } from "react";

interface Drag {
  key: string;
  from: number;
  to: number;
  dy: number;
  /** Distance one row takes (its height + the gap), and the rows' resting centres. */
  step: number;
  centres: number[];
  startY: number;
  startScroll: number;
}

const INTERACTIVE = "input, button, select, textarea, label, a, [role=switch], .toggle";

function scroller(el: HTMLElement | null): HTMLElement | null {
  for (let e = el?.parentElement ?? null; e; e = e.parentElement) {
    const o = getComputedStyle(e).overflowY;
    if ((o === "auto" || o === "scroll") && e.scrollHeight > e.clientHeight) return e;
  }
  return null;
}

export function SortableRows<T>({ items, keyOf, onReorder, children, className }: {
  items: T[];
  keyOf(item: T): string;
  onReorder(next: T[]): void;
  children(item: T, index: number, handle: ReactNode): ReactNode;
  className?: string;
}) {
  const list = useRef<HTMLDivElement>(null);
  const [drag, setDrag] = useState<Drag | null>(null);
  const pending = useRef<{ key: string; index: number; x: number; y: number; id: number } | null>(null);
  const current = useRef<Drag | null>(null);

  const rows = () => [...(list.current?.querySelectorAll<HTMLElement>(":scope > [data-sort-key]") ?? [])];

  const start = (p: NonNullable<typeof pending.current>) => {
    const els = rows();
    const rects = els.map((e) => e.getBoundingClientRect());
    const step = rects.length > 1 ? rects[1].top - rects[0].top : rects[p.index].height + 6;
    const box = scroller(list.current);
    const d: Drag = { key: p.key, from: p.index, to: p.index, dy: 0, step, centres: rects.map((r) => r.top + r.height / 2), startY: p.y, startScroll: box?.scrollTop ?? 0 };
    current.current = d;
    setDrag(d);
    document.body.classList.add("sorting");
  };

  const update = (y: number) => {
    const d = current.current;
    if (!d) return;
    const box = scroller(list.current);
    if (box) {
      const r = box.getBoundingClientRect();
      if (y < r.top + 56) box.scrollTop -= 14;
      else if (y > r.bottom - 56) box.scrollTop += 14;
    }
    const dy = y - d.startY + ((box?.scrollTop ?? 0) - d.startScroll);
    const centre = d.centres[d.from] + dy;
    let to = d.from;
    while (to > 0 && centre < d.centres[to - 1] + (d.centres[to] - d.centres[to - 1]) / 2) to--;
    while (to < d.centres.length - 1 && centre > d.centres[to + 1] - (d.centres[to + 1] - d.centres[to]) / 2) to++;
    const next = { ...d, dy, to };
    current.current = next;
    setDrag(next);
  };

  const finish = () => {
    const d = current.current;
    current.current = null;
    pending.current = null;
    document.body.classList.remove("sorting");
    if (!d) return;
    // Settle into the slot, then report the order (the rows re-render in place, without a jump).
    setDrag({ ...d, dy: (d.to - d.from) * d.step, centres: d.centres });
    window.setTimeout(() => {
      setDrag(null);
      if (d.to !== d.from) {
        const next = [...items];
        const [moved] = next.splice(d.from, 1);
        next.splice(d.to, 0, moved);
        onReorder(next);
      }
    }, 160);
  };

  const shift = (index: number): number => {
    if (!drag) return 0;
    if (index === drag.from) return drag.dy;
    if (drag.from < drag.to && index > drag.from && index <= drag.to) return -drag.step;
    if (drag.from > drag.to && index >= drag.to && index < drag.from) return drag.step;
    return 0;
  };

  return (
    <div ref={list} className={`sortable ${drag ? "is-sorting" : ""} ${className ?? ""}`}>
      {items.map((item, index) => {
        const key = keyOf(item);
        const held = drag?.key === key;
        const handle = <span className="sort-handle" aria-hidden><svg viewBox="0 0 24 24" width="16" height="16" fill="currentColor"><circle cx="9" cy="6" r="1.6" /><circle cx="15" cy="6" r="1.6" /><circle cx="9" cy="12" r="1.6" /><circle cx="15" cy="12" r="1.6" /><circle cx="9" cy="18" r="1.6" /><circle cx="15" cy="18" r="1.6" /></svg></span>;
        return (
          <div
            key={key}
            data-sort-key={key}
            className={`sortable-row ${held ? "held" : ""}`}
            style={{ transform: drag ? `translateY(${shift(index)}px)` : undefined, transition: held && current.current ? "none" : undefined }}
            onPointerDown={(e) => {
              if (e.button !== 0 || (e.target as HTMLElement).closest(INTERACTIVE)) return;
              pending.current = { key, index, x: e.clientX, y: e.clientY, id: e.pointerId };
              (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
            }}
            onPointerMove={(e) => {
              const p = pending.current;
              if (!p || p.id !== e.pointerId) return;
              if (!current.current) {
                if (Math.abs(e.clientY - p.y) < 4 && Math.abs(e.clientX - p.x) < 4) return;
                start(p);
              }
              e.preventDefault();
              update(e.clientY);
            }}
            onPointerUp={() => finish()}
            onPointerCancel={() => finish()}
          >
            {children(item, index, handle)}
          </div>
        );
      })}
    </div>
  );
}
