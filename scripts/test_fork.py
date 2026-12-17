from contextlib import chdir
import hashlib
import io
import json
from pathlib import Path
import tarfile
import tempfile
import unittest

import fork_cef
import fork_channel as channel


class Channel(unittest.TestCase):
    def test_notes_match_herdr_format(self):
        version = channel.upstream() + "-webview.202612310010"
        text = channel.changelog(version)
        self.assertTrue(text.startswith(f"## [{version}] - 2026-12-31\n"))
        self.assertIn("\n- **", text)

    def test_stamp_preserves_utf8_and_handles_windows_checkouts(self):
        with tempfile.TemporaryDirectory() as directory, chdir(directory):
            version = "1.2.3-webview.202612312359"
            package = 'name = "herdr-app"\r\nversion = "1.2.3"\r\n'
            files = [Path("Cargo.toml"), Path("Cargo.lock")]
            for path in files:
                path.write_bytes(package.encode("utf-8"))
            history = Path("CHANGELOG.md")
            previous = "## Earlier changes\r\n- 🖍 — 漢字\r\n".encode("utf-8")
            history.write_bytes(previous)
            channel.stamp(version)
            self.assertTrue(history.read_bytes().endswith(previous))
            for path in files:
                self.assertIn(version.encode("ascii"), path.read_bytes())
                self.assertNotIn(b"\r", path.read_bytes())

    def test_copy_core_verbatim(self):
        with tempfile.TemporaryDirectory() as directory:
            site = Path(directory)
            entry = {"url": "https://releases.herdr.dev/core/example", "sha256": "a" * 64}
            data = json.dumps(dict(version="1.2.3", generation=1,
                                   targets=dict.fromkeys(channel.TARGETS, entry)), indent=3).encode()
            channel.core(data, site)
            with self.assertRaises(ValueError):
                channel.core(data.replace(b"herdr.dev", b"example.invalid"), site)
            self.assertEqual((site / "core/latest.json").read_bytes(), data)

    def test_all_archives_required_before_manifest(self):
        with tempfile.TemporaryDirectory() as directory:
            site = Path(directory)
            latest = site / "app/latest.json"
            version = "0.1.21-webview.202612312359"
            for target in channel.TARGETS:
                with self.assertRaises(FileNotFoundError):
                    channel.feed(version, site, site, "https://example.org")
                self.assertFalse(latest.exists())
                file = site / f"herdr-app-{target}.tar.gz"
                mac = target.startswith("macos")
                win = target.startswith("windows")
                root = "Herdr.app/Contents/MacOS/" if mac else "herdr-app/"
                data = "Herdr.app/Contents/Resources/" if mac else root
                binaries = ["Herdr" if mac else "herdr-app.exe" if win else "herdr-app",
                            "herdr-webview.dll" if win else "herdr-webview"]
                resources = ["LICENSE", "THIRD-PARTY-NOTICES", "browser/main.js",
                             "browser/link.js", "browser/mod.json", "herdr-app.svg"]
                with tarfile.open(file, "w:gz") as archive:
                    for name in [root + x for x in binaries] + [data + x for x in resources]:
                        item = tarfile.TarInfo(name)
                        item.size = 4
                        archive.addfile(item, io.BytesIO(b"test"))
            channel.feed(version, site, site, "https://example.org")
            info = json.loads(latest.read_bytes())
            self.assertEqual(info["version"], version)
            self.assertEqual(info["core_min"], Path("distribution/core-version").read_text().strip())
            self.assertEqual(set(info["targets"]), set(channel.TARGETS))
            for name, item in info["targets"].items():
                file = site / f"herdr-app-{name}.tar.gz"
                self.assertEqual(item["url"], "https://example.org/" + file.name)
                self.assertEqual(item["sha256"], hashlib.sha256(file.read_bytes()).hexdigest())
            self.assertEqual(latest.read_bytes(), (site / "app" / version / "manifest.json").read_bytes())

    def test_compatible_sdk_must_be_stable_and_common(self):
        current = "156.0.35+gee5e2fa+chromium-156.0.8078.149"
        newer = current.replace(".35+", ".36+").replace(".149", ".150")
        pins = {}
        index = {}
        for platform in ("linux64", "windows64"):
            def entry(version, channel="stable"):
                return dict(channel=channel, cef_version=version, files=[
                    dict(type="minimal", name=f"cef_binary_{version}_{platform}_minimal.tar.xz")])
            pins[platform] = dict(archive=entry(current)["files"][0]["name"])
            index[platform] = dict(versions=[entry(newer), entry(newer.replace("156", "157")),
                                             entry(newer.replace(".36+", ".37+"), "beta")])
        self.assertEqual(fork_cef.update(index, pins)[0], newer)
        index["windows64"]["versions"].pop(0)
        self.assertEqual(fork_cef.update(index, pins), (current, {}))
