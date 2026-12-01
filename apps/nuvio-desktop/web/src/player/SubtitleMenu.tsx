// Subtitles inside the player: always there, whatever the file has. t("Legendas") chooses among the
// file's, the stream's and the addons'; "Ajustes" changes delay and look without leaving the video.

import { useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { api, type AutoSyncResult, type SpeechModelState } from "../api";
import type { PlayerSnapshot, ProfileSettings, SubtitleSettings } from "../types";
import { useSubtitles } from "./subtitles";
import { decimal, t } from "../i18n";
import { cancelEarSync, clearEarSync, startEarSync, useEarSync, type EarChange } from "./earSync";
import { listen } from "../tauri";

/** Embedded subtitle formats that are text (pictures such as PGS have no lines to compare). */
const TEXT_CODECS = ["subrip", "srt", "ass", "ssa", "webvtt", "mov_text", "text", "microdvd", "subviewer"];

/** The message under the sync buttons. */
function syncMessage(r: AutoSyncResult, byEar: boolean): string {
  const speed = r.speed !== null && Math.abs(r.speed - 1) > 1e-6 ? " " + t("A velocidade da legenda também foi corrigida (ela foi feita para outro formato de vídeo).") : "";
  switch (r.status) {
    case "applied":
      return t("Sincronizada: atraso de {value} s.", { value: decimal((r.offsetMs ?? 0) / 1000, 2) }) + speed;
    case "applied-by-ear": {
      const how = r.method === "speech recognition"
        ? " " + t("Encontrada pelas palavras faladas.")
        : r.method === "another subtitle"
          ? " " + t("Outra legenda do mesmo idioma combinava melhor com o áudio e foi escolhida.")
          : "";
      const parts = (r.parts ?? 1) > 1 ? " " + t("O atraso muda ao longo do vídeo: cada parte recebe o seu.") : "";
      const early = r.estimated ? " " + t("É uma primeira estimativa e continua sendo conferida enquanto você assiste.") : "";
      return t("Sincronizada pelo áudio: atraso de {value} s.", { value: decimal((r.offsetMs ?? 0) / 1000, 2) }) + speed + how + parts + early;
    }
    case "listening":
      return t("Ainda não deu para ter certeza. Continuo ouvindo enquanto você assiste e aviso quando encontrar.");
    case "no-reference":
      return t("O vídeo não tem legenda embutida para comparar. Ajuste o atraso acima.");
    case "no-match":
      return byEar
        ? t("Não deu para ouvir falas suficientes para sincronizar com segurança. Ajuste o atraso acima.")
        : t("Não foi possível achar o atraso com segurança. Ajuste acima.");
    case "not-addon":
      return t("Esta legenda é do próprio vídeo e já está sincronizada.");
    case "cancelled":
      return t("Sincronização cancelada.");
    case "busy":
      return t("Sincronizando com o áudio do vídeo…");
    case "unavailable":
      return t("Não foi possível ouvir o áudio deste vídeo.");
    default:
      return t("Escolha uma legenda primeiro.");
  }
}

/** A later change of the sync by ear, in words. */
function changeMessage(c: EarChange): string {
  const value = decimal((c.delayMs ?? 0) / 1000, 2);
  switch (c.kind) {
    case "synced":
      return t("Legenda sincronizada pelo áudio: atraso de {value} s.", { value });
    case "adjusted":
      return t("O atraso mudou nesta parte do vídeo: agora {value} s.", { value });
    case "withdrawn":
      return t("A sincronização pelo áudio não se confirmou e foi desfeita.");
    default:
      return t("Trocada por outra legenda que combina com o áudio: {value}", { value: c.title ?? "" });
  }
}

/** How long a later change stays on screen when the menu is closed. */
const CHANGE_SHOWN_MS = 6000;

/** A later change, shown over the video for a few seconds. */
function EarNotice({ change }: { change: EarChange & { at: number } }) {
  const [, tick] = useState(0);
  useEffect(() => {
    const left = change.at + CHANGE_SHOWN_MS - Date.now();
    if (left <= 0) return;
    const timer = window.setTimeout(() => tick((n) => n + 1), left);
    return () => window.clearTimeout(timer);
  }, [change]);
  if (Date.now() - change.at >= CHANGE_SHOWN_MS) return null;
  return (
    <div className="pc-ear pc-ear-compact pc-ear-notice" role="status" data-testid="ear-sync-notice">
      <span className="pc-ear-label">{changeMessage(change)}</span>
    </div>
  );
}

/** The optional English speech model: downloaded once on request, used by the sync by ear. */
function SpeechModel() {
  const [state, setState] = useState<SpeechModelState | null>(null);
  const [progress, setProgress] = useState(0);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    api.speechModelState().then((s) => alive && setState(s), () => {});
    const stop = listen<number>("speech-model-progress", (e) => setProgress(e));
    return () => {
      alive = false;
      stop();
    };
  }, []);
  if (!state) return null;
  const download = async () => {
    setError(null);
    setProgress(0);
    setState({ ...state, downloading: true });
    try {
      setState(await api.speechModelDownload());
    } catch (e) {
      setError(String(e));
      setState(await api.speechModelState());
    }
  };
  const remove = async () => {
    setError(null);
    try {
      setState(await api.speechModelRemove());
    } catch (e) {
      setError(String(e));
    }
  };
  return (
    <div className="pc-speech" data-testid="speech-model">
      <div className="pc-speech-text">
        <b>{t("Reconhecer palavras em inglês")}</b>
        <small>
          {state.installed
            ? t("Ativado: a sincronização pelo áudio também compara as palavras faladas com legendas em inglês. Roda só no computador.")
            : t("Mais rápido e preciso quando o áudio é em inglês. Baixa {value} MB uma vez e roda só no computador.", { value: state.sizeMb })}
        </small>
        {error && <small className="pc-speech-error">{t("Não foi possível baixar o modelo de voz.")}</small>}
      </div>
      {state.downloading ? (
        <output className="pc-speech-progress" data-testid="speech-model-progress">{Math.round(progress * 100)}%</output>
      ) : state.installed ? (
        <button className="pc-level" data-testid="speech-model-remove" onClick={() => void remove()}>{t("Remover")}</button>
      ) : (
        <button className="pc-level" data-testid="speech-model-download" onClick={() => void download()}>{t("Baixar")}</button>
      )}
    </div>
  );
}

