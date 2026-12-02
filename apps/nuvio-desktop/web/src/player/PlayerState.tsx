// What the video area shows while a title or channel is opening, buffering or has failed: a calm
// loader over the title's artwork, a hint when it takes long, and on an error a clear card with the
// likely reason in plain words, the technical message folded away and the next steps as buttons.

import { useEffect, useState } from "react";
import type { PlayerSnapshot } from "../types";
import type { StreamSource } from "./PlayerContext";
import { t } from "../i18n";

const SLOW_AFTER_MS = 15000;

/** The raw player/network message turned into what most likely happened. */
export function friendlyError(raw: string, live: boolean): string {
  // mpv's generic text names "network" and "format" without meaning either: only the detail after
  // it (the real reason from the player's log) is looked at.
  const s = raw.toLowerCase().replace("loading failed (network, format or protocol)", "loading failed");
  if (/\b40[13]\b|forbidden|unauthori[sz]ed|access denied|acesso negado/.test(s)) return t("A fonte recusou o acesso a este vídeo.");
  if (/\b404\b|\b410\b|not found|não encontrad|no such file/.test(s)) return live ? t("Este canal está fora do ar ou mudou de endereço.") : t("O link desta fonte não existe mais.");
  if (/certificate|tls|ssl|schannel|handshake/.test(s)) return t("Não foi possível abrir uma conexão segura com a fonte.");
  if (/resolve hostname|could not resolve|name does not resolve|name or service not known|getaddrinfo/.test(s)) return t("O servidor desta fonte não foi encontrado. Ele pode ter saído do ar.");
  if (/timed? ?out|timeout|tempo esgotado|demorou/.test(s)) return t("A fonte demorou demais para responder.");
  if (/network|connect|connection|refused|resolve|dns|host|conex|internet/.test(s)) return t("Não foi possível conectar à fonte. Verifique sua internet.");
  if (/\b5\d\d\b|server error|bad gateway|unavailable/.test(s)) return t("O servidor da fonte está com problemas agora.");
  if (/codec|decoder|demux|unrecognized|unsupported|failed to recognize|unknown format|formato/.test(s)) return t("O formato deste vídeo não é suportado.");
  // mpv's catch-all when the address does not give a playable video (dead link, wrong page).
  if (/loading failed|failed to open|invalid data/.test(s)) return live ? t("Este canal está fora do ar ou mudou de endereço.") : t("O link desta fonte não abriu. Ele pode estar fora do ar ou quebrado.");
  return live ? t("Este canal não está transmitindo agora.") : t("A fonte não respondeu como esperado.");
}

function Spinner() {
  return (
    <span className="ps-spinner" aria-hidden>
      <svg viewBox="0 0 50 50"><circle className="ps-track" cx="25" cy="25" r="21" /><circle className="ps-arc" cx="25" cy="25" r="21" /></svg>
    </span>
  );
}

interface Props {
  snapshot: PlayerSnapshot | null;
  /** An error from before the player started (resolving the stream) or from the player. */
  error?: string | null;
  live?: boolean;
  /** Shown while opening: what is being opened. */
  title?: string;
  subtitle?: string;
  /** Artwork shown dimmed behind the loader. */
  art?: string | null;
  /** Still resolving the stream (before the player has a session). */
  resolving?: boolean;
  compact?: boolean;
  /** The source that failed (name and server), shown on the error card. */
  source?: StreamSource | null;
  onRetry?(): void;
  onSources?(): void;
  onBack?(): void;
}

export function PlayerState({ snapshot, error, live = false, title, subtitle, art, resolving = false, compact = false, source, onRetry, onSources, onBack }: Props) {
  const failure = error ?? snapshot?.error ?? null;
  const opening = !failure && (resolving || !snapshot || !snapshot.loaded);
  const buffering = !failure && !opening && !!snapshot?.buffering && !snapshot?.paused;
  const key = `${snapshot?.session ?? "none"}:${resolving}`;
  const [slow, setSlow] = useState(false);
  const [details, setDetails] = useState(false);

  useEffect(() => {
    setSlow(false);
    if (!opening) return;
    const timer = window.setTimeout(() => setSlow(true), SLOW_AFTER_MS);
    return () => window.clearTimeout(timer);
  }, [opening, key]);
  useEffect(() => setDetails(false), [failure]);

  if (buffering) {
    return (
      <div className="player-state buffering" role="status" aria-label={t("Carregando…")} data-testid="player-state" data-state="buffering">
        <Spinner />
      </div>
    );
  }
  if (!opening && !failure) return null;

  return (
    <div className={`player-state ${failure ? "failed" : "opening"} ${compact ? "compact" : ""}`} data-testid="player-state" data-state={failure ? "error" : "opening"}>
      {art && <div className="ps-art" style={{ backgroundImage: `url("${art}")` }} />}
      <div className="ps-card" role={failure ? "alert" : "status"}>
        {failure ? (
          <>
            <span className="ps-icon" aria-hidden>
              <svg viewBox="0 0 24 24" width="26" height="26" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round"><path d="M12 8v5" /><path d="M12 16.5v.01" /><path d="M10.3 3.9 2.4 17.6A2 2 0 0 0 4.1 20.6h15.8a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0Z" /></svg>
            </span>
            <h3>{live ? t("Não foi possível abrir o canal") : t("Não foi possível reproduzir")}</h3>
            <p className="ps-reason">{friendlyError(failure, live)}</p>
            {(source?.name || source?.server) && (
              <div className="ps-source" data-testid="player-error-source">
                <span className="ps-source-label">{t("Fonte")}</span>
                {source.name && <b>{source.name}</b>}
                {source.server && <span>{source.server}</span>}
              </div>
            )}
            <div className="ps-actions">
              {onRetry && <button className="ps-btn primary" onClick={onRetry} data-testid="player-retry">{t("Tentar de novo")}</button>}
              {onSources && <button className="ps-btn" onClick={onSources} data-testid="player-other-source">{live ? t("Outra fonte") : t("Escolher outra fonte")}</button>}
              {onBack && <button className="ps-btn" onClick={onBack}>{t("Voltar")}</button>}
            </div>
            <button className="ps-details-toggle" onClick={() => setDetails((v) => !v)} aria-expanded={details}>
              {details ? t("Ocultar detalhes técnicos") : t("Ver detalhes técnicos")}
            </button>
            {details && <code className="ps-details">{failure}</code>}
          </>
        ) : (
          <>
            <Spinner />
            <h3>{resolving ? (live ? t("Sintonizando o canal…") : t("Preparando a fonte…")) : live ? t("Conectando ao canal…") : t("Abrindo o vídeo…")}</h3>
            {(title || subtitle) && !compact && (
              <p className="ps-title">
                {title}
                {subtitle && <span>{subtitle}</span>}
              </p>
            )}
            {slow && (
              <div className="ps-slow">
                <p>{t("Está demorando mais que o normal. A fonte pode estar lenta.")}</p>
                {onSources && <button className="ps-btn" onClick={onSources}>{live ? t("Outra fonte") : t("Escolher outra fonte")}</button>}
              </div>
            )}
          </>
        )}
      </div>
    </div>
  );
}
