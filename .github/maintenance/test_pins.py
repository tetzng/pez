import unittest
from unittest.mock import patch

import pins


class Pins(unittest.TestCase):
    def test_reads_the_release_compiler_and_locked_ci_tools(self):
        targets = {name: repo for name, _, repo in pins.tool_pins()}
        self.assertEqual(targets["Release Rust"], "rust-lang/rust")
        self.assertEqual(targets["mise"], "jdx/mise")
        self.assertEqual(targets["ruff"], "astral-sh/ruff")
        self.assertEqual(targets["cargo-audit"], "rustsec/rustsec/cargo-audit")
        self.assertGreater(pins.version("1.10.0"), pins.version("1.9.0"))
        with self.assertRaises(ValueError):
            pins.version("1.0.0-rc.1")

    @patch("pins.github")
    def test_rustsec_has_separate_release_streams(self, github):
        def release(tag, **extra):
            return {"tag_name": tag, "prerelease": False, "draft": False, **extra}

        github.return_value = [
            release("cargo-audit/v1.1.0"), release("cargo-audit/v1.0.0"),
            release("cargo-audit/v1.2.0", draft=True), release("cargo-audit/v2.0.0", prerelease=True),
            release("rustsec/v3.0.0"), release("cargo-audit/v2.0.0-rc.0"),
        ]
        self.assertEqual(pins.latest("rustsec/rustsec/cargo-audit"), "1.1.0")

    def test_nix_needs_both_a_changed_commit_and_a_month_of_lag(self):
        node = {"locked": {"rev": "a" * 40, "lastModified": 0}}
        upstream = {"sha": "b" * 40, "commit": {"committer": {"date": "1970-01-30T00:00:00Z"}}}
        self.assertFalse(pins.nix_status(node, upstream)[2])
        upstream["commit"]["committer"]["date"] = "1970-01-31T00:00:00Z"
        self.assertTrue(pins.nix_status(node, upstream)[2])
        upstream["sha"] = "a" * 40
        self.assertFalse(pins.nix_status(node, upstream)[2])
