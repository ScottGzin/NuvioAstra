//! Live TV → "Jogos de hoje" (from aelrased's proposal): today's football games with scores and the
//! Brazilian TV channels showing them, read from FutebolnaTV's public page (its robots.txt allows
//! it; one page every 5 minutes at most). Should it fail, ESPN's public scoreboard of the main
//! football leagues is used, without channels. "Onde passa" — only when the user
//! asks, for one game — reads the guide of up to 16 sports channels (reusing guides already read)
//! and lists the ones whose programs name both teams around kick-off. Nothing is guessed from a
//! channel's name alone.

use super::epg::{self, EpgStore};
use nuvio_core::client::AddonClient;
use nuvio_core::manifest::AddonManifest;
use nuvio_core::url::build_resource_url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MINUTE: i64 = 60_000;
const CACHE_FOR: Duration = Duration::from_secs(5 * 60);
/// Guides read for one "Onde passa".
const MAX_GUIDES: usize = 16;

fn futebolnatv_root() -> &'static str {
    option_env!("NUVIO_FUTEBOL_API_URL").unwrap_or("https://www.futebolnatv.com.br")
}

fn espn_root() -> &'static str {
    option_env!("NUVIO_ESPN_API_URL").unwrap_or("https://site.api.espn.com/apis/site/v2/sports")
}

/// ESPN league path, name, and whether the event is one race/card rather than two teams (the
/// fallback when FutebolnaTV cannot be read: football only, as the page).
const LEAGUES: &[(&str, &str, bool)] = &[
    ("soccer/bra.1", "Brasileirão Série A", false),
    ("soccer/bra.2", "Brasileirão Série B", false),
    ("soccer/bra.copa_do_brazil", "Copa do Brasil", false),
    ("soccer/conmebol.libertadores", "Libertadores", false),
    ("soccer/conmebol.sudamericana", "Sul-Americana", false),
    ("soccer/uefa.champions", "Champions League", false),
    ("soccer/uefa.europa", "Europa League", false),
    ("soccer/eng.1", "Premier League", false),
    ("soccer/esp.1", "LaLiga", false),
    ("soccer/ita.1", "Serie A", false),
    ("soccer/ger.1", "Bundesliga", false),
    ("soccer/fra.1", "Ligue 1", false),
    ("soccer/ksa.1", "Saudi Pro League", false),
];

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Team {
    pub name: String,
    pub short: String,
    pub logo: Option<String>,
    pub score: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Match {
    pub id: String,
    pub league: String,
    pub league_logo: Option<String>,
    pub name: String,
    pub start_ms: i64,
    /// `upcoming`, `live` or `finished`.
    pub state: &'static str,
    /// ESPN's status ("67'", "HT", "FT"…).
    pub status: String,
    pub home: Option<Team>,
    pub away: Option<Team>,
    /// TV and streaming channels showing the game (FutebolnaTV: Brazilian ones, as "Premiere 2",
    /// "SporTV", "Globo"); from the ESPN fallback, what ESPN lists, often nothing.
    pub broadcasts: Vec<String>,
    /// A Brazilian team plays (or it is a Brazilian competition): listed first.
    pub brazilian: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchesView {
    pub matches: Vec<Match>,
    pub error: Option<String>,
    /// Where the list came from: `futebolnatv` or `espn`.
    pub source: &'static str,
}

// ---------------------------------------------------------------- dates (no date crate)

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> String {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    y += if m <= 2 { 1 } else { 0 };
    format!("{y:04}{m:02}{d:02}")
}

/// `2026-11-24T20:00Z` / `2026-11-24T20:00:00Z` (ESPN) as Unix ms.
fn parse_espn_date(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    let num = |from: usize, len: usize| -> Option<i64> { std::str::from_utf8(b.get(from..from + len)?).ok()?.parse().ok() };
    let (y, mo, d, h, mi) = (num(0, 4)?, num(5, 2)?, num(8, 2)?, num(11, 2)?, num(14, 2)?);
    let s = if b.get(16) == Some(&b':') { num(17, 2).unwrap_or(0) } else { 0 };
    Some(days_from_civil(y, mo, d) * 86_400_000 + (h * 3600 + mi * 60 + s) * 1000)
}

// ---------------------------------------------------------------- ESPN

fn text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string)
}

