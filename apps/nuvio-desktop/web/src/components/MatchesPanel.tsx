// Live TV → "Jogos de hoje": today's football games, scores and the Brazilian channels showing them
// (FutebolnaTV; ESPN without channels when it cannot be read). On a click, the guides of the sports
// channels are read and the ones showing the game listed; below, the channels the source names: one
// found in the list tunes in, any other is searched.

import { useEffect, useState } from "react";
import { api, errorText } from "../api";
import type { Channel, MatchChannel, SportsMatch } from "../types";
import { locale, t } from "../i18n";

const REFRESH_MS = 2 * 60 * 1000;

// FutebolnaTV's images come through the app (its server refuses images asked for by another site);
// each one once, kept as a local address for the rest of the session.
const LOGO_HOST = "https://static.futebolnatv.com.br/";
const logos = new Map<string, Promise<string | null>>();
function localLogo(url: string): Promise<string | null> {
  let p = logos.get(url);
  if (!p) {
    p = api.liveTvLogo(url).then((buf) => URL.createObjectURL(new Blob([buf])), () => null);
    logos.set(url, p);
  }
  return p;
}

function Logo({ src, className }: { src: string; className?: string }) {
  const proxied = src.startsWith(LOGO_HOST);
  const [url, setUrl] = useState<string | null>(proxied ? null : src);
  useEffect(() => {
    if (!proxied) return setUrl(src);
    let alive = true;
    void localLogo(src).then((u) => alive && setUrl(u));
    return () => {
      alive = false;
    };
  }, [src, proxied]);
  return url ? <img className={className} src={url} alt="" loading="lazy" /> : <span className={`match-team-dot ${className ?? ""}`} aria-hidden />;
}

function TeamLine({ team }: { team: SportsMatch["home"] }) {
  if (!team) return null;
  return (
    <div className="match-team">
      {team.logo ? <Logo src={team.logo} /> : <span className="match-team-dot" aria-hidden />}
      <span className="match-team-name">{team.name}</span>
      {team.score != null && <span className="match-score">{team.score}</span>}
    </div>
  );
}

/** "ESPN 2 HD" and "ESPN2" alike: letters and digits only, without quality tags. */
export const plain = (name: string) =>
  name.normalize("NFD").replace(/[\u0300-\u036f]/g, "").toLowerCase().replace(/\b(fhd|uhd|hd|sd|4k|h265|hevc)\b/g, "").replace(/[^a-z0-9]/g, "");

/** Regional or spelled-out variants of one channel: "Globo SP", "Globo RJ", "SporTV 1", "Premiere Brasil". */
const VARIANT = /^(1|br|brasil|sp|rj|mg|rs|pr|sc|ba|pe|ce|df|go|es|am|pa|nordeste|minas|nacional|saopaulo|riodejaneiro|tv|oficial)$/;

/** The channel of the list that is the named one: the same name first, then a regional variant of it. */
export function findChannel(channels: Channel[], name: string): Channel | undefined {
  // "YouTube (CazéTV)": the channel in parentheses is the one to look for.
  const inner = /\(([^)]+)\)/.exec(name)?.[1];
  if (inner) return findChannel(channels, inner) ?? findChannel(channels, name.replace(/\(.*\)/, ""));
  const wanted = plain(name);
  if (!wanted) return undefined;
  return channels.find((c) => plain(c.name) === wanted) ?? channels.find((c) => {
    const p = plain(c.name);
    return p.startsWith(wanted) && VARIANT.test(p.slice(wanted.length));
  });
}

