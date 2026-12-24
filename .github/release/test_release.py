import base64
import hashlib
import json
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

import release


class TagTests(unittest.TestCase):
    def test_only_publish_tags_matching_the_package_version(self):
        self.assertFalse(release.plan("1.2.3", "push", "refs/tags/v1.2.3")["prerelease"])
        self.assertTrue(release.plan("1.2.3-rc.1", "push", "refs/tags/v1.2.3-rc.1")["prerelease"])
        for ref in ("refs/tags/v1.2.4", "refs/tags/v1.2.3-extra", "refs/heads/v1.2.3"):
            with self.assertRaises(ValueError):
                release.plan("1.2.3", "push", ref)


class TapTests(unittest.TestCase):
    @staticmethod
    def formula(version):
        return f'class Pez < Formula\n  version "{version}"\nend\n'.encode()

    def update(self, current, candidate, tag):
        response = json.dumps({"sha": "current-sha", "content": base64.b64encode(current).decode()})
        with (
            patch("release.subprocess.check_output", return_value=response),
            patch("release.subprocess.run") as write,
        ):
            release.update_tap(candidate, tag)
            return write

    def test_stable_upgrade_uses_the_compared_revision(self):
        candidate = self.formula("1.10.0")
        write = self.update(self.formula("1.9.0"), candidate, "v1.10.0")
        write.assert_called_once()
        payload = json.loads(write.call_args.kwargs["input"])
        self.assertEqual(payload["sha"], "current-sha")
        self.assertEqual(base64.b64decode(payload["content"]), candidate)

    def test_retries_never_republish_or_downgrade(self):
        current = self.formula("1.10.0")
        self.update(current, current, "v1.10.0").assert_not_called()
        self.update(current, self.formula("1.9.9"), "v1.9.9").assert_not_called()

    def test_reject_ambiguous_or_unexpected_versions(self):
        for current, version, tag in [
            (b"no version", "1.1.0", "v1.1.0"),
            (self.formula("1.0.0") * 2, "1.1.0", "v1.1.0"),
            (self.formula("1.0.0"), "1.1.0-rc.1", "v1.1.0-rc.1"),
            (self.formula("1.0.0"), "1.1.0", "v1.2.0"),
            (self.formula("1.0.0") + b"\n", "1.0.0", "v1.0.0"),
        ]:
            with self.subTest(tag=tag, current=current), self.assertRaises(ValueError):
                self.update(current, self.formula(version), tag)


class PackageTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.inputs = self.root / "inputs"
        self.assets = self.root / "assets"
        plan = release.plan("1.2.3", "workflow_dispatch", "refs/heads/main")
        for job in plan["matrix"]["include"]:
            folder = self.inputs / job["target"]
            folder.mkdir(parents=True)
            (folder / job["binary"]).write_text(job["target"])
        (self.root / "source.tar.gz").write_bytes(b"source")

    def test_missing_binary_stops_assembly(self):
        (self.inputs / "aarch64-pc-windows-msvc" / "pez.exe").unlink()
        with self.assertRaises(FileNotFoundError):
            release.package(self.root, "1.2.3")

    def test_archives_checksums_and_homebrew(self):
        release.package(self.root, "1.2.3")
        formula = (self.assets / "pez.rb").read_text()
        self.assertIn('version "1.2.3"', formula)
        self.assertIn('generate_completions_from_executable(bin/"pez", "completions", shells: [:fish])', formula)
        sums = (self.assets / "sha256.sum").read_text().splitlines()
        self.assertEqual(len(sums), 8)
        for line in sums:
            digest, name = line.split(" *")
            self.assertEqual(hashlib.sha256((self.assets / name).read_bytes()).hexdigest(), digest)
            self.assertEqual((self.assets / (name + ".sha256")).read_text(), line + "\n")
            if name == "source.tar.gz":
                continue
            if name.endswith(".zip"):
                with zipfile.ZipFile(self.assets / name) as archive:
                    self.assertEqual(set(archive.namelist()), {"pez.exe", "LICENSE", "README.md"})
                    self.assertEqual(archive.read("pez.exe").decode(), name[4:-4])
            else:
                folder = name.removesuffix(".tar.xz")
                with tarfile.open(self.assets / name) as archive:
                    names = {member.name for member in archive if member.isfile()}
                    self.assertEqual(names, {f"{folder}/{f}" for f in ("pez", "LICENSE", "README.md")})
                    self.assertTrue(archive.getmember(folder + "/pez").mode & 0o111)
                    self.assertEqual(archive.extractfile(folder + "/pez").read().decode(), folder[4:])
                if "musl" not in name:
                    self.assertIn(f"/v1.2.3/{name}", formula)
                    self.assertIn(f'sha256 "{digest}"', formula)
        self.assertEqual(formula.count('sha256 "'), 4)
