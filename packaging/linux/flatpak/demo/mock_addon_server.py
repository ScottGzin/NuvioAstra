#!/usr/bin/env python3
"""Local simulated Stremio addon used to validate Nuvio Astra without any real account.

Serves a manifest, demo catalogs (movies and series), metadata, stream entries and locally
generated SVG artwork on 127.0.0.1. No personal data, real addon URLs or real accounts are used.
The optional sample video is served from NUVIO_DEMO_VIDEO (with HTTP Range); when it is absent the
stream falls back to a public test video so playback can still be checked online.
"""

from __future__ import annotations

import html
import json
import mimetypes
import os
import re
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, unquote, urlsplit

HOST = "127.0.0.1"
PORT = int(os.environ.get("NUVIO_DEMO_PORT", "8791"))
PUBLIC_SAMPLE = "https://archive.org/download/BigBuckBunny_124/Content/big_buck_bunny_720p_surround.mp4"
LOCAL_SAMPLE = Path(os.environ.get("NUVIO_DEMO_VIDEO", "/tmp/nuvio-demo/sample.mp4"))
DEMO_HEADER = "X-Nuvio-Demo"
DEMO_TOKEN = "local-demo"
ADDON_ID = "tv.nuvio.demo"
ADDON_NAME = "Nuvio Demo (simulado)"
BASE = f"http://{HOST}:{PORT}"

PALETTES = [
    ("#0f766e", "#f59e0b", "#042f2e"),
    ("#4338ca", "#ec4899", "#1e1b4b"),
    ("#b45309", "#fde68a", "#451a03"),
    ("#0e7490", "#a3e635", "#083344"),
    ("#7c3aed", "#22d3ee", "#2e1065"),
    ("#be123c", "#fbbf24", "#4c0519"),
    ("#1d4ed8", "#93c5fd", "#172554"),
]

MOVIES = [
    {
        "id": "demo-movie-1",
        "name": "Horizonte de Vidro",
        "year": "2024",
        "rating": "8.4",
        "genres": ["Ficção científica", "Drama"],
        "runtime": "1h 52min",
        "description": "Uma engenheira de som descobre um eco estranho nas transmissões de uma estação costeira e decide seguir o sinal.",
        "director": "Marina Costa",
        "cast": [("Lia Prado", "Clara"), ("Rafael Nunes", "Tomás"), ("Iara Salles", "Nora")],
    },
    {
        "id": "demo-movie-2",
        "name": "Cidade das Marés",
        "year": "2023",
        "rating": "7.9",
        "genres": ["Aventura", "Mistério"],
        "runtime": "1h 44min",
        "description": "Dois irmãos encontram um mapa esquecido em um farol e atravessam uma cidade que muda de forma com a maré.",
        "director": "Caio Menezes",
        "cast": [("Bento Alves", "Davi"), ("Nina Reis", "Alice"), ("Tomás Vilar", "Seu Anselmo")],
    },
    {
        "id": "demo-movie-3",
        "name": "O Último Projetor",
        "year": "2022",
        "rating": "8.1",
        "genres": ["Drama"],
        "runtime": "1h 38min",
        "description": "O projecionista de um cinema de bairro prepara a sessão de despedida antes de o prédio fechar as portas.",
        "director": "Helena Duarte",
        "cast": [("Otávio Leme", "Raul"), ("Clara Fontes", "Júlia"), ("Davi Prado", "Nilo")],
    },
    {
        "id": "demo-movie-4",
        "name": "Estrada para Aurora",
        "year": "2025",
        "rating": "7.6",
        "genres": ["Aventura", "Fantasia"],
        "runtime": "2h 02min",
        "description": "Uma cartógrafa viaja em direção à luz do norte para reencontrar a cidade que só aparece antes do amanhecer.",
        "director": "Rui Barreto",
        "cast": [("Maya Lins", "Aurora"), ("Vicente Rocha", "Bento"), ("Sofia Prado", "Luna")],
    },
]

