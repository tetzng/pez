# Command Reference

```text
pez [OPTIONS] <COMMAND>
```

Global options:

| Option | Meaning |
| --- | --- |
| `-v`, `--verbose` | Logs go to standard error at the info level by default. Use `-vv` for debug logs. |
| `--jobs <N>` | Set the number of parallel jobs for explicit install clones, `upgrade`, `uninstall`, and `prune`. Must be at least 1. |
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

## install

```sh
pez install [OPTIONS] [PLUGINS]...
```

Installs plugins from CLI targets or, when no targets are provided, from
`pez.toml`.

Accepted CLI targets:

- `owner/repo[@ref]`
- `host/owner/repo[@ref]`
- Full Git URLs such as `https://example.com/owner/repo.git`
- Local paths beginning with `/`, `~/`, `./`, or `../`

Options:

| Option | Meaning |
| --- | --- |
| `-f`, `--force` | Reinstall even when the plugin already exists. |
| `-p`, `--prune` | After a config-driven install, remove lockfile entries no longer listed in `pez.toml`. Cannot be used with explicit plugin targets. |

Selector syntax for shorthand and host-prefixed targets:

| Selector | Meaning |
| --- | --- |
| `owner/repo@v3` | Version selector. Branches are preferred over tags with the same name. |
| `owner/repo@branch:main` | Branch selector. |
| `owner/repo@tag:v1.2.3` | Tag selector. |
| `owner/repo@commit:<sha>` | Commit selector. |
| `owner/repo@latest` | Remote default branch. |

Full URLs are treated literally and are not split on `@ref`. Use `pez.toml` to
pin URL sources.

Install behavior:

- CLI targets are appended to `pez.toml` if they are not already present.
- CLI relative paths and `~/` paths are normalized before they are saved.
- Explicit remote targets clone concurrently, bounded by `--jobs` or `PEZ_JOBS`.
- Config-driven installs run sequentially.
- File copying is sequential for explicit CLI installs and for config-driven
  installs when they copy a plugin already tracked in `pez-lock.toml`, so those
  paths can detect run-level duplicate destinations consistently.
- When that dedupe path finds a destination already claimed in the same run,
  pez warns and skips the later plugin's file copies. `pez-lock.toml` records
  only copied files, so a fully skipped plugin can remain as an installed entry
  with an empty `files` list.
- Fresh config-driven plugin entries are copied directly. Run `pez doctor`
  after config-driven installs to inspect duplicate destination issues.

## uninstall

```sh
pez uninstall [OPTIONS] [PLUGINS]...
```

Removes plugin files recorded in `pez-lock.toml`, removes the cached repository
when present, and removes the matching entry from `pez.toml`.

When you name several plugins, pez saves the successful removals together in
`pez.toml` and `pez-lock.toml`. It then deletes the staged files and cached
repositories in parallel, up to the job limit. If a plugin fails to uninstall,
pez keeps its entry and exits with an error after processing the other plugins.
pez refuses to stage a cache that contains another installed plugin's cache
or sits inside one.

Options:

| Option | Meaning |
| --- | --- |
| `-f`, `--force` | Remove recorded files even if the cached repository is missing. |
| `--stdin` | Read plugin repos from standard input, one per line. Blank lines and comments are ignored. |

Example:

```sh
printf "owner/a\nowner/b\n" | pez uninstall --stdin
```

## upgrade

```sh
pez upgrade [PLUGINS]...
```

Updates remote plugins. With no arguments, upgrades plugins listed in
`pez.toml`. With arguments, upgrades the named repos and adds missing repos to
`pez.toml` so future installs stay in sync.

Rules:

- Local path plugins are skipped.
- `version`, `branch`, `tag`, and `commit` selectors in `pez.toml` are
  respected.
- Plugins without selectors update to the latest commit on the remote default
  branch.
- pez resolves remote revisions in parallel, up to the job limit. It applies
  file and lockfile changes one plugin at a time.
