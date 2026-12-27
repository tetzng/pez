# Configuration and Lockfile

Edit `pez.toml` to choose plugins. pez records the installed state in
`pez-lock.toml`.

pez replaces each state file atomically. For a symlink to a writable regular
file, it replaces the target and leaves the link intact. A dangling link or
read-only file stops the save. The two files are saved separately.

## Concurrent operations

Run one writer at a time for a given configuration, fish target or cache.
Commands that change installed plugins lock all three directories before
reading the state. Two configurations that install into the same fish
directory cannot write at the same time. A conflicting command fails
immediately. Retry it after the first process exits.

A plain `list`, `verify`, `doctor` or dry run can still read files during an
operation. Those reads can observe work in progress. `list --outdated`
fetches Git refs, so it also locks the existing cache. The operating system
releases locks on exit, including after a crash. On Windows, leave the
`.pez-write.lock` files in place. Their presence alone does not mean a
writer is running.

Use the same pez version across shells. Older versions and external
editors do not participate in locking. If an operation was interrupted,
inspect the affected files and run `pez verify` and `pez doctor --strict`
before retrying. File locks alone cannot recover an interrupted write.

## Operation history

Set `PEZ_HISTORY=1` to opt in to [backups for plugin operations](commands.md#history).
History lives in the private `.pez+snapshots` directory under the pez data
directory. Each recorded command locks the data, configuration and target
directories. Keep this content out of bug reports and version control.

## Interrupted operations

Before replacing files during install or upgrade, or staging removals
during uninstall or prune, pez creates a private `.pez-recovery-*`
directory. Snapshot restore and rollback also create a recovery
directory beside the lockfile. It keeps copies of the existing state
files and records intended changes in `operations.jsonl`. Treat this
directory as sensitive. Keep it out of version control and bug reports.

A normal return cleans up the record. If a process is killed, the next
writer using this configuration stops and `pez doctor --strict` reports
the recovery path. An active writer can also have a record. Wait for it
to finish before starting recovery. Other configurations cannot discover
this record, even if they share the fish directory.

1. Stop all writers sharing the configuration, cache or fish target. Back
   up those directories, including hidden files. Inspect `conf.d` before
   starting another fish session.
2. Run `pez verify` and compare the current state files with the copies.
   A `stage` entry pairs the original `path` with a temporary `staged`
   path. Check both. Entries are written **before** the change, so an
   intended rename or copy might never have taken place.
3. If `state-saved` is present, check the new state before keeping it.
   Otherwise compare both states and the installed hashes to establish
   which changes took effect. Preserve later edits separately. Restore
   only missing paths whose staged contents you have verified. Keep
   configuration, lockfile and cached checkouts at matching revisions.
   Never execute the log or follow an unexpected link.
4. Once the files agree, move the recovery directory to the backup, run
   `pez verify` and `pez doctor --strict`, and review any remaining
   warnings before retrying. Leave the record in place if uncertain.

This procedure handles an interrupted process. It does not guarantee
recovery after storage failure. Successful plugins in a batch may already
have committed their changes. Keep regular backups.

## Locations

| Purpose | Precedence |
| --- | --- |
| Config and lockfile | `PEZ_CONFIG_DIR` > `__fish_config_dir` > `XDG_CONFIG_HOME/fish` > `~/.config/fish` |
| Cached Git repos | `PEZ_DATA_DIR` > `__fish_user_data_dir/pez` > `XDG_DATA_HOME/fish/pez` > `~/.local/share/fish/pez` |
| Copied plugin files | `PEZ_TARGET_DIR` > `__fish_config_dir` > `XDG_CONFIG_HOME/fish` > `~/.config/fish` |

`PEZ_TARGET_DIR` changes only where plugin files are copied. It does not move
`pez.toml` or `pez-lock.toml`.

## pez.toml

Each `[[plugins]]` entry uses exactly one source: `repo`, `url`, or `path`.
Remote sources may use at most one selector: `version`, `branch`, `tag`, or
`commit`.

GitHub shorthand:

```toml
[[plugins]]
repo = "owner/repo"
```

Host-prefixed shorthand:

```toml
[[plugins]]
repo = "gitlab.com/owner/repo"
branch = "main"
```

Full Git URL:

```toml
[[plugins]]
url = "https://example.com/owner/repo.git"
tag = "v1.2.3"
```

Local path:

```toml
[[plugins]]
path = "~/plugins/local-plugin"
```

**Local plugins with the same directory name**

To add a second directory called `demo`, set `local_id` on the new path
in `pez.toml`. Run `pez config validate`, then `pez install --dry-run` and
`pez install` without a path argument.

```toml
[[plugins]]
path = "~/work/demo"

[[plugins]]
path = "~/personal/demo"
local_id = "personal-demo"
```

These IDs are `local/demo` and `local/personal-demo`. Use the full ID for
commands such as `pez uninstall local/personal-demo`. Direct path arguments
and `pez dev` still infer the directory name. Use ASCII letters, digits,
underscores, dots or dashes in `local_id` and avoid a trailing dot.

Keep the ID stable once installed. Changing it does not transfer ownership
of existing files. Each plugin still needs a distinct source and its own
destination files. The optional `name` field controls the display name.

Custom display name:

```toml
[[plugins]]
name = "prompt"
repo = "owner/fish-prompt"
```

Rules:

- `repo = "owner/repo"` resolves to GitHub.
- `repo = "host/owner/repo"` resolves to `https://host/owner/repo`.
- `repo = "git.sr.ht/~owner/plugin"` uses HTTPS and retains the tilde in
  the owner. Use `url = "git@git.sr.ht:~owner/plugin"` to keep SSH syntax.
- Use `repo = "gitlab.com/group/team/plugin"` to keep every group in
  the ID and cache path. Use the same full ID for later commands.
  Existing `url` entries keep the shorter ID based on the last two path
  components. Changing the form does not rename a cache or transfer
  ownership. Review the existing lock before switching forms.
- A host and path without a scheme use HTTPS. SCP-style SSH remotes such
  as `git@host:owner/repo.git` retain their SSH syntax across installation
  and config reloads. Migration preserves it unless you request
  [`--ssh-urls`](migrate-from-fisher.md#ssh-paths).
- Use a URL without embedded credentials, query parameters or fragments.
  The SSH user `git` is allowed. Keep passwords and access tokens out of
  command arguments, shell history and configuration.
- `pez list` replaces unsafe URLs from older lockfiles with `[redacted]`.
  This leaves existing files unchanged. If a token appeared in a URL,
  revoke it and check your configuration, cache remotes, backups and
  previous output before sharing them.
- `path` values must be absolute or start with `~/` in `pez.toml`.
- CLI installs may use relative paths; pez normalizes them before saving.
- Unknown keys are rejected.
- Each plugin ID and normalized source with its optional subdirectory
  must appear only once. Entries
  with the same repository on different hosts can share an inferred name.
  A custom `name` must be unique across both custom and inferred names.
  Duplicate diagnostics use zero-based indices, so `plugins[0]` refers
  to the first entry.
- For `file://` repositories the last two path components identify the
  owner and repository in both CLI and config installs. If an older CLI
  recorded `url/<repo>`, inspect the existing lock and cache before
  reinstalling. Existing cache directories are not renamed automatically.

Run [`pez config validate`](commands.md#config-validate) after editing
the file and before installing or upgrading plugins.
- `path` sources cannot use selectors.

### Plugin subdirectories

Separate the repository and the plugin directory with `//`. For example,
`pez install owner/mono//plugins/fish@tag:v2` checks out `owner/mono` at
the selected tag and reads plugin assets only under `plugins/fish`.

```toml
[[plugins]]
repo = "owner/mono//plugins/fish"
tag = "v2"
```

For a Git URL, keep the URL unchanged and set `subdir` separately.
A double slash in a URL is never a plugin selector.

```toml
[[plugins]]
url = "git@example.org:owner/mono.git"
subdir = "plugins/fish"
branch = "main"
```

Use the full ID, including `//plugins/fish`, for later commands.
For the SSH example this is `example.org/owner/mono//plugins/fish`.
Each directory has its own checkout and lock entry, so two plugins
from one repository can track different revisions. Cache names encode
the directory with `+` separators. Existing root checkouts are unchanged.
File ownership and edit checks still apply across all plugins.

Use relative directory segments with ASCII letters, digits, dots, dashes
or underscores. Empty segments, trailing dots, `.git`, parent traversal
and symlinks in the selected path are rejected. A missing directory
stops installation. pez never falls back to assets at the repository root.

### Editing existing files

When adding, updating or removing plugins, pez keeps the file header,
comments on retained entries and the spelling of unchanged values. It
supports both `[[plugins]]` and arrays of inline tables. Removing a field
or an entire entry can remove comments attached to it. Review changes
before using `migrate --force`, which replaces the plugin list.

pez reads the result back and checks it against the requested configuration
before replacing the file. A failed lockfile save during uninstall restores
the original configuration text.

## Selectors

| Field | Meaning |
| --- | --- |
| `version = "v3"` | Branch-or-tag version selector. Branches are preferred over tags. Semver tag prefixes are supported. |
| `version = "latest"` | Remote default branch. |
| `branch = "main"` | Named branch. |
| `tag = "v1.2.3"` | Exact tag. |
| `commit = "<sha>"` | Full commit ID or an unambiguous hexadecimal prefix of at least seven digits. |

When no selector is set, install and upgrade use the remote default branch.
When a version matches both a branch and a tag exactly, pez selects the
branch and warns on stderr. Set `branch` or `tag` explicitly to avoid the
ambiguity. A tag prefix alone does not trigger a warning.
A branch or tag named `latest` is literal when selected with `branch` or `tag`.
A commit selector does not accept branch names or expressions such as `HEAD~1`.
Prefer full commit IDs for pins. A short prefix can become ambiguous over time.
A complete version such as `v1.2.3` requires that exact version. A prefix
such as `v1.2` can select a later patch release.

Numeric prefixes select stable SemVer tags by default. If only prereleases
match, pez reports a missing ref. To track candidates as well, set
`include_prereleases = true` on a Git source with a major or major.minor
prefix. The highest matching version wins. An exact branch still takes
precedence. An exact prerelease such as `version = "v1.2.4-rc.1"` or
`tag = "v1.2.4-rc.1"` works without this setting.

```toml
[[plugins]]
repo = "owner/plugin"
version = "v1.2"
include_prereleases = true
```

Changing this policy changes the recorded selector. Review the result with
`pez outdated`, then run `pez upgrade` to update the lock. A pin remembers
the policy for `pez unpin`.

A fresh install resolves the refs received during cloning. For cached
repositories, pez fetches branches and tags together into `refs/pez/`.
A deleted remote ref cannot be selected from a stale local branch or tag.
A full commit ID already present in the cache needs no fetch.

## pez-lock.toml

`pez-lock.toml` is generated. Do not edit it manually.

It records the installed plugin name, repo identifier, source URL or local path,
installed commit, Git selector, copied files and their SHA-256 checksums.

Fresh installs record plugins in request order. Updating a plugin keeps its
position. For each newly scanned plugin, pez lists files by destination
directory (`functions`, `completions`, `conf.d`, `themes`), then by relative
path in lexical order. This also determines the order of install and update
events within that plugin. Other entries keep their recorded order.

A new Git resolution records the selector used to choose the commit.
Restoring a pinned revision preserves the original selector. Use
[`pez lock --check`](commands.md#lock) to detect configuration drift.

[Pinning](commands.md#pin) a Git plugin records its previous tracking
selector in the optional `pinned_from` field. A plugin tracking the default
branch records `"none"`. A manually configured commit has no recorded
tracking policy. Older writers can discard this field.

Older lockfiles have no selector. The check accepts an omitted selector
or an explicit commit matching the locked ID for those entries. It cannot
confirm a branch, tag or version from a commit ID alone. To keep the
revision, review and pin the full commit in `pez.toml`. To keep tracking
the configured reference, [preview the upgrade](upgrading.md#missing-git-selectors)
first. An upgrade that resolves a new selector to the same commit records
the selector without copying files again. A forced reinstall can select
a newer revision.

```toml
# This file is automatically generated by pez. Do not edit it manually.
version = 2

[[plugins]]
name = "repo"
repo = "owner/repo"
source = "https://github.com/owner/repo"
commit_sha = "1b8515d73aea54c163f6d1ee80c71b35bef56783"
selector = "none"

  [[plugins.files]]
  dir = "functions"
  name = "foo.fish"
  sha256 = "5dbad7dd0b9b122dcd9956884390f4aac4738caba8ff53498a7ab6718b176c30"
```

pez reads versions 1 and 2. Reading a version 1 file leaves it unchanged.
The next save writes version 2. Each new copy records the checksum of the
installed bytes. Entries carried over from version 1 remain unverified until
their contents are recorded. Back up your lockfile before upgrading and avoid
mixing versions of pez that may discard checksums.

pez stops on an unsupported version or a malformed checksum.
Before removing files, pez checks for shared paths and symlinks below the
configured fish and cache directories. Cache directories must also be
separate. For example, `forge/team` cannot be a cache root alongside
`forge/team/child`. On a case-insensitive data volume, this also applies
to `Forge/Team` and `FORGE/team/child`. The cache and fish directories can
have different case rules. Resolve conflicts before retrying.

Local plugins use `commit_sha = "local"`. They are skipped by `upgrade` and
excluded from outdated comparisons. New local installs also record
`source_sha256` for the complete set of copied assets. The digest is SHA-256
of the compact JSON array of `[directory, relative_name, sha256]` rows sorted
lexicographically. Nested names use `/` as the separator. It covers names and
copied bytes, independently of traversal order and the absolute source path.
Files outside the [copy rules](#copy-rules), such as a README, are excluded.

`pez lock --check` compares this digest with the recorded file entries.
Use `pez install --offline --dry-run` to compare the actual source files and
review any restore plan. Older entries without the digest still use their
individual checksums. A normal reinstall records the digest. Migration and
checksum enrollment never infer source provenance from installed files.

## Copy Rules

pez copies only supported fish assets from top-level plugin directories:

| Source directory | Copied files |
| --- | --- |
| `functions` | `.fish` files |
| `completions` | `.fish` files |
| `conf.d` | `.fish` files |
| `themes` | `.theme` files |

Subdirectories are preserved. When preparing a copy, pez reports how many
entries it excluded inside these four directories. A symlink counts as one
entry and is never followed. Check for required data or scripts before
proceeding. Files elsewhere in the repository are outside this scan.
Excluded files are absent from the lockfile and cannot be restored by pez.

The lockfile records the owner of each
destination, even if the file is currently missing. A fresh install needs a
free path. A reinstall can replace a regular file owned by that same plugin
if the file matches the recorded checksum.

On case-insensitive targets, `Hello.fish` and `hello.fish` can refer to the
same file. Previews and installs check for conflicts before copying. On
Unix, pez compares existing directory names with alternate spellings
without creating probe files. If it cannot determine case sensitivity,
it assumes case-insensitive names on macOS and Windows. Avoid relying on
case differences when sharing a configuration across filesystems.

Before reinstalling, upgrading or removing a plugin, pez checks its tracked
files. A modified or unverified file stops the change even with `--force`.
Missing files can be reinstalled or removed from the lockfile. Back up
edits outside the target directory, then follow the
[verification steps](commands.md#verify).

Both install modes check all selected plugins before copying. They stop on
conflicts, unreadable source trees, or a symlink in the destination path
below the configured fish directory.

## Hooks and Activation

For `conf.d` files with safe stems, pez emits fish events:

- `<stem>_install`
- `<stem>_update`
- `<stem>_uninstall`

Safe stems may contain `A-Z`, `a-z`, `0-9`, `_`, `-`, and `.`.
In both modes the event name comes from the `conf.d` filename. The handler
gets one argument identifying the plugin, following the
[Fisher 5 event convention](https://github.com/jorgebucaran/fisher/tree/5.0.0#event-system).
Read `$argv[1]` as data. Never pass it to `eval`.

- Git plugins use their repository ID, including the host when present.
  A recorded tag, branch, version or commit adds `@<value>`. For example,
  `owner/repo@tag:v2` sends `owner/repo@v2`. An explicit `latest` adds
  `@latest`. An implicit default branch or missing selector adds nothing.
- Local plugins use their recorded path, with a leading home directory
  shortened to `~`. Spaces remain part of the same argument.
- The value comes from the installed lock entry, including on uninstall.
  It can differ from the current configuration. A version prefix such as
  `v2` identifies the request. Use `pez info` to see the installed commit.

Existing handlers that ignore arguments continue to work. Handlers that
also support older pez versions should check `set -q argv[1]` first.

Without activation, pez queues these events until it finishes the state
and history writes and releases its directory locks. A new fish process
can then read its universal variables without waiting for a lock held by
the parent. That process loads the current fish configuration. A removed
plugin cannot register its own uninstall handler from the deleted file.

Use the wrapper when handlers must run in the current shell or need the
plugin files during uninstall.

```fish
pez activate fish | source
```

After a successful install or upgrade, the wrapper refreshes simple
top-level functions and [completion rules](commands.md#activate) from
verified files, including under a custom `PEZ_TARGET_DIR`. Review those
files before installing. Sourcing them can execute other commands.
Use `--no-hooks` to skip this step. A new shell uses its own fish
autoload paths.

The activation wrapper sets `PEZ_SUPPRESS_EMIT` to avoid duplicate events.
After install and upgrade it selects only plugins whose files were applied.
Restart fish after updating pez to load the current wrapper.

## Environment Variables

| Variable | Meaning |
| --- | --- |
| `PEZ_CONFIG_DIR` | Directory for `pez.toml` and `pez-lock.toml`. |
| `PEZ_DATA_DIR` | Base directory for cached plugin repositories. |
| `PEZ_TARGET_DIR` | Destination fish config directory for copied plugin files. |
| `PEZ_HISTORY` | Set to `1` to [record supported operations](commands.md#history). |
| `PEZ_HISTORY_GENERATIONS` | Maximum completed automatic backups per setup. Defaults to 10. |
| `PEZ_HISTORY_DAYS` | Maximum age of completed automatic backups in days. Defaults to 30. |
| `PEZ_SUPPRESS_EMIT` | Used internally by the fish wrapper to suppress duplicate events. |
| `PEZ_JOBS` | Default parallel job count when `--jobs` is not set. |
| `PEZ_GIT_TIMEOUT_SECONDS` | Socket connection and I/O timeout in whole seconds. Defaults to 30. |
| `PEZ_GIT_AUTH_HOST` | Opt in to [system Git authentication](#private-git-repositories) for one exact hostname. |
| `PEZ_GIT_RETRIES` | Extra attempts per interrupted clone or fetch, from 0 to 5. Defaults to 1. |
| `PEZ_GIT_DEADLINE_SECONDS` | Optional overall time limit per remote transfer, including retries. |
| `RUST_LOG` | Override `-v` log filtering unless `--quiet` is set. |

fish and XDG variables also participate in path resolution:
`__fish_config_dir`, `__fish_user_data_dir`, `XDG_CONFIG_HOME`, and
`XDG_DATA_HOME`.

## JSON Schema

`config.schema.json` describes the `pez.toml` shape.

Regenerate it after config model changes:

```sh
cargo run -p xtask -- gen-config-schema
```

Include the schema update in the same change as the model change.

## PEZ_TARGET_DIR Migration Note

Modern pez releases keep `pez.toml` and `pez-lock.toml` under the config
precedence even when `PEZ_TARGET_DIR` is set. If older local state lives only
under `PEZ_TARGET_DIR`, move it to `PEZ_CONFIG_DIR` or set `PEZ_CONFIG_DIR` to
that location before running pez.

## Private Git repositories

By default pez uses libgit2. To use your configured Git credential
helper for HTTPS or OpenSSH for SSH, opt in for one trusted host and
one command. First confirm access to the same repository with Git.

```fish
git ls-remote git@github.com:owner/private.git HEAD
PEZ_GIT_AUTH_HOST=github.com pez install git@github.com:owner/private.git --dry-run
```

After reviewing the preview, repeat without `--dry-run`. Set the variable
again for commands that fetch the repository. Use a hostname without
a scheme or port. The selection applies to **every** matching source
in that invocation. Only `https://HOST/...`, `git@HOST:...` and
`ssh://git@HOST/...` match. Other hosts keep the default transport.
Never put tokens in a plugin URL, `pez.toml` or this variable.

Use trusted system Git and SSH configurations, including any URL
rewrites and credential helpers. pez requests a temporary bare clone,
disables Git terminal prompts and HTTP redirects, and suppresses Git
output. Helpers can still use their own UI. SSH runs in batch mode
with strict host key checking and forwarding disabled. Verify new
host keys independently before trusting them. Do not rely on a
custom `GIT_SSH_COMMAND` in this mode.

Each transfer needs space for a fresh clone. The overall deadline
below applies to the Git process. libgit2 retry and socket settings
do not govern system Git or its helpers. If access fails, check the
remote with Git directly. The existing cache is left in place.

## Git timeouts

On transports that honor libgit2 socket timeouts, the CLI allows 30 seconds
for a connection or an individual socket operation. A large transfer can
take longer while data keeps arriving. DNS and external SSH clients may
have separate timeouts.

Set `PEZ_GIT_TIMEOUT_SECONDS` to a positive integer to adjust the limit.
Set `PEZ_GIT_RETRIES` to control additional attempts after a timeout or an
unexpected end of a network stream reported by libgit2. The default is one
retry. Set it to `0` for a single attempt or up to `5` for six attempts
in total. The delay starts at 100 ms and doubles on each retry. The CLI
stops immediately on other errors, including authentication failures,
certificate errors and missing revisions.

To bound time spent waiting for the remote, set `PEZ_GIT_DEADLINE_SECONDS`
to a positive integer. For example, `PEZ_GIT_DEADLINE_SECONDS=90` allows
90 seconds per repository for DNS, connection, transfer, retries and their
delays together. The deadline excludes local checkout and installation.
Each repository in a batch has its own deadline. A cached full commit ID
still needs no transfer.

This limit is off by default. When enabled, pez downloads all branches and
tags to a private temporary mirror in a separate process. This can use
more bandwidth and temporary space than an incremental fetch and needs
a readable remote default branch. The process has no interactive stdin.
A deadline stops the worker before importing anything into the cache.