SERIES = [
    {
        "id": "demo-series-1",
        "name": "Estação Órbita",
        "year": "2024",
        "rating": "8.7",
        "genres": ["Ficção científica", "Aventura"],
        "runtime": "48min",
        "description": "A tripulação de uma estação de pesquisa recebe um sinal vindo de uma órbita que não deveria existir.",
        "director": "Ana Beatriz Luz",
        "cast": [("Joana Pires", "Comandante Eva"), ("Lucas Sato", "Mika"), ("Rita Campos", "Dra. Íris")],
        "episodes": [
            (1, 1, "Sinal de entrada", "A estação capta um pulso de rádio com a mesma cadência dos antigos faróis."),
            (1, 2, "Deriva", "Uma falha de energia separa a equipe em dois setores da estação."),
            (2, 1, "Órbita baixa", "Eva encontra um mapa estelar alterado e decide investigar sozinha."),
            (2, 2, "Ponto de retorno", "A tripulação precisa escolher entre voltar para casa ou seguir o sinal."),
        ],
    },
    {
        "id": "demo-series-2",
        "name": "Cartas do Farol",
        "year": "2022",
        "rating": "8.0",
        "genres": ["Drama", "Mistério"],
        "runtime": "42min",
        "description": "Cartas nunca entregues aparecem na caixa de um farol desativado e ligam três gerações de uma mesma família.",
        "director": "Miguel Torres",
        "cast": [("Cecília Braga", "Helena"), ("Pedro Gaia", "Augusto"), ("Marta Reis", "Lúcia")],
        "episodes": [
            (1, 1, "A caixa de metal", "Helena encontra as primeiras cartas escondidas no sótão do farol."),
            (1, 2, "Remetente desconhecido", "Uma assinatura familiar coloca a história de Augusto em dúvida."),
            (2, 1, "O inverno de 1987", "Um antigo inverno explica o silêncio que separou a família."),
            (2, 2, "Última entrega", "Helena finalmente leva a carta final ao seu destinatário."),
        ],
    },
    {
        "id": "demo-series-3",
        "name": "Mapa do Silêncio",
        "year": "2025",
        "rating": "7.8",
        "genres": ["Suspense", "Drama"],
        "runtime": "50min",
        "description": "Uma arquiteta herda um apartamento vazio e descobre que as paredes guardam plantas de uma cidade inteira.",
        "director": "Beatriz Nogueira",
        "cast": [("Luísa Prado", "Eva"), ("André Vilar", "Mateus"), ("Rui Lemos", "Inspetor Gil")],
        "episodes": [
            (1, 1, "A planta baixa", "Eva encontra plantas escondidas atrás do armário embutido."),
            (1, 2, "Paredes que lembram", "Um vizinho reconhece o traço do arquiteto original das plantas."),
        ],
    },
]

ITEMS = {m["id"]: ("movie", m) for m in MOVIES}
ITEMS.update({s["id"]: ("series", s) for s in SERIES})
CATALOGS = {
    ("movie", "demo-movies"): [m["id"] for m in MOVIES],
    ("movie", "demo-trending"): [m["id"] for m in MOVIES[:3]],
    ("series", "demo-series"): [s["id"] for s in SERIES],
}
CATALOG_NAMES = {
    "demo-movies": "Filmes de demonstração",
    "demo-trending": "Destaques da semana (demo)",
    "demo-series": "Séries de demonstração",
}

manifest = {
    "id": ADDON_ID,
    "name": ADDON_NAME,
    "description": "Catálogos e fontes locais de demonstração. Nenhuma conta real é usada.",
    "version": "1.0.0",
    "logo": f"{BASE}/assets/addon-logo.svg",
    "resources": ["catalog", "meta", "stream"],
    "types": ["movie", "series"],
    "idPrefixes": ["demo"],
    "catalogs": [
        {"type": "movie", "id": "demo-movies", "name": CATALOG_NAMES["demo-movies"],
         "extra": [{"name": "search", "isRequired": False}, {"name": "skip", "isRequired": False}]},
        {"type": "movie", "id": "demo-trending", "name": CATALOG_NAMES["demo-trending"],
         "extra": [{"name": "skip", "isRequired": False}]},
        {"type": "series", "id": "demo-series", "name": CATALOG_NAMES["demo-series"],
         "extra": [{"name": "search", "isRequired": False}, {"name": "skip", "isRequired": False}]},
    ],
}


