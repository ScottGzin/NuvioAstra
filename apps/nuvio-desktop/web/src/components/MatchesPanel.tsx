// Live TV → "Jogos de hoje": today's football games, scores and the Brazilian channels showing them
// (FutebolnaTV; ESPN without channels when it cannot be read). Opening a game asks nothing of the
// addons: the channels the source names are matched by name against the loaded list; one found
// tunes in only when clicked (then its addon is asked for the stream), any other is searched.

import { useEffect, useState } from "react";
import { api, errorText } from "../api";
import type { Channel, SportsMatch } from "../types";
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

/** "(3) 2" (penalties, goals) or "2". */
function goals(score: string | null | undefined): [number, number] | null {
  if (score == null) return null;
  const m = /^\s*(?:\((\d+)\)\s*)?(\d+)\s*$/.exec(score);
  return m ? [Number(m[2]), m[1] != null ? Number(m[1]) : -1] : null;
}

/** Which side won a finished game: 1 home, -1 away, 0 a draw (or unknown). */
function winner(m: SportsMatch): number {
  const h = goals(m.home?.score), a = goals(m.away?.score);
  if (!h || !a) return 0;
  if (h[0] !== a[0]) return h[0] > a[0] ? 1 : -1;
  if (h[1] !== a[1]) return h[1] > a[1] ? 1 : -1;
  return 0;
}

function TeamLine({ team, result, showScore }: { team: SportsMatch["home"]; result: "win" | "lose" | ""; showScore: boolean }) {
  if (!team) return null;
  return (
    <div className={`match-team ${result}`}>
      {team.logo ? <Logo src={team.logo} /> : <span className="match-team-dot" aria-hidden />}
      <span className="match-team-name">{team.name}</span>
      {showScore && <span className="match-score">{team.score ?? "–"}</span>}
    </div>
  );
}

/** "em 1 h 20 min", "em 15 min". */
function untilText(ms: number): string {
  const min = Math.round(ms / 60000);
  if (min < 60) return t("em {n} min", { n: Math.max(1, min) });
  const h = Math.floor(min / 60), rest = min % 60;
  return rest ? t("em {h} h {m} min", { h, m: rest }) : t("em {h} h", { h });
}

/** The state of a game, in a pill: live (pulsing), finished, or still to come. */
function StateBadge({ m, day, now }: { m: SportsMatch; day: number; now: number }) {
  if (m.state === "live") {
    const minute = m.status === "Intervalo" ? t("Intervalo") : m.status;
    return <span className="match-badge live"><span className="match-pulse" aria-hidden />{t("Ao vivo")}{minute ? <b>{minute}</b> : null}</span>;
  }
  if (m.state === "finished") {
    const pens = /pen/i.test(m.status) || /\(\d+\)/.test(m.home?.score ?? "");
    return <span className="match-badge done">{t("Encerrado")}{pens ? <b>{t("nos pênaltis")}</b> : null}</span>;
  }
  const soon = day === 0 && m.startMs > now && m.startMs - now < 3 * 3600_000;
  const started = day === 0 && m.startMs <= now;
  return <span className="match-badge next">{started ? t("Começando") : soon ? untilText(m.startMs - now) : day === 1 ? t("Amanhã") : t("A seguir")}</span>;
}

