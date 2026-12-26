import base64
import hashlib
import json
import os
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

    def test_only_main_can_run_a_manual_rehearsal(self):
        for event, ref in [("workflow_dispatch", "refs/tags/v1.2.3"), ("pull_request", "refs/heads/main")]:
            with self.assertRaises(ValueError):
                release.plan("1.2.3", event, ref)


class CrateTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.archive = Path(directory.name) / "pez-1.2.3.crate"
        self.archive.write_bytes(b"tested crate")
        self.checksum = hashlib.sha256(self.archive.read_bytes()).hexdigest()
        self.entry = {"name": "pez", "vers": "1.2.3", "cksum": self.checksum, "yanked": False}

    def should_publish(self, *entries):
        with patch("release.urllib.request.urlopen") as fetch:
            fetch.return_value.__enter__.return_value = [json.dumps(entry) for entry in entries]
            return release.check_crate("1.2.3", self.archive, self.checksum)

    def test_only_publish_an_absent_version(self):
        older = dict(self.entry, vers="1.2.2")
        self.assertTrue(self.should_publish(older))
        self.assertFalse(self.should_publish(older, self.entry))

    def test_fail_closed_on_an_ambiguous_or_conflicting_index(self):
        for entries in [[], [dict(self.entry, name="other")], [self.entry, self.entry],
                        [dict(self.entry, yanked=True)], [dict(self.entry, cksum="0" * 64)]]:
            with self.subTest(entries=entries), self.assertRaises(ValueError):
                self.should_publish(*entries)

    def test_do_not_query_the_registry_if_the_archive_changed(self):
        self.archive.write_bytes(b"different crate")
        with patch("release.urllib.request.urlopen") as fetch:
            with self.assertRaisesRegex(ValueError, "differs"):
                release.check_crate("1.2.3", self.archive, self.checksum)
            fetch.assert_not_called()


class DistributionTests(unittest.TestCase):
    def verify(self, tag="v1.2.3", tap="1.2.3", versions=("1.2.3",), indexed=(True,)):
        formula = base64.b64encode(f'version "{tap}"'.encode()).decode()
        with (
            patch("release.github", return_value={"tag_name": tag}),
            patch("release.read_tap", return_value={"content": formula}),
            patch("release.latest_crate", side_effect=versions),
            patch("release.crate_published", side_effect=indexed) as check,
            patch("release.time.sleep") as sleep,
        ):
            release.verify_distribution("1.2.3", "digest")
            check.assert_called_with("1.2.3", "digest")
            return sleep.call_count

    def test_wait_for_the_api_and_index_to_agree(self):
        self.assertEqual(self.verify(), 0)
        self.assertEqual(self.verify(versions=("1.2.2", "1.2.3", "1.2.3"), indexed=(False, True)), 2)

    def test_reject_stale_or_superseded_releases(self):
        for channel in [{"tag": "v1.2.4"}, {"tap": "1.2.2"}, {"versions": ["1.2.2"] * 6},
                        {"versions": ["1.2.3"] * 6, "indexed": [False] * 6}]:
            with self.subTest(channel=channel), self.assertRaisesRegex(ValueError, "Expected 1.2.3"):
                self.verify(**channel)

    def test_a_conflict_is_not_retried(self):
        with self.assertRaisesRegex(ValueError, "different checksum"):
            self.verify(indexed=[ValueError("different checksum")])


