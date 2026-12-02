// Controls drawn over the video (same commands as the validated test UI). Every control acts on
// the real player through `player_command`; nothing here is simulated.
//
// Look: quiet, borderless icons over a soft shade, with Astra's cyan kept for what matters (the
// play button, the played part, what is turned on). Timeline = track, buffered part (position +
// mpv's demuxer cache ahead, the same for HTTP and P2P sources), played part and a dot; under the
// pointer it thickens and shows the time it would jump to. An invisible range input on top handles
// dragging and keyboard. The clock switches between the total and the time left (remembered).

import { useEffect, useRef, useState, type ReactNode } from "react";
import { api } from "../api";
import type { PlayerSnapshot, ResizeMode, Track } from "../types";
import { EnhanceMenu } from "./EnhanceMenu";
import { ChapterTicks, ChaptersMenu, PopSelect } from "./PlayerExtras";
import { reachedEnd } from "./episodes";
import { t } from "../i18n";
import { Select } from "../components/Select";

function decimalSpeed(v: number): string {
  return String(v).replace(".", ",");
}

export function formatTime(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds || 0));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const r = s % 60;
  return (h ? `${h}:${String(m).padStart(2, "0")}` : `${m}`) + `:${String(r).padStart(2, "0")}`;
}

const REMAINING_KEY = "nuvio.player.remaining";
function readRemaining(): boolean {
  try {
    return localStorage.getItem(REMAINING_KEY) === "1";
  } catch {
    return false;
  }
}

export function trackLabel(t: Track): string {
  return (t.external ? "📄 " : "") + ([t.title, t.lang, t.codec].filter(Boolean).join(" · ") || `#${t.id}`);
}

const svg = (children: ReactNode) => (
  <svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
    {children}
  </svg>
);

const Icons = {
  play: svg(<path d="M7 4.5v15l12-7.5z" />),
  pause: svg(<><path d="M8 5v14" /><path d="M16 5v14" /></>),
  back: svg(<><path d="M4.5 12a7.5 7.5 0 1 0 2.2-5.3" /><path d="M4 3.5v4h4" /></>),
  forward: svg(<><path d="M19.5 12a7.5 7.5 0 1 1-2.2-5.3" /><path d="M20 3.5v4h-4" /></>),
  volume: svg(<><path d="M4 9.5v5h3.5L12 18.5v-13L7.5 9.5z" /><path d="M15.5 9a4 4 0 0 1 0 6" /><path d="M18 6.5a7.5 7.5 0 0 1 0 11" /></>),
  muted: svg(<><path d="M4 9.5v5h3.5L12 18.5v-13L7.5 9.5z" /><path d="M16 9.5l5 5" /><path d="M21 9.5l-5 5" /></>),
  info: svg(<><circle cx="12" cy="12" r="9" /><path d="M12 11v5.5" /><path d="M12 7.6v.01" /></>),
  pip: svg(<><rect x="3" y="5" width="18" height="14" rx="2.5" /><rect x="12" y="11" width="6.5" height="5.5" rx="1.2" /></>),
  fullscreen: svg(<><path d="M4 9V4h5" /><path d="M20 9V4h-5" /><path d="M4 15v5h5" /><path d="M20 15v5h-5" /></>),
  exitFullscreen: svg(<><path d="M9 4v5H4" /><path d="M15 4v5h5" /><path d="M9 20v-5H4" /><path d="M15 20v-5h5" /></>),
  download: svg(<><path d="M12 4v11" /><path d="M7.5 10.5L12 15l4.5-4.5" /><path d="M5 19.5h14" /></>),
  next: svg(<><path d="M5.5 5v14l10-7z" /><path d="M19 5v14" /></>),
  close: svg(<><path d="M6 6l12 12" /><path d="M18 6L6 18" /></>),
  sources: svg(<><rect x="3.5" y="4.5" width="17" height="15" rx="2.5" /><path d="M7.5 9h9" /><path d="M7.5 12.5h9" /><path d="M7.5 16h5" /></>),
  episodes: svg(<><rect x="3.5" y="5" width="12" height="9" rx="1.8" /><path d="M7 17.5h12.5V9" /></>),
};