const DAYS: { offset: number; label: string; title: string }[] = [
  { offset: -1, label: "Ontem", title: "Jogos de ontem" },
  { offset: 0, label: "Hoje", title: "Jogos de hoje" },
  { offset: 1, label: "Amanhã", title: "Jogos de amanhã" },
];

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
  // Opening "Jogos de hoje" always starts on today.
  const [day, setDay] = useState(0);
  const [byDay, setByDay] = useState<Record<number, { matches: SportsMatch[]; error: string | null; source: "futebolnatv" | "espn" }>>({});
  const [failed, setFailed] = useState<string | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const [now, setNow] = useState(Date.now());

  useEffect(() => {
    let cancelled = false;
    setFailed(null);
    const load = () =>
      api.liveTvMatches(new Date().getTimezoneOffset(), day).then(
        (v) => {
          if (cancelled) return;
          setByDay((b) => ({ ...b, [day]: v }));
          setNow(Date.now());
        },
        (e) => !cancelled && setFailed(errorText(e)),
      );
    void load();
    // Only today changes while watching (scores, minutes); yesterday and tomorrow are read once.
    const timer = day === 0 ? window.setInterval(() => void load(), REFRESH_MS) : 0;
    return () => {
      cancelled = true;
      if (timer) window.clearInterval(timer);
    };
  }, [day]);

  const current = byDay[day];
  const matches = current?.matches ?? null;
  const error = failed ?? current?.error ?? null;
  const source = current?.source ?? "futebolnatv";
  const time = (ms: number) => new Date(ms).toLocaleTimeString(locale(), { hour: "2-digit", minute: "2-digit" });
  const dateOf = (offset: number) => new Date(now + offset * 86_400_000).toLocaleDateString(locale(), { day: "2-digit", month: "2-digit" });
  const title = DAYS.find((d) => d.offset === day)!.title;

  return (
    <div className="matches" data-testid="matches">
      <div className="channel-list-title matches-title">
        <span>{t(title)}</span>
        <div className="match-days" role="tablist" aria-label={t("Dia do jogo")}>
          {DAYS.map((d) => (
            <button key={d.offset} role="tab" aria-selected={day === d.offset} className={day === d.offset ? "active" : ""} data-day={d.offset} onClick={() => { setDay(d.offset); setOpen(null); }}>
              <b>{t(d.label)}</b>
              <small>{dateOf(d.offset)}</small>
            </button>
          ))}
        </div>
        <span className="muted small">{matches ? (matches.length === 1 ? t("1 jogo") : t("{n} jogos", { n: matches.length })) : ""}</span>
      </div>
      {!matches && !error && <div className="screen-message">{t("Carregando jogos…")}</div>}
      {error && <div className="muted small pad">{t(error)}</div>}
      {matches?.length === 0 && <div className="screen-message muted">{day === 0 ? t("Nenhum jogo hoje nas ligas acompanhadas.") : t("Nenhum jogo neste dia.")}</div>}
      {matches && matches.length > 0 && [
        [t("Times brasileiros"), matches.filter((m) => m.brazilian)],
        [t("Outros jogos"), matches.filter((m) => !m.brazilian)],
      ].filter(([, list]) => (list as SportsMatch[]).length > 0).map(([label, list]) => (
        <section key={label as string} className="matches-group" data-group={(list as SportsMatch[])[0].brazilian ? "br" : "outros"}>
          <h3 className="matches-group-head">{label as string}<span>{(list as SportsMatch[]).length}</span></h3>
          {(list as SportsMatch[]).map((m) => {
            const scores = m.state !== "upcoming";
            const w = m.state === "finished" ? winner(m) : 0;
            const result = (side: 1 | -1): "win" | "lose" | "" => (w === 0 ? "" : w === side ? "win" : "lose");
            return (
              <div key={m.id} className={`match-card match-${m.state} ${open === m.id ? "open" : ""}`} data-match={m.id} data-state={m.state}>
                <button className="match-main" onClick={() => setOpen(open === m.id ? null : m.id)} title={t("Onde passa")}>
                  <div className="match-head">
                    {m.leagueLogo && <Logo className="match-league-logo" src={m.leagueLogo} />}
                    <span className="match-league">{m.league}</span>
                    <span className="spacer" />
                    <StateBadge m={m} day={day} now={now} />
                  </div>
                  <div className="match-body">
                    <div className="match-teams">
                      {m.home || m.away ? (
                        <>
                          <TeamLine team={m.home} result={result(1)} showScore={scores} />
                          <TeamLine team={m.away} result={result(-1)} showScore={scores} />
                        </>
                      ) : (
                        <div className="match-team"><span className="match-team-name">{m.name}</span></div>
                      )}
                    </div>
                    {!scores && (
                      <div className="match-kickoff">
                        <b>{time(m.startMs)}</b>
                        <small>{day === 1 ? dateOf(1) : day === -1 ? dateOf(-1) : t("Hoje")}</small>
                      </div>
                    )}
                  </div>
                </button>
                {open === m.id && (
                  <div className="match-channels" data-testid="match-channels">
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
                      <div className="muted small">{source === "espn" ? t("A ESPN não informa o canal deste jogo.") : t("O canal deste jogo ainda não foi divulgado.")}</div>
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </section>
      ))}
      <div className="muted small pad">{source === "espn" ? t("Placares: ESPN.") : t("Jogos e canais: FutebolnaTV.")}</div>
    </div>
  );
}
