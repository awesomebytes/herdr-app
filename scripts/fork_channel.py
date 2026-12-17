#!/usr/bin/env python3
"""Release metadata for awesomebytes/herdr-app. Run from the repo root."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import re
import tarfile

REPO = "awesomebytes/herdr-app"
TARGETS = ("linux-x86_64", "linux-aarch64", "macos-aarch64", "windows-x86_64")
BASE = r"[0-9]+\.[0-9]+\.[0-9]+"
VERSION = BASE + r"-webview\.[0-9]{12}"


def upstream():
    return re.search(r'(?m)^name = "herdr-app"\nversion = "(' + BASE + ')"$',
                     Path("Cargo.toml").read_text(encoding="utf-8"))[1]


def changelog(version):
    base, stamp = version.split("-webview.")
    date = datetime.strptime(stamp, "%Y%m%d%H%M").date()
    return (f"## [{version}] - {date}\n\n### New\n"
            f"- **Herdr {base} with web views.** Open the browser beside a terminal "
            "from the command palette. The helper updates with the app.\n")


def stamp(version):
    base = upstream()
    if not re.fullmatch(VERSION, version) or version.partition("-")[0] != base:
        raise ValueError(f"invalid channel version for {base}")
    note = changelog(version)
    for path in (Path("Cargo.toml"), Path("Cargo.lock")):
        text = path.read_text(encoding="utf-8")
        old = f'name = "herdr-app"\nversion = "{base}"'
        if text.count(old) != 1:
            raise ValueError(f"unexpected app version in {path}")
        path.write_bytes(text.replace(old, old.replace(base, version)).encode("utf-8"))
    history = Path("CHANGELOG.md")
    history.write_bytes((note + "\n").encode("utf-8") + history.read_bytes())


def core(data, site):
    info = json.loads(data)
    if not re.fullmatch(BASE, info["version"]) or not isinstance(info["generation"], int):
        raise ValueError("invalid upstream core release")
    for target in TARGETS:
        entry = info["targets"][target]
        if not entry["url"].startswith("https://releases.herdr.dev/core/") or not re.fullmatch(
                "[a-f0-9]{64}", entry["sha256"]):
            raise ValueError(f"unexpected core source for {target}")
    path = site / "core/latest.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def feed(version, site, dist, url):
    if not re.fullmatch(VERSION, version):
        raise ValueError("invalid channel version")
    targets = {}
    for target in TARGETS:
        file = dist / f"herdr-app-{target}.tar.gz"
        mac = target.startswith("macos")
        windows = target.startswith("windows")
        root = "Herdr.app/Contents/MacOS/" if mac else "herdr-app/"
        data = "Herdr.app/Contents/Resources/" if mac else root
        required = [root + ("Herdr" if mac else "herdr-app.exe" if windows else "herdr-app"),
                    root + ("herdr-webview.dll" if windows else "herdr-webview"),
                    data + "LICENSE", data + "THIRD-PARTY-NOTICES"]
        required.extend(data + "browser/" + name for name in ("main.js", "link.js", "mod.json"))
        if not mac:
            required.append(root + "herdr-app.svg")
        with tarfile.open(file) as archive:
            for name in required:
                item = archive.getmember(name)
                if not item.isfile() or not item.size:
                    raise ValueError(f"invalid {name} in {file}")
        with file.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        targets[target] = dict(url=f"{url}/{file.name}", sha256=digest)
    notes = f"Herdr {version} with web views for mods"
    info = dict(version=version, core_min=Path("distribution/core-version").read_text().strip(),
                notes=notes, targets=targets)
    folder = site / "app" / version
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "changelog.md").write_text(changelog(version))
    (folder / "manifest.json").write_text(json.dumps(info, indent=2) + "\n")
    (site / "app/latest.json").write_text(json.dumps(info, indent=2) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("action", choices=["version", "stamp", "core", "feed"])
    parser.add_argument("value", nargs="?")
    parser.add_argument("--site", type=Path, default=Path("site"))
    parser.add_argument("--dist", type=Path, default=Path("dist"))
    parser.add_argument("--url")
    args = parser.parse_args()
    if args.action == "version":
        print(upstream() + datetime.now(timezone.utc).strftime("-webview.%Y%m%d%H%M"))
    elif args.action == "stamp":
        stamp(args.value)
    elif args.action == "core":
        core(Path(args.value).read_bytes(), args.site)
    else:
        feed(args.value, args.site, args.dist, args.url or
             f"https://github.com/{REPO}/releases/download/webview-{args.value}")
