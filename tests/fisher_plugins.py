"""Opt-in lifecycle checks. These run third-party fish code in temporary homes."""

import argparse
import shutil
import subprocess
import tempfile
import tomllib
from pathlib import Path

PLUGINS = [
    (
        "IlanCosman/tide",
        "c4e3831dc4392979478d3d7b66a68f0274996c85",
        "748a11d54d1813dbb3361c281a4e824f7a780421",
        "_tide_init",
        "tide",
    ),
    (
        "PatrickF1/fzf.fish",
        "0069dbbe06cc05482bfb13063b4b4eac26318992",
        "da44f7a12ea1e55890af7c4f561582ff8635760c",
        "fzf",
        "fzf_configure_bindings",
    ),
    (
        "jorgebucaran/nvm.fish",
        "bf16e98121b0be120c8c704bee4a7c58f3cdf4c8",
        "0e0b21d0b4249ca2b5890d2a2d5b1a14256555eb",
        "nvm",
        "nvm",
    ),
    (
        "jethrokuan/z",
        "d2f502f5575b18a32e1bee2f2b3f869a5053c159",
        "26a50962bc68f5cb60fc488ee008b3d4d5be75f4",
        "z",
        "z",
    ),
    (
        "jorgebucaran/autopair.fish",
        "20e5e3c5ee34ee8e69e92ef5a8d500fa6d5f9ab2",
        "df53f480a38e3c481abe86b5112ab90067bea376",
        "autopair",
        "_autopair_dispatch",
    ),
]

OBSERVE = r"""
command pez activate fish | source; or exit 1
for phase in install update uninstall
    function observe_$phase --inherit-variable phase --on-event "$stem"_"$phase"
        string join ' ' -- "$phase" (count $argv) $argv >>events
    end
end
function check_plugin
    functions -q -- "$entry"; or exit 2
    if test "$stem" = autopair
        emit fish_prompt
        bind --user | string match -q '*_autopair_dispatch*'; or exit 3
    else if test "$stem" = _tide_init
        complete -C "$entry " | string match -q 'configure*'; or exit 3
    else
        complete -C "$entry --" | string match -q -- '--help*'; or exit 3
    end
end
"""


def exercise(root, plugin, mirrors, binary):
    name, before, after, stem, entry = plugin
    home = root.resolve()
    repo = home / name
    config = home / "pez"
    config.mkdir()
    (config / "pez.toml").write_text(
        f'[[plugins]]\nurl = "{repo.as_uri()}"\nbranch = "main"\n'
    )
    (home / "index.tab").write_text("version\nv22.0.0\tdate\t-\t-\t-\t-\t-\t-\t-\t-\n")
    tools = home / "bin"
    tools.mkdir()
    (tools / "pez").symlink_to(binary)
    for tool in ("fish", "fzf"):
        installed = shutil.which(tool)
        if not installed:
            raise RuntimeError(f"Install {tool} before running this test")
        (tools / tool).symlink_to(Path(installed).resolve())
    env = {
        "PATH": f"{tools}:/usr/bin:/bin",
        "HOME": str(home),
        "TMPDIR": str(home),
        "TERM": "dumb",
        "XDG_CONFIG_DIRS": str(home / "empty"),
        "PEZ_CONFIG_DIR": str(config),
        "PEZ_DATA_DIR": str(home / "data"),
        "PEZ_TARGET_DIR": str(home / ".config/fish"),
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_TERMINAL_PROMPT": "0",
        "nvm_mirror": home.as_uri(),
        "stem": stem,
        "entry": entry,
        "plugin": name,
    }

    def run(*args):
        result = subprocess.run(
            args,
            check=False,
            cwd=home,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=90,
        )
        if result.returncode:
            raise RuntimeError(
                f"{name} exit {result.returncode}\n{result.stdout}\n{result.stderr}"
            )
        return result.stdout

    def shell(script):
        flags = ["-i"] if stem in ("autopair", "nvm", "fzf") else []
        output = run("fish", *flags, "-c", OBSERVE + script + "\necho done")
        if not output.rstrip().endswith("done"):
            raise RuntimeError(f"{name} stopped early\n{output}")

    source = mirrors / name if mirrors else f"https://github.com/{name}.git"
    run("git", "init", "--bare", "-b", "main", repo)
    run("git", "-C", repo, "fetch", "--no-tags", source, before, after)
    run("git", "-C", repo, "update-ref", "refs/heads/main", before)
    shell("""
        pez install; or exit 4
        check_plugin
        pez install; or exit 5
        pez verify; or exit 6
    """)
    lock = config / "pez-lock.toml"
    installed = tomllib.loads(lock.read_text())["plugins"][0]
    if installed["commit_sha"] != before:
        raise RuntimeError(f"{name} installed the wrong revision")
    run("git", "-C", repo, "update-ref", "refs/heads/main", after)
    shell("""
        check_plugin
        pez upgrade; or exit 7
        check_plugin
        pez upgrade; or exit 8
        pez verify; or exit 9
        command cp "$PEZ_CONFIG_DIR/pez-lock.toml" upgraded.toml; or exit 10
        pez uninstall --force "$plugin"; or exit 10
        functions -q -- "$entry"; and exit 11
    """)
    shell("""
        functions -q -- "$entry"; and exit 12
        test -z "$(complete -c "$entry")"; or exit 13
        if test "$stem" = autopair
            bind --user | string match -q '*_autopair_dispatch*'; and exit 14
        end
    """)
    upgraded = tomllib.loads((home / "upgraded.toml").read_text())["plugins"][0]
    if upgraded["commit_sha"] != after:
        raise RuntimeError(f"{name} upgraded to the wrong revision")
    for file in installed["files"] + upgraded["files"]:
        path = home / ".config/fish" / file["dir"] / file["name"]
        if path.exists() or path.is_symlink():
            raise RuntimeError(f"{name} left {path} after uninstall")
    events = (home / "events").read_text().splitlines()
    if events != [
        f"{phase} 1 {name}@main" for phase in ("install", "update", "uninstall")
    ]:
        raise RuntimeError(f"{name} unexpected events {events}")
    print(f"{name} {before[:8]} -> {after[:8]} passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument(
        "--fetch", action="store_true", help="fetch the pinned revisions from GitHub"
    )
    source.add_argument(
        "--mirrors", type=Path, help="local Git repositories at DIR/owner/repo"
    )
    parser.add_argument("--pez", type=Path, default=Path("target/debug/pez"))
    args = parser.parse_args()
    mirrors = args.mirrors.resolve(strict=True) if args.mirrors else None
    binary = args.pez.resolve(strict=True)
    for plugin in PLUGINS:
        with tempfile.TemporaryDirectory() as directory:
            exercise(Path(directory), plugin, mirrors, binary)
