import json
import os
import re
import subprocess
from datetime import UTC, datetime, timedelta
from urllib.parse import urlencode

WORKFLOW = "dynamic/dependabot/dependabot-updates"
SCAN_WINDOW = timedelta(days=7)
REVIEW_AGE = timedelta(days=14)
QUEUE_THRESHOLD = 5


def pages(path, **params):
    query = urlencode(dict(params, per_page=100))
    endpoint = f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}?{query}"
    return json.loads(subprocess.check_output(["gh", "api", "--paginate", "--slurp", endpoint]))


def report(runs, pulls, now):
    problems = []
    for ecosystem in ("cargo", "github_actions"):
        scans = [
            datetime.fromisoformat(run["created_at"])
            for run in runs
            if (run["actor"] or {}).get("login") == "dependabot[bot]"
            and run["conclusion"] == "success"
            and re.fullmatch(rf"{ecosystem} in /\.? - Update #\d+", run["name"])
        ]
        queue = [
            pr for pr in pulls
            if (pr["user"] or {}).get("login") == "dependabot[bot]"
            and pr["head"]["ref"].startswith(f"dependabot/{ecosystem}/")
        ]
        recent = max(scans, default=None)
        date = recent.date() if recent else "none"
        print(f"- {ecosystem} — last successful root scan in window {date}, {len(queue)} open PRs")
        if not recent or recent < now - SCAN_WINDOW:
            problems.append(f"{ecosystem} has no successful root scan in seven days.")
        if len(queue) >= QUEUE_THRESHOLD:
            problems.append(f"{ecosystem} may have reached the version update PR limit.")
        for pr in queue:
            if datetime.fromisoformat(pr["created_at"]) <= now - REVIEW_AGE:
                problems.append(f"Review {ecosystem} PR #{pr['number']} open for at least 14 days.")
    return problems


def main():
    now = datetime.now(UTC)
    workflow = next((
        w for page in pages("actions/workflows") for w in page["workflows"]
        if w["path"] == WORKFLOW
    ), None)
    if not workflow or workflow["state"] != "active":
        raise SystemExit("Dependabot Updates workflow is absent or inactive.")
    history = pages(
        f"actions/workflows/{workflow['id']}/runs",
        branch="main", created=f">={(now - SCAN_WINDOW).date()}",
    )
    runs = [run for page in history for run in page["workflow_runs"]]
    pulls = [pr for page in pages("pulls", state="open", base="main") for pr in page]
    problems = report(runs, pulls, now)
    for problem in problems:
        print(f"- **Check required** — {problem}")
    if problems:
        print("Inspect [Dependabot updates](https://github.com/"
              f"{os.environ['GITHUB_REPOSITORY']}/network/updates) and the open PRs.")
        raise SystemExit(1)


if __name__ == "__main__":
    main()
