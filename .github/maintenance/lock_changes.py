import re
import sys
import tomllib
from collections import defaultdict
from pathlib import Path


def packages(lock):
    versions = defaultdict(set)
    direct = set()
    for package in tomllib.loads(lock)["package"]:
        if "source" not in package:
            direct.update(dep.split()[0] for dep in package.get("dependencies", []))
            continue
        name, version = package["name"], package["version"]
        if not re.fullmatch(r"[a-zA-Z0-9_-]+", name) or not re.fullmatch(r"[a-zA-Z0-9.+-]+", version):
            raise ValueError("Invalid external package name or version in Cargo.lock")
        versions[name].add(version)
    return versions, direct


def summary(base, candidate):
    before, old_direct = packages(base)
    after, new_direct = packages(candidate)
    rows = []
    for name in sorted(before.keys() | after.keys()):
        old, new = before[name], after[name]
        if old == new:
            continue
        kind = "Direct" if name in old_direct or name in new_direct else "Transitive"
        change = "Added" if not old else "Removed" if not new else "Changed"
        if len(new) > 1:
            change += " (new duplicate)" if len(old) <= 1 else " (multiple versions)"
        elif len(old) > 1:
            change += " (duplicate resolved)"
        rows.append(f"| `{name}` | {kind} | {display(old)} | {display(new)} | {change} |")
    if not rows:
        return "### Cargo dependencies\n\nNo external package version changes."
    return "\n".join([
        "### Cargo dependencies", "",
        "| Package | Dependency | Base | Proposed | Change |",
        "| --- | --- | --- | --- | --- |",
        *rows,
    ])


def display(versions):
    return ", ".join(f"`{version}`" for version in sorted(versions)) or "—"


if __name__ == "__main__":
    print(summary(sys.stdin.read(), Path("Cargo.lock").read_text(encoding="utf-8")))
