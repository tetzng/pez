# Migrate from fisher

pez can import fisher's `fish_plugins` into `pez.toml`. Keep the migration
reversible until `pez doctor` reports a setup you trust.

## Recommended Flow

1. Back up your fish config.
2. Enable current-shell activation.

```fish
pez activate fish | source
```

3. Preview the import.

```fish
pez migrate --dry-run
```

4. Import `fish_plugins`.

```fish
pez migrate
```

5. Install and verify.

```fish
pez install
pez list --format table
pez doctor
```

6. Remove or disable fisher only after verification.

## Save a Fisher 5 backup

Before migration, the development branch can copy the files in
`fisher_records` together with `fish_plugins` and any `config.fish`:

```fish
pez snapshot create before-migration --fisher
pez snapshot list
```

This backup may contain secrets. Keep the data directory private.
Also keep a separate backup of your entire fish config. The snapshot
does not cover universal variables, unlisted files or custom install
roots. If you have no Fisher 5 records, use your full backup instead.

To recover missing files after reviewing your current state, run
`pez snapshot restore before-migration --dry-run`, then
`pez snapshot restore before-migration`. Changed files block restoration.
Compare them with your separate backup before moving anything aside.
The restore leaves extra files in place and does not start a shell.

## If a file already exists

An active fisher installation may already own some of the same paths. pez
stops before copying plugin files when it finds a conflict. An import with
`--install` may already have written the plugin list to `pez.toml`.

Compare the reported path with your backup and inspect `pez files --all`
if you have a lockfile. Keep personal files in place and remove conflicting
entries from `pez.toml`. For a file you intend to transfer from fisher, move
the backed-up file out of the active fish directory before retrying
`pez install`. Avoid running fisher updates while verifying the migration.
Run `pez list --format table` and `pez doctor` before retiring fisher.

## Verify file ownership

On the development branch, `pez doctor` reads the
[Fisher 5 inventory](https://github.com/jorgebucaran/fisher/blob/5.0.0/functions/fisher.fish)
in the runtime fish config directory when available. Look for `fisher_files`.
The check compares recorded paths under the install target with the
lockfile, including functions, completions, startup scripts and themes.

A shared path means both managers list it. On a case-insensitive target,
different spellings can refer to the same file. The Fisher backup saves
each destination once and keeps the lockfile spelling for shared files.
Either record could be stale.
Check the backup, `pez files --all` and `pez verify` before removing anything.
A missing path may be a file you moved aside intentionally. Files outside
the install target are ignored. Without `fisher_records`, compare your backup
manually. A line in `fish_plugins` alone does not establish file ownership.

## Faster Flow

Use `--install` when `pez migrate --dry-run` shows entries that do not need
manual edits before install:

```fish
pez activate fish | source
pez migrate --install
pez list --format table
pez doctor
```

## What migrate does

- Reads fisher's `fish_plugins`.
- Ignores blank lines and comments.
- Skips `jorgebucaran/fisher`.
- Merges imported entries into `pez.toml` by default.
- Preserves supported ref suffixes such as `owner/repo@2.0.0`,
  `owner/repo@tag:v1`, `owner/repo@branch:main`, and
  `owner/repo@commit:<sha>`.

Use `--force` only when you want the imported list to replace the current
`pez.toml` plugin list.

## What migrate does not do

- It does not edit `config.fish` to persist activation.
- It does not remove fisher from your shell config.
- It does not recover manual edits inside plugin-managed files.
- It does not sandbox or verify plugin code.

## Command Mapping

| fisher | pez |
| --- | --- |
| `fisher install owner/repo` | `pez install owner/repo` |
| `fisher remove owner/repo` | `pez uninstall owner/repo` |
| `fisher update` | `pez upgrade` |
| `fisher list` | `pez list --format table` |
| Manual checks | `pez doctor` |

## Common Pitfalls

- Without `pez activate fish | source`, install and upgrade still run, but
  hooks may not affect the current interactive shell.
- fisher itself being absent from `pez.toml` is expected. `pez migrate` skips it.
- URL-style fisher entries with ambiguous `@ref` suffixes may be ignored. Convert
  them to shorthand form or write explicit `url` entries in `pez.toml`.
- SCP-style SSH entries such as `git@host:owner/repo.git` keep their SSH
  syntax by default. Migration skips URLs with embedded credentials, queries or
  fragments. Check the reported line numbers in `fish_plugins` and use
  URLs without secrets before retrying.

## SSH paths

Run `pez migrate --dry-run --ssh-urls` to preview explicit SSH URLs. For
example, `git@host:group/team/repo.git` becomes
`ssh://git@host/group/team/repo.git`. This only affects imported sources.
Existing SSH URLs and `fish_plugins` are unchanged.

Check the path on your host before applying `pez migrate --ssh-urls`.
A server can resolve the [SCP form](https://git-scm.com/docs/git-clone#_git_urls)
relative to the login directory and the URL form from the root. Keep the
default when these refer to different repositories. Conversion skips home
shortcuts, empty or dot segments and paths outside the repository naming
rules. Check any skipped lines manually. After reviewing the result, use
`pez install`, `pez list --format table` and `pez doctor`.

## Rollback

1. Keep the backed-up fisher files until the migration is verified.
2. Remove migrated entries from `pez.toml`, or uninstall the migrated repos
   explicitly.

```fish
pez uninstall owner/repo
```

3. If you removed entries from `pez.toml`, prune the lockfile-only plugins.

```fish
pez prune --force --yes
```

4. Remove or comment out `pez activate fish` from `config.fish`.
5. Re-enable fisher.
6. Restore `fish_plugins` from backup and run fisher's install flow.
