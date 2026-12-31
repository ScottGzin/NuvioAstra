#!/usr/bin/env python3
"""Seeds an isolated Nuvio Astra data directory with a local simulation profile.

Only the explicit target directory is written. It holds one local profile and one enabled addon
pointing to the simulated addon server, so Home shows catalogs without any Nuvio account.
"""

from __future__ import annotations

import json
import os
import sys
from pathlib import Path

ADDON_ID = "tv.nuvio.demo"
ADDON_NAME = "Nuvio Demo (simulado)"


def write_json(path: Path, value) -> None:
    tmp = path.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    tmp.replace(path)


def main() -> int:
    if len(sys.argv) != 3:
        print("uso: seed_demo_data.py <diretorio-de-dados-do-app> <url-base-do-addon>", file=sys.stderr)
        return 2
    data_dir = Path(sys.argv[1]).expanduser()
    base = sys.argv[2].rstrip("/")
    data_dir.mkdir(parents=True, exist_ok=True)

    profiles = {
        "active": 1,
        "profiles": [
            {
                "index": 1,
                "name": "Perfil Demo",
                "avatarColorHex": "#1E88E5",
                "avatarId": None,
                "usesPrimaryAddons": False,
                "usesPrimaryPlugins": False,
                "pinEnabled": False,
            }
        ],
    }
    addons = {
        "items": [
            {
                "manifestUrl": f"{base}/manifest.json",
                "enabled": True,
                "summary": {
                    "id": ADDON_ID,
                    "name": ADDON_NAME,
                    "description": "Catálogos e fontes locais de demonstração. Nenhuma conta real é usada.",
                    "version": "1.0.0",
                    "logo": f"{base}/assets/addon-logo.svg",
                    "types": ["movie", "series"],
                    "catalogs": 3,
                },
            }
        ]
    }
    # Partial documents are accepted: Rust fills every missing setting with its default.
    settings = {"1": {"player": {"appLanguage": "pt-BR"}}}

    write_json(data_dir / "profiles.json", profiles)
    write_json(data_dir / "addons-1.json", addons)
    write_json(data_dir / "settings.json", settings)
    welcome = data_dir / "welcome-seen.json"
    if os.environ.get("NUVIO_DEMO_SKIP_LOGIN") == "1":
        # Automated checks/demos that want the simulated profile straight away ("Continuar sem conta").
        write_json(welcome, True)
        print(f"[demo] dados simulados gravados em {data_dir} (login pulado por NUVIO_DEMO_SKIP_LOGIN=1)")
    else:
        # Keep the real first-run experience: the Nuvio account screen appears before the app.
        welcome.unlink(missing_ok=True)
        print(f"[demo] dados simulados gravados em {data_dir}; a tela de login será exibida (use 'Continuar sem conta' ou NUVIO_DEMO_SKIP_LOGIN=1)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