class MainChecks(unittest.TestCase):
    sha = "a" * 40

    def setUp(self):
        self.comparison = {"merge_base_commit": {"sha": self.sha}, "status": "identical"}
        self.runs = []
        self.checks = {}
        for suite, (workflow, names) in enumerate(release.REQUIRED.items(), 1):
            self.runs.append({
                "id": suite, "check_suite_id": suite, "path": workflow,
                "event": "push", "head_branch": "main", "head_sha": self.sha,
                "status": "completed", "conclusion": "success",
            })
            self.checks[suite] = [
                {
                    "name": name, "check_suite": {"id": suite}, "app": {"id": 15368},
                    "head_sha": self.sha, "status": "completed", "conclusion": "success",
                }
                for name in names
            ]

    def verify(self):
        def respond(path):
            if path == f"compare/{self.sha}...main?per_page=1":
                return self.comparison
            if path == f"actions/runs?branch=main&event=push&head_sha={self.sha}&per_page=100":
                return {"total_count": len(self.runs), "workflow_runs": self.runs}
            suite = int(path.split("/")[1])
            return {"total_count": len(self.checks[suite]), "check_runs": self.checks[suite]}

        with patch("release.github", side_effect=respond):
            release.require_green_main(self.sha)

    def test_main_and_its_ancestors_with_the_required_checks(self):
        self.verify()
        self.comparison["status"] = "ahead"
        self.verify()
        self.comparison["merge_base_commit"]["sha"] = "b" * 40
        with self.assertRaises(ValueError):
            self.verify()

    def test_unrelated_or_incomplete_workflows_cannot_satisfy_the_gate(self):
        for change in [
            {"event": "pull_request"}, {"head_branch": "elsewhere"}, {"head_sha": "b" * 40},
            {"path": ".github/workflows/other.yaml"}, {"conclusion": "failure"}, {"status": "queued"},
        ]:
            with self.subTest(change=change), patch.dict(self.runs[0], change), self.assertRaises(ValueError):
                self.verify()
        self.runs.append({**self.runs[0], "id": 999, "conclusion": "cancelled"})
        with self.assertRaises(ValueError):
            self.verify()

    def test_missing_duplicate_or_untrusted_checks_fail(self):
        for suite in self.checks.values():
            check = suite[0]
            for change in [
                {"name": "unrelated"}, {"head_sha": "b" * 40}, {"app": {"id": 1}},
                {"check_suite": {"id": 99}}, {"status": "in_progress"}, {"conclusion": "skipped"},
            ]:
                with self.subTest(change=change), patch.dict(check, change), self.assertRaises(ValueError):
                    self.verify()
            suite.append(check)
            with self.assertRaises(ValueError):
                self.verify()
            suite.pop()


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


class ExecutableTests(unittest.TestCase):
    def test_architecture_and_file_format_must_both_match(self):
        with patch("release.subprocess.check_output", return_value="Mach-O 64-bit arm64 executable"):
            release.check_binary("aarch64-apple-darwin", "pez")
            for target in ("x86_64-apple-darwin", "aarch64-pc-windows-msvc"):
                with self.assertRaises(ValueError):
                    release.check_binary(target, "pez")
        with patch("release.subprocess.check_output", return_value="PE32+ executable (console) x86-64"):
            release.check_binary("x86_64-pc-windows-msvc", "pez.exe")

    def test_linux_runtime_limits(self):
        gnu = "x86_64-unknown-linux-gnu"
        musl = "x86_64-unknown-linux-musl"
        dynamic = "INTERP\n(NEEDED) Shared library: [libc.so.6]\nGLIBC_2.3 GLIBC_2.35"
        release.check_linux_runtime(gnu, dynamic)
        release.check_linux_runtime(musl, "LOAD")
        for target, details in [
            (gnu, "LOAD"),
            (gnu, dynamic + " GLIBC_2.36"),
            (gnu, dynamic + "\n(NEEDED) Shared library: [libssl.so.3]"),
            (musl, dynamic),
            (musl, "INTERP"),
        ]:
            with self.subTest(target=target, details=details), self.assertRaises(ValueError):
                release.check_linux_runtime(target, details)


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

    def test_archives_are_stable_across_source_metadata_changes(self):
        for target in release.TARGETS:
            with self.subTest(target=target):
                self.assets.mkdir(exist_ok=True)
                binary = self.inputs / target / release.binary(target)
                archive = release.archive(self.inputs, self.assets, target)
                initial = archive.read_bytes()
                binary.chmod(0o600)
                os.utime(binary, (1_000_000_000, 1_000_000_000))
                os.utime(binary.parent, (1_000_000_000, 1_000_000_000))
                repeated = release.archive(self.inputs, self.assets, target)
                self.assertEqual(initial, repeated.read_bytes())

    def test_missing_binary_stops_assembly(self):
        (self.inputs / "aarch64-pc-windows-msvc" / "pez.exe").unlink()
        with self.assertRaises(FileNotFoundError):
            release.package(self.root, "1.2.3")

    def test_archives_checksums_and_homebrew(self):
        release.package(self.root, "1.2.3")
        self.assertEqual(len(list(self.assets.iterdir())), 18)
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