- If an upgrade fails, pez keeps successful upgrades and exits with an error
  after processing the other plugins.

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
| `--filter` | `all`, `local`, `remote` | Filter by source kind. |

Output fields:

- Normal table/json: `name`, `repo`, `source`, `selector`, `commit`
- Outdated table/json: `name`, `repo`, `source`, `current`, `latest`

With `--format json`, a successful command writes one array to standard output.
The array is empty (`[]`) if the lockfile is missing, contains no plugins, or
no plugins match `--filter` or `--outdated`. If pez cannot read or validate
`pez-lock.toml`, all formats exit with a nonzero status and print the error
to standard error.

## prune

```sh
pez prune [OPTIONS]
```

Removes plugins that exist in `pez-lock.toml` but are no longer listed in
`pez.toml`.

Options:

| Option | Meaning |
| --- | --- |
| `-f`, `--force` | Remove recorded files even if the cached repository is missing. |
| `--dry-run` | Print what would be removed. |
| `-y`, `--yes` | Confirm prompts. |

When `plugins` is missing or set to `[]`, both `pez prune` and
`pez install --prune` ask before removing any installed plugins. Enter
`y` to continue. An empty reply or end of input cancels removal.
`--force` only allows removal when a cached repository is missing.
Use `pez prune --dry-run` to preview or `pez prune --yes` to confirm
in a script.

## doctor

```sh
pez doctor [--format json] [--strict]
```

Checks setup state and reports common problems.

For both `pez.toml` and `pez-lock.toml`, a missing file triggers a warning.
An unreadable or invalid file triggers an error. Other checks cover fish
directories, activation, install layout, missing target files, duplicate
destinations, and theme assets. Only remote plugins require cached repositories.

Use `--format json` to write an array of checks to standard output. Each check
has a `name`, a `status` (`ok`, `warn`, or `error`), and `details`.

By default, a completed report exits successfully even when it lists problems.
With `--strict`, pez prints the same report and then exits with a nonzero status
if any check reports a warning or error.

## files

```sh
pez files [OPTIONS] [PLUGINS]...
```

Lists installed files recorded in `pez-lock.toml`.

Options:

| Option | Values | Meaning |
| --- | --- | --- |
| `--all` | | List files for all installed plugins. |
| `--dir` | `all`, `conf.d` | Filter by destination directory. Default: `all`. |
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

Generates fish completions. Other shells are not supported.

## activate

```fish
pez activate fish | source
```

Prints a fish wrapper for `pez` so install, upgrade, and uninstall hooks can run
in the current shell.

- After a successful `install` or `upgrade`, the wrapper sources the selected
  `conf.d` files and emits `<stem>_install` or `<stem>_update`. With no explicit
  targets, it uses all current lockfile entries.
- Before `uninstall`, the wrapper sources the selected files and emits
  `<stem>_uninstall` while the files still exist. For `uninstall --stdin`
  without explicit targets, hook selection and removal use the same input.
- The wrapper passes the original arguments to `pez` and uses `pez files --from`
  to select hooks. Quote paths with spaces, as in
  `pez --jobs 2 install './my plugins/theme'`.
- The wrapper sets `PEZ_SUPPRESS_EMIT=1` for the wrapped command to avoid
  duplicate out-of-process events. It returns the command's exit status.

The wrapper and out-of-process hooks emit events only for nonempty file
stems containing `A-Z`, `a-z`, `0-9`, `_`, `-` or `.`. The wrapper still sources
files with other names.

## migrate

```sh
pez migrate [OPTIONS]
```

Imports fisher's `fish_plugins` into `pez.toml`.

Options:

| Option | Meaning |
| --- | --- |
| `--dry-run` | Print the planned config changes without writing files. |
| `--force` | Replace the current plugin list instead of merging into it. |
| `--install` | Install migrated plugins immediately after writing `pez.toml`. |

Migration skips `jorgebucaran/fisher`, ignores comments and blank lines, and
preserves supported `@ref` suffixes from `fish_plugins`.