fn parse_team(team: &Value) -> Option<Team> {
    let name = text(team.get("shortDisplayName")).or_else(|| text(team.get("displayName"))).or_else(|| text(team.get("name")))?;
    let short = text(team.get("abbreviation")).unwrap_or_else(|| name.clone());
    let logo = text(team.get("logo")).or_else(|| team.pointer("/logos/0/href").and_then(|v| text(Some(v))));
    Some(Team { name, short, logo, score: None })
}

/// `competitions[0].broadcasts` (`[{ market, names: [...] }]`), else `geoBroadcasts[].media.shortName`;
/// the national market first, without repeats.
fn parse_broadcasts(comp: &Value) -> Vec<String> {
    let mut list: Vec<(u8, String)> = Vec::new();
    for b in comp.get("broadcasts").and_then(Value::as_array).into_iter().flatten() {
        let rank = if b.get("market").and_then(Value::as_str) == Some("national") { 0 } else { 1 };
        for name in b.get("names").and_then(Value::as_array).into_iter().flatten() {
            if let Some(n) = text(Some(name)) { list.push((rank, n)); }
        }
    }
    if list.is_empty() {
        for g in comp.get("geoBroadcasts").and_then(Value::as_array).into_iter().flatten() {
            let rank = if g.pointer("/market/type").and_then(Value::as_str).is_some_and(|t| t.eq_ignore_ascii_case("national")) { 0 } else { 1 };
            if let Some(n) = g.pointer("/media/shortName").and_then(|v| text(Some(v))) { list.push((rank, n)); }
        }
    }
    list.sort_by_key(|(rank, _)| *rank);
    let mut seen = std::collections::HashSet::new();
    list.into_iter().map(|(_, n)| n).filter(|n| seen.insert(n.to_lowercase())).collect()
}

fn parse_event(league: (&str, &str, bool), event: &Value, league_logo: Option<&str>) -> Option<Match> {
    let comp = event.get("competitions")?.as_array()?.first()?;
    let kind = event.get("status").or_else(|| comp.get("status"))?.get("type")?;
    let state = match text(kind.get("state")).as_deref() {
        Some("in") => "live",
        Some("post") => "finished",
        _ => "upcoming",
    };
    let competitors = comp.get("competitors").and_then(Value::as_array).cloned().unwrap_or_default();
    let side = |home: bool| -> Option<Team> {
        let entry = competitors.iter().find(|c| c.get("homeAway").and_then(Value::as_str) == Some(if home { "home" } else { "away" }))?;
        let mut team = parse_team(entry.get("team")?)?;
        if state != "upcoming" {
            team.score = entry.get("score").and_then(|s| s.as_str().map(str::to_string).or_else(|| s.as_i64().map(|v| v.to_string())));
        }
        Some(team)
    };
    let (home, away) = if league.2 { (None, None) } else { (side(true), side(false)) };
    Some(Match {
        id: format!("{}/{}", league.0, text(event.get("id")).unwrap_or_default()),
        league: league.1.to_string(),
        league_logo: league_logo.map(str::to_string),
        name: text(event.get("name")).or_else(|| text(event.get("shortName"))).unwrap_or_default(),
        start_ms: text(event.get("date")).and_then(|d| parse_espn_date(&d)).unwrap_or(0),
        state,
        status: text(kind.get("shortDetail")).or_else(|| text(kind.get("detail"))).unwrap_or_default(),
        home,
        away,
        broadcasts: parse_broadcasts(comp),
        brazilian: false,
    })
}

pub fn parse_scoreboard(league: (&str, &str, bool), body: &Value) -> Vec<Match> {
    let logo = body.pointer("/leagues/0/logos/0/href").and_then(|v| text(Some(v)));
    body.get("events").and_then(Value::as_array).into_iter().flatten().filter_map(|e| parse_event(league, e, logo.as_deref())).collect()
}

// ---------------------------------------------------------------- FutebolnaTV

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let from = text.find(start)? + start.len();
    let to = text[from..].find(end)? + from;
    Some(&text[from..to])
}

fn attr<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    between(text, &format!("{name}=\""), "\"")
}