/** Bar of the sync by ear, with its cancel button. */
function EarProgressBar({ session, progress, compact }: { session: number; progress: number; compact?: boolean }) {
  const percent = Math.round(Math.min(1, Math.max(0, progress)) * 100);
  return (
    <div className={`pc-ear ${compact ? "pc-ear-compact" : ""}`} role="status" data-testid={compact ? "ear-sync-pill" : "ear-sync-progress"}>
      <div className="pc-ear-head">
        <span className="pc-ear-label">{t("Sincronizando com o áudio do vídeo…")}</span>
        <output className="pc-ear-percent">{percent}%</output>
      </div>
      <div className="pc-ear-track" aria-hidden>
        <div className="pc-ear-fill" style={{ width: `${percent}%` }} />
      </div>
      {!compact && (
        <div className="pc-ear-foot">
          <small>{t("Ouvindo alguns trechos do filme. Pode continuar assistindo.")}</small>
          <button className="pc-level pc-ear-cancel" data-testid="ear-sync-cancel" onClick={() => cancelEarSync(session)}>{t("Cancelar")}</button>
        </div>
      )}
    </div>
  );
}

const SAVE_MS = 350;
/** Values the hidden section is laid out with until the settings arrive. */
const PLACEHOLDER = { fontSizeSp: 20, bottomOffset: 0, bold: false, outlineEnabled: false } as SubtitleSettings;

