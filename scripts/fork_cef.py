#!/usr/bin/env python3
"""Find a common CEF stable patch for all SDKs, staying on the pinned branch."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile

SOURCE = "https://cef-builds.spotifycdn.com/"
PINS = Path("crates/herdr-shell/webview-helper/versions.json")
PATTERN = r"([0-9]+)\.([0-9]+)\.([0-9]+)\+g[a-f0-9]+\+chromium-([0-9]+)\.([0-9]+)\.([0-9]+)\.([0-9]+)"


def numbers(version):
    match = re.fullmatch(PATTERN, version)
    if not match:
        raise ValueError(f"unexpected CEF version {version}")
    return tuple(map(int, match.groups()))


def update(index, pins):
    current, = {item["archive"].split("_")[2] for item in pins.values()}
    branch = numbers(current)
    files = {}
    for platform in pins:
        files[platform] = {}
        for item in index[platform]["versions"]:
            version = item["cef_version"]
            if item["channel"] != "stable" or not re.fullmatch(PATTERN, version):
                continue
            number = numbers(version)
            if number[:2] != branch[:2] or number[3:6] != branch[3:6] or number <= branch:
                continue
            for entry in item["files"]:
                name = f"cef_binary_{version}_{platform}_minimal.tar.xz"
                if entry["type"] == "minimal" and entry["name"] == name:
                    files[platform][version] = entry
    common = set.intersection(*(set(sdk) for sdk in files.values()))
    if not common:
        return current, {}
    latest = max(common, key=numbers)
    return latest, {platform: choices[latest] for platform, choices in files.items()}


def fetch(name, path):
    subprocess.run(["curl", "--proto", "=https", "--retry", "3", "-fsSL", "--max-time", "900",
                    SOURCE + name.replace("+", "%2B"), "-o", path], check=True)


def apply(version, files, folder):
    pins = {}
    for platform, meta in files.items():
        archive = folder / meta["name"]
        fetch(archive.name, archive)
        with archive.open("rb") as stream:
            if archive.stat().st_size != meta["size"] or hashlib.file_digest(stream, "sha1").hexdigest() != meta["sha1"]:
                raise ValueError(f"CEF index mismatch for {platform}")
            stream.seek(0)
            pins[platform] = dict(archive=archive.name, sha256=hashlib.file_digest(stream, "sha256").hexdigest())
        if platform == "linux64":
            with tarfile.open(archive, "r|xz") as sdk:
                license_file = next(f for f in sdk if f.name.endswith("/LICENSE.txt") and f.isfile())
                Path("licenses/cef.txt").write_bytes(sdk.extractfile(license_file).read())
    PINS.write_text(json.dumps(pins, indent=2) + "\n")
    subprocess.run(["python3", "scripts/pin-webview-linux", folder], check=True)
    inventory = Path("licenses/inventory.json")
    text, count = re.subn(r"https://github.com/chromiumembedded/cef \([^)]+\)",
                          f"https://github.com/chromiumembedded/cef ({version.split('+chromium')[0]})",
                          inventory.read_text())
    if count != 1:
        raise ValueError("missing CEF notice")
    inventory.write_text(text)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--apply", action="store_true")
    parser.add_argument("--index", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as directory:
        folder = Path(directory)
        path = args.index or folder / "index.json"
        if not args.index:
            fetch("index.json", path)
        version, files = update(json.loads(path.read_text()), json.loads(PINS.read_text()))
        print(("Available" if files else "Already current"), version, flush=True)
        if files and args.apply:
            apply(version, files, folder)


if __name__ == "__main__":
    main()