/// Text of an HTML fragment: tags dropped, the usual entities decoded, spaces collapsed.
fn plain_text(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    let out = out.replace("&#39;", "'").replace("&#039;", "'").replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&nbsp;", " ").replace("&amp;", "&");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// "PREMIERE 2" → "Premiere 2", "SPORTV" → "SporTV", "ESPN 3" stays.
fn channel_name(raw: &str) -> String {
    const UPPER: &[&str] = &["ESPN", "TNT", "HBO", "SBT", "TV", "GE", "CNN", "DAZN", "UFC", "NBA", "TV5", "RTP", "N1", "FC", "PPV", "SBT", "BR"];
    const SPECIAL: &[(&str, &str)] = &[("SPORTV", "SporTV"), ("YOUTUBE", "YouTube"), ("CAZÉTV", "CazéTV"), ("CAZETV", "CazéTV"), ("ONEFOOTBALL", "OneFootball"), ("BANDSPORTS", "BandSports"), ("XSPORTS", "XSports")];
    raw.split_whitespace()
        .map(|w| {
            if let Some((_, nice)) = SPECIAL.iter().find(|(k, _)| k.eq_ignore_ascii_case(w)) {
                return nice.to_string();
            }
            if UPPER.contains(&w.to_uppercase().as_str()) || w.chars().any(|c| c.is_ascii_digit()) && w.len() <= 3 {
                return w.to_uppercase();
            }
            let lower = w.to_lowercase();
            let mut chars = lower.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_team_html(block: &str) -> Option<Team> {
    let name = plain_text(between(block, "class=\"m-name\">", "</span>")?);
    if name.is_empty() {
        return None;
    }
    let logo = block.find("<img").and_then(|i| attr(&block[i..], "src")).map(str::to_string);
    let score = between(block, "class=\"m-score\">", "</span>").map(plain_text).filter(|v| !v.is_empty());
    Some(Team { short: name.clone(), name, logo, score })
}

fn parse_article(article: &str) -> Option<Match> {
    let slot = attr(article, "data-slot")?;
    let start_ms = attr(article, "data-ts")?.trim().parse::<i64>().ok()? * 1000;
    let state = match attr(article, "data-status").unwrap_or("") {
        "live" => "live",
        "final" | "finished" | "ft" => "finished",
        _ => "upcoming",
    };
    let head = between(article, "class=\"m-head\">", "</div>").unwrap_or("");
    let league = between(head, "<b>", "</b>").map(plain_text).unwrap_or_default();
    let league_logo = head.find("<img").and_then(|i| attr(&head[i..], "src")).map(str::to_string);
    let clock = between(article, "class=\"m-time\">", "</div>").unwrap_or("");
    let strong = between(clock, "<strong>", "</strong>").map(plain_text).unwrap_or_default();
    let small = between(clock, "<small>", "</small>").map(plain_text).unwrap_or_default();
    let status = match state {
        "live" if strong.eq_ignore_ascii_case("INT") => "Intervalo".to_string(),
        "live" => strong,
        "finished" => if small.is_empty() { strong } else { small },
        _ => String::new(),
    };
    let teams_html = between(article, "class=\"m-teams\">", "class=\"m-channels").unwrap_or("");
    let teams: Vec<Team> = teams_html.split("class=\"m-team").skip(1).filter_map(parse_team_html).collect();
    let mut broadcasts: Vec<String> = Vec::new();
    if let Some(i) = article.find("class=\"m-channels") {
        for span in article[i..].split("<span").skip(1) {
            let Some(b) = between(span, "<b>", "</b>").map(plain_text).filter(|b| !b.is_empty()) else { continue };
            let extra = between(span, "<small>", "</small>").map(plain_text).filter(|v| !v.is_empty());
            let name = match extra {
                Some(e) => format!("{} ({})", channel_name(&b), channel_name(e.trim_matches(|c| c == '(' || c == ')'))),
                None => channel_name(&b),
            };
            if !broadcasts.contains(&name) {
                broadcasts.push(name);
            }
        }
    }
    let (home, away) = (teams.first().cloned(), teams.get(1).cloned());
    let name = between(article, "aria-label=\"", "\"").map(plain_text).unwrap_or_else(|| teams.iter().map(|t| t.name.clone()).collect::<Vec<_>>().join(" x "));
    Some(Match { id: format!("fnt/{slot}"), league, league_logo, name, start_ms, state, status, home, away, broadcasts, brazilian: false })
}

/// Every game on FutebolnaTV's page (today's, Brazilian time).
pub fn parse_futebolnatv(html: &str) -> Vec<Match> {
    html.split("<article class=\"match").skip(1).filter_map(|a| parse_article(a.split("</article>").next().unwrap_or(a))).collect()
}

/// FutebolnaTV's page of yesterday (-1), today (0) or tomorrow (1): the only days it shows.
fn futebolnatv_page(offset: i64) -> &'static str {
    match offset {
        -1 => "jogos-ontem",
        1 => "jogos-amanha",
        _ => "",
    }
}

async fn fetch_futebolnatv(offset: i64) -> Option<Vec<Match>> {
    let url = format!("{}/{}", futebolnatv_root(), futebolnatv_page(offset));
    let response = http()
        .get(&url)
        .header("user-agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120 Safari/537.36 NuvioAstra")
        .header("accept-language", "pt-BR,pt;q=0.9")
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let list = parse_futebolnatv(&response.text().await.ok()?);
    (!list.is_empty()).then_some(list)
}

/// Team and league images of FutebolnaTV. Its image server refuses what a browser asks for from
/// another site (`Sec-Fetch-Site: cross-site`, always sent by the WebView), so the app fetches them
/// itself, only from that server, and keeps them in memory.
const LOGO_HOST: &str = "https://static.futebolnatv.com.br/";
const MAX_LOGO: usize = 512 * 1024;
static LOGOS: Mutex<Option<std::collections::HashMap<String, Vec<u8>>>> = Mutex::new(None);

pub fn logo_allowed(url: &str) -> bool {
    let test_root = format!("{}/", futebolnatv_root().trim_end_matches('/'));
    (url.starts_with(LOGO_HOST) || url.starts_with(&test_root)) && !url.contains("..") && !url.contains('@')
}

pub async fn logo(url: &str) -> Result<Vec<u8>, String> {
    if !logo_allowed(url) {
        return Err("endereço de imagem não permitido".into());
    }
    if let Some(bytes) = LOGOS.lock().expect("logos").as_ref().and_then(|m| m.get(url)).cloned() {
        return Ok(bytes);
    }
    let response = http()
        .get(url)
        .header("user-agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120 Safari/537.36 NuvioAstra")
        .header("accept", "image/avif,image/webp,image/png,image/*;q=0.8")
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?;
    let is_image = response.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("image/"));
    let bytes = response.bytes().await.map_err(|e| e.to_string())?;
    if !is_image || bytes.len() > MAX_LOGO {
        return Err("não é uma imagem".into());
    }
    let bytes = bytes.to_vec();
    let mut cache = LOGOS.lock().expect("logos");
    let map = cache.get_or_insert_with(Default::default);
    if map.len() >= 600 {
        map.clear();
    }
    map.insert(url.to_string(), bytes.clone());
    Ok(bytes)
}

struct Cache {
    at: Instant,
    matches: Vec<Match>,
    source: &'static str,
}

/// Per day (`YYYYMMDD`): yesterday, today and tomorrow are read separately.
static CACHE: Mutex<Option<std::collections::HashMap<String, Cache>>> = Mutex::new(None);

fn http() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| reqwest::Client::builder().connect_timeout(Duration::from_secs(10)).timeout(Duration::from_secs(15)).build().expect("espn client"))
}

