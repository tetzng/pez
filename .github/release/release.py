import base64
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tomllib
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TARGETS = {
    "aarch64-apple-darwin": "macos-15",
    "aarch64-pc-windows-msvc": "windows-11-arm",
    "aarch64-unknown-linux-gnu": "ubuntu-22.04-arm",
    "x86_64-apple-darwin": "macos-15-intel",
    "x86_64-pc-windows-msvc": "windows-2022",
    "x86_64-unknown-linux-gnu": "ubuntu-22.04",
    "x86_64-unknown-linux-musl": "ubuntu-22.04",
}

REQUIRED = {
    ".github/workflows/ci.yaml": {"cargo fmt", "cargo clippy", "cargo test (stable)", "config schema"},
    ".github/workflows/security.yaml": {"security checks"},
}
ACTIONS_APP = 15368


def github(path):
    return json.loads(subprocess.check_output(["gh", "api", f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}"]))


def require_green_main(sha):
    if not re.fullmatch("[0-9a-f]{40}", sha):
        raise ValueError("Expected the full release commit ID")
    comparison = github(f"compare/{sha}...main?per_page=1")
    if comparison["merge_base_commit"]["sha"] != sha or comparison["status"] not in {"identical", "ahead"}:
        raise ValueError("The release commit is not on main")

    result = github(f"actions/runs?branch=main&event=push&head_sha={sha}&per_page=100")
    if result["total_count"] != len(result["workflow_runs"]):
        raise ValueError("Incomplete workflow history")
    for path, required in REQUIRED.items():
        matches = [
            run for run in result["workflow_runs"]
            if run["path"] == path and run["event"] == "push"
            and run["head_branch"] == "main" and run["head_sha"] == sha
        ]
        latest = max(matches, key=lambda run: run["id"], default=None)
        if not latest or latest["status"] != "completed" or latest["conclusion"] != "success":
            raise ValueError(f"Missing or unsuccessful main run for {path} on {sha}")

        suite = latest["check_suite_id"]
        checks = github(f"check-suites/{suite}/check-runs?filter=latest&per_page=100")
        if checks["total_count"] != len(checks["check_runs"]):
            raise ValueError(f"Incomplete check list for {path}")
        for name in sorted(required):
            found = [check for check in checks["check_runs"] if check["name"] == name]
            if len(found) != 1:
                raise ValueError(f"Missing or ambiguous check: {name}")
            check = found[0]
            if (
                check["app"]["id"] != ACTIONS_APP
                or check["check_suite"]["id"] != suite
                or check["head_sha"] != sha
                or check["status"] != "completed"
                or check["conclusion"] != "success"
            ):
                raise ValueError(f"Untrusted or unsuccessful check: {name}")


def binary(target):
    return "pez.exe" if "windows" in target else "pez"


def plan(version, event, ref):
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?", version):
        raise ValueError(f"Invalid package version: {version}")
    if event not in {"push", "workflow_dispatch"}:
        raise ValueError("Unexpected release event")
    if event == "workflow_dispatch" and ref != "refs/heads/main":
        raise ValueError("Run manual rehearsals from main")
    if event == "push" and ref != f"refs/tags/v{version}":
        raise ValueError(f"Expected tag v{version}, got {ref}")
    jobs = [
        {"target": target, "runner": runner, "binary": binary(target)}
        for target, runner in TARGETS.items()
    ]
    return {
        "version": version,
        "prerelease": "-" in version.partition("+")[0],
        "matrix": {"include": jobs},
    }


def archive(inputs, assets, target):
    executable = inputs / target / binary(target)
    files = [executable, ROOT / "README.md", ROOT / "LICENSE"]
    stem = f"pez-{target}"
    if executable.suffix == ".exe":
        path = assets / f"{stem}.zip"
        with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as out:
            for file in files:
                out.write(file, file.name)
    else:
        executable.chmod(0o755)
        path = assets / f"{stem}.tar.xz"
        with tarfile.open(path, "w:xz") as out:
            out.add(executable.parent, stem, recursive=False)
            for file in files:
                out.add(file, f"{stem}/{file.name}")
    return path


def package(root, version):
    assets = root / "assets"
    assets.mkdir()
    archives = [archive(root / "inputs", assets, target) for target in TARGETS]
    source = assets / "source.tar.gz"
    shutil.copyfile(root / source.name, source)
    checksums = {}
    with (assets / "sha256.sum").open("w") as total:
        for path in [*archives, source]:
            digest = hashlib.sha256(path.read_bytes()).hexdigest()
            checksums[path.name] = digest
            line = f"{digest} *{path.name}\n"
            (assets / (path.name + ".sha256")).write_text(line)
            total.write(line)
    formula = Path(__file__).with_name("pez.rb.in").read_text()
    (assets / "pez.rb").write_text(formula.format(version=version, sha=checksums))


def stable_version(formula):
    versions = re.findall(r'^\s*version\s+"([^"]+)"\s*$', formula.decode(), re.MULTILINE)
    if len(versions) != 1 or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:\+[0-9A-Za-z.-]+)?", versions[0]):
        raise ValueError("Expected one stable version in the Homebrew formula")
    return versions[0]


def update_tap(candidate, tag):
    version = stable_version(candidate)
    if tag != f"v{version}":
        raise ValueError("The Homebrew formula does not match the release tag")

    endpoint = "repos/tetzng/homebrew-pez/contents/Formula/pez.rb"
    response = json.loads(subprocess.check_output(["gh", "api", endpoint]))
    current = base64.b64decode(response["content"])
    installed = stable_version(current)
    if current == candidate:
        print("The tap is already up to date.")
        return

    def numbers(value):
        return tuple(map(int, value.partition("+")[0].split(".")))

    if numbers(version) < numbers(installed):
        print(f"Keeping the newer tap version {installed}.")
        return
    if numbers(version) == numbers(installed):
        raise ValueError("The tap already has this version with different contents")
    payload = {
        "message": f"chore(pez): update to {tag}",
        "sha": response["sha"],
        "content": base64.b64encode(candidate).decode(),
    }
    subprocess.run(
        ["gh", "api", endpoint, "--method", "PUT", "--input", "-", "--silent"],
        input=json.dumps(payload), text=True, check=True,
    )


if __name__ == "__main__":
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
    release = plan(version, os.environ["GITHUB_EVENT_NAME"], os.environ["GITHUB_REF"])
    match sys.argv[1:]:
        case ["plan"]:
            require_green_main(os.environ["GITHUB_SHA"])
            for key, value in release.items():
                print(f"{key}={value if isinstance(value, str) else json.dumps(value)}")
        case ["package"]:
            package(ROOT / "target" / "shipping", version)
        case ["update-tap"]:
            if os.environ["GITHUB_EVENT_NAME"] != "push" or release["prerelease"]:
                raise ValueError("Only stable release tags can update the tap")
            update_tap((ROOT / "assets" / "pez.rb").read_bytes(), f"v{version}")
        case _:
            sys.exit("Usage: release.py plan|package|update-tap")
