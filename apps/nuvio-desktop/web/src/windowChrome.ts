// Custom window buttons for the frameless main window: the bar is invisible and only the minimise,
// maximise/restore and close buttons fade in when the pointer reaches the top of the window. A
// transparent strip at the very top (and the empty part of the bar) drags the window; double
// clicking it toggles maximise (Tauri's drag region).

type TauriWindow = { minimize(): Promise<void>; toggleMaximize(): Promise<void>; close(): Promise<void> };

function currentWindow(): TauriWindow | null {
  const api = (window as unknown as { __TAURI__?: { window?: { getCurrentWindow?: () => TauriWindow } } }).__TAURI__;
  return api?.window?.getCurrentWindow?.() ?? null;
}

const ICONS: Record<string, string> = {
  min: '<svg viewBox="0 0 12 12" aria-hidden="true"><path d="M2 6h8"/></svg>',
  max: '<svg viewBox="0 0 12 12" aria-hidden="true"><rect x="2.2" y="2.2" width="7.6" height="7.6" rx="1"/></svg>',
  close: '<svg viewBox="0 0 12 12" aria-hidden="true"><path d="M2.6 2.6l6.8 6.8M9.4 2.6l-6.8 6.8"/></svg>',
};

export function mountWindowChrome() {
  if (document.querySelector(".window-bar")) return;
  const bar = document.createElement("div");
  bar.className = "window-bar";
  bar.innerHTML = [
    '<div class="window-drag" data-tauri-drag-region></div>',
    `<button class="window-btn" data-act="min" aria-label="Minimizar" title="Minimizar">${ICONS.min}</button>`,
    `<button class="window-btn" data-act="max" aria-label="Maximizar ou restaurar" title="Maximizar">${ICONS.max}</button>`,
    `<button class="window-btn close" data-act="close" aria-label="Fechar" title="Fechar">${ICONS.close}</button>`,
  ].join("");
  document.body.appendChild(bar);

  let hovering = false;
  let hideTimer = 0;
  const show = () => {
    window.clearTimeout(hideTimer);
    bar.classList.add("show");
  };
  const hideSoon = () => {
    window.clearTimeout(hideTimer);
    hideTimer = window.setTimeout(() => {
      if (!hovering) bar.classList.remove("show");
    }, 280);
  };
  window.addEventListener("mousemove", (e) => {
    if (e.clientY <= 44) show();
    else if (!hovering) hideSoon();
  });
  document.documentElement.addEventListener("mouseleave", () => {
    if (!hovering) bar.classList.remove("show");
  });
  bar.addEventListener("mouseenter", () => {
    hovering = true;
    show();
  });
  bar.addEventListener("mouseleave", () => {
    hovering = false;
    hideSoon();
  });
  bar.querySelectorAll<HTMLButtonElement>(".window-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      const w = currentWindow();
      if (!w) return;
      if (btn.dataset.act === "min") void w.minimize().catch(() => {});
      else if (btn.dataset.act === "max") void w.toggleMaximize().catch(() => {});
      else void w.close().catch(() => {});
    });
  });
}