/// Every league for one ESPN day, at the same time; a league that fails is left out.
async fn fetch_day(day: String) -> (Vec<Match>, usize) {
    let mut set = tokio::task::JoinSet::new();
    for &league in LEAGUES {
        let day = day.clone();
        set.spawn(async move {
            let url = format!("{}/{}/scoreboard?dates={day}", espn_root(), league.0);
            let body: Value = http().get(&url).send().await.ok()?.error_for_status().ok()?.json().await.ok()?;
            Some(parse_scoreboard(league, &body))
        });
    }
    let (mut out, mut failed) = (Vec::new(), 0);
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Some(mut list)) => out.append(&mut list),
            _ => failed += 1,
        }
    }
    (out, failed)
}

/// The games of the user's local day (`tz_offset_min` as JavaScript's `getTimezoneOffset`).
/// The games of the user's yesterday (`offset` -1), today (0) or tomorrow (1).
pub async fn day_games(now_ms: i64, tz_offset_min: i64, offset: i64) -> MatchesView {
    let offset = offset.clamp(-1, 1);
    let local = now_ms - tz_offset_min * MINUTE;
    let day_index = local.div_euclid(86_400_000) + offset;
    let day = civil_from_days(day_index);
    let remember = |matches: &[Match], source: &'static str| {
        let mut cache = CACHE.lock().expect("matches");
        let map = cache.get_or_insert_with(Default::default);
        map.retain(|d, _| d.as_str() >= civil_from_days(day_index - 3).as_str());
        map.insert(day.clone(), Cache { at: Instant::now(), matches: matches.to_vec(), source });
    };
    if let Some(c) = CACHE.lock().expect("matches").as_ref().and_then(|m| m.get(&day)).filter(|c| c.at.elapsed() < CACHE_FOR) {
        return MatchesView { matches: c.matches.clone(), error: None, source: c.source };
    }
    if let Some(mut matches) = fetch_futebolnatv(offset).await {
        mark_brazilian(&mut matches);
        matches.sort_by_key(|m| (match m.state { "live" => 0, "upcoming" => 1, _ => 2 }, m.start_ms));
        remember(&matches, "futebolnatv");
        return MatchesView { matches, error: None, source: "futebolnatv" };
    }
    // ESPN days follow US time: the next day carries this evening's late games in Brazil.
    let ((mut a, fa), (mut b, fb)) = tokio::join!(fetch_day(day.clone()), fetch_day(civil_from_days(day_index + 1)));
    a.append(&mut b);
    let start = day_index * 86_400_000 + tz_offset_min * MINUTE;
    let end = start + 86_400_000;
    let mut seen = std::collections::HashSet::new();
    let mut matches: Vec<Match> = a.into_iter().filter(|m| m.start_ms >= start && m.start_ms < end && seen.insert(m.id.clone())).collect();
    matches.sort_by_key(|m| (match m.state { "live" => 0, "upcoming" => 1, _ => 2 }, m.start_ms));
    mark_brazilian(&mut matches);
    if matches.is_empty() && fa + fb == 2 * LEAGUES.len() {
        let (stale, source) = CACHE.lock().expect("matches").as_ref().and_then(|m| m.get(&day)).map(|c| (c.matches.clone(), c.source)).unwrap_or((Vec::new(), "espn"));
        return MatchesView { matches: stale, error: Some("Não foi possível buscar os jogos agora.".into()), source };
    }
    remember(&matches, "espn");
    MatchesView { matches, error: None, source: "espn" }
}

