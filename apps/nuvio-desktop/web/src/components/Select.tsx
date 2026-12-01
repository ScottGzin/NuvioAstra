// The app's own drop-down list, in place of the system one (which looked like a web page's): the
// same <option>/<optgroup> children and the same onChange as a <select>, so it swaps in as is. The
// list opens below the button (above when there is no room), the chosen item is marked in cyan,
// long lists get a search field, and it works by keyboard (arrows, Enter, Esc, typing).

import { Children, Fragment, isValidElement, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { t } from "../i18n";

interface Opt {
  value: string;
  label: ReactNode;
  text: string;
  disabled: boolean;
  group: string | null;
}

function textOf(node: ReactNode): string {
  return Children.toArray(node).map((c) => (typeof c === "string" || typeof c === "number" ? String(c) : isValidElement<{ children?: ReactNode }>(c) ? textOf(c.props.children) : "")).join("");
}

function collect(children: ReactNode, group: string | null = null, out: Opt[] = []): Opt[] {
  for (const child of Children.toArray(children)) {
    if (!isValidElement<{ value?: string | number; children?: ReactNode; disabled?: boolean; label?: string }>(child)) continue;
    if (child.type === "option") {
      const label = child.props.children;
      const text = textOf(label);
      out.push({ value: String(child.props.value ?? text), label, text, disabled: !!child.props.disabled, group });
    } else if (child.type === "optgroup") {
      collect(child.props.children, child.props.label ?? null, out);
    } else if (child.type === Fragment) {
      collect(child.props.children, group, out);
    }
  }
  return out;
}

const fold = (s: string) => s.normalize("NFD").replace(/[̀-ͯ]/g, "").toLowerCase();
const SEARCH_FROM = 12;

type Props = Omit<React.ButtonHTMLAttributes<HTMLButtonElement>, "value" | "onChange"> & {
  value: string | number;
  onChange?(event: React.ChangeEvent<HTMLSelectElement>): void;
  children: ReactNode;
};

export function Select({ value, onChange, children, className, disabled, style, ...rest }: Props) {
  const options = useMemo(() => collect(children), [children]);
  const current = options.find((o) => o.value === String(value));
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const [place, setPlace] = useState<{ left: number; top: number; width: number; maxHeight: number; up: boolean } | null>(null);
  const button = useRef<HTMLButtonElement>(null);
  const pop = useRef<HTMLDivElement>(null);
  const typed = useRef({ text: "", at: 0 });

  const shown = useMemo(() => {
    const q = fold(query.trim());
    return q ? options.filter((o) => fold(o.text).includes(q)) : options;
  }, [options, query]);

  const choose = (o: Opt | undefined) => {
    if (!o || o.disabled) return;
    setOpen(false);
    button.current?.focus();
    if (o.value !== String(value)) onChange?.({ target: { value: o.value }, currentTarget: { value: o.value } } as unknown as React.ChangeEvent<HTMLSelectElement>);
  };

  const measure = () => {
    const r = button.current?.getBoundingClientRect();
    if (!r) return;
    const below = window.innerHeight - r.bottom - 12;
    const above = r.top - 12;
    const want = Math.min(360, options.length * 36 + (options.length >= SEARCH_FROM ? 52 : 12));
    const up = below < Math.min(want, 220) && above > below;
    const width = Math.min(Math.max(r.width + 40, 240), window.innerWidth - 16);
    const left = Math.min(Math.max(8, r.left), window.innerWidth - width - 8);
    setPlace({ left, width, up, top: up ? r.top - 6 : r.bottom + 6, maxHeight: Math.max(140, Math.min(360, up ? above : below)) });
  };

  useLayoutEffect(() => {
    if (!open) return;
    measure();
    setQuery("");
    setActive(Math.max(0, options.findIndex((o) => o.value === String(value))));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  // The chosen item in view when the list opens; the active one while moving with the keyboard.
  useEffect(() => {
    if (!open) return;
    pop.current?.querySelector<HTMLElement>(`[data-index="${active}"]`)?.scrollIntoView({ block: "nearest" });
  }, [open, active, place]);

  useEffect(() => {
    if (!open) return;
    const outside = (e: Event) => {
      const target = e.target as Node;
      if (pop.current?.contains(target) || button.current?.contains(target)) return;
      setOpen(false);
    };
    const scrolled = (e: Event) => {
      if (pop.current?.contains(e.target as Node)) return;
      setOpen(false);
    };
    window.addEventListener("pointerdown", outside, true);
    window.addEventListener("scroll", scrolled, true);
    window.addEventListener("resize", () => setOpen(false), { once: true });
    window.addEventListener("blur", () => setOpen(false), { once: true });
    return () => {
      window.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("scroll", scrolled, true);
    };
  }, [open]);

  const move = (dir: 1 | -1) => {
    if (!shown.length) return;
    let i = active;
    for (let n = 0; n < shown.length; n++) {
      i = (i + dir + shown.length) % shown.length;
      if (!shown[i].disabled) break;
    }
    setActive(i);
  };

  const key = (e: React.KeyboardEvent) => {
    if (!open) {
      if (["ArrowDown", "ArrowUp", "Enter", " "].includes(e.key)) {
        e.preventDefault();
        setOpen(true);
      }
      return;
    }
    if (e.key === "ArrowDown") { e.preventDefault(); move(1); }
    else if (e.key === "ArrowUp") { e.preventDefault(); move(-1); }
    else if (e.key === "Home") { e.preventDefault(); setActive(0); }
    else if (e.key === "End") { e.preventDefault(); setActive(shown.length - 1); }
    else if (e.key === "Enter") { e.preventDefault(); choose(shown[active]); }
    else if (e.key === "Escape" || e.key === "Tab") { e.preventDefault(); e.stopPropagation(); setOpen(false); button.current?.focus(); }
    else if (options.length < SEARCH_FROM && e.key.length === 1) {
      // Typing jumps to the item that starts with what was typed.
      const now = Date.now();
      typed.current = { text: (now - typed.current.at < 700 ? typed.current.text : "") + fold(e.key), at: now };
      const i = shown.findIndex((o) => fold(o.text).startsWith(typed.current.text));
      if (i >= 0) setActive(i);
    }
  };

  let lastGroup: string | null = null;
  return (
    <>
      <button
        {...rest}
        ref={button}
        type="button"
        className={`ui-select ${className ?? ""} ${open ? "open" : ""}`}
        style={style}
        disabled={disabled}
        aria-haspopup="listbox"
        aria-expanded={open}
        data-value={String(value)}
        onClick={() => setOpen((v) => !v)}
        onKeyDown={key}
      >
        <span className="ui-select-label">{current?.label ?? ""}</span>
        <svg className="ui-select-chevron" viewBox="0 0 24 24" width="14" height="14" aria-hidden fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round"><path d="m6 9 6 6 6-6" /></svg>
      </button>
      {open && place && createPortal(
        <div
          ref={pop}
          className={`ui-select-pop ${place.up ? "up" : ""}`}
          style={{ left: place.left, width: place.width, maxHeight: place.maxHeight, ...(place.up ? { bottom: window.innerHeight - place.top } : { top: place.top }) }}
          role="listbox"
          aria-label={rest["aria-label"]}
          onKeyDown={key}
        >
          {options.length >= SEARCH_FROM && (
            <div className="ui-select-search">
              <svg viewBox="0 0 24 24" width="15" height="15" aria-hidden fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round"><circle cx="11" cy="11" r="6.5" /><path d="m16 16 4 4" /></svg>
              <input autoFocus value={query} placeholder={t("Procurar…")} aria-label={t("Procurar…")} onChange={(e) => { setQuery(e.target.value); setActive(0); }} />
            </div>
          )}
          <div className="ui-select-list">
            {shown.map((o, i) => {
              const head = o.group !== lastGroup && o.group ? o.group : null;
              lastGroup = o.group;
              const chosen = o.value === String(value);
              return (
                <Fragment key={`${o.group ?? ""}:${o.value}`}>
                  {head && <div className="ui-select-group">{head}</div>}
                  <div
                    role="option"
                    aria-selected={chosen}
                    aria-disabled={o.disabled || undefined}
                    data-index={i}
                    data-value={o.value}
                    className={`ui-select-item ${chosen ? "chosen" : ""} ${i === active ? "active" : ""} ${o.disabled ? "disabled" : ""}`}
                    onMouseEnter={() => setActive(i)}
                    onClick={() => choose(o)}
                  >
                    <span>{o.label}</span>
                  </div>
                </Fragment>
              );
            })}
            {!shown.length && <div className="ui-select-empty">{t("Nada encontrado.")}</div>}
          </div>
        </div>,
        document.body,
      )}
    </>
  );
}