interface Props {
  snapshot: PlayerSnapshot | null;
  /** Live streams have no useful timeline. */
  live?: boolean;
  fullscreen: boolean;
  onToggleFullscreen(): void;
  /** Shown as an ✕ only when given (embedded preview); the full player closes with ← / Esc. */
  onClose?(): void;
  onPictureInPicture?(): void;
  /** Full player: the subtitle menu, instead of the plain list of the file's tracks. */
  subtitles?: ReactNode;
  /** A series with a following episode: opens its sources. */
  next?: { label: string; disabled: boolean; open(): void };
  /** Downloads what is playing. */
  onDownload?(): void;
  /** Video information panel (resolution, fps, codecs…). */
  onInfo?(): void;
  infoOpen?: boolean;
  /** Full player: the audio menu (track, delay, amplification, downmix) instead of the track list. */
  audio?: ReactNode;
  /** Another source of what is playing / the series' episodes, without leaving the video. */
  onSources?(): void;
  onEpisodes?(): void;
  /** Holding "+10 s" plays at this speed while held (0 = off). */
  holdSpeed?: number;
}

export function PlayerControls({ snapshot: s, live, fullscreen, onToggleFullscreen, onClose, onPictureInPicture, subtitles, next, onDownload, audio: audioMenu, onSources, onEpisodes, holdSpeed = 0, onInfo, infoOpen = false }: Props) {
  // "Segurar para acelerar" on the +10 s button: a short press seeks, a long one speeds up.
  const hold = useRef<{ timer: number; held: boolean; speed: number } | null>(null);
  const startHold = () => {
    if (!holdSpeed) return;
    const speed = s?.speed ?? 1;
    const timer = window.setTimeout(() => {
      if (!hold.current) return;
      hold.current.held = true;
      void api.playerCommand({ type: "setSpeed", speed: holdSpeed });
    }, 400);
    hold.current = { timer, held: false, speed };
  };
  /** `true` when the press was a hold (the click must not seek). */
  const endHold = (): boolean => {
    const h = hold.current;
    hold.current = null;
    if (!h) return false;
    window.clearTimeout(h.timer);
    if (h.held) void api.playerCommand({ type: "setSpeed", speed: h.speed });
    return h.held;
  };
  const wasHeld = useRef(false);
  const [seekDraft, setSeekDraft] = useState<number | null>(null);
  const [mode, setMode] = useState<ResizeMode>("fit");
  const [hover, setHover] = useState<number | null>(null);
  const [remaining, setRemaining] = useState(readRemaining);
  const toggleRemaining = () => {
    const next = !remaining;
    setRemaining(next);
    try {
      localStorage.setItem(REMAINING_KEY, next ? "1" : "0");
    } catch {
      /* only a preference */
    }
  };
  const duration = s?.duration ?? 0;
  const timePos = s?.timePos ?? 0;
  const position = seekDraft ?? (duration > 0 ? timePos / duration : 0);
  const buffered = duration > 0 ? Math.min(1, Math.max(position, (timePos + Math.max(0, s?.cacheSeconds ?? 0)) / duration)) : 0;
  const audio = s?.tracks.filter((t) => t.kind === "audio") ?? [];
  const subs = s?.tracks.filter((t) => t.kind === "sub") ?? [];
  const volume = Math.round(s?.volume ?? 100);

  useEffect(() => setSeekDraft(null), [s?.session]);

  // Opening, buffering and errors are shown over the video (PlayerState); only the end stays here.
  const status = !s || s.error || !s.loaded
    ? null
    : s.ended
          ? reachedEnd(s) || live ? t("Fim") : t("A transmissão parou antes do fim. Seu ponto ficou salvo.")
          : null;

  const pct = (v: number) => `${(v * 100).toFixed(3)}%`;

  const volumeControl = (
    <label className="volume">
      <button className="pc-icon" aria-label={s?.mute ? t("Ativar som") : t("Silenciar")} title={`${s?.mute ? t("Ativar som") : t("Silenciar")} (M)`} onClick={() => void api.playerCommand({ type: "setMute", mute: !s?.mute })}>
        {s?.mute ? Icons.muted : Icons.volume}
      </button>
      <input
        className="pc-volume"
        type="range"
        min={0}
        max={200}
        value={volume}
        aria-label={t("Volume")}
        style={{ ["--fill" as string]: `${(volume / 200) * 100}%` }}
        onChange={(e) => void api.playerCommand({ type: "setVolume", volume: Number(e.target.value) })}
      />
    </label>
  );

  return (
    <div className="controls" onDoubleClick={onToggleFullscreen}>
      {status && <div className="player-status">{status}</div>}
      {!live && duration > 0 && (
        <div
          className={`timeline ${seekDraft !== null ? "dragging" : ""}`}
          onDoubleClick={(e) => e.stopPropagation()}
          onPointerMove={(e) => {
            const box = e.currentTarget.getBoundingClientRect();
            setHover(box.width > 0 ? Math.min(1, Math.max(0, (e.clientX - box.left) / box.width)) : null);
          }}
          onPointerLeave={() => setHover(null)}
        >
          <div className="timeline-track" />
          <div className="timeline-buffered" style={{ width: pct(buffered) }} />
          {hover !== null && <div className="timeline-hint" style={{ width: pct(hover) }} />}
          <div className="timeline-played" style={{ width: pct(position) }} />
          <div className="timeline-dot" style={{ left: pct(position) }} />
          {(hover ?? seekDraft) !== null && (
            <div className="timeline-tip" style={{ left: `clamp(28px, ${pct(seekDraft ?? hover ?? 0)}, calc(100% - 28px))` }} aria-hidden>
              {formatTime((seekDraft ?? hover ?? 0) * duration)}
            </div>
          )}
          {s && <ChapterTicks snapshot={s} />}
          <input
            className="seek"
            type="range"
            min={0}
            max={1000}
            value={Math.round(position * 1000)}
            aria-label={t("Posição")}
            onChange={(e) => setSeekDraft(Number(e.target.value) / 1000)}
            onPointerUp={() => {
              if (seekDraft !== null) void api.playerCommand({ type: "seek", seconds: seekDraft * duration, relative: false });
              setSeekDraft(null);
            }}
            onKeyUp={() => {
              if (seekDraft !== null) void api.playerCommand({ type: "seek", seconds: seekDraft * duration, relative: false });
              setSeekDraft(null);
            }}
          />
        </div>
      )}
      <div className="row" onDoubleClick={(e) => e.stopPropagation()}>
        <button className="pc-btn pc-play" aria-label={s?.paused ? t("Reproduzir") : t("Pausar")} title={`${s?.paused ? t("Reproduzir") : t("Pausar")} (K)`} onClick={() => void api.playerCommand({ type: "togglePause" })}>
          {s?.paused ? Icons.play : Icons.pause}
        </button>
        {!live && (
          <>
            <button className="pc-btn pc-skip" aria-label={t("Voltar 10 s")} title={`${t("Voltar 10 s")} (←)`} onClick={() => void api.playerCommand({ type: "seek", seconds: -10, relative: true })}>
              {Icons.back}<span>10</span>
            </button>
            <button
              className={`pc-btn pc-skip ${holdSpeed ? "holdable" : ""}`}
              aria-label={t("Avançar 10 s")}
              title={holdSpeed ? t("Segure para acelerar ({speed}x)", { speed: decimalSpeed(holdSpeed) }) : `${t("Avançar 10 s")} (→)`}
              onPointerDown={startHold}
              onPointerUp={() => { wasHeld.current = endHold(); }}
              onPointerLeave={() => { if (hold.current) wasHeld.current = endHold(); }}
              onClick={() => {
                if (wasHeld.current) {
                  wasHeld.current = false;
                  return;
                }
                void api.playerCommand({ type: "seek", seconds: 10, relative: true });
              }}
              data-testid="skip-forward"
            >
              {Icons.forward}<span>10</span>
            </button>
            {volumeControl}
            <button
              className="time"
              onClick={toggleRemaining}
              title={remaining ? t("Mostrar duração total") : t("Mostrar tempo restante")}
              data-testid="player-time"
            >
              <b>{formatTime(timePos)}</b> <span className="time-sep">/</span> {remaining && duration > 0 ? `−${formatTime(duration - timePos)}` : formatTime(duration)}
            </button>
          </>
        )}
        {/* Live: play/pause, volume, then the AO VIVO mark. */}
        {live && <span className="pc-live-volume">{volumeControl}</span>}
        {live && <span className="live-dot">{t("AO VIVO")}</span>}
        {(next || onEpisodes || onSources) && <span className="pc-divider" aria-hidden />}
        {next && (
          <button className="pc-btn pc-next" aria-label={t("Próximo episódio")} title={next.label} disabled={next.disabled} data-testid="next-episode" onClick={next.open}>
            {Icons.next}<span>{t("Próximo episódio")}</span>
          </button>
        )}
        {onEpisodes && (
          <button className="pc-btn pc-next" aria-label={t("Episódios")} title={t("Episódios (E)")} data-testid="player-episodes-btn" onClick={onEpisodes}>
            {Icons.episodes}<span>{t("Episódios")}</span>
          </button>
        )}
        {onSources && (
          <button className="pc-btn pc-next" aria-label={t("Trocar fonte")} title={t("Trocar fonte (O)")} data-testid="player-sources-btn" onClick={onSources}>
            {Icons.sources}<span>{t("Fontes")}</span>
          </button>
        )}
        <span className="spacer" />
        <div className="pc-panel">
          {audioMenu}
          {!audioMenu && audio.length > 1 && (
            <Select className="pc-select" aria-label={t("Faixa de áudio")} value={s?.aid ?? "no"} onChange={(e) => void api.playerCommand({ type: "setAudioTrack", id: e.target.value })}>
              {audio.map((t) => <option key={t.id} value={String(t.id)}>{trackLabel(t)}</option>)}
            </Select>
          )}
          {subtitles}
          {!subtitles && subs.length > 0 && (
            <Select className="pc-select" aria-label={t("Legenda")} value={s?.sid && s.sid !== "no" ? s.sid : "no"} onChange={(e) => void api.playerCommand({ type: "setSubtitleTrack", id: e.target.value })}>
              <option value="no">{t("Sem legenda")}</option>
              {subs.map((t) => <option key={t.id} value={String(t.id)}>{trackLabel(t)}</option>)}
            </Select>
          )}
          {!live && (
            <PopSelect
              label={t("Velocidade")}
              value={String(s?.speed ?? 1)}
              options={[0.5, 0.75, 1, 1.25, 1.5, 2].map((v) => ({ value: String(v), label: `${decimalSpeed(v)}x` }))}
              onChange={(v) => void api.playerCommand({ type: "setSpeed", speed: Number(v) })}
              testId="player-speed"
            />
          )}
          {!live && (
            <PopSelect<ResizeMode>
              label={t("Modo de imagem")}
              value={mode}
              options={[
                { value: "fit", label: t("Ajustar") },
                { value: "fill", label: t("Preencher") },
                { value: "zoom", label: t("Zoom") },
                { value: "stretch", label: t("Esticar") },
              ]}
              onChange={(next) => {
                setMode(next);
                void api.playerCommand({ type: "setResizeMode", mode: next });
              }}
              testId="player-mode"
            />
          )}
          {!live && s && <ChaptersMenu snapshot={s} />}
          {!live && s && <EnhanceMenu key={`enhance-${s.session}`} snapshot={s} />}
          {onDownload && <button className="pc-icon" aria-label={t("Baixar este vídeo")} title={t("Baixar este vídeo")} data-testid="player-download" onClick={onDownload}>{Icons.download}</button>}
          {onInfo && <button className={`pc-icon ${infoOpen ? "on" : ""}`} aria-label={t("Informações do vídeo")} aria-pressed={infoOpen} title={`${t("Informações do vídeo")} (I)`} data-testid="player-info" onClick={onInfo}>{Icons.info}</button>}
          {onPictureInPicture && <button className="pc-icon" aria-label={t("Picture-in-picture")} title={`${t("Picture-in-picture")} (P)`} onClick={onPictureInPicture}>{Icons.pip}</button>}
          {onClose && <button className="pc-icon" aria-label={t("Fechar")} onClick={onClose}>{Icons.close}</button>}
          <button className="pc-icon" aria-label={fullscreen ? t("Sair da tela cheia") : t("Tela cheia")} title={`${fullscreen ? t("Sair da tela cheia") : t("Tela cheia")} (F)`} onClick={onToggleFullscreen}>
            {fullscreen ? Icons.exitFullscreen : Icons.fullscreen}
          </button>
        </div>
      </div>
    </div>
  );
}