pub fn cached_match(id: &str) -> Option<Match> {
    CACHE.lock().expect("matches").as_ref()?.values().flat_map(|c| c.matches.iter()).find(|m| m.id == id).cloned()
}

// ---------------------------------------------------------------- "Onde passa"

/// A channel of the Live TV list, as the interface sends it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelLite {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub logo: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelRef {
    pub key: String,
    pub name: String,
    pub logo: Option<String>,
    /// The program that named the game (why this channel).
    pub program: String,
}

const GENERIC: &[&str] = &["united", "city", "real", "club", "clube", "sporting", "athletic", "atletico", "inter", "state", "university", "town", "county", "rovers", "wanderers", "olympique", "racing", "deportivo", "sport", "sports", "team", "new", "saint", "esporte"];

/// Brazilian competitions (state ones included), by words of the league name.
const BR_LEAGUES: &[&str] = &["brasileir", "copa do brasil", "supercopa do brasil", "paulista", "carioca", "mineiro", "gaucho", "paranaense", "catarinense", "baiano", "pernambucano", "cearense", "goiano", "copa do nordeste", "copa verde", "brasil serie"];

/// Brazilian clubs (as football sites write them) and the national team: a game with one of them in
/// any competition (Libertadores, Sul-Americana, friendlies…) counts as Brazilian.
const BR_TEAMS: &[&str] = &[
    "brasil", "flamengo", "palmeiras", "corinthians", "sao paulo", "santos", "fluminense", "botafogo", "vasco", "vasco da gama",
    "gremio", "internacional", "atletico mg", "atletico mineiro", "cruzeiro", "athletico pr", "athletico paranaense", "bahia",
    "fortaleza", "ceara", "sport", "sport recife", "vitoria", "juventude", "rb bragantino", "red bull bragantino", "bragantino",
    "mirassol", "coritiba", "goias", "cuiaba", "america mg", "chapecoense", "criciuma", "avai", "ponte preta", "guarani",
    "novorizontino", "gremio novorizontino", "remo", "paysandu", "operario", "operario pr", "crb", "vila nova", "atletico go",
    "amazonas", "ferroviaria", "botafogo sp", "ituano", "sampaio correa", "abc", "nautico", "santa cruz", "figueirense",
    "londrina", "tombense", "volta redonda", "athletic club", "csa", "brusque", "confianca", "ypiranga", "botafogo pb",
];

