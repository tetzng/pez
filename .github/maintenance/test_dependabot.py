import unittest
from datetime import UTC, datetime, timedelta
from unittest.mock import patch

import dependabot


class Activity(unittest.TestCase):
    now = datetime(2026, 12, 26, tzinfo=UTC)

    def setUp(self):
        bot = {"login": "dependabot[bot]"}
        self.runs = [
            {
                "name": f"{eco} in /. - Update #12",
                "actor": bot,
                "created_at": self.now.isoformat(),
                "conclusion": "success",
            }
            for eco in ("github_actions", "cargo")
        ]
        self.pr = {
            "number": 42,
            "user": bot,
            "head": {"ref": "dependabot/cargo/example"},
            "created_at": self.now.isoformat(),
        }

    def issues(self, pulls=()):
        with patch("builtins.print"):
            return dependabot.report(self.runs, pulls, self.now)

    def test_only_successful_root_scans_count(self):
        self.assertEqual(self.issues(), [])
        root = self.runs.pop()
        self.runs.extend([
            dict(root, conclusion="failure"),
            dict(root, created_at=(self.now - timedelta(days=8)).isoformat()),
            dict(root, name="cargo in / for walkdir - Update #1"),
            dict(root, actor=None),
        ])
        self.assertEqual(self.issues(), ["cargo has no successful root scan in seven days."])

    def test_queue_is_per_ecosystem_and_uses_the_author(self):
        pulls = [dict(self.pr, number=i) for i in range(4)]
        pulls.extend([dict(self.pr, user={"login": "other"}), dict(self.pr, user=None)])
        pulls.append(dict(self.pr, head={"ref": "dependabot/github_actions/actions/checkout"}))
        self.assertEqual(self.issues(pulls), [])
        self.assertIn("limit", self.issues(pulls + [self.pr])[0])

    def test_old_pull_still_needs_review_after_a_rebase(self):
        pr = dict(self.pr, created_at=(self.now - timedelta(days=14)).isoformat())
        self.assertIn("#42", self.issues([pr])[0])

    @patch("dependabot.pages")
    def test_reads_later_pages_and_rejects_a_disabled_workflow(self, pages):
        workflow = {"path": dependabot.WORKFLOW, "state": "active", "id": 12}
        workflows = [{"workflows": []}, {"workflows": [workflow]}]
        pages.side_effect = [workflows, [{"workflow_runs": []}, {"workflow_runs": self.runs}],
                             [[], [self.pr]], workflows]
        with patch("dependabot.datetime", wraps=datetime) as clock, patch("builtins.print"):
            clock.now.return_value = self.now
            dependabot.main()
            workflow["state"] = "disabled_manually"
            with self.assertRaisesRegex(SystemExit, "inactive"):
                dependabot.main()
