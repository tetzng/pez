#!/usr/bin/env bash
set -euo pipefail

if [[ ${1:-} == --update ]]; then
  scratch=$(mktemp -d)
  trap 'rm -rf -- "$scratch"' EXIT
  git archive HEAD | tar -x -C "$scratch"
  cd "$scratch"

  revision() {
    jq -er '.nodes.nixpkgs.locked.rev | select(test("^[0-9a-f]{40}$"))' flake.lock
  }

  before=$(revision)
  echo 'Run bash .github/check-nix.sh --update to reproduce the check in a temporary copy of HEAD.' >> "${GITHUB_STEP_SUMMARY:-/dev/null}"
  nix flake update --refresh
  after=$(revision)
  printf '\nnixpkgs %s → %s\n' "$before" "$after" | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
fi

bash .github/check.sh nix flake check --no-update-lock-file --all-systems --no-build
repository=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["package"]["repository"])')
homepages=$(bash .github/check.sh nix eval --no-update-lock-file --json .#packages \
  --apply 'builtins.mapAttrs (_: pkgs: pkgs.default.meta.homepage)')
if ! jq -e --arg repository "$repository" '
  keys == ["aarch64-darwin", "aarch64-linux", "x86_64-linux"]
  and all(.[]; . == $repository)
' <<< "$homepages"; then
  echo 'Check the three package outputs and their homepages against package.repository in Cargo.toml.' |
    tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
  exit 1
fi

package=$(bash .github/check.sh nix build --no-update-lock-file --no-link --print-out-paths .#)
file "$package/bin/pez"
"$package/bin/pez" --version