pub fn is_brazilian(m: &Match) -> bool {
    let league = fold(&m.league);
    if BR_LEAGUES.iter().any(|l| league.split_whitespace().collect::<Vec<_>>().join(" ").contains(l)) {
        return true;
    }
    [&m.home, &m.away].into_iter().flatten().any(|t| {
        // "Brasil (F)", "Atlético-MG" → "brasil", "atletico mg".
        let name = fold(&t.name.replace("(F)", "").replace("(f)", "")).split_whitespace().collect::<Vec<_>>().join(" ");
        BR_TEAMS.contains(&name.as_str())
    })
}

fn mark_brazilian(list: &mut [Match]) {
    for m in list {
        m.brazilian = is_brazilian(m);
    }
}

fn fold(value: &str) -> String {
    let mapped: String = value
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ý' | 'ÿ' => 'y',
            c => c,
        })
        .collect();
    mapped.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' }).collect()
}

fn tokens(value: &str) -> Vec<String> {
    fold(value).split_whitespace().filter(|t| t.len() >= 4 && !GENERIC.contains(t)).map(str::to_string).collect()
}

fn mentions(haystack: &str, needles: &[String]) -> bool {
    needles.iter().any(|t| if t.len() >= 6 { haystack.contains(t.as_str()) } else { haystack.contains(&format!(" {t} ")) })
}

/// How many sides of the game a program names (both teams, or the event for F1/UFC).
pub fn match_score(m: &Match, program: &str) -> usize {
    let haystack = format!(" {} ", fold(program));
    let sides: Vec<Vec<String>> = match (&m.home, &m.away) {
        (Some(h), Some(a)) => vec![[tokens(&h.name), tokens(&h.short)].concat(), [tokens(&a.name), tokens(&a.short)].concat()],
        _ => vec![[tokens(&m.name), tokens(&m.league)].concat()],
    };
    sides.iter().filter(|side| !side.is_empty() && mentions(&haystack, side)).count()
}

/// Channels whose name or category looks like a sports feed: only their guides are read.
pub fn is_sports_channel(c: &ChannelLite) -> bool {
    let haystack = fold(&format!("{} {}", c.name, c.genres.join(" ")));
    ["sport", "espn", "bein", "fox sports", "tnt sports", "dazn", "premiere", "sportv", "combate", "band sports", "nba", "nfl", "nhl", "ufc", "f1", "esporte", "futebol", "futbol", "football", "soccer"].iter().any(|k| haystack.contains(k))
}

async fn guide_for(client: &AddonClient, manifests: &[AddonManifest], store: &EpgStore, key: &str, now: i64, tz: i64) -> Vec<epg::Program> {
    if let Some(view) = store.cached(key, now) {
        return view.programs;
    }
    let Some((instance, content_type, meta_id)) = super::livetv::split_key(key) else { return Vec::new() };
    let Some(owner) = manifests.iter().find(|m| super::addons::addon_instance_id(m) == instance) else { return Vec::new() };
    if !owner.supports_resource("meta", content_type, meta_id) {
        return Vec::new();
    }
    let url = build_resource_url(&owner.transport_url, "meta", content_type, meta_id, None);
    let Ok(text) = client.get_text(&url, false).await else { return Vec::new() };
    let description = nuvio_core::meta::parse_meta(&text).ok().and_then(|m| m.description).unwrap_or_default();
    store.update(key, epg::parse_schedule(&description, now, tz), now).programs
}