def palette_for(item_id: str):
    total = sum(ord(c) for c in item_id)
    return PALETTES[total % len(PALETTES)]


def esc(text: str) -> str:
    return html.escape(text, quote=True)


def wrap_title(title: str, max_chars: int = 14) -> list[str]:
    words = title.split()
    lines: list[str] = []
    current = ""
    for word in words:
        candidate = f"{current} {word}".strip()
        if current and len(candidate) > max_chars:
            lines.append(current)
            current = word
        else:
            current = candidate
    if current:
        lines.append(current)
    return lines[:4]


def svg_poster(item_id: str, title: str, subtitle: str, label: str = "") -> str:
    c1, c2, c3 = palette_for(item_id)
    lines = wrap_title(title, 13)
    text_lines = "".join(
        f'<text x="48" y="{500 + i * 54}" font-family="DejaVu Sans, sans-serif" font-size="46" font-weight="700" fill="#ffffff">{esc(line)}</text>'
        for i, line in enumerate(lines)
    )
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="480" height="720" viewBox="0 0 480 720">
<defs>
  <linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="{c1}"/><stop offset="1" stop-color="{c3}"/></linearGradient>
  <radialGradient id="r" cx="78%" cy="18%" r="60%"><stop offset="0" stop-color="{c2}" stop-opacity="0.95"/><stop offset="1" stop-color="{c2}" stop-opacity="0"/></radialGradient>
</defs>
<rect width="480" height="720" fill="url(#g)"/>
<rect width="480" height="720" fill="url(#r)"/>
<circle cx="360" cy="150" r="118" fill="none" stroke="#ffffff" stroke-opacity="0.26" stroke-width="2"/>
<circle cx="360" cy="150" r="78" fill="#ffffff" fill-opacity="0.10"/>
<path d="M0 360 C120 300 180 420 300 350 S440 280 480 330 L480 720 L0 720 Z" fill="#000000" fill-opacity="0.20"/>
<rect x="0" y="430" width="480" height="290" fill="#000000" fill-opacity="0.28"/>
<text x="48" y="88" font-family="DejaVu Sans, sans-serif" font-size="22" letter-spacing="3" fill="#ffffff" fill-opacity="0.82">{esc(label or subtitle)}</text>
{text_lines}
<text x="48" y="676" font-family="DejaVu Sans, sans-serif" font-size="22" fill="#ffffff" fill-opacity="0.80">{esc(subtitle)}</text>
</svg>"""


def svg_backdrop(item_id: str, title: str, subtitle: str) -> str:
    c1, c2, c3 = palette_for(item_id)
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="1280" height="720" viewBox="0 0 1280 720">
<defs>
  <linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="{c3}"/><stop offset="0.55" stop-color="{c1}"/><stop offset="1" stop-color="{c2}"/></linearGradient>
  <radialGradient id="glow" cx="72%" cy="35%" r="55%"><stop offset="0" stop-color="#ffffff" stop-opacity="0.34"/><stop offset="1" stop-color="#ffffff" stop-opacity="0"/></radialGradient>
</defs>
<rect width="1280" height="720" fill="url(#g)"/>
<rect width="1280" height="720" fill="url(#glow)"/>
<circle cx="930" cy="260" r="210" fill="none" stroke="#ffffff" stroke-opacity="0.24" stroke-width="3"/>
<circle cx="930" cy="260" r="132" fill="#ffffff" fill-opacity="0.10"/>
<path d="M0 520 C230 400 390 600 660 470 S1080 360 1280 470 L1280 720 L0 720 Z" fill="#000000" fill-opacity="0.25"/>
<text x="84" y="570" font-family="DejaVu Sans, sans-serif" font-size="30" letter-spacing="4" fill="#ffffff" fill-opacity="0.82">{esc(subtitle)}</text>
<text x="84" y="640" font-family="DejaVu Sans, sans-serif" font-size="64" font-weight="800" fill="#ffffff">{esc(title)}</text>
</svg>"""


