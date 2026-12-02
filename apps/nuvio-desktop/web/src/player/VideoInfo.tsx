// Video information in the player (button ⓘ or the I key), like the original's playback info:
// resolution, frame rate, codecs, decoding, audio and subtitle tracks, buffer, the monitor and the
// source. Read from the player's own state; nothing is asked to the addons.

import type { PlayerSnapshot, Track } from "../types";
import type { StreamSource } from "./PlayerContext";
import { decimal, t } from "../i18n";

/** "1080p", "4K"… from the picture height (wide films are shorter than their class). */
function quality(width: number, height: number): string | null {
  const h = Math.max(height, Math.round(width * 9 / 16));
  if (!h) return null;
  if (h >= 2000) return "4K";
  if (h >= 1300) return "1440p";
  if (h >= 1000) return "1080p";
  if (h >= 700) return "720p";
  if (h >= 560) return "576p";
  return `${height}p`;
}

function track(list: Track[], kind: string): Track | undefined {
  return list.find((x) => x.kind === kind && x.selected);
}

function describe(tr: Track | undefined): string | null {
  if (!tr) return null;
  return [tr.title, tr.lang?.toUpperCase(), tr.codec?.toUpperCase()].filter(Boolean).join(" · ") || t("Faixa {id}", { id: tr.id });
}

export function VideoInfo({ snapshot: s, source, onClose }: { snapshot: PlayerSnapshot; source?: StreamSource | null; onClose(): void }) {
  const q = quality(s.width, s.height);
  const monitor = s.displayFps > 0 ? s.displayFps : s.displayRate;
  const lost = s.droppedFrames + s.decoderDroppedFrames;
  const rows: [string, string | null][] = [
    [t("Resolução"), s.width && s.height ? `${s.width} × ${s.height}${q ? `  (${q})` : ""}` : null],
    [t("Quadros por segundo"), s.fps > 0 ? `${decimal(s.fps, 3)} fps` : null],
    [t("Codec de vídeo"), s.videoCodec],
    [t("Decodificação"), s.hwdecCurrent && s.hwdecCurrent !== "no" ? t("Hardware ({name})", { name: s.hwdecCurrent }) : t("Software")],
    [t("Áudio"), describe(track(s.tracks, "audio"))],
    [t("Legenda"), describe(track(s.tracks, "sub")) ?? t("Desligada")],
    [t("Buffer"), s.cacheSeconds > 0 ? `${decimal(s.cacheSeconds, 1)} s` : "0 s"],
    [t("Monitor"), monitor > 0 ? `${decimal(monitor, 2)} Hz${s.displaySync ? ` · ${t("sincronizado")}` : ""}` : null],
    [t("Quadros perdidos"), String(lost)],
    [t("Velocidade"), `${decimal(s.speed || 1, 2)}×`],
    [t("Fonte"), [source?.name, source?.server].filter(Boolean).join(" · ") || null],
  ];
  return (
    <aside className="video-info" aria-label={t("Informações do vídeo")} data-testid="video-info">
      <header>
        <span>{t("Informações do vídeo")}</span>
        <button className="icon-btn" aria-label={t("Fechar")} onClick={onClose}>✕</button>
      </header>
      <dl>
        {rows.filter(([, v]) => v).map(([k, v]) => (
          <div key={k}>
            <dt>{k}</dt>
            <dd>{v}</dd>
          </div>
        ))}
      </dl>
    </aside>
  );
}