const CcIcon = (
  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
    <rect x="3" y="5" width="18" height="14" rx="3" />
    <path d="M10 10.2a2.4 2.4 0 1 0 0 3.6M17.2 10.2a2.4 2.4 0 1 0 0 3.6" />
  </svg>
);

/** Delay, size, position: saved in the profile and applied to what is playing. */
function Adjust({ snapshot }: { snapshot: PlayerSnapshot }) {
  const [style, setStyle] = useState<SubtitleSettings | null>(null);
  const base = useRef<{ settings: ProfileSettings; profile: number } | null>(null);
  const unsaved = useRef<SubtitleSettings | null>(null);
  const timer = useRef(0);
  const saving = useRef<Promise<void>>(Promise.resolve());

  useEffect(() => {
    let cancelled = false;
    api.settingsGet().then((view) => {
      if (cancelled) return;
      base.current = { settings: view.settings, profile: view.profile.index };
      setStyle(view.settings.player.subtitle);
    }, () => {});
    return () => {
      cancelled = true;
    };
  }, []);

  const save = useCallback(() => {
    window.clearTimeout(timer.current);
    const next = unsaved.current;
    unsaved.current = null;
    if (!next) return;
    saving.current = saving.current
      .then(async () => {
        const before = base.current;
        if (!before) return;
        const edited = { ...before.settings, player: { ...before.settings.player, subtitle: next } };
        const saved = await api.settingsSet(edited, before.settings, before.profile);
        base.current = { settings: saved, profile: before.profile };
        await api.playerSubtitleStyle();
      })
      .catch(() => {});
  }, []);
  useEffect(() => save, [save]);

  const change = (patch: Partial<SubtitleSettings>) => {
    if (!style) return;
    const next = { ...style, ...patch };
    setStyle(next);
    unsaved.current = next;
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(save, SAVE_MS);
  };

  const delay = (ms: number) => void api.playerCommand({ type: "setSubtitleDelay", ms: Math.max(-60000, Math.min(60000, ms)) });
  const reset = () => {
    void api.playerCommand({ type: "setSubtitleSpeed", speed: 1 });
    delay(0);
  };
  const [sync, setSync] = useState<string | null>(null);
  const [syncing, setSyncing] = useState(false);
  const ear = useEarSync(snapshot.session);
  const busy = syncing || !!ear?.running;
  /** The video carries text subtitles of its own to compare with. */
  const embedded = snapshot.tracks.some((tr) => tr.kind === "sub" && !tr.external && (!tr.codec || TEXT_CODECS.includes(tr.codec.toLowerCase())));
  const autoSync = async () => {
    setSyncing(true);
    setSync(null);
    clearEarSync(snapshot.session);
    try {
      setSync(syncMessage(await api.playerSubtitleAutosync(snapshot.session), false));
    } catch (e) {
      setSync(String(e));
    } finally {
      setSyncing(false);
    }
  };
  const earSync = () => {
    setSync(null);
    startEarSync(snapshot.session);
  };
  const message = ear && !ear.running ? (ear.error ?? (ear.result ? syncMessage(ear.result, true) : null)) : sync;

  return (
    <>
      <span className="pc-enhance-title">{t("Atraso da legenda")}</span>
      <div className="pc-delay">
        <button className="pc-level" aria-label={t("Adiantar legenda")} onClick={() => delay(snapshot.subDelayMs - 250)}>−{decimal(0.25, 2)} s</button>
        <output data-testid="subtitle-delay">{decimal(snapshot.subDelayMs / 1000, 2)} s</output>
        <button className="pc-level" aria-label={t("Atrasar legenda")} onClick={() => delay(snapshot.subDelayMs + 250)}>+{decimal(0.25, 2)} s</button>
        <button className="pc-level" disabled={!snapshot.subDelayMs && (snapshot.subSpeed ?? 1) === 1} onClick={reset}>{t("Zerar")}</button>
      </div>
      <span className="pc-enhance-title">{t("Sincronizar automaticamente")}</span>
      {embedded && (
        <button className="pc-level pc-autosync" disabled={busy} onClick={() => void autoSync()} data-testid="subtitle-autosync">
          {syncing ? t("Sincronizando…") : t("Com a legenda do vídeo")}
        </button>
      )}
      {ear?.running ? (
        <EarProgressBar session={snapshot.session} progress={ear.progress} />
      ) : (
        <button className="pc-level pc-autosync" disabled={busy} onClick={earSync} data-testid="subtitle-sync-audio">
          {t("Pelo áudio do vídeo")}
        </button>
      )}
      {message && <p className="pc-enhance-note" data-testid="subtitle-autosync-result">{message}</p>}
      {ear?.change && <p className="pc-enhance-note" data-testid="subtitle-autosync-change">{changeMessage(ear.change)}</p>}
      {ear && !ear.running && ear.following && (
        <div className="pc-ear-follow" data-testid="ear-sync-following">
          <small>{t("Ouvindo o vídeo para manter a legenda no tempo.")}</small>
          <button className="pc-level pc-ear-cancel" data-testid="ear-sync-stop" onClick={() => cancelEarSync(snapshot.session)}>{t("Parar")}</button>
        </div>
      )}
      <SpeechModel />
      {/* Before the settings arrive the section keeps its place (hidden), so the menu doesn't grow
          upward under the pointer. */}
      {(() => {
        const shown = style ?? PLACEHOLDER;
        return (
        <div className="pc-sub-look" style={style ? undefined : { visibility: "hidden" }} aria-hidden={!style || undefined}>
          <span className="pc-enhance-title">{t("Aparência")}</span>
          <label className="pc-sub-slider">
            <span>{t("Tamanho")}</span>
            <input type="range" min={6} max={40} value={shown.fontSizeSp} aria-label={t("Tamanho da legenda")} onChange={(e) => change({ fontSizeSp: Number(e.target.value) })} />
            <output>{shown.fontSizeSp}</output>
          </label>
          <label className="pc-sub-slider">
            <span>{t("Altura")}</span>
            <input type="range" min={0} max={200} value={shown.bottomOffset} aria-label={t("Altura da legenda")} onChange={(e) => change({ bottomOffset: Number(e.target.value) })} />
            <output>{shown.bottomOffset}</output>
          </label>
          <div className="pc-motion">
            <button className={`pc-level ${shown.bold ? "active" : ""}`} aria-pressed={shown.bold} onClick={() => change({ bold: !shown.bold })}>{t("Negrito")}</button>
            <button className={`pc-level ${shown.outlineEnabled ? "active" : ""}`} aria-pressed={shown.outlineEnabled} onClick={() => change({ outlineEnabled: !shown.outlineEnabled })}>{t("Contorno")}</button>
          </div>
          <p className="pc-enhance-note">{t("Fonte, cores e fundo ficam em Configurações → Legendas.")}</p>
        </div>
        );
      })()}
    </>
  );
}