export function MatchesPanel({ channels, onTune, onSearch }: { channels: Channel[]; onTune(channel: Channel): void; onSearch(name: string): void }) {
  const [matches, setMatches] = useState<SportsMatch[] | null>(null);
  const [source, setSource] = useState<"futebolnatv" | "espn">("futebolnatv");
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const [found, setFound] = useState<Record<string, MatchChannel[] | "loading" | string>>({});

  useEffect(() => {
    let cancelled = false;
    const load = () =>
      api.liveTvMatches(new Date().getTimezoneOffset()).then(
        (v) => {
          if (cancelled) return;
          setMatches(v.matches);
          setError(v.error);
          setSource(v.source);
        },
        (e) => !cancelled && setError(errorText(e)),
      );
    void load();
    const timer = window.setInterval(() => void load(), REFRESH_MS);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, []);

  const whereToWatch = async (m: SportsMatch) => {
    setOpen(open === m.id ? null : m.id);
    if (found[m.id] && found[m.id] !== "loading" && typeof found[m.id] !== "string") return;
    setFound((f) => ({ ...f, [m.id]: "loading" }));
    try {
      const list = await api.liveTvMatchChannels(m.id, channels.map((c) => ({ key: c.key, name: c.name, genres: c.genres, logo: c.logo })), new Date().getTimezoneOffset());
      setFound((f) => ({ ...f, [m.id]: list }));
    } catch (e) {
      setFound((f) => ({ ...f, [m.id]: errorText(e) }));
    }
  };

  const time = (ms: number) => new Date(ms).toLocaleTimeString(locale(), { hour: "2-digit", minute: "2-digit" });

  return (
    <div className="matches" data-testid="matches">
      <div className="channel-list-title">
        <span>{t("Jogos de hoje")}</span>
        <span className="muted small">{matches ? (matches.length === 1 ? t("1 jogo") : t("{n} jogos", { n: matches.length })) : ""}</span>
      </div>
      {!matches && !error && <div className="screen-message">{t("Carregando jogos…")}</div>}
      {error && <div className="muted small pad">{t(error)}</div>}
      {matches?.length === 0 && <div className="screen-message muted">{t("Nenhum jogo hoje nas ligas acompanhadas.")}</div>}
      {matches?.map((m) => {
        const result = found[m.id];
        return (
          <div key={m.id} className={`match-card match-${m.state} ${open === m.id ? "open" : ""}`} data-match={m.id}>
            <button className="match-main" onClick={() => void whereToWatch(m)} title={t("Onde passa")}>
              <div className="match-head">
                {m.leagueLogo && <Logo className="match-league-logo" src={m.leagueLogo} />}
                <span className="match-league">{m.league}</span>
                <span className="spacer" />
                <span className={`match-status ${m.state}`}>{m.state === "upcoming" ? time(m.startMs) : m.state === "live" ? `● ${m.status}` : m.status}</span>
              </div>
              {m.home || m.away ? (
                <>
                  <TeamLine team={m.home} />
                  <TeamLine team={m.away} />
                </>
              ) : (
                <div className="match-team"><span className="match-team-name">{m.name}</span></div>
              )}
            </button>
            {open === m.id && (
              <div className="match-channels" data-testid="match-channels">
                {result === "loading" && <div className="muted small"><span className="spinner" aria-hidden /> {t("Procurando nos guias dos canais de esporte…")}</div>}
                {typeof result === "string" && result !== "loading" && <div className="muted small">{t(result)}</div>}
                {Array.isArray(result) && result.length === 0 && <div className="muted small">{t("Nenhum canal com guia mostra este jogo.")}</div>}
                {Array.isArray(result) &&
                  result.map((c) => {
                    const channel = channels.find((x) => x.key === c.key);
                    return (
                      <button key={c.key} className="match-channel" onClick={() => channel && onTune(channel)} disabled={!channel} title={c.program}>
                        {c.logo ? <img src={c.logo} alt="" referrerPolicy="no-referrer" /> : <span className="match-channel-dot" aria-hidden>{c.name.slice(0, 2)}</span>}
                        <span>{c.name}</span>
                        <span className="muted small">{c.program}</span>
                      </button>
                    );
                  })}
                {m.broadcasts.length > 0 ? (
                  <div className="match-tv" data-testid="match-tv">
                    <span className="match-tv-label">{t("Passa na TV em")}</span>
                    <div className="match-tv-list">
                      {m.broadcasts.map((name) => {
                        const channel = findChannel(channels, name);
                        return (
                          <button
                            key={name}
                            className={`match-tv-chip ${channel ? "here" : ""}`}
                            onClick={() => (channel ? onTune(channel) : onSearch(name))}
                            title={channel ? t("Assistir {name}", { name: channel.name }) : t("Procurar {name} nos canais", { name })}
                          >
                            {channel ? (
                              <svg viewBox="0 0 24 24" width="12" height="12" aria-hidden fill="currentColor"><path d="M8 5.5v13l10.5-6.5z" /></svg>
                            ) : (
                              <svg viewBox="0 0 24 24" width="12" height="12" aria-hidden fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round"><circle cx="11" cy="11" r="6.5" /><path d="m16 16 4 4" /></svg>
                            )}
                            {name}
                          </button>
                        );
                      })}
                    </div>
                    {source === "espn" && <span className="match-tv-note">{t("Segundo a ESPN; em geral canais dos EUA.")}</span>}
                  </div>
                ) : (
                  Array.isArray(result) && result.length === 0 && <div className="muted small">{source === "espn" ? t("A ESPN não informa o canal deste jogo.") : t("O canal deste jogo ainda não foi divulgado.")}</div>
                )}
              </div>
            )}
          </div>
        );
      })}
      <div className="muted small pad">{source === "espn" ? t("Placares: ESPN.") : t("Jogos e canais: FutebolnaTV.")}</div>
    </div>
  );
}
