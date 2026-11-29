// Subtitle sync by ear: started only from its button in the subtitle menu. It keeps going (and its
// progress stays visible) when the menu closes, and after its first answer it keeps listening while
// the video plays (as NuvioTV Reshaped does): later changes arrive as `subtitle-sync-change`.

import { useEffect, useState } from "react";
import { api, type AutoSyncResult } from "../api";
import { listen } from "../tauri";

/** A later change of a running sync by ear. */
export interface EarChange {
  session: number;
  kind: "synced" | "adjusted" | "withdrawn" | "switched";
  delayMs: number | null;
  speed: number | null;
  parts: number | null;
  title: string | null;
}

export interface EarSync {
  session: number;
  running: boolean;
  /** After the first answer: still listening while the video plays. */
  following: boolean;
  /** 0..1 */
  progress: number;
  result: AutoSyncResult | null;
  error: string | null;
  /** The latest later change, with when it came (to show it for a while). */
  change: (EarChange & { at: number }) | null;
}

let current: EarSync | null = null;
const listeners = new Set<() => void>();
const set = (next: EarSync | null) => {
  current = next;
  listeners.forEach((l) => l());
};

let changesWatched = false;
function watchChanges() {
  if (changesWatched) return;
  changesWatched = true;
  void listen<EarChange>("subtitle-sync-change", (e) => {
    if (current?.session !== e.session || !current.following) return;
    set({ ...current, change: { ...e, at: Date.now() } });
  });
}

export function startEarSync(session: number) {
  if (current?.session === session && current.running) return;
  watchChanges();
  set({ session, running: true, following: true, progress: 0, result: null, error: null, change: null });
  const stop = listen<{ session: number; progress: number }>("subtitle-sync-progress", (e) => {
    if (current?.session === e.session && current.running) set({ ...current, progress: Math.max(current.progress, e.progress) });
  });
  api.playerSubtitleSyncAudio(session).then(
    (result) => {
      if (current?.session !== session) return;
      const following = result.status === "applied-by-ear" || result.status === "listening";
      set({ ...current, running: false, following, progress: 1, result });
    },
    (e) => {
      if (current?.session === session) set({ ...current, running: false, following: false, error: String(e) });
    },
  ).finally(stop);
}

/** Stops the sync by ear: the first search or the listening that follows it. */
export function cancelEarSync(session: number) {
  void api.playerSubtitleSyncCancel(session);
  if (current?.session === session && !current.running) set({ ...current, following: false });
}

/** Forgets the last result (the message under the buttons). */
export function clearEarSync(session: number) {
  if (current?.session === session && !current.running) {
    if (current.following) void api.playerSubtitleSyncCancel(session);
    set(null);
  }
}

export function useEarSync(session: number): EarSync | null {
  const [, render] = useState(0);
  useEffect(() => {
    const listener = () => render((n) => n + 1);
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  }, []);
  return current?.session === session ? current : null;
}
