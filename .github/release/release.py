import base64
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import time
import tomllib
import urllib.request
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
TAP_FORMULA = "repos/tetzng/homebrew-pez/contents/Formula/pez.rb"
CRATES_HEADERS = {"User-Agent": "pez-release (https://github.com/tetzng/pez)"}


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


def check_binary(target, executable):
    description = subprocess.check_output(["file", "-b", executable], text=True).strip()
    arch = r"(?i)\b(?:aarch64|arm64)\b" if target.startswith("aarch64-") else r"(?i)\bx86[-_]64\b"
    if "windows" in target:
        expected = "PE32+"
    elif "apple" in target:
        expected = "Mach-O 64-bit"
    else:
        expected = "ELF 64-bit"
    if not description.startswith(expected) or not re.search(arch, description):
        raise ValueError(f"Unexpected executable for {target}: {description}")
    print(f"{target}: {description}")
    if "linux" in target:
        details = subprocess.check_output(["readelf", "-W", "-l", "-d", "-V", executable], text=True)
        check_linux_runtime(target, details)


def check_linux_runtime(target, details):
    libraries = set(re.findall(r"\(NEEDED\).*?\[([^\]]+)\]", details))
    versions = [tuple(map(int, match)) for match in re.findall(r"GLIBC_(\d+)\.(\d+)", details)]
    if target.endswith("-musl"):
        if libraries or "INTERP" in details or versions:
            raise ValueError("Expected a static musl executable")
        return
    if "INTERP" not in details or "libc.so.6" not in libraries or not versions:
        raise ValueError(f"Missing glibc runtime information for {target}")
    print(f"{target}: libraries {sorted(libraries)}, highest glibc requirement {max(versions)}")
    if max(versions) > (2, 35):
        raise ValueError("Linux binaries must support glibc 2.35")
    if any(name.startswith(("libssl.", "libcrypto.")) for name in libraries):
        raise ValueError("Expected vendored OpenSSL")


def normalized(member):
    member.mtime = member.uid = member.gid = 0
    member.uname = member.gname = ""
    member.mode = 0o755 if member.isdir() or member.name.endswith("/pez") else 0o644
    member.pax_headers.clear()
    return member


def archive(inputs, assets, target):
    executable = inputs / target / binary(target)
    files = [executable, ROOT / "README.md", ROOT / "LICENSE"]
    stem = f"pez-{target}"
    if executable.suffix == ".exe":
        path = assets / f"{stem}.zip"
        with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as out:
            for file in files:
                entry = zipfile.ZipInfo(file.name)
                entry.create_system = 3
                entry.external_attr = 0o100644 << 16
                out.writestr(entry, file.read_bytes(), compress_type=zipfile.ZIP_DEFLATED)
    else:
        path = assets / f"{stem}.tar.xz"
        with tarfile.open(path, "w:xz") as out:
            out.add(executable.parent, stem, recursive=False, filter=normalized)
            for file in files:
                out.add(file, f"{stem}/{file.name}", filter=normalized)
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


def crate_published(version, checksum):
    request = urllib.request.Request(
        "https://index.crates.io/3/p/pez",
        headers=CRATES_HEADERS,
    )
    with urllib.request.urlopen(request, timeout=20) as response:
        entries = [json.loads(line) for line in response]
    if not entries or any(entry["name"] != "pez" for entry in entries):
        raise ValueError("Unexpected crates.io index for pez")
    matches = [entry for entry in entries if entry["vers"] == version]
    if not matches:
        return False
    entry, = matches
    if entry["yanked"] is not False or entry["cksum"] != checksum:
        raise ValueError(f"pez {version} is yanked or has a different checksum on crates.io")
    return True


def check_crate(version, archive, checksum):
    if hashlib.sha256(archive.read_bytes()).hexdigest() != checksum:
        raise ValueError("The crate differs from the archive tested in this run")
    if crate_published(version, checksum):
        print(f"pez {version} is already published. Skipping upload.", file=sys.stderr)
        return False
    return True


def stable_version(formula):
    versions = re.findall(r'^\s*version\s+"([^"]+)"\s*$', formula.decode(), re.MULTILINE)
    if len(versions) != 1 or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:\+[0-9A-Za-z.-]+)?", versions[0]):
        raise ValueError("Expected one stable version in the Homebrew formula")
    return versions[0]


def read_tap():
    return json.loads(subprocess.check_output(["gh", "api", TAP_FORMULA]))


def latest_crate():
    request = urllib.request.Request(
        "https://crates.io/api/v1/crates/pez",
        headers=CRATES_HEADERS,
    )
    with urllib.request.urlopen(request, timeout=20) as response:
        return json.load(response)["crate"]["max_stable_version"]


def verify_distribution(version, checksum):
    tag = github("releases/latest")["tag_name"]
    tap = stable_version(base64.b64decode(read_tap()["content"]))
    if tag != f"v{version}" or tap != version:
        raise ValueError(f"Expected {version}, found GitHub {tag} and Homebrew {tap}")

    for attempt in range(6):
        if attempt:
            time.sleep(10)
        latest = latest_crate()
        if latest == version and crate_published(version, checksum):
            print(f"GitHub {tag}, Homebrew {tap} and crates.io {latest} match the release.")
            return
    raise ValueError(f"Expected {version} in the crates.io index and API, latest stable is {latest}")


def update_tap(candidate, tag):
    version = stable_version(candidate)
    if tag != f"v{version}":
        raise ValueError("The Homebrew formula does not match the release tag")

    response = read_tap()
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
        ["gh", "api", TAP_FORMULA, "--method", "PUT", "--input", "-", "--silent"],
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
            staging = ROOT / "target" / "shipping"
            for target in TARGETS:
                check_binary(target, staging / "inputs" / target / binary(target))
            package(staging, version)
        case ["check-crate"]:
            if os.environ["GITHUB_EVENT_NAME"] != "push" or release["prerelease"]:
                raise ValueError("Only stable release tags can publish to crates.io")
            archive = ROOT / "target" / "package" / f"pez-{version}.crate"
            publish = check_crate(version, archive, os.environ["CRATE_CHECKSUM"])
            print(f"publish={json.dumps(publish)}")
        case ["verify-distribution"]:
            if os.environ["GITHUB_EVENT_NAME"] != "push" or release["prerelease"]:
                raise ValueError("Only stable release tags can verify distribution")
            verify_distribution(version, os.environ["CRATE_CHECKSUM"])
        case ["update-tap"]:
            if os.environ["GITHUB_EVENT_NAME"] != "push" or release["prerelease"]:
                raise ValueError("Only stable release tags can update the tap")
            update_tap((ROOT / "assets" / "pez.rb").read_bytes(), f"v{version}")
        case _:
            sys.exit("Usage: release.py plan|package|check-crate|update-tap|verify-distribution")
