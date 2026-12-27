#!/usr/bin/env bash

if "$@"; then
  exit 0
else
  code=$?
fi

if [[ -n "$GITHUB_STEP_SUMMARY" ]]; then
  check=$1
  case "$check" in
    cargo|git|nix) check+=" $2" ;;
  esac
  {
    printf '### %s failed on %s (exit %s)\n\n' "$check" "$RUNNER_OS" "$code"
    case "$check" in
      "git diff") echo 'Regenerate the configuration schema and commit the resulting changes.' ;;
      "cargo run") echo 'Check the xtask build and the schema generator diagnostics.' ;;
      "cargo doc") echo 'Check the rustdoc diagnostic and any unresolved links in the workspace.' ;;
      "cargo clippy") echo 'Check the first compiler diagnostic for this feature set.' ;;
      "cargo test") echo 'Check the build diagnostics and failed test names in the step log.' ;;
      "cargo audit") echo 'Check the advisory ID, affected dependency and fixed versions in the log.' ;;
      "cargo deny") echo 'Match the reported package and policy to deny.toml.' ;;
      actionlint) echo 'Check the workflow file and line reported by actionlint.' ;;
      shellcheck) echo 'Check the script line and ShellCheck rule in the step log.' ;;
      zizmor) echo 'Review the workflow location and audit rule. Set GH_TOKEN for online checks.' ;;
      ruff) echo 'Check the Python file, line and rule code in the Ruff output.' ;;
      python3) echo 'Check the failing test and traceback in the step log.' ;;
      "nix flake") echo 'Check the failing system and flake output in the evaluation log.' ;;
      "nix eval") echo 'Inspect the package metadata for each supported system.' ;;
      "nix build") echo 'Run nix log with the failing derivation from the build log.' ;;
    esac
    case "$check" in
      "cargo "*|"git diff") printf '\nCompiler: %s\n' "$(rustc --version)" ;;
    esac
    printf '\nReproduce from the repository root.\n\n```bash\n'
    if [[ "$check" == "git diff" ]]; then
      echo 'cargo run --locked -p xtask -- gen-config-schema'
    elif [[ "$check" == "cargo doc" ]]; then
      printf 'RUSTDOCFLAGS=%q ' "$RUSTDOCFLAGS"
    fi
    printf -v command '%q ' "$@"
    printf '%s\n```\n' "${command% }"
  } >> "$GITHUB_STEP_SUMMARY"
fi
exit "$code"