/// "Onde passa" for one game: the sports channels (at most 16 guides) whose program around
/// kick-off names it.
pub async fn where_to_watch(client: &AddonClient, manifests: &[AddonManifest], store: &EpgStore, m: &Match, channels: &[ChannelLite], now: i64, tz: i64) -> Vec<ChannelRef> {
    let needed = if m.home.is_some() { 2 } else { 1 };
    let mut found = Vec::new();
    for c in channels.iter().filter(|c| is_sports_channel(c)).take(MAX_GUIDES) {
        let programs = guide_for(client, manifests, store, &c.key, now, tz).await;
        let best = programs
            .iter()
            .filter(|p| p.end_ms > m.start_ms - 30 * MINUTE && p.start_ms < m.start_ms + 150 * MINUTE)
            .map(|p| (match_score(m, &format!("{} {}", p.title, p.description.as_deref().unwrap_or(""))), p))
            .filter(|(score, _)| *score >= needed)
            .max_by_key(|(score, _)| *score);
        if let Some((_, p)) = best {
            found.push(ChannelRef { key: c.key.clone(), name: c.name.clone(), logo: c.logo.clone(), program: p.title.clone() });
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dates() {
        assert_eq!(civil_from_days(days_from_civil(2026, 11, 26)), "20261126");
        assert_eq!(parse_espn_date("2026-11-26T22:30Z"), Some(days_from_civil(2026, 11, 26) * 86_400_000 + (22 * 60 + 30) * 60_000));
        assert_eq!(parse_espn_date("2026-11-26T22:30:15Z").unwrap() % 60_000, 15_000);
        assert_eq!(parse_espn_date("x"), None);
    }

    #[test]
    fn scoreboard_is_read() {
        let body = json!({ "leagues": [{ "logos": [{ "href": "https://l/bra.png" }] }], "events": [{
            "id": "1", "name": "Flamengo at Palmeiras", "date": "2026-11-26T22:30Z",
            "status": { "type": { "state": "in", "shortDetail": "67'" } },
            "competitions": [{ "broadcasts": [{ "market": "home", "names": ["DAZN SAS"] }, { "market": "national", "names": ["ESPN2", "NBA TV"] }, { "market": "away", "names": ["ESPN2"] }],
              "competitors": [
                { "homeAway": "home", "score": "2", "team": { "shortDisplayName": "Palmeiras", "abbreviation": "PAL", "logo": "https://l/pal.png" } },
                { "homeAway": "away", "score": "1", "team": { "shortDisplayName": "Flamengo", "abbreviation": "FLA" } }
            ] }]
        }] });
        let list = parse_scoreboard(("soccer/bra.1", "Brasileirão Série A", false), &body);
        assert_eq!(list.len(), 1);
        let m = &list[0];
        assert_eq!((m.state, m.status.as_str(), m.id.as_str()), ("live", "67'", "soccer/bra.1/1"));
        assert_eq!(m.home.as_ref().unwrap().score.as_deref(), Some("2"));
        assert_eq!(m.league_logo.as_deref(), Some("https://l/bra.png"));
        assert_eq!(m.broadcasts, ["ESPN2", "NBA TV", "DAZN SAS"]);
        let geo = json!({ "geoBroadcasts": [{ "market": { "type": "Home" }, "media": { "shortName": "KJZZ" } }, { "market": { "type": "National" }, "media": { "shortName": "TNT" } }] });
        assert_eq!(parse_broadcasts(&geo), ["TNT", "KJZZ"]);
        assert!(parse_broadcasts(&json!({ "broadcasts": [] })).is_empty());
    }

    #[test]
    fn brazilian_games_are_recognised() {
        let team = |n: &str| Some(Team { name: n.into(), short: n.into(), logo: None, score: None });
        let game = |league: &str, a: &str, b: &str| Match { id: "x".into(), league: league.into(), league_logo: None, name: "".into(), start_ms: 0, state: "live", status: "".into(), home: team(a), away: team(b), broadcasts: vec![], brazilian: false };
        assert!(is_brazilian(&game("Brasileirão Série A", "Mirassol", "Athletico PR")));
        assert!(is_brazilian(&game("Copa Libertadores", "Boca Juniors", "Atlético-MG")));
        assert!(is_brazilian(&game("Amistoso Feminino", "Japão (F)", "Brasil (F)")));
        assert!(is_brazilian(&game("Campeonato Paulista", "Ituano", "Novorizontino")));
        assert!(!is_brazilian(&game("Campeonato Português", "Sporting CP", "FC Porto")));
        assert!(!is_brazilian(&game("Campeonato Argentino", "Boca Juniors", "Gimnasia L.P.")));
        assert!(!is_brazilian(&game("Campeonato Inglês", "Arsenal", "Manchester City")));
    }

    #[test]
    fn only_futebolnatv_images_are_fetched() {
        assert!(logo_allowed("https://static.futebolnatv.com.br/upload/teams/a.png"));
        assert!(!logo_allowed("https://static.futebolnatv.com.br.evil.test/a.png"));
        assert!(!logo_allowed("https://exemplo.test/a.png"));
        assert!(!logo_allowed("file:///C:/a.png"));
    }

    #[test]
    fn futebolnatv_page_is_read() {
        let html = r##"<div><article class="match" data-slot="j1" data-ts="1795987800" data-status="live"><a href="/aovivo/x.html" class="m-link" aria-label="Internacional x RB Bragantino"></a>
<div class="m-head"><img src="https://s/br.png" alt=""><p><b>Brasileirão Série A</b> - Rodada  37</p></div>
<div class="m-body"><div class="m-time"><strong>49&#39;</strong> <small>18:30</small></div><div class="m-teams">
<div class="m-team "><img src="https://s/int.png" alt="Internacional"><span class="m-name">Internacional</span><span class="m-score">1</span></div>
<div class="m-team "><img src="https://s/rbb.png" alt="RB Bragantino"><span class="m-name">RB Bragantino</span><span class="m-score">0</span></div></div></div>
<div class="m-channels"><span><svg><use href="#i-tv"></use></svg><b>PREMIERE 2</b> </span><span><svg></svg><b>SPORTV</b> </span><span><b>YOUTUBE</b> <small>(ESPN BRASIL)</small></span><span><b>SPORTV</b></span></div></article>
<article class="match" data-slot="j2" data-ts="1795980600" data-status="final"><div class="m-head"><p><b>Campeonato Inglês</b></p></div><div class="m-body"><div class="m-time"><strong>16:00</strong> <small>FIM</small></div><div class="m-teams">
<div class="m-team "><span class="m-name">Coritiba</span><span class="m-score">2</span></div><div class="m-team "><span class="m-name">Flamengo</span><span class="m-score">2</span></div></div></div><div class="m-channels"></div></article>
<article class="match" data-slot="j3" data-ts="1795995000" data-status="upcoming"><div class="m-head"><p><b>Campeonato Argentino</b></p></div><div class="m-time"><strong>20:30</strong> </div><div class="m-teams">
<div class="m-team "><span class="m-name">Boca Juniors</span></div><div class="m-team "><span class="m-name">Gimnasia L.P.</span></div></div><div class="m-channels"><span><b>DISNEY+</b></span><span><b>ESPN 3</b></span></div></article></div>"##;
        let list = parse_futebolnatv(html);
        assert_eq!(list.len(), 3);
        let live = &list[0];
        assert_eq!((live.id.as_str(), live.state, live.status.as_str(), live.start_ms), ("fnt/j1", "live", "49'", 1_795_987_800_000));
        assert_eq!(live.league, "Brasileirão Série A");
        assert_eq!(live.league_logo.as_deref(), Some("https://s/br.png"));
        assert_eq!(live.home.as_ref().map(|t| (t.name.as_str(), t.score.as_deref(), t.logo.as_deref())), Some(("Internacional", Some("1"), Some("https://s/int.png"))));
        assert_eq!(live.away.as_ref().unwrap().name, "RB Bragantino");
        assert_eq!(live.broadcasts, ["Premiere 2", "SporTV", "YouTube (ESPN Brasil)"]);
        assert_eq!((list[1].state, list[1].status.as_str(), list[1].home.as_ref().unwrap().score.as_deref()), ("finished", "FIM", Some("2")));
        assert_eq!((list[2].state, list[2].status.as_str()), ("upcoming", ""));
        assert!(list[2].home.as_ref().unwrap().score.is_none());
        assert_eq!(list[2].broadcasts, ["Disney+", "ESPN 3"]);
        assert!(parse_futebolnatv("<html>nada</html>").is_empty());
    }

    #[test]
    fn programs_must_name_both_teams() {
        let team = |n: &str, s: &str| Some(Team { name: n.into(), short: s.into(), logo: None, score: None });
        let m = Match { id: "x".into(), league: "Brasileirão".into(), league_logo: None, name: "".into(), start_ms: 0, state: "live", status: "".into(), home: team("São Paulo", "SAO"), away: team("Grêmio", "GRE"), broadcasts: vec![], brazilian: false };
        assert_eq!(match_score(&m, "Futebol: São Paulo x Grêmio - ao vivo"), 2);
        assert_eq!(match_score(&m, "Gols do Grêmio"), 1);
        assert!(is_sports_channel(&ChannelLite { key: "k".into(), name: "SporTV 2".into(), genres: vec![], logo: None }));
        assert!(!is_sports_channel(&ChannelLite { key: "k".into(), name: "Globo News".into(), genres: vec!["Notícias".into()], logo: None }));
    }
}