export function SubtitleMenu({ snapshot }: { snapshot: PlayerSnapshot }) {
  const [open, setOpen] = useState(false);
  const [tab, setTab] = useState<"list" | "adjust">("list");
  const root = useRef<HTMLDivElement>(null);
  const { list, groups: preferredGroups, hidden, searching, loading, error, choose } = useSubtitles(snapshot, open);
  // Only the preferred languages; the others stay one click away.
  const [others, setOthers] = useState(false);
  const groups = others ? [...preferredGroups, ...hidden] : preferredGroups;
  const hiddenCount = hidden.reduce((n, g) => n + g.choices.length, 0);
  const off = !snapshot.sid || snapshot.sid === "no";
  const ear = useEarSync(snapshot.session);

  useEffect(() => {
    if (!open) return;
    const outside = (e: PointerEvent) => {
      if (!root.current?.contains(e.target as Node)) setOpen(false);
    };
    const escape = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.stopPropagation(); // closes the menu, not the player
      setOpen(false);
    };
    window.addEventListener("pointerdown", outside, true);
    window.addEventListener("keydown", escape, true);
    return () => {
      window.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("keydown", escape, true);
    };
  }, [open]);

  let empty: string | null = null;
  if (!snapshot.loaded) empty = t("Aguardando o vídeo carregar…");
  else if (!searching && !error && !groups.length && hiddenCount) {
    empty = t("Nenhuma legenda nos idiomas preferidos.");
  } else if (!searching && !error && !groups.length) {
    empty = list?.failed
      ? t("Os addons de legenda não responderam. Abra de novo para tentar outra vez.")
      : list?.addons
        ? t("Nenhuma legenda encontrada para este vídeo.")
        : t("Este vídeo não traz legendas. Para buscar outras, instale um addon de legendas em Configurações → Addons.");
  }

  return (
    <div className="pc-subtitles" ref={root}>
      <button className={`pc-icon ${off ? "" : "pc-on"}`} aria-label={t("Legendas")} title={t("Legendas")} aria-expanded={open} data-testid="subtitle-button" onClick={() => setOpen((v) => !v)}>
        {CcIcon}
      </button>
      {/* Outside the controls (which fade when idle), so it stays in view while it works. */}
      {!open && ear?.running && createPortal(<EarProgressBar session={snapshot.session} progress={ear.progress} compact />, root.current?.closest(".full-player") ?? document.body)}
      {!open && !ear?.running && ear?.change && createPortal(<EarNotice change={ear.change} />, root.current?.closest(".full-player") ?? document.body)}
      {open && (
        <div className="pc-enhance-menu" data-testid="subtitle-menu">
          <div className="pc-tabs" role="tablist">
            <button role="tab" aria-selected={tab === "list"} className={`pc-tab ${tab === "list" ? "active" : ""}`} onClick={() => setTab("list")}>{t("Legendas")}</button>
            <button role="tab" aria-selected={tab === "adjust"} className={`pc-tab ${tab === "adjust" ? "active" : ""}`} data-testid="subtitle-adjust" onClick={() => setTab("adjust")}>{t("Ajustes")}</button>
          </div>
          <div className="pc-tab-body">
            {tab === "adjust" ? (
              <Adjust snapshot={snapshot} />
            ) : (
              <>
                <button className={`pc-level ${off && !loading ? "active" : ""}`} aria-pressed={off} data-subtitle="off" onClick={() => void choose(null)}>
                  <b>{t("Desativadas")}</b>
                </button>
                {groups.map((group) => (
                  <div key={group.language} className="pc-sub-group" data-language={group.language}>
                    <span className="pc-enhance-title">{group.name}</span>
                    {group.choices.map((choice) => {
                      const active = choice.track !== undefined && String(choice.track.id) === snapshot.sid;
                      return (
                        <button key={choice.id} className={`pc-level ${active ? "active" : ""}`} aria-pressed={active} disabled={loading !== null} data-subtitle={choice.id} onClick={() => void choose(choice)}>
                          <b>{choice.label}</b>
                          <small>{loading === choice.id ? t("Carregando…") : choice.detail}</small>
                        </button>
                      );
                    })}
                  </div>
                ))}
                {hiddenCount > 0 && (
                  <button className="pc-level pc-sub-others" data-testid="subtitle-others" onClick={() => setOthers((v) => !v)}>
                    <b>{others ? t("Mostrar só os idiomas preferidos") : t("Outros idiomas ({n})", { n: hiddenCount })}</b>
                  </button>
                )}
                {searching && snapshot.loaded && <p className="pc-enhance-note">{t("Buscando legendas nos addons…")}</p>}
                {empty && <p className="pc-enhance-note">{empty}</p>}
                {error && <p className="pc-enhance-note pc-sub-error" role="alert">{error}</p>}
              </>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
