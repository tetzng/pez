# Command Reference

```text
pez [OPTIONS] <COMMAND>
```

This reference follows the current checkout and includes unreleased commands.
For published versions, see the [v0.7.0 reference](https://github.com/tetzng/pez/blob/v0.7.0/docs/commands.md)
or the [v0.6.0 reference](https://github.com/tetzng/pez/blob/v0.6.0/docs/commands.md).

Global options apply before or after the subcommand.

| Option | Meaning |
| --- | --- |
| `-v`, `--verbose` | Logs go to standard error at the info level by default. Use `-vv` for debug logs. |
| `-q`, `--quiet` | Hide debug and informational logs, even with `RUST_LOG` set. Keep warnings, errors, confirmation prompts and command output. Conflicts with `--verbose`. |
| `--jobs <N>` | Set the number of parallel jobs for explicit install clones, `upgrade`, `uninstall`, and `prune`. Must be at least 1. |
| `--no-hooks` | Skip pez hook scripts and events for this command, including in an activated fish shell. |
| `-h`, `--help` | Print help. |
| `-V`, `--version` | Print version. |

`PEZ_JOBS` provides the default job count when `--jobs` is not set. The fallback
is 4.

## init

```sh
pez init
```

Creates `pez.toml` in the config directory. The command fails if the file
already exists.

## config validate

```sh
pez config validate
```

Check `pez.toml` before installing. The command checks source syntax,
selectors and duplicate entries. It exits with an error if the file is
missing or invalid. It does not write files, read the lockfile, contact
remotes or require local plugin directories to exist.

When the TOML parser can locate an error, the message includes a one-based
line and column. Columns count characters, including each tab as one character.
For a plugin from GitHub, put the repository on the line after the header.

```toml
[[plugins]]
repo = "owner/plugin"
```

Run `pez config validate` again after editing. A field or selector can also
fail validation after parsing, when an exact location may be unavailable.

A valid configuration alone cannot establish that a revision exists,
a commit prefix is unique or an install will be free of file conflicts.

## lock

```sh
pez lock --check
```

Compare `pez.toml` with `pez-lock.toml` without writing files or accessing
the network. Both files must exist. Each configured plugin must have one
matching lock entry with the same name, repository, source and revision
selector. The check rejects extra entries, duplicate destinations and
invalid pins. See [older lockfiles](configuration.md#pez-locktoml) for
entries without a recorded selector.

If `pez-lock.toml` fails to parse, keep the original and restore a known-good
backup for the same configuration. Run `pez lock --check` before installing.
Do not guess a missing revision or checksum.

This check works before installing plugins. It cannot tell whether a
branch or tag has moved. Use `pez verify` to check installed bytes and
`pez list --outdated` to compare with upstream.

### Compare two lockfiles

```sh
pez lock diff before.toml pez-lock.toml
pez lock diff before.toml pez-lock.toml --format json
```

Compare two saved lockfiles offline. The first file is the baseline.
The command requires no active configuration, checkout or installed files.
A successful comparison exits with zero even when the files differ.

The report compares the lockfile version, then matches plugins by repository
ID. A different source for the same ID appears as a move. A different ID
appears as removal and addition. The output lists changed metadata fields
without printing source URLs. Row order and TOML formatting are ignored.

Within a plugin, a file move requires a disappearing path, a new path and
a matching SHA-256 unique in both versions. Ambiguous moves and files
without checksums at different paths appear as removals and additions.
A checksum change at the same path includes gaining or losing a recorded
checksum. Two missing checksums give no evidence about the file contents.

Use `--format json` for `from_version`, `to_version` and a `plugins` array
sorted by repository ID. Each entry includes the action, old and new
revisions (`from` and `to`), changed fields and file changes. File records
include the path, previous path for moves, and old and new SHA-256 values
when available. Use `pez verify` to check installed bytes separately.

### Migrate a legacy lockfile

```sh
pez lock migrate
pez lock migrate --apply
pez verify
pez lock --check
```

The first command previews the version change and counts files without a
checksum and Git entries without a recorded selector. Back up the original
lockfile before using `--apply`. Migration changes only the version number
from 1 to 2. Existing comments, checksums and unknown fields are preserved.
A version 2 file stays untouched. Missing, invalid and unsupported lockfiles
stop the command.

Migration does not read installed file contents, contact remotes or guess
selectors. A successful migration can leave checks failing. Follow the
[upgrade guide](upgrading.md) to review old files against trusted sources
and resolve missing selectors. Keep the original backup for rollback.

## history

```fish
PEZ_HISTORY=1 pez upgrade
pez history
pez history --format json
```

Set `PEZ_HISTORY=1` on an operation to save a private backup before an
install, upgrade, pin, unpin, uninstall, prune or migration. Set it in your environment
to record each of those commands. This is off by default because it saves
configuration bytes and installed files. The [snapshot](#snapshot) safety
checks apply. An incomplete or unverifiable installation can block a
recorded command. Dry runs and read-only commands do not create history.

With `PEZ_HISTORY=1`, a locked or offline install records a `repair`.
This backup can represent missing files. A subsequent rollback removes
only restored files when their recorded contents and permissions still
match. Changes to a Git checkout are outside this scope. Named snapshots
still require all tracked files to be present. A [managed replacement](#review-and-replace-managed-state)
always records a `restore` backup before changing files.

The report lists the latest operation first. Each row contains an ID,
creation time in Unix seconds (JSON only), command and outcome. Outcomes
are `success`, `unchanged`, `failed`, `partial` (failed with state changes)
or `incomplete` (no final record). A recorded operation covers pez state
and tracked files. It excludes Git checkout changes and hook side effects.
Use `snapshot create NAME --fisher` separately before a migration.

Each automatic backup is a full copy. By default, pez keeps at most ten
completed backups per setup and expires entries older than 30 days. Set
`PEZ_HISTORY_GENERATIONS` and `PEZ_HISTORY_DAYS` to positive whole numbers
to change either limit. For example, set both to `7` to keep at most seven
completed backups from the last seven days. The settings alone do not
enable history.

Cleanup runs after an automatic backup is finalized, including a mandatory
reverse backup. Lowering a limit can permanently discard older entries on
the next recorded command. Failed and unchanged attempts count too. Invalid
limits stop the operation before it creates a backup. Listing history still
works. Named snapshots, incomplete records and other setups are exempt.
Inspect incomplete operations before continuing. See [interrupted operations](configuration.md#interrupted-operations).

## rollback

```fish
pez rollback --dry-run
pez rollback --apply <ID>
```

Preview the last [recorded operation](#history) that changed pez state,
including a partially successful batch. Skipped attempts and failed
commands without changes do not hide the last change. If the next entry
is incomplete, rollback stops for manual review.

The preview lists files to restore, replace or remove. The saved bytes
must match the recorded backup. The current configuration, lockfile,
file hashes and permission modes must match the recorded result.
An untracked file at a path to restore also blocks rollback. The report
does not include changes to cached repositories or hook side effects.

Running `pez rollback` without arguments also previews the changes. Pass
the exact ID from that preview to `--apply`. pez rechecks the files,
records a new backup even if history is now disabled and restores the
previous state without running hooks. Review `pez status` and `pez verify`
afterward. The new backup lets you reverse the rollback by previewing
again and applying the new ID. Old IDs cannot select earlier operations.
Only use backups you trust. Restored startup scripts can run in future
fish sessions.

## snapshot

```fish
pez snapshot create before-update
pez snapshot list
pez snapshot list --format json
pez snapshot restore before-update --dry-run
pez snapshot restore before-update
```

Create a private, named copy of the current `pez.toml`, `pez-lock.toml`
and installed files tracked by the lockfile. Without `--fisher`, at least one
pez state file must exist. The command checks each installed file against its recorded SHA-256
and stops on missing, edited or unverified files, duplicate ownership or
symlinks. When a local source digest is present, pez checks it against
the lockfile entries when saving, comparing or restoring a snapshot.
Older entries can still use per-file checksums alone. Snapshot commands
never run hooks or fetch a repository.

Start the name with an ASCII letter or digit. Other characters can also
include hyphens or underscores. The prefix `auto-` is reserved. Existing
names cannot be reused. Listing shows only snapshots for the current
configuration and install directories. JSON includes the name, creation
time in Unix seconds (`created_at`) and file count (`files`).

Snapshots live under `.pez+snapshots` in the [pez data directory](configuration.md).
They contain the original bytes, including comments and local paths.
Keep that directory private and back it up before cleaning the cache.
Named snapshots remain until you remove them. They exclude Git checkouts
and plugin sources. Shell files outside the lockfile are excluded by default.

Use `pez snapshot create before-migration --fisher` to include `config.fish`
when present, `fish_plugins`, `fisher_records` and the listed assets.
This also works before initializing pez. It requires a Fisher 5 inventory
and the normal runtime fish directory as the install target. A missing
asset or a record outside that target stops the backup. Fisher-only
assets are saved as they are, including local edits. The backup can contain
secrets and executable shell code. See the [migration guide](migrate-from-fisher.md).

### Compare named snapshots

```sh
pez snapshot diff before-update after-update
pez snapshot diff before-update after-update --format json
```

Compare two named snapshots of this setup, in order, after verifying the
saved files. The report lists plugin revisions and changed relative paths,
including added and removed files. It distinguishes content changes from
permission changes. It reads neither the live configuration nor the
installed file contents and does not contact remotes or run shell code.
A difference is a successful result. An invalid snapshot stops comparison.

JSON includes `from` and `to` snapshot names, a `plugins` array with the
same revision and asset changes as [lock diff](#compare-two-lockfiles),
and a `files` array for saved paths, including configuration and any
Fisher files. Each path has an `action`, `content_changed` and `mode_changed`.
An addition or removal counts as a content change. The report omits file
contents and source URLs. File names can still be sensitive.

### Restore missing files

Use `--dry-run` first. pez checks the setup, every saved file and the
asset hashes from the saved lockfile before restoring anything. It skips
identical files and stops on any changed or unsafe path. Always inspect
and back up edits separately. The command stages missing files and
creates them without replacing existing paths.

Use only your own trusted snapshots. Checksums detect damaged bytes but
cannot authenticate the snapshot. No plugins are executed or downloaded.
fish can load a restored `conf.d` script at startup. Run `pez verify` and
`pez status` afterward. Git checkouts and extra files are left alone, so
you may need to resolve cache differences separately.

### Review and replace managed state

```sh
pez snapshot restore before-update --replace-managed
pez snapshot restore before-update --replace-managed --apply <ID>
```

Use this opt-in mode to return to an earlier set of pez plugins. The first
command prints a plan without writing. Review every path. It can **replace
the entire configuration and lockfile**, including comments, restore missing
assets, replace verified assets and remove files tracked only by the current
lockfile. Back up config edits separately. An edited plugin file or an
untracked file in the way stops the operation. Unrelated files stay in place.

Both setups must have a matching `pez.toml` and `pez-lock.toml`. This mode
excludes Fisher snapshots. A change to the saved or current state invalidates
the plan ID. Run the preview again to obtain a new ID. `--dry-run` cannot
be combined with `--apply`.

Applying the reviewed plan first saves a reverse backup even with history
off. Use [rollback](#rollback) to undo the replacement. As with missing-file
restoration, Git checkouts and plugin sources stay untouched. Review
`pez status` and `pez verify` before reloading fish.

## plan

```sh
pez plan
pez plan --format json
pez plan --json
```

Compare `pez.toml` with the installed plugins and review file changes before
editing your fish environment. The command needs a config file and can
contact Git remotes. It uses temporary checkouts and never writes managed
files, runs hooks, prompts or applies a plan.

- New plugins follow [install preview](#preview-an-install) rules.
- Installed local plugins follow `upgrade --include-local`. Unchanged
  sources show `skip`, changed files show `upgrade` and empty sources
  block the plan. Use `install --locked` to restore missing copies.
- Cached remote plugins follow [upgrade preview](#preview-an-upgrade) rules.
  For a missing checkout, the install preview takes priority.
- Lock entries outside the config follow `install --prune` rules. A missing
  cache skips removal. To review a forced removal explicitly, run
  `pez uninstall --force --dry-run owner/plugin`.

Each plugin lists its proposed action and any affected files. The text
report includes totals by plugin and file action. Both JSON forms produce
the same [report](#preview-removals) with `operation` set to `plan`.
Resolve blocked items before continuing. Use the individual install,
upgrade or removal commands for the changes you reviewed. Those commands
repeat their own checks and can resolve different revisions for moving refs.

## sync

```sh
pez sync
pez sync --format json
pez sync --apply
pez sync --prune
pez sync --locked
pez sync --offline --apply
```

Preview configured installs, upgrades and local refreshes. The default
is `--dry-run`. `--json` and `--format json` are preview options. The
[plan](#plan) rules apply. Sync can contact remotes and keeps unconfigured
plugins by default.

Use `--prune` to preview removals too. After reviewing the list, use
`pez sync --prune --apply` to remove the selected plugins only after
installs and upgrades succeed. Empty configurations still require
confirmation. Local sources and missing caches are skipped. Pruning
cannot be combined with locked or offline restoration.

Review the proposed files and revisions. `--apply` builds a fresh plan
under the operation lock. A blocked item stops the batch before any managed
files change. A branch or version can move between runs. During application,
pez checks each remote upgrade against the revision in that run's plan.
If a later upgrade fails, earlier successful changes remain. Check
`pez status` and preview again before retrying.

Use `--locked` for [locked restoration](#install) with a matching config
and lockfile. Add `--apply` to restore missing files without updating the
lockfile. `--offline` (also `--frozen`) restricts restoration to local
sources and existing caches.

Sync runs no hooks and leaves the current fish session alone. Review
startup files before opening a new shell. Use the individual commands
when a plugin requires install or update events.

## install

```sh
pez install [OPTIONS] [PLUGINS]...
```

Installs plugins from CLI targets or, when no targets are provided, from
`pez.toml`.

Accepted CLI targets:

- `owner/repo[@ref]`
- `host/owner/repo[@ref]`
- `git.sr.ht/~owner/repo[@ref]` for SourceHut
- `gitlab.com/group/subgroup/repo[@ref]` with the full namespace
- `owner/repo//plugins/fish[@ref]` for a [subdirectory](configuration.md#plugin-subdirectories)
- Full Git URLs such as `https://example.com/owner/repo.git`
- Local paths beginning with `/`, `~/`, `./`, or `../`

Options:

| Option | Meaning |
| --- | --- |
| `-f`, `--force` | Reinstall even when the plugin already exists. |
| `--stdin` | Read one explicit plugin target per line. Cannot be combined with positional targets, pruning or locked and offline restores. |
| `--dry-run` | Preview installs, replacements, obsolete paths and conflicts without modifying managed files. |
| `--format json` | Print the dry run as JSON. Requires `--dry-run`. |
| `--locked` | Restore missing files at locked revisions. Requires a matching config and lockfile. Incompatible with plugin arguments, `--force` and `--prune`. |
| `-p`, `--prune` | After a config-driven install, remove lockfile entries no longer listed in `pez.toml`. Cannot be used with explicit plugin targets. |
| `--offline`, `--frozen` | Restore using local sources and existing Git caches only. Implies `--locked`. |

Use a reviewed list with one target per line. Spaces inside a path are
literal. Blank lines and lines starting with `#` are ignored. Input is never
evaluated as shell code. Empty input or an invalid target aborts the
install without falling back to `pez.toml`.

```sh
pez install --stdin --dry-run < plugins.txt
pez install --stdin < plugins.txt
```

The stderr summary counts each repository and action once. For explicit
targets, adding an entry to `pez.toml` is a separate `configure` action.
`install` covers new files and reinstalls. A checkout skipped because a
cache exists has reason `existing_cache`. A file conflict blocks the batch.
Prepared entries count as applied only after state is saved.

Locked and offline installs use `restore`. Already verified entries are
`unchanged`. With `--prune`, removals appear separately so a later error
still leaves the successful install visible.

### Execution reports

```sh
pez install --json
pez upgrade --json owner/plugin
pez uninstall --dry-run --json owner/plugin
pez prune --dry-run --json
```

For `install`, `upgrade`, `uninstall` and `prune`, **`--json` alone runs
the command**. Add `--dry-run` for a preview. The preview has the same
format as `--dry-run --format json`. Using `--format json` alone still
fails before making changes.

An actual run writes one JSON object to stdout, including when some actions
fail. Read the exit code and `success` before using the results. Diagnostics,
confirmation prompts and hook output go to stderr.

- `operation` identifies the command. `success` tracks its exit status.
- `summary` counts `applied`, `unchanged`, `skipped`, `blocked` and `failed`
  actions. Skipped work alone can still produce a successful exit.
- `results` contains one entry per `repo` and `action`, sorted by those keys.
  Each entry has a `status` and a short `reason` or `null`. A command can
  fail before identifying any plugins. In that case the list is empty.

Usage errors and startup failures can exit before a report is available.
Reload an older [fish wrapper](#activate) with `pez activate fish | source`
to receive JSON and installation events together.

### Preview an install

```sh
pez install --dry-run owner/plugin
pez install --dry-run --format json
pez install --dry-run --force owner/plugin
```

The preview uses the same source selection and destination checks as an
install. It lists the owner of each proposed change and marks files under
`conf.d`. Files can be added, replaced or removed. A cached plugin can be
skipped unless you pass `--force`. A conflict or unavailable source exits
unsuccessfully. No changes are applied, even to unblocked plugins.

Remote previews can download code into temporary directories. They leave
the existing Git cache, configuration, lockfile and fish files unchanged
and run no hooks. The next real install repeats the checks. A moving ref
can change in the meantime. Pin the reviewed commit for reproducible results.

The [JSON report](#preview-removals) uses `install`, `reinstall`, `skip` and
`blocked` actions. The `from` and `to` fields give the old and proposed
commit IDs, `local` for a local source or `null` when unavailable.

You can also preview a restore or a prune.

```sh
pez install --locked --dry-run
pez install --frozen --dry-run --format json
pez install --prune --dry-run
```

A locked preview reports only missing files and any required cache download
as `restore`. It verifies pinned sources and checksums. With `--offline` or
`--frozen` it never downloads anything. Missing caches block offline restores.

A pruning preview includes obsolete plugins as `remove` or `skip`. A missing
cache skips removal unless `--force` was supplied. The preview never prompts.
JSON sets `requires_confirmation` when the real command would ask before
pruning the entire lockfile.

### Restore from the lockfile

```sh
pez lock --check
pez install --locked
pez verify
```

Use a trusted lockfile and config. A missing Git cache is cloned at the
recorded commit. An existing checkout must have the recorded origin and
commit. Local paths must still be available. Every source must provide
exactly the recorded fish assets with matching checksums. Older entries
without checksums require [manual review](upgrading.md).

pez checks all plugins before copying missing files. It leaves verified
files in place and refuses to overwrite local edits. It never rewrites
either state file or runs plugin hooks in this mode. The directories
must be writable for locking, recovery and cache creation. Review
`conf.d` before starting a new shell. Fish may load those scripts at
startup.

For an offline restore, run `pez install --offline`. This mode always
requires a matching lockfile and skips cloning and fetching. Each Git
checkout must already be present at its recorded commit. A missing or
mismatched checkout stops the restore. Local paths must be accessible.
Use a local filesystem for disconnected operation.

`pez install --frozen` and `pez install --locked --offline` have the same
behavior. To prepare for a disconnected session, run `pez install --locked`
while online and retain the cache as well as both state files.

### Plugin selectors

Selector syntax for shorthand and host-prefixed targets:

| Selector | Meaning |
| --- | --- |
| `owner/repo@v3` | Version selector. Branches are preferred over tags with the same name. |
| `owner/repo@branch:main` | Branch selector. |
| `owner/repo@tag:v1.2.3` | Tag selector. |
| `owner/repo@commit:<sha>` | Commit selector. |
| `owner/repo@latest` | Remote default branch. |

Full URLs are treated literally and are not split on `@ref`. Use `pez.toml` to
pin URL sources. Omit credentials, queries and fragments. See
[URL rules and existing lockfiles](configuration.md#peztoml).

Install behavior:

- CLI targets are appended to `pez.toml` if they are not already present.
- CLI relative paths and `~/` paths are normalized before they are saved.
- Explicit remote targets clone concurrently, bounded by `--jobs` or `PEZ_JOBS`.
- Config-driven installs run sequentially.
- Both install modes check the entire batch before copying files. A conflict
  stops the install and reports the affected path. Resolve the conflict and
  run the same command again.
- pez records a SHA-256 hash for each copied file. A plugin can replace its
  own files if their hashes still match. Reinstalling also removes unchanged
  files the plugin no longer provides, including renamed `conf.d` hooks.
  Even with `--force`, pez refuses to
  overwrite modified or unverified files, unmanaged files, paths owned by
  another plugin, or symlinks within the destination tree. See [verify](#verify).

## dev

```fish
cd ~/src/my-plugin
pez dev . --dry-run
pez dev .
pez verify
```

Use `pez dev PATH` to register one local plugin and refresh its installed
copies after editing the source. The path can be absolute, relative or start
with `~/`. Even `owner/repo` names a directory relative to the current one.
The directory must contain [supported files](configuration.md#copy-rules). A Git
repository is optional.

The first run adds an absolute path to `pez.toml` and records the copies
under `local/<directory-name>` in `pez-lock.toml`. Edit the source and rerun
`pez dev .` to copy changes and remove obsolete files. There are no live links
or background updates. The usual [install protections](#plugin-selectors) apply.
A different source with the same ID or a custom configured name blocks the
command. Use `pez install --no-hooks` to install the full configuration with
custom names.

The command skips hooks and events, including in an activated shell.
Review startup code before opening a new fish session. Use `--dry-run --json`
or `--dry-run --format json` to preview changes. Use `--json` to apply them
and read the [execution report](#execution-reports). Reports and optional
[history](#history) record an install.

To remove the copies and configuration entry, run
`pez uninstall --no-hooks --force local/my-plugin`. Local plugins have no
Git cache, so removal needs `--force`. The source directory stays in place.

## uninstall

Use `--json` for an [execution report](#execution-reports).
By default, after an actual uninstall or [prune](#prune), stderr lists the outcome of
each removal and totals for the batch. A removal counts as `applied` after
the state is saved. A missing cache can leave an uninstall `blocked` or a
prune `skipped`. Staging and persistence errors can leave work `failed`.
Inspect the summary even on a nonzero exit. Other removals may have
succeeded. Use `--quiet` to hide this summary.

```sh
pez uninstall [OPTIONS] [PLUGINS]...
```

Removes plugin files recorded in `pez-lock.toml`, removes the cached repository
when present, and removes the matching entry from `pez.toml`.

Local path plugins have no Git cache. Use `pez uninstall --force local/my-plugin`
to remove the managed copies and configuration entry. Uninstall and prune
leave the source and any unrelated files in place, even if the plugin
lives at `PEZ_DATA_DIR/local/my-plugin`.

When you name several plugins, pez saves the successful removals together in
`pez.toml` and `pez-lock.toml`. It then deletes the staged files and cached
repositories in parallel, up to the job limit. If a plugin fails to uninstall,
pez keeps its entry and exits with an error after processing the other plugins.
pez refuses to stage a cache that contains another installed plugin's cache
or sits inside one.
Modified or unverified files block removal even with `--force`. Run
[`pez verify`](#verify) to inspect them.

Options:

| Option | Meaning |
| --- | --- |
| `-f`, `--force` | Remove recorded files even if the cached repository is missing. |
| `--stdin` | Read plugin repos from standard input, one per line. Blank lines and comments are ignored. |
| `--dry-run` | Check the selected removals without writing files or running hooks. |
| `--format json` | Print the dry run as a JSON object. Requires `--dry-run`. |

Example:

```sh
printf "owner/a\nowner/b\n" | pez uninstall --stdin
```

### Preview removals

```sh
pez uninstall --dry-run owner/plugin
pez uninstall --dry-run --format json owner/plugin
```

A preview lists each repository, the files and cache directory to remove
and the state files that would change. It marks files under `conf.d` as
startup files. Missing files are omitted. The same checks for ownership,
local edits, unsafe paths and missing caches run again during removal.

JSON contains an `operation`, a `requires_confirmation` flag and an ordered
`changes` array. Each entry has
a `repo`, an `action` (`remove` or `blocked`), booleans for `config` and
`lockfile`, a nullable `cache` path and a `files` array with `path`, `action`
and `startup`. A blocked entry includes a `reason` such as `not_installed`,
`file_conflict`, `missing_cache` or `cache_conflict`, and human-readable
`details`. Any blocked entry causes a nonzero exit after the report.

A preview takes no write lock. File permissions, concurrent changes and
other runtime failures can affect the subsequent command.

## pin

```sh
pez list --filter unpinned
pez pin --dry-run owner/plugin
pez pin owner/plugin
pez lock --check
```

Pin one installed Git plugin to the full commit ID in the lockfile.
Review the ID against a trusted source first. The command works offline and
checks the configured source, selector, cache origin and HEAD, and recorded
file hashes. It refuses local paths, missing files and unverified edits.

Use `--dry-run` to perform these checks and print the ID without writing.
Applying the pin updates `pez.toml` and `pez-lock.toml` together. It leaves
the checkout and installed files in place and runs no hooks. Repeating
the same pin is safe.

## unpin

```sh
pez unpin --dry-run owner/plugin
pez unpin owner/plugin
pez upgrade --dry-run owner/plugin
```

Restore the branch, tag, version or default branch recorded by `pez pin`.
This uses the same offline checks as [pin](#pin). It updates both state
files and keeps the installed revision. Review the restored policy with
`--dry-run` and preview a separate upgrade before changing plugin files.

For a manual commit pin or a lockfile without the previous policy, the
command stops. Use `pez unpin --default-branch owner/plugin` only if you
want to track the remote default branch. This explicit choice overrides
any recorded selector.

## upgrade

```sh
pez upgrade [PLUGINS]...
pez upgrade --dry-run [--format json] [PLUGINS]...
```

Updates remote plugins. With no arguments, upgrades plugins listed in
`pez.toml`. With arguments, upgrades the named installed repositories. If
an installed plugin is missing from `pez.toml`, pez restores its source,
name and recorded selector from the lockfile. An unknown repository fails
without adding it to the config. Use `pez install` to add a new plugin.

Rules:

- Local path plugins are skipped by default. Pass `--include-local` to
  refresh copies from the existing source directories. The flag also
  works with `--dry-run` and `pez diff`. It never pulls Git changes into
  local sources. A missing directory, symlink at the source root or a
  source with no installable files blocks a refresh. Unchanged source
  files trigger no hooks. Use `pez install --locked` for missing copies.
- Both `list --outdated` and `upgrade` check the cached checkout and its
  origin against the lockfile before contacting the remote. Upgrades
  also require the configured source to agree and the checkout to be at
  the locked commit. Run `pez status` to inspect a mismatch.
- `version`, `branch`, `tag`, and `commit` selectors in `pez.toml` are
  respected.
- To switch from one recorded tag to another, change `tag` in `pez.toml`
  (for example, from `v1` to `v2`). Review `pez outdated` and `pez diff`,
  then run `pez upgrade owner/plugin`. The same steps work for a downgrade.
- If the same tag now points to a different commit, or the lockfile has
  no previous tag to compare, `upgrade` stops on a commit change.
  `list --outdated --format json` shows both IDs. Verify the new commit with
  the maintainer.
  To accept it, replace `tag` with `commit` and the verified full ID in
  `pez.toml`, then run `pez upgrade` again. A forced reinstall resolves
  the configured source afresh, so review the tag before using `--force`.
- Plugins without selectors update to the latest commit on the remote default
  branch.
- pez resolves remote revisions in parallel, up to the job limit. It applies
  file and lockfile changes one plugin at a time.
- pez refuses to replace or remove modified or unverified files. See
  [verify](#verify) for recovery.
- If an upgrade fails, pez keeps successful upgrades and exits with an error
  after processing the other plugins.

Use `--json` for an [execution report](#execution-reports).
The default stderr summary counts actions per repository. `configure` records a
restored entry separately, even if a later upgrade is blocked. An upgrade
is `applied` when the installed revision or recorded selector changes,
`unchanged` if both already match, or `skipped` for a local plugin or
missing cache. Selection problems are `blocked` and errors applying an
update are `failed`. A skipped cache can require a reinstall.

### Preview an upgrade

```sh
pez upgrade --dry-run
pez upgrade --dry-run --format json owner/plugin
pez upgrade --include-local --dry-run local/demo
```

The preview uses the current configuration, lockfile and cached origin.
It can contact the remote to resolve the selected revision. New objects,
references and the candidate checkout stay in a temporary repository.
It never updates managed files, runs hooks or saves configuration changes.

The [JSON report](#preview-removals) uses `upgrade`, `selector` (only the
recorded selector changes), `skip` and `blocked`. Each update includes
the installed and proposed commits in `from` and `to`, the cache path
and file operations. Local updates show `local` for both revisions and
omit the cache path. A `selection` error can indicate a missing plugin,
a mismatched checkout or an unavailable revision. A `file_conflict`
blocks unsafe replacements. The real command repeats the checks.
Pin the reviewed commit in `pez.toml` to avoid a moving target.

## diff

```sh
pez diff owner/plugin
pez diff --conf-d
pez diff --stat --conf-d owner/plugin
pez diff --install --conf-d
pez diff --include-local local/demo
pez diff --functions owner/plugin
```

Use `--install` to review the files a configured install would copy, even
before the first lockfile exists. Add `--conf-d` to read startup code without
running it. The install preview includes local sources and skips cached
plugins just like `pez install`. An optional repository ID selects a
configured plugin. Run the full preview to check for conflicts across
all candidates. Review the selected commit before installing.

By default, review the proposed Git upgrade without applying it. With no
arguments, pez checks configured plugins. Local paths and up-to-date
plugins follow the same skip rules as `upgrade`. Both modes can contact
remotes and use temporary checkouts. Neither sources candidate files.

The heading shows the previous revision or `new` and the candidate
revision. Local sources use `local` in place of a Git commit. The patch
covers only the assets pez would install, replace or remove. Missing files
appear as additions. Files with identical bytes are omitted. Binary files
are identified without printing their contents. Unsafe, modified and
unverified installed files block the comparison. Use `pez verify` to
inspect those paths first.

- `--conf-d` restricts the output to startup files.
- `--stat` reports line additions and deletions per file without printing
  the code. Both options can be combined.
- `--functions` lists removed (`-`) and added (`+`) public function
  declarations per plugin. It compares literal names across `functions`
  and `conf.d`, ignores names beginning with `_` and omits function bodies.
  Moving a function between files within one plugin leaves its name unchanged.
  Use `--conf-d` to limit the comparison to startup files. This mode requires
  UTF-8 fish text up to 1 MiB per file and conflicts with `--stat`.
  Static inspection can miss generated functions and report declarations
  inside branches that never run.

This output is for review. Control characters are escaped for display.
To keep a moving branch or tag from selecting a different commit later,
set `commit` in `pez.toml` to the reviewed ID before installing or upgrading.

## status

```sh
pez status
pez status --format json
pez status --strict --format json
```

Inspect plugins without fetching, writing files or running hooks. The table
includes every configured or locked repository, sorted by repository ID.

- **lock** shows `matched`, `drift`, `missing` (configured only) or `extra`
  (locked only). Run [`pez lock --check`](#lock) for the first mismatch.
- **cache** compares the checkout origin and HEAD with the lockfile. Local
  sources show `local` because they do not use a Git cache. This check does
  not read the contents of local plugin sources or detect dirty checkouts.
- **files** counts verified, missing, modified, unverified and unsafe files.
  `none` means the lock entry has no assets. Run [`pez verify`](#verify)
  for individual paths. A dash means there is no lock entry to inspect.

Missing state files and pending recovery are reported separately. Invalid
state files or ambiguous ownership stop the report. Like other read-only
commands, status can see an operation in progress.

With `--format json`, stdout contains one object. For example, a healthy
local plugin with one installed file produces

```json
{
  "config_present": true,
  "lockfile_present": true,
  "recovery_clear": true,
  "plugins": [
    {
      "repo": "local/example",
      "lock": "matched",
      "cache": "local",
      "files": { "verified": 1 }
    }
  ]
}
```

The cache values are `local`, `ready`, `missing`, `origin_mismatch`,
`revision_mismatch`, `invalid` and `unsafe`. File counts omit zeroes. Without
a lock entry, both `cache` and `files` are `null`. An empty object for
`files` means the entry tracks no files.

`--strict` prints the same report, then exits unsuccessfully unless both
state files exist, recovery is clear and each plugin matches the lock,
has a ready cache or a local source, and tracks at least one file with
all files verified. Two valid empty plugin lists pass. Errors that prevent
building a report always exit unsuccessfully with a diagnostic on stderr.

## list

```sh
pez list [OPTIONS]
```

Shows plugins recorded in `pez-lock.toml`.

Options:

| Option | Values | Meaning |
| --- | --- | --- |
| `--format` | `plain`, `table`, `json` | Output format. |
| `--outdated` | | Compare remote plugins with their latest selected revision. |
| `--filter` | `all`, `local`, `remote`, `unpinned` | Filter by source or pin status. |
| `--regex` | `PATTERN` | Match the installed name or full plugin ID using a Rust regular expression. |

```sh
pez list --regex '^owner/'
pez list --filter local --regex '(?i)theme$' --format json
```

Matching is case-sensitive by default and ignores source URLs and paths.
Only matching plugins are checked against remotes with `--outdated`. Invalid
patterns exit with an error.

Run `pez list --filter unpinned` to find installed Git plugins without a
matching full commit pin in `pez.toml`. Branches, tags, versions and short
commit prefixes appear in this list, as do missing or inconsistent entries.
Local paths are excluded. An invalid configuration stops the check.
It works offline unless you also pass `--outdated`. A full pin identifies
a revision. Use `pez verify` to check the installed files.

Output fields:

- Normal table/json: `name`, `repo`, `source`, `selector`, `commit`
- Outdated table/json: `name`, `repo`, `source`, `current`, `latest`

With `--format json`, a successful command writes one array to standard output.
The array is empty (`[]`) if the lockfile is missing, contains no plugins, or
no plugins match `--filter`, `--regex` or `--outdated`. If pez cannot read or validate
`pez-lock.toml`, all formats exit with a nonzero status and print the error
to standard error.

`list --outdated` also exits with an error if the configuration is invalid,
a required cache is missing or a revision cannot be resolved. It names the
failed comparison on standard error and leaves standard output empty. It
never substitutes the default branch for an explicit branch, tag or commit.

## info

```sh
pez info owner/repo
pez info gitlab.com/owner/repo --format json
pez info local/my-plugin
```

Pass an installed ID from `pez list`. The report shows the name, source,
recorded revision and target directory. It describes the files in
`pez-lock.toml` and checks their current status. It works offline, even if
`pez.toml`, the Git checkout or the original local directory is missing.

Use `--format json` to read one object. The report includes these fields.

- `repo`, `name` and `source` identify the plugin. Unsafe Git URLs appear as
  `[redacted]`. Local paths and repository names can still be private.
- `selector` is the recorded tracking policy, such as `tag:v2` or
  `origin/HEAD`. `pinned_from` gives the policy saved by `pez pin`.
  Unrecorded policies are `null`. Use [status](#status) to compare the
  installed plugin with your current configuration.
- `commit` is the recorded Git ID, `local` for a local copy, or `null`
  for an unrecognized revision. `source_sha256` is the recorded local
  asset digest when available.
- `description` summarizes recorded files by type. pez does not fetch
  repository descriptions or run plugin code.
- `files` lists paths relative to `target_dir`, sorted by path. Each
  `status` is `verified`, `missing`, `modified`, `unverified` or `unsafe`.

An unknown ID or invalid lockfile stops the command. File problems appear
in the report. Use [verify](#verify) when they should cause a nonzero exit.

## outdated

```sh
pez outdated
pez outdated --format json
```

Check each installed plugin and keep the other results if a comparison
fails. Use `pez list --outdated` for just the changed revisions. Both commands
use the configured selector, or the recorded selector when the configuration
entry is absent. They can fetch Git refs into the cache. They leave the
checkout, installed files, configuration and lockfile unchanged.

`--format json` writes an array with `repo`, `selector`, `current`, `latest`,
`status` and `reason`. Unavailable values are `null`. An empty setup returns
`[]`. Invalid state can stop the command before any checks run.

| Status | Meaning |
| --- | --- |
| `current` | The selected revision and selector match the lock. |
| `available` | The revision differs, or only the selector changed (`selector_changed`). Review with `pez diff` before upgrading. |
| `skipped` | A local plugin needs no remote check (`local_source`). For `missing_cache`, restore the cache before retrying. |
| `blocked` | The source or cache failed validation, or a tag changed commits without an explicit switch between tags (`tag_changed`). Review both IDs before changing a pin. |
| `failed` | The requested revision was not found (`missing_ref`) or another fetch or lookup error occurred (`resolution_failed`). |

An available update or a local plugin is a successful check. Missing caches,
blocked updates and failed checks cause a nonzero exit after the report.
This command only checks revisions. File conflicts can still prevent an upgrade.

## prune

Actual runs include a [removal summary](#uninstall), even when some caches
are missing. Use `--json` for an [execution report](#execution-reports).

```sh
pez prune [OPTIONS]
pez prune --dry-run --format json
```

Removes plugins that exist in `pez-lock.toml` but are no longer listed in
`pez.toml`.

Options:

| Option | Meaning |
| --- | --- |
| `-f`, `--force` | Remove recorded files even if the cached repository is missing. |
| `--dry-run` | Print the removal plan on standard output. |
| `--format json` | Print the dry run as JSON using the same plan format as `install --prune`. |
| `-y`, `--yes` | Confirm prompts. |

When `plugins` is missing or set to `[]`, both `pez prune` and
`pez install --prune` ask before removing any installed plugins. Enter
`y` to continue. An empty reply or end of input cancels removal.
`--force` only allows removal when a cached repository is missing.
Modified or unverified files still block removal. The preview runs the same
file and path checks before listing removals. See [verify](#verify).
A missing cache without `--force` produces a `skip`. This includes
[local path plugins](#uninstall), even if a directory matches their ID in
the cache tree. A `blocked` entry prevents the batch from starting and makes
the preview exit unsuccessfully.
The JSON field `requires_confirmation` indicates whether the real command
would ask before pruning everything.
Use `pez prune --dry-run` to preview or `pez prune --yes` to confirm
in a script.

## verify

```sh
pez verify [--format json] [--record-unverified]
```

Compares each installed file with its SHA-256 hash in `pez-lock.toml`.
The check runs locally and leaves files unchanged by default. Trust the
lockfile before you rely on the result. A matching hash cannot establish
who wrote the plugin or whether its code is safe to run.

Before checking or recording hashes, pez rejects duplicate repositories,
overlapping cache paths and duplicate file destinations in the lockfile.
The default report shows the status, repository, and path of each file.
`--format json` writes an array of objects with `status`, `repo`, and `path`
to standard output. The `unsafe` status also includes `details`.

| Status | Meaning |
| --- | --- |
| `verified` | The file matches its recorded hash. |
| `unverified` | The file exists, but the lockfile has no hash for it. |
| `modified` | The contents differ from the recorded hash. |
| `missing` | The tracked file is absent. |
| `unsafe` | pez cannot safely read the file. This includes symlinks within the target directory and non-regular files. |
| `recorded` | This run saved the first hash for the file. |

Both formats exit with a nonzero status if any file remains unverified,
modified, missing, or unsafe. A missing or invalid lockfile also fails the
command.

Back up local edits outside the install directory. Restore changed or missing
files from a trusted copy of the recorded revision. Resolve unsafe paths
before you run `pez verify` again.

For older lockfiles, compare **every** unverified file with a trusted copy
first. Only then run `pez verify --record-unverified`. This trusts the current
bytes and lets pez replace or remove those files later. The command adds
only missing hashes. If any file is modified, missing, or unsafe, it leaves
the entire lockfile unchanged.

## doctor

```sh
pez doctor [--plugin owner/plugin] [--format json] [--strict]
pez doctor --report [--plugin owner/plugin] [--strict]
pez doctor --fix [--apply] [--format json]
```

Checks setup state and reports common problems.

For both `pez.toml` and `pez-lock.toml`, a missing file triggers a warning.
An unreadable or invalid file triggers an error. For TOML errors, the detailed
checks include the location when available and a recovery hint. They omit
the input line and its values. If both files load, the
`config_lock` check warns about the first mismatch found by `pez lock --check`.
The `activate_configured` check looks for a `pez activate fish | source`
pipeline in `config.fish` without executing it. The `event_hook_readiness`
check reports whether a matching fish wrapper invoked this command. It warns
for a version mismatch, or when neither startup configuration nor a live
wrapper is detected. A configured but unconfirmed shell still passes strict
diagnostics for scripts. Use `pez activate fish --check` to require a live wrapper.

Other checks cover fish directories, install layout, missing
target files, duplicate destinations and theme assets. Only remote plugins
require cached repositories.
When the fish startup directory contains [Fisher 5 records](https://github.com/jorgebucaran/fisher/blob/5.0.0/functions/fisher.fish),
`fisher_files` warns about paths in the install target listed by both
managers, including files under a directory claimed by Fisher. It reports
missing or nonregular files and counts outside paths without inspecting
them. An empty or unreadable inventory also raises a warning. If a nonempty
`fish_plugins` exists without records, ownership is unknown. This can
happen on a new machine or with Fisher 4. The check never runs Fisher or
reads universal variables. See the [migration guide](migrate-from-fisher.md).

The `repos` check compares the checkout origin and HEAD with each lock
entry without fetching. Missing checkouts and mismatches cause warnings.
Unreadable, invalid or unsafe checkouts cause errors. The report omits
remote URLs. A matching HEAD alone cannot detect edits to cached files.
The `file_integrity` check warns about entries without tracked files and
missing or unverified files. It reports modified or unsafe files as errors.
Use [`pez verify`](#verify) for a report on each file.

Use `--format json` to write an array of checks to standard output. Each check
has a `name`, a `status` (`ok`, `warn`, or `error`), and `details`.

By default, a completed report exits successfully even when it lists problems.
With `--strict`, pez prints the same report and then exits with a nonzero status
if any check reports a warning or error.

### Check a single plugin

```sh
pez doctor --plugin owner/plugin --strict
pez doctor --plugin local/example --format json
```

Use a repository ID from `pez list`, including its host when present.
`--plugin` limits configuration drift, cache, integrity and theme checks to
that plugin. It still checks other lock entries for overlapping cache paths
and shared destinations. Fisher ownership checks include claims on a
directory containing a selected file. Other plugins' missing files and
cache errors do not affect this result.

File parsing, recovery state, fish startup, install layout and unreadable
Fisher records still matter for the whole setup. A plugin in only one state
file raises a warning. If neither file identifies the plugin, the command
prints a diagnostic and exits unsuccessfully even without `--strict`.

You can combine `--plugin` with `--report`. The shared report omits the
repository ID. Repairs affect the entire setup, so `--plugin` conflicts
with `--fix`.

### Share a diagnostic summary

Run `pez doctor --report` to print a JSON object with `schema_version` (1),
`pez_version`, `os`, `arch` and `checks`. Each check includes only its fixed
name and status. This omits paths, plugin names, URLs, commits, environment
values and free-form errors. Review the output before sharing it. The
platform and the presence of optional checks can still reveal setup details.

The report disables tracing even with `RUST_LOG` set. Share only standard
output. The usual `--strict` exit rules still apply. The report cannot be
combined with repairs. Use `pez doctor --format json` locally for the full
details and keep that output private.

### Repair missing files offline

Run `pez doctor --fix` to preview missing file repairs. With `--format json`
the preview uses the [install plan](#install) format. Review every proposed
path, especially startup files. The preview never runs hooks or writes
a backup.

`pez doctor --fix --apply` saves a [repair backup](#history) even when
history is disabled, rechecks the inputs and restores missing files using
the same checks as `pez install --frozen`. Edited files, unknown hashes,
a missing remote cache or a source mismatch stop the repair. The command
does not fetch repositories, run hooks or change the configuration or lockfile.
It prints the normal doctor report afterward. Check any remaining warnings
with `pez doctor --strict` separately. Use [rollback](#rollback) to undo the
recorded changes.

## conflicts

```fish
pez conflicts
pez conflicts --format json --strict
```

Check the install target without fetching plugins, running fish or writing
files. This checks all destinations in `pez-lock.toml` (even missing files)
and the installable files of local plugins in `pez.toml`. Remote plugins
use the locked file list. Use [plan](#plan) to review upstream changes and
[verify](#verify) to check for edits.

The report groups repositories by target path using the target's case
rules. A path can have several findings.

| Kind | What to check |
| --- | --- |
| `shared` | Several file claims, including duplicate lock entries |
| `directory` | A plugin file blocks a directory another asset needs |
| `unmanaged` | A local plugin would replace an existing untracked file |
| `unsafe` | A symlink, inaccessible path or unexpected file type |
| `fisher` | Fisher records also claim the path or a required directory |

The JSON report lists path findings in `conflicts` with `kind`, `path` and
`repos`. A separate `duplicate_functions` list shows literal function names
declared by multiple plugins in different files. Each provider includes its
repository, path and first matching line. Filename hints and shared command
completions do not count as duplicate functions.

- `installed` checks the actual tracked files, including local edits.
- `candidate` substitutes the available local plugin sources for their
  installed copies and keeps the remaining installed files. Only findings
  that differ from the installed view are repeated here.

The [static scan limits](#why) apply. A missing installed file retains its
path claim but contributes no declarations. Repositories with ambiguous
ownership, unreadable scripts, potentially dynamic definitions, unavailable
or changed sources, or remotes without lock entries appear in `unchecked`.
The same applies to `fisher` when a plugin list has no inventory or the
records are incomplete, unsafe or outside the target.
Review [Fisher ownership](migrate-from-fisher.md)
before removing either manager. `--strict` exits unsuccessfully after
printing the report if any of the three lists has entries.

### Compare a shared file

```fish
pez conflicts --diff functions/fish_prompt.fish
```

Choose one `shared` path from the report, relative to the fish target or
absolute inside it. The comparison uses the verified installed copy as its
baseline. If the target file is absent, the first local candidate in
repository and path order is the baseline. Each remaining local candidate
is compared with it. Identical copies still compete for the path.

Only regular UTF-8 text files up to 1 MiB without NUL bytes are eligible.
The comparison requires at least two available copies. A symlink, a
conflicting directory, a Fisher claim or an existing file without a single
verified owner blocks the comparison. No remote sources are fetched.

**Changed lines can contain secrets.** Use a private terminal and review
the output before sharing it. The comparison omits surrounding lines and
escapes terminal control characters. The default report and JSON omit
file contents. `--diff` cannot be combined with `--strict` or `--format`.

## why

```fish
pez why fish_prompt
pez why --completion git
pez why --file functions/fish_prompt.fish
pez why --file conf.d/example.fish --format json
```

Find every owner recorded in `pez-lock.toml`, including duplicate claims.
For `--file`, give a path relative to the fish target or an absolute path inside it.
Parent components are rejected. The lookup follows the target's case
rules and checks the installed file without following links below the
target. It requires a lockfile and works without a config or Git cache.

Each row shows the repository, target-relative path, verification status
and recorded commit or `local`. Ownership survives a missing or edited file.
An unsafe path is reported as `unsafe`. With `--format json`, `matches`
contains one object per claim. An unknown commit is `null`. A valid query
without a match returns an empty list and exits unsuccessfully.

For a function or `--completion COMMAND`, pez reads installed, tracked fish
scripts without running them. It reports all matching files, including
providers in `conf.d`. Check the `evidence` field to see why a file matched.

- `declaration` gives the first matching line in the file. Common literal
  forms include `function NAME`, `complete COMMAND`, `complete -c COMMAND`
  and `complete --command COMMAND`.
- `filename` is a hint from a top-level `functions/NAME.fish` or
  `completions/COMMAND.fish` entry. It can survive a missing file.
- `lockfile` indicates a direct path lookup.

`unchecked` lists files with signs of dynamic definitions or unreadable
text. The scan accepts regular UTF-8 scripts up to 1 MiB without NUL bytes.
It can miss generated names, complex quoting and commands inside
substitutions. Conditions and runtime load order can change which definitions
are active. Check the file status before attributing local edits to a plugin.

## themes

```sh
pez themes
pez themes --format json
```

List the theme files recorded in `pez-lock.toml`, sorted by path relative
to the fish target. Each row shows the path, owning plugin and
[verification status](#verify). The JSON array uses `path`, `repo` and
`status`. An empty setup returns an empty list. Missing and edited themes
stay visible until their lock entries are removed.

This command runs offline. It does not load themes, select a color scheme
or scan unmanaged files. For paths alone, use
`pez files --all --dir themes`. Add `--verified-only` to skip files that
do not match their recorded checksums.

## files

```sh
pez files [OPTIONS] [PLUGINS]...
```

Lists installed files recorded in `pez-lock.toml`.

Options:

| Option | Values | Meaning |
| --- | --- | --- |
| `--all` | | List files for all installed plugins. |
| `--verified-only` | | Include only regular files matching a recorded checksum. Run `pez verify` to inspect skipped files. |
| `--dir` | `all`, `conf.d`, `themes` | Filter by destination directory. Default: `all`. |
| `--format` | `paths`, `null`, `json` | The default is one path per line. Use `null` for NUL-terminated paths, including names with newlines. |
| `--from` | `install`, `update`, `upgrade`, `uninstall`, `remove` | Parse plugin targets from another command's argv. |

Examples:

```sh
pez files --all
pez files owner/repo --dir conf.d
pez files --from install -- owner/repo@v3
printf "owner/a\n" | pez files --from uninstall -- --stdin
```

## completions

```sh
pez completions fish > ~/.config/fish/completions/pez.fish
```

Generates fish completions. The `info`, `pin`, `unpin`, `uninstall` and
`upgrade` commands offer installed plugin IDs from `pez list`.

## activate

```fish
pez activate fish | source
pez activate fish --check
```

The first command loads a fish wrapper for `pez` so install, upgrade, and
uninstall hooks can run in the current shell. Run the second command
separately to check the wrapper without printing or sourcing shell code.
It exits successfully only when the current wrapper reports a matching
version. Calling `command pez` bypasses the wrapper. Reload the first line
after updating pez. This checks activation, not individual plugins or handlers.

- After a successful `install` or `upgrade`, the wrapper sources `conf.d`
  files and emits `<stem>_install` or `<stem>_update` only for plugins
  whose files the command installed or replaced. Skipped installs,
  unchanged or skipped upgrades and selector-only changes run no hooks.
  If a batch fails, the wrapper skips all post-command hooks, including
  those for plugins that succeeded in the same batch.
- The wrapper makes verified `functions/NAME.fish` files available before
  install and update handlers run. A literal function matching the filename
  may share the file with private helpers whose names start with `_`.
  The wrapper skips nested files, ambiguous names and groups containing
  a function defined elsewhere. It checks the definition path in fish
  before erasing a function whose file was removed or a helper omitted
  from a verified replacement.
- The wrapper loads verified `completions/NAME.fish` rules for one matching
  command if it has no rules yet. It tracks them in the current shell.
  On update or removal, pez only clears rules that still match its saved
  set, including an exact duplicate from fish autoload. If other rules
  were added or the shell was restarted, pez leaves the set alone. Start
  a fresh shell to clear stale mixed rules.
  See [current shell behavior](configuration.md#hooks-and-activation).
- The wrapper uses `--verified-only` for every phase. It skips missing,
  modified, unverified and unsafe hook files. This only affects files sourced
  by the wrapper. fish can load `conf.d` files independently at startup.
- Before `uninstall`, the wrapper sources the selected files and emits
  `<stem>_uninstall` while the files still exist. For `uninstall --stdin`
  without explicit targets, hook selection and removal use the same input.
  With `--verified-only --from uninstall`, pez also checks whether each
  plugin can be removed. Unknown or blocked plugins are skipped without
  suppressing hooks for other targets. A later failure while staging or
  saving files can still occur after a pre-uninstall hook has run.
- The wrapper passes the original arguments to `pez` and uses `pez files --from`
  to select hooks. Quote paths with spaces, as in
  `pez --jobs 2 install './my plugins/theme'`. For `install --stdin`, the
  wrapper uses a temporary file to share the input with the definition
  lookup, then removes it. Reload the wrapper after updating pez.
- The wrapper sets `PEZ_SUPPRESS_EMIT` for the wrapped command to avoid
  duplicate out-of-process events. It returns the command's exit status.

Use `pez install --no-hooks owner/plugin` to install without sourcing
plugin files or emitting events through pez. The flag also works with
`upgrade`, `uninstall` and `migrate --install`. It does not prevent fish
from loading installed startup files in future shells.

The wrapper and out-of-process hooks emit events only for nonempty file
stems containing `A-Z`, `a-z`, `0-9`, `_`, `-` or `.`. The wrapper still sources
files with other names.

Both modes pass one [plugin argument](configuration.md#hooks-and-activation)
to the event handler, such as `owner/plugin@v2` or `~/src/my-plugin`.
Reload the wrapper after upgrading to receive it. Direct commands start fish
after releasing the write locks. An uninstall event in that process runs
after the files are gone. The wrapper handles uninstall before removal.
See [hook timing](configuration.md#hooks-and-activation).

## migrate

```sh
pez migrate [OPTIONS]
```

Imports Fisher's `fish_plugins` into `pez.toml`.

Options:

| Option | Meaning |
| --- | --- |
| `--dry-run` | Print the planned config changes without writing files. |
| `--check` | Check the import and the current Fisher 5 inventory without changing files. |
| `--force` | Replace the current plugin list instead of merging into it. |
| `--ssh-urls` | Convert supported `git@host:owner/repo.git` entries to `ssh://git@host/owner/repo.git`. Review the [path rules](migrate-from-fisher.md#ssh-paths) first. |
| `--install` | Immediately install changed entries in a clean setup without Fisher records. |

Use `pez migrate --check` before handing over a Fisher 5 setup. It exits
with an error on unresolved entries, an unknown or unsafe inventory,
missing files or paths shared with the pez lockfile. It reads the runtime
inventory and any additional inventory in the install target. A list
with only comments, blank lines or Fisher itself needs no inventory.
Use `--dry-run` separately to see the proposed changes. Neither command
contacts remotes or runs hooks. A successful check covers current records
only. It cannot prove Fisher recorded every plugin or predict which files
a future install would add.

The `--install` shortcut refuses to install when `fisher_records` exists
in the fish runtime directory or install target, even if the recorded
files have been moved. Keep the records intact. Follow the
[migration guide](migrate-from-fisher.md) to separate the two setups.

The dry run validates the resulting configuration without creating the
config directory, writing files or installing plugins. It lists the old and
new plugin counts, then prints the proposed list in order. `+` adds a plugin,
`~` changes an existing entry and `=` retains it. A trailing `-` entry would
be removed from the configuration by `--force`. Review custom names and pins
before replacing a list. This does not uninstall files.

Migration skips Fisher itself on GitHub, ignores comments and blank lines,
and preserves supported `@ref` suffixes. GitHub owner and repository names
match regardless of case, including the explicit `github.com` form. The last
valid spelling in `fish_plugins` wins. A merge retains an existing entry
with a different spelling, including its selector. Review those lines in
`pez.toml`. Other hosts keep their own identities. Distinct local paths
with the same plugin name stop the import. Migration also rejects
different [namespaces](migrate-from-fisher.md#source-formats) that would
share a repository ID in a list or merge.

For repository shorthand, a bare `@` followed by 40 hexadecimal digits
becomes a commit pin. The preview labels selectors as `@commit:`, `@tag:`,
`@branch:` or `@version:`. Check warnings for short IDs, bare refs and
`latest`. Use explicit selectors in a working copy of the list or review
`pez.toml` before installing. Migration does not contact the remote to
guess the intended revision.

Both preview and migration summarize skipped entries by line number and
reason, including duplicates, invalid sources and retained settings. The
report omits the original lines so invalid URLs cannot disclose credentials.

The default merge can import the supported part of a list. If any line
needs review, reconcile it with the original before installing. Both
`--force` and `--install` fail before changing the config if a source is
unsupported, a revision is ambiguous or the merge would retain a different
source or selector. These checks also apply to their dry runs. Use plain
`pez migrate --dry-run` to inspect a partial result.

If every plugin is unsupported, migration exits with an error. A blank,
comment-only or Fisher-only list leaves the config intact and succeeds,
even with `--force`.
