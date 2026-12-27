import json
import os
import re
import subprocess
import tomllib
from datetime import UTC, datetime, timedelta
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def github(path):
    return json.loads(subprocess.check_output(["gh", "api", f"repos/{path}"]))


def version(text):
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", text):
        raise ValueError("Expected a stable three-part tool version")
    return tuple(map(int, text.split(".")))


def latest(project):
    if project == "rustsec/rustsec/cargo-audit":
        releases = github("rustsec/rustsec/releases?per_page=100")
        return max((
            r["tag_name"].removeprefix("cargo-audit/v") for r in releases
            if not r["draft"] and not r["prerelease"] and re.fullmatch(r"cargo-audit/v[0-9]+\.[0-9]+\.[0-9]+", r["tag_name"])
        ), key=version)
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", project):
        raise ValueError("Expected a GitHub project")
    return github(f"{project}/releases/latest")["tag_name"].removeprefix("v")


def tool_pins():
    ci = ROOT / ".github"
    security = (ci / "workflows/security.yaml").read_text()
    mise, = re.findall(r"""^\s*version: ['"]?([0-9.]+)['"]?\s*$""", security, re.MULTILINE)
    yield "mise", mise, "jdx/mise"
    yield "Release Rust", (ci / "release/rust-version").read_text().strip(), "rust-lang/rust"
    tools = tomllib.loads((ci / "mise.toml").read_text())["tools"]
    locked = tomllib.loads((ci / "mise.lock").read_text())["tools"]
    if tools.keys() != locked.keys():
        raise ValueError("CI tool names differ between mise.toml and mise.lock")
    for name, requested in tools.items():
        pin, = locked[name]
        if pin["version"] != requested or not pin["backend"].startswith("aqua:"):
            raise ValueError(f"Check the mise lock entry for {name}")
        yield name, requested, pin["backend"].removeprefix("aqua:")


def nix_status(node, upstream):
    locked = node["locked"]
    current = upstream["sha"]
    if not all(re.fullmatch("[0-9a-f]{40}", sha) for sha in [locked["rev"], current]):
        raise ValueError("Invalid nixpkgs revision")
    published = datetime.fromisoformat(upstream["commit"]["committer"]["date"])
    age = published - datetime.fromtimestamp(locked["lastModified"], UTC)
    return locked["rev"][:12], current[:12], current != locked["rev"] and age >= timedelta(days=30)


def review():
    for name, pinned, project in tool_pins():
        upstream = latest(project)
        yield name, pinned, upstream, version(upstream) > version(pinned)
    node = json.loads((ROOT / "flake.lock").read_text())["nodes"]["nixpkgs"]
    source = node["original"]
    if (source["owner"], source["repo"], source["ref"]) != ("NixOS", "nixpkgs", "nixpkgs-unstable"):
        raise ValueError("Review the new nixpkgs source before comparing it")
    yield "nixpkgs", *nix_status(node, github("NixOS/nixpkgs/commits/nixpkgs-unstable"))


if __name__ == "__main__":
    lines = ["| Pin | Current | Upstream | Review |", "| --- | --- | --- | --- |"]
    for name, pinned, upstream, due in review():
        lines.append(f"| {name} | `{pinned}` | `{upstream}` | {'Due' if due else '—'} |")
        if due and "GITHUB_STEP_SUMMARY" in os.environ:
            print(f"::warning::Review {name} pin {pinned} against {upstream}")
    table = "\n".join(lines)
    print(table)
    if "GITHUB_STEP_SUMMARY" in os.environ:
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as out:
            print(table, file=out)
