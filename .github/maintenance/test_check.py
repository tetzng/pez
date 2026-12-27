import os
import subprocess
import tempfile
import unittest
from pathlib import Path

CHECK = Path(__file__).resolve().parents[1] / "check.sh"


class CheckSummary(unittest.TestCase):
    def check(self, *args, code=42, summary=True):
        with tempfile.TemporaryDirectory() as tmp:
            command = Path(tmp) / args[0]
            command.write_text(f"#!/bin/sh\necho private-diagnostic >&2\nexit {code}\n")
            command.chmod(0o700)
            report = Path(tmp) / "summary"
            env = {
                "PATH": f"{tmp}:{os.environ['PATH']}",
                "RUNNER_OS": "Linux",
                "RUSTDOCFLAGS": "-Dwarnings",
            }
            if summary:
                env["GITHUB_STEP_SUMMARY"] = str(report)
            result = subprocess.run(
                ["bash", CHECK, *args], capture_output=True, text=True, env=env, check=False,
            )
            self.assertEqual(result.returncode, code)
            self.assertIn("private-diagnostic", result.stderr)
            text = report.read_text() if report.exists() else ""
            self.assertNotIn("private-diagnostic", text)
            return text

    def test_summarizes_failures_without_copying_logs(self):
        report = self.check("actionlint")
        self.assertIn("actionlint failed on Linux (exit 42)", report)
        self.assertIn("workflow", report)
        self.assertIn("actionlint\n```", report)
        self.assertIn("advisory", self.check("cargo", "audit", "--deny", "warnings"))
        self.assertIn("nix log", self.check("nix", "build", ".#"))
        self.assertIn("python3 -B -m unittest discover -s .github/release", self.check(
            "python3", "-B", "-m", "unittest", "discover", "-s", ".github/release",
        ))

    def test_includes_rustdoc_warning_policy(self):
        report = self.check("cargo", "doc", "--no-deps")
        self.assertIn("RUSTDOCFLAGS=-Dwarnings cargo doc --no-deps", report)

    def test_reproduces_schema_generation_before_diff(self):
        report = self.check("git", "diff", "--exit-code", "--", "config.schema.json")
        self.assertIn("cargo run --locked -p xtask -- gen-config-schema\ngit diff --exit-code", report)

    def test_success_and_local_failure_do_not_write(self):
        self.assertEqual(self.check("actionlint", code=0), "")
        self.assertEqual(self.check("actionlint", summary=False), "")
