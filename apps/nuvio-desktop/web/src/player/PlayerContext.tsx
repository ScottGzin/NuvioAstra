// One player for the whole app (Rust enforces one session at a time). Screens ask it to play a
// stream already resolved by Rust; the video itself is drawn by mpv below the webview and the UI
// only reserves its area (`PlayerSurface`) and draws the controls over it.

import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { api, errorText } from "../api";
import { listen } from "../tauri";
import type { DownloadRequest, MetaDetails, PlayerInfo, PlayerSnapshot } from "../types";
import type { EpisodeContext } from "./episodes";

/** `embedded`: video inside a screen area (Live TV preview). `full`: the whole window. */
export type PlayerView = "embedded" | "full";

export interface PlayerSession {
  title: string;
  subtitle?: string;
  /** Live channel: no timeline, seek and speed controls. */
  live?: boolean;
  view: PlayerView;
  /** View to return to when leaving `full` (Live TV fullscreen → preview); `null` closes. */
  returnTo: PlayerView | null;
  /** An episode of a series: what "next episode" needs. */
  episode?: EpisodeContext;
  /** A movie: what switching its source in the player needs. */
  movie?: MetaDetails;
  /** Played by the P2P engine. */
  torrent?: boolean;
  /** The source playing (its name and the server it names), shown on errors and in the video info. */
  source?: StreamSource;
  /** What "Baixar" in the player downloads. */
  download?: DownloadRequest;
}

export interface StreamSource { name: string | null; server: string | null }

/** Name ("Addon 1080p") and server ("Servidor A") of an addon's stream, for the user. */
export function streamSource(stream: { name: string | null; description: string | null }): StreamSource {
  const clean = (s: string) => s.replace(/^[^\p{L}\p{N}]+/u, "").trim();
  const name = stream.name ? stream.name.split(/\n+/).map((l) => l.trim()).filter(Boolean).join(" ") : null;
  const line = (stream.description ?? "").split(/\n+/).find((l) => /servidor|server|host/i.test(l));
  return { name: name || null, server: line ? clean(line) || null : null };
}

interface PlayerApi {
  session: PlayerSession | null;
  snapshot: PlayerSnapshot | null;
  error: string | null;
  play(start: () => Promise<PlayerInfo>, session: Omit<PlayerSession, "returnTo"> & { returnTo?: PlayerView | null }): Promise<boolean>;
  setView(view: PlayerView): void;
  /** Opens the last stream again (after an error), in the same view. */
  retry(): Promise<boolean>;
  close(): Promise<void>;
  windowFullscreen: boolean;
  setWindowFullscreen(on: boolean): Promise<void>;
}

const Ctx = createContext<PlayerApi | null>(null);

export function usePlayer(): PlayerApi {
  const value = useContext(Ctx);
  if (!value) throw new Error("PlayerProvider missing");
  return value;
}

export function PlayerProvider({ children }: { children: ReactNode }) {
  const [session, setSession] = useState<PlayerSession | null>(null);
  const [snapshot, setSnapshot] = useState<PlayerSnapshot | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [windowFullscreen, setFs] = useState(false);
  const sessionId = useRef(0);
  const last = useRef<{ start: () => Promise<PlayerInfo>; session: Omit<PlayerSession, "returnTo"> & { returnTo?: PlayerView | null } } | null>(null);

  useEffect(
    () =>
      listen<PlayerSnapshot>("player-state", (s) => {
        // Late events of a closed session are ignored.
        if (s.session >= sessionId.current) setSnapshot(s);
      }),
    [],
  );

  useEffect(() => {
    document.body.classList.toggle("playing", session !== null);
  }, [session]);

  const setWindowFullscreen = useCallback(async (on: boolean) => {
    setFs(on);
    await api.setFullscreen(on).catch(() => {});
  }, []);

  const play = useCallback<PlayerApi["play"]>(async (start, next) => {
    setError(null);
    last.current = { start, session: next };
    try {
      const info = await start();
      sessionId.current = info.session;
      // A state of this very session may already have arrived (a dead link fails at once): kept.
      setSnapshot((current) => (current && current.session === info.session ? current : null));
      setSession({ returnTo: null, ...next });
      return true;
    } catch (e) {
      setError(errorText(e));
      return false;
    }
  }, []);

  // UI test (`--uitest`, phase `enhance`): plays a synthetic source through this same session.
  useEffect(() => {
    const onTest = (e: Event) => void play((e as CustomEvent<() => Promise<PlayerInfo>>).detail, { title: "Teste", view: "full" });
    window.addEventListener("uitest-play", onTest);
    return () => window.removeEventListener("uitest-play", onTest);
  }, [play]);

  const close = useCallback(async () => {
    await api.playerClose().catch(() => {});
    setSession(null);
    setSnapshot(null);
    if (windowFullscreen) await setWindowFullscreen(false);
  }, [windowFullscreen, setWindowFullscreen]);

  const setView = useCallback((view: PlayerView) => {
    setSession((s) => (s ? { ...s, view } : s));
  }, []);

  const retry = useCallback(async () => {
    const again = last.current;
    if (!again) return false;
    const keep = session ? { view: session.view, returnTo: session.returnTo } : {};
    return play(again.start, { ...again.session, ...keep });
  }, [play, session]);

  const value = useMemo(
    () => ({ session, snapshot, error, play, setView, retry, close, windowFullscreen, setWindowFullscreen }),
    [session, snapshot, error, play, setView, retry, close, windowFullscreen, setWindowFullscreen],
  );
  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}
