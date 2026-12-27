# Architecture

pez is a single Rust CLI. `src/main.rs` is the Tokio entrypoint and calls
`pez::run()`. `src/lib.rs` parses CLI arguments, configures color and logging,
and dispatches commands through `src/cmd/`.

## Module Map

| Module | Responsibility |
| --- | --- |
| `src/cli.rs` | `clap` definitions for commands, arguments, and CLI target parsing. |
| `src/cmd/` | Command orchestration, including status, diagnostics and shell output. |
| `src/config.rs` | Load, validate and save `pez.toml` and resolve install targets. |
| `src/lock_file.rs` | Manage `pez-lock.toml`, ownership checks and file verification. |
| `src/plan.rs` | Represent proposed changes, conflicts and per-file actions for text and JSON reports. |
| `src/operation_lock.rs` | Select and lock the directories a command can change. |
| `src/recovery.rs` | Keep state copies and a journal for interrupted file operations. |
| `src/snapshot.rs` and `src/snapshot/` | Capture, validate and restore backups, track history and reverse recorded changes. |
| `src/fisher.rs` | Read fisher records for migration diagnostics and backups. |
| `src/models.rs` | Shared types such as `PluginRepo`, `InstallTarget`, and `TargetDir`. |
| `src/resolver.rs` | Convert refs into selection semantics such as latest, version, branch, tag, and commit. |
| `src/copy.rs` | Check fish destinations and stage file replacements. |
| `src/git.rs` | Clone repositories, fetch refs, resolve selections, and checkout commits. |
| `src/utils.rs` | Path resolution, file copying, hook emitting, staged cleanup, and shared helpers. |
| `src/tests_support/` | Isolated test environment and log helpers. |

## Inspection and planning

`status` compares the config and lockfile, checks cached Git origins and
revisions, and counts installed file states. It shares file checks with
`verify` and cache checks with `doctor` and locked installs.

`plan`, `diff` and operation previews use temporary checkouts when they
need remote data. They leave the live cache, state and installed files
alone. They take no write lock, so a report can go stale. Apply commands
resolve their inputs again under [directory locks](configuration.md#concurrent-operations).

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

`install --locked` validates the complete set of sources, revisions and
file hashes before restoring missing files. It preserves the config and
lockfile and skips hooks. `--offline` also disallows downloads.
`doctor --fix` previews that offline repair. Adding `--apply` requires a
backup of the pre-repair state, including which paths were missing.

The CLI sets libgit2 socket timeouts in synchronous `main` before starting
the Tokio runtime. These settings change process-wide state and must be
configured before any threads start.

With an optional [transfer deadline](configuration.md#git-timeouts), a
separate pez process fetches into a temporary bare repository. The parent
waits for success or stops and reaps the worker. Only a completed mirror
can feed a local clone or refresh the cached refs. The resulting checkout
keeps the original remote URL.

## Upgrade Flow

1. Match installed plugins with the configuration. A named upgrade can
   restore a missing entry from the installed plugin and its selector.
2. Skip local sources. Check the cached origin and revision before fetching.
3. Resolve the target. An unchanged commit may need a selector update
   without copying files or emitting events.
4. Verify and stage the old files, check out the new commit, copy its assets
   and save the updated lockfile.
5. On failure, attempt to restore that checkout and its staged files.
   Other plugins in the same batch can still succeed.

## Uninstall and Prune Flow

`uninstall` removes named plugins. `prune` removes plugins present in the
lockfile but absent from `pez.toml`.

Both flows use staged file and directory removals so failures can preserve or
restore state before the command reports an error.

## Recovery and history

[Recovery journals](configuration.md#interrupted-operations) record work
in progress. A pending journal blocks further writes until reviewed.
[Named snapshots](commands.md#snapshot) restore missing files offline by
default. Managed replacement requires a reviewed plan ID. It shares file
staging, late edit checks and reverse backups with rollback.

When `PEZ_HISTORY=1`, supported operations capture a backup before the
change and record the resulting state afterward. Rollback checks that
state against the current files before applying the reviewed change.
It saves a reverse backup even when history is off. Git checkouts and
effects of arbitrary plugin code are outside the backup.

## Path Model

| State | Default |
| --- | --- |
| Config and lockfile | `~/.config/fish` |
| Cached repos | `~/.local/share/fish/pez` |
| Copied plugin files | fish config directory |

Environment overrides are documented in [configuration](configuration.md).

## Hook Model

Without activation, pez emits eligible events in a separate fish process.
The CLI collects events on the command's Tokio task. Return completed
work from blocking workers to that task before requesting an event.
After state and history writes, the command releases its directory locks
and dispatches queued events in order. This lets fish acquire its own
lock while loading universal variables. Direct uninstall events run after
file removal.

`pez activate fish | source` installs a wrapper that suppresses those
separate events. During install and upgrade, the binary sends the wrapper
NUL-delimited IDs of plugins it changed. On success, the wrapper sources
their verified startup files in the current shell. For uninstall, it
checks eligible files before invoking the removal command. The wrapper
version and change records are private to the matching binary.

Previews and `--no-hooks` skip both paths. A future fish session can
still load files in `conf.d` at startup.

## Documentation Boundaries

- User workflow: [README](../README.md), [getting started](getting-started.md)
- Exact command behavior: [commands](commands.md)
- Config, lockfile, paths, and environment: [configuration](configuration.md)
- Migration risk and fisher mapping: [migrate from fisher](migrate-from-fisher.md)
