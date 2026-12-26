#!/usr/bin/env bash

if "$@"; then
  exit 0
else
  code=$?
fi

if [[ -n "$GITHUB_STEP_SUMMARY" ]]; then
  {
    printf '### %s %s failed on %s (exit %s)\n\n' "$1" "$2" "$RUNNER_OS" "$code"
    case "$1 $2" in
      "git diff") echo 'Regenerate the configuration schema and commit the resulting changes.' ;;
      "cargo clippy") echo 'Check the first compiler diagnostic for this feature set.' ;;
      "cargo test") echo 'Check the build diagnostics and failed test names in the step log.' ;;
    esac
    printf '\nReproduce from the repository root with %s.\n\n```bash\n' "$(rustc --version)"
    if [[ "$1" == git ]]; then
      echo 'cargo run --locked -p xtask -- gen-config-schema'
    fi
    printf '%q ' "$@"
    printf '\n```\n'
  } >> "$GITHUB_STEP_SUMMARY"
fi
exit "$code"
