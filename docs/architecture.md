# Architecture

pez is a single Rust CLI. `src/main.rs` is the Tokio entrypoint and calls
`pez::run()`. `src/lib.rs` parses CLI arguments, configures color and logging,
and dispatches commands through `src/cmd/`.

## Module Map

| Module | Responsibility |
| --- | --- |
| `src/cli.rs` | `clap` definitions for commands, arguments, and CLI target parsing. |
| `src/cmd/` | Command orchestration. Most commands expose `pub(crate) run`; shell-output helpers such as activation and completion use dedicated functions. |
| `src/config.rs` | Load, validate, and save `pez.toml`; convert config entries to install targets. |
| `src/lock_file.rs` | Load, validate, and save `pez-lock.toml`; resolve installed files. |
| `src/models.rs` | Shared types such as `PluginRepo`, `InstallTarget`, and `TargetDir`. |
| `src/resolver.rs` | Convert refs into selection semantics such as latest, version, branch, tag, and commit. |
| `src/copy.rs` | Check fish destinations and stage file replacements. |
| `src/git.rs` | Clone repositories, fetch refs, resolve selections, and checkout commits. |
| `src/utils.rs` | Path resolution, file copying, hook emitting, staged cleanup, and shared helpers. |
| `src/tests_support/` | Isolated test environment and log helpers. |

## Install Flow

1. Load or create `pez.toml` and `pez-lock.toml`.
2. Resolve CLI targets or config entries into `ResolvedInstallTarget` values.
3. Clone each remote into a temporary directory next to its cache. Local path
   sources skip cloning.
4. Resolve and check out the selected revision. A failed clone or checkout
   leaves the previous cache available, including with `--force`.
5. Build one copy plan for the batch. Check destinations against the lockfile,
   the filesystem, and other plugins in the same request.
6. Stage all previously installed files for the selected plugins, including
   obsolete paths. Copy the new files and publish the prepared checkouts.
7. Save the lockfile and any config additions. Roll back staged files on error.
8. Emit eligible raw install hooks.

Explicit CLI installs prepare remote targets concurrently within the job limit.
Config-driven installs prepare them sequentially. Both apply the same file
ownership checks.

The CLI sets libgit2 socket timeouts in synchronous `main` before starting
the Tokio runtime. These settings change process-wide state and must be
configured before any threads start.

## Upgrade Flow

1. Read the current lockfile.
2. Find matching config entries when selectors are present.
3. Skip local path sources.
4. Resolve the target remote revision.
5. Remove old copied files through staged cleanup.
6. Checkout the new commit, copy files, and update the lockfile.
7. Restore staged files when a later state write fails.

## Uninstall and Prune Flow

`uninstall` removes named plugins. `prune` removes plugins present in the
lockfile but absent from `pez.toml`.

Both flows use staged file and directory removals so failures can preserve or
restore state before the command reports an error.

## Path Model

| State | Default |
| --- | --- |
| Config and lockfile | `~/.config/fish` |
| Cached repos | `~/.local/share/fish/pez` |
| Copied plugin files | fish config directory |

Environment overrides are documented in [configuration](configuration.md).

## Hook Model

pez has two hook paths:

- Raw commands emit eligible events out of process after saving state.
- `pez activate fish | source` installs a fish wrapper so hooks run in the
  current shell.

The activation wrapper suppresses duplicate raw emits by setting
`PEZ_SUPPRESS_EMIT=1`. It emits install and upgrade hooks in the current shell
after the raw command succeeds, and emits uninstall hooks before the raw
uninstall command while recorded files still exist.

## Documentation Boundaries

- User workflow: [README](../README.md), [getting started](getting-started.md)
- Exact command behavior: [commands](commands.md)
- Config, lockfile, paths, and environment: [configuration](configuration.md)
- Migration risk and fisher mapping: [migrate from fisher](migrate-from-fisher.md)