def svg_logo(title: str) -> str:
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="760" height="180" viewBox="0 0 760 180">
<rect width="760" height="180" rx="24" fill="#0b1220" fill-opacity="0.55"/>
<text x="40" y="112" font-family="DejaVu Sans, sans-serif" font-size="58" font-weight="800" fill="#ffffff">{esc(title)}</text>
</svg>"""


def svg_addon_logo() -> str:
    return """<svg xmlns="http://www.w3.org/2000/svg" width="256" height="256" viewBox="0 0 256 256">
<defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#22d3ee"/><stop offset="1" stop-color="#7c3aed"/></linearGradient></defs>
<rect width="256" height="256" rx="56" fill="url(#g)"/>
<path d="M64 186V70h30l68 76V70h30v116h-28L96 108v78z" fill="#ffffff"/>
</svg>"""


def asset_for(kind: str, item_id: str, season: str = "") -> tuple[str, str] | None:
    if item_id not in ITEMS:
        return None
    content_type, item = ITEMS[item_id]
    subtitle = f"{item['year']} • {content_type_label(content_type)}"
    if kind == "poster":
        return "image/svg+xml; charset=utf-8", svg_poster(item_id, item["name"], subtitle, "NUVIO DEMO")
    if kind == "backdrop":
        return "image/svg+xml; charset=utf-8", svg_backdrop(item_id, item["name"], subtitle)
    if kind == "title-logo":
        return "image/svg+xml; charset=utf-8", svg_logo(item["name"])
    if kind == "season":
        s = season or "1"
        return "image/svg+xml; charset=utf-8", svg_poster(item_id, item["name"], f"Temporada {s}", f"TEMPORADA {s}")
    return None


def content_type_label(content_type: str) -> str:
    return "Filme" if content_type == "movie" else "Série"


def poster_url(item_id: str) -> str:
    return f"{BASE}/assets/poster/{item_id}.svg"


def backdrop_url(item_id: str) -> str:
    return f"{BASE}/assets/backdrop/{item_id}.svg"


def title_logo_url(item_id: str) -> str:
    return f"{BASE}/assets/title-logo/{item_id}.svg"


def season_url(item_id: str, season: int) -> str:
    return f"{BASE}/assets/season/{item_id}/{season}.svg"


def preview_of(item_id: str) -> dict:
    content_type, item = ITEMS[item_id]
    return {
        "id": item_id,
        "type": content_type,
        "name": item["name"],
        "poster": poster_url(item_id),
        "posterShape": "poster",
        "background": backdrop_url(item_id),
        "landscapePoster": backdrop_url(item_id),
        "logo": title_logo_url(item_id),
        "description": item["description"],
        "releaseInfo": item["year"],
        "released": f"{item['year']}-05-16T00:00:00.000Z",
        "imdbRating": item["rating"],
        "genres": item["genres"],
        "runtime": item["runtime"],
    }


def meta_of(item_id: str) -> dict:
    content_type, item = ITEMS[item_id]
    meta = preview_of(item_id)
    meta.update({
        "cast": [{"name": name, "character": role} for name, role in item["cast"]],
        "director": [item["director"]],
        "app_extras": {
            "cast": [{"name": name, "character": role} for name, role in item["cast"]],
            "directors": [{"name": item["director"]}],
            "certification": "12",
        },
    })
    if content_type == "series":
        seasons = sorted({ep[0] for ep in item["episodes"]})
        meta["app_extras"]["seasonPosters"] = {str(s): season_url(item_id, s) for s in seasons}
        meta["videos"] = [
            {
                "id": f"{item_id}:{season}:{episode}",
                "title": title,
                "season": season,
                "episode": episode,
                "overview": overview,
                "released": f"{item['year']}-05-{10 + episode:02d}T00:00:00.000Z",
                "thumbnail": backdrop_url(item_id),
                "seasonPoster": season_url(item_id, season),
            }
            for season, episode, title, overview in item["episodes"]
        ]
        meta["status"] = "Em exibição"
    else:
        meta["status"] = "Lançado"
    return meta


def public_sample_url() -> str:
    return os.environ.get("NUVIO_DEMO_SAMPLE_URL", PUBLIC_SAMPLE)


def streams_for(content_type: str, item_id: str) -> list[dict]:
    # Episode ids are `<series-id>:<season>:<episode>`.
    exists = item_id in ITEMS or any(item_id.startswith(f"{sid}:") for sid in ITEMS)
    if not exists:
        return []
    local = LOCAL_SAMPLE.is_file() and LOCAL_SAMPLE.stat().st_size > 0
    if local:
        url = f"{BASE}/media/sample.mp4"
        return [{
            "name": "Demo local • 720p",
            "title": f"{ADDON_NAME}\nArquivo de teste local com cabeçalho simulado",
            "description": "Fonte de demonstração servida em 127.0.0.1 (sem conta real).",
            "url": url,
            "behaviorHints": {
                "filename": "nuvio-demo-720p.mp4",
                "bingeGroup": "nuvio-demo-local",
                "proxyHeaders": {"request": {DEMO_HEADER: DEMO_TOKEN, "X-Demo-Client": "nuvio-astra"}},
            },
        }]
    return [{
        "name": "Demo online • 720p",
        "title": f"{ADDON_NAME}\nVídeo público de teste (Big Buck Bunny)",
        "description": "Fonte de demonstração pública; nenhuma conta real é usada.",
        "url": public_sample_url(),
        "behaviorHints": {"filename": "big_buck_bunny_demo.mp4", "bingeGroup": "nuvio-demo-online"},
    }]


class Handler(BaseHTTPRequestHandler):
    server_version = "NuvioDemoAddon/1.0"

    def log_message(self, fmt, *args):
        sys.stderr.write(f"[demo-addon] {self.address_string()} {fmt % args}\n")

    def send_json(self, status: int, payload: dict) -> None:
        body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("Access-Control-Allow-Origin", "*")
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def send_bytes(self, status: int, content_type: str, body: bytes) -> None:
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "public, max-age=3600")
        self.send_header("Access-Control-Allow-Origin", "*")
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def do_HEAD(self):
        self.do_GET()

    def do_GET(self):
        parsed = urlsplit(self.path)
        path = unquote(parsed.path)
        query = parse_qs(parsed.query)

        if path == "/" or path == "/health":
            self.send_json(200, {"status": "ok", "addon": ADDON_ID, "port": PORT, "localSample": LOCAL_SAMPLE.is_file()})
            return
        if path == "/manifest.json":
            self.send_json(200, manifest)
            return
        if path == "/assets/addon-logo.svg":
            self.send_bytes(200, "image/svg+xml; charset=utf-8", svg_addon_logo().encode("utf-8"))
            return

        m = re.fullmatch(r"/assets/(poster|backdrop|title-logo)/([^/]+)\.svg", path)
        if m:
            asset = asset_for(m.group(1), m.group(2))
            if asset:
                self.send_bytes(200, asset[0], asset[1].encode("utf-8"))
            else:
                self.send_json(404, {"error": "asset not found"})
            return

        m = re.fullmatch(r"/assets/season/([^/]+)/(\d+)\.svg", path)
        if m:
            asset = asset_for("season", m.group(1), m.group(2))
            if asset:
                self.send_bytes(200, asset[0], asset[1].encode("utf-8"))
            else:
                self.send_json(404, {"error": "asset not found"})
            return

        if path == "/media/sample.mp4":
            self.serve_sample()
            return

        m = re.fullmatch(r"/catalog/(movie|series)/([^/]+?)(?:/(.+))?\.json", path)
        if m:
            content_type, catalog_id, extra_path = m.groups()
            if (content_type, catalog_id) not in CATALOGS:
                self.send_json(404, {"error": "catalog not found"})
                return
            extras: dict[str, str] = {}
            if extra_path:
                for piece in extra_path.split("&"):
                    if "=" in piece:
                        key, value = piece.split("=", 1)
                        extras[key] = value
            for key, values in query.items():
                extras.setdefault(key, values[0])
            ids = list(CATALOGS[(content_type, catalog_id)])
            search = extras.get("search", "").strip().casefold()
            if search:
                ids = [i for i in ids if search in ITEMS[i][1]["name"].casefold()]
            try:
                skip = max(0, int(extras.get("skip", "0")))
            except ValueError:
                skip = 0
            ids = ids[skip:]
            self.send_json(200, {"metas": [preview_of(i) for i in ids]})
            return

        m = re.fullmatch(r"/meta/(movie|series)/([^/]+)\.json", path)
        if m:
            content_type, item_id = m.groups()
            if item_id in ITEMS and ITEMS[item_id][0] == content_type:
                self.send_json(200, {"meta": meta_of(item_id)})
            else:
                self.send_json(404, {"error": "meta not found"})
            return

        m = re.fullmatch(r"/stream/(movie|series)/([^/]+)\.json", path)
        if m:
            content_type, item_id = m.groups()
            streams = streams_for(content_type, item_id)
            if not streams:
                self.send_json(404, {"error": "stream not found"})
                return
            self.send_json(200, {"streams": streams})
            return

        self.send_json(404, {"error": "not found", "path": path})

    def serve_sample(self):
        if not LOCAL_SAMPLE.is_file() or LOCAL_SAMPLE.stat().st_size == 0:
            self.send_json(404, {"error": "sample video not available"})
            return
        provided = self.headers.get(DEMO_HEADER)
        if provided != DEMO_TOKEN:
            self.send_json(403, {"error": "missing demo header", "header": DEMO_HEADER})
            return
        size = LOCAL_SAMPLE.stat().st_size
        content_type = mimetypes.guess_type(LOCAL_SAMPLE.name)[0] or "video/mp4"
        start, end = 0, size - 1
        status = 200
        range_header = self.headers.get("Range")
        if range_header and range_header.startswith("bytes="):
            spec = range_header[6:].split(",", 1)[0].strip()
            first, _, last = spec.partition("-")
            try:
                if first == "":
                    length = int(last)
                    start = max(0, size - length)
                else:
                    start = int(first)
                    end = min(size - 1, int(last)) if last else size - 1
                if start > end or start >= size:
                    self.send_response(416)
                    self.send_header("Content-Range", f"bytes */{size}")
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                status = 206
            except ValueError:
                start, end, status = 0, size - 1, 200
        length = end - start + 1
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Length", str(length))
        self.send_header("Access-Control-Allow-Origin", "*")
        if status == 206:
            self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
        self.end_headers()
        if self.command == "HEAD":
            return
        try:
            with LOCAL_SAMPLE.open("rb") as file:
                file.seek(start)
                remaining = length
                while remaining > 0:
                    chunk = file.read(min(64 * 1024, remaining))
                    if not chunk:
                        break
                    self.wfile.write(chunk)
                    remaining -= len(chunk)
        except (BrokenPipeError, ConnectionResetError):
            pass


class Server(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


def main() -> None:
    server = Server((HOST, PORT), Handler)
    mode = "vídeo local" if LOCAL_SAMPLE.is_file() else f"vídeo público ({public_sample_url()})"
    print(f"[demo-addon] Nuvio Demo em {BASE}/manifest.json • {mode}", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
