# Migrate from Fisher

`pez migrate` imports the plugin list into `pez.toml`. It leaves Fisher's
ownership records and existing files in place.

**Pause Fisher installs, updates and removals, including dotfiles jobs.**
[Fisher 5](https://github.com/jorgebucaran/fisher/releases/tag/5.0.0)
can adopt identical files already installed by pez. A later Fisher removal
can delete them. Moving Fisher files aside and reinstalling with pez also
leaves the old records pointing at the new files.

## Recommended flow

1. Make a private backup of the full fish configuration, including
   `fish_variables`, custom plugin directories and any existing pez config,
   lockfile and cache. Do this before the first Fisher 5 command. Even
   `fisher --version` can convert Fisher 4 universal variables to
   `fisher_records` and erase the old per-plugin variables.
2. On an existing Fisher 5 setup, run `pez migrate --check` after the
   backup. Resolve warnings about missing or shared files before changing
   either setup. A successful check covers only existing records.
3. Try the migration in a separate fish setup first. Copy only the reviewed
   `fish_plugins` into a clean fish configuration directory. Keep its data,
   cache and install target separate from your live setup. Check the
   [directory overrides](configuration.md#locations) before continuing.
4. Run `pez migrate --dry-run`. Compare every entry and skipped line with
   `fish_plugins`. Review the [source and revision](#review-the-import)
   before applying changes.
5. Run `pez migrate` and inspect `pez.toml`. Review startup code with
   `pez diff --install --conf-d` before a first install. This can fetch
   remote code. Check that each destination has [one manager](#verify-file-ownership).
6. In the reviewed setup, run these commands in fish.

```fish
pez activate fish | source
pez install
pez list --format table
pez verify
pez doctor --strict
```

Check functions, completions, startup scripts and themes in a fresh shell.
Review any exclusions from `pez install --dry-run`. Fisher may have
copied supporting files that fall outside the [pez copy rules](configuration.md#copy-rules).
If a plugin relies on one, keep the old setup available while you check
its installation instructions. Do not remove the only copy of its data.
Review each warning. Persist [activation](configuration.md#hooks-and-activation)
only after checking the startup files. Keep the previous setup backed up
and inactive when switching. Never run `fisher list | fisher remove` on
paths that pez now uses.

A list copied to a clean setup has no inventory. This is expected there.
Use `--dry-run` for the list. A strict check reports unknown ownership
without records. The `--install` shortcut refuses to install while either
directory contains `fisher_records`. Never delete records to make the
shortcut run. The separate `pez install` step still needs your ownership
review.

## Save a Fisher 5 backup

Before migration, pez can copy the files in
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

Stop and compare it with the backup. Keep personal edits and remove the
conflicting entry from the proposed configuration. A fresh pez install
refuses an existing file even when its contents match. With `--install`,
the config may already have been written.

If transferring a plugin in place, first verify the new setup separately.
Resolve Fisher ownership while the old files still belong exclusively to
Fisher, before installing their replacements. Fisher removal can run hooks
and edit `fish_plugins`. If the paths are already shared or ownership is
uncertain, leave both managers paused and use a clean target.

## Verify file ownership

`pez doctor` reads the
[Fisher 5 inventory](https://github.com/jorgebucaran/fisher/blob/5.0.0/functions/fisher.fish)
in the runtime fish config directory when available. Look for `fisher_files`.
The check compares recorded paths under the install target with the
lockfile, including functions, completions, startup scripts and themes.

A shared path means both managers list it. On a case-insensitive target,
different spellings can refer to the same file. The Fisher backup saves
each destination once and keeps the lockfile spelling for shared files.
Either record could be stale. Use `pez files --all` with an existing
lockfile. Both `pez verify` and `pez status --strict` can pass while
`pez doctor --strict` warns that both managers claim the same files.

A nonempty `fish_plugins` without records raises an unknown ownership
warning even in a clean setup. This is expected if you copied only the
list for a trial. An empty inventory also raises a warning. Compare the
full backup manually. Only after confirming that Fisher has never owned
files in the new target, keep the trial copy of the list outside that
target and rerun `pez doctor --strict`. Leave the original setup intact.

A custom `fisher_path`, a directory listed as an asset or a [failed inventory write](https://github.com/jorgebucaran/fisher/issues/846)
can leave files outside the scope of a snapshot. If files have already
disappeared, inspect `pez verify` and preview repairs with `pez doctor --fix`
before restoring anything.

## Review the import

- Check the path printed by `pez migrate --dry-run`. With
  `PEZ_TARGET_DIR`, migration reads `fish_plugins` from the install target.
  Fisher keeps its list in the fish configuration directory. If these
  differ, compare both files and preview a reviewed copy in a clean setup.
- Migration skips blank lines, comments and the GitHub repository
  `jorgebucaran/fisher` in any letter case. For duplicate GitHub entries,
  review the final spelling and selector. A merge keeps an existing
  differently spelled entry in `pez.toml`.
- Migration stops if two local directories share a name. Leave the second
  entry out of your working copy of the list, then add it to `pez.toml`
  with a [distinct local ID](configuration.md#peztoml).
  Check relative paths from the working directory.
- Check every skipped line against the [source formats](#source-formats)
  below. Keep a private copy of the original list.
- Check the selector in the preview. Migration converts a bare 40-digit
  hexadecimal ID on a repository name to `commit`. If you imported it
  with 0.7.0, check for an incorrect `version` field in `pez.toml`.
  Confirm short IDs against the full commit before installing.
- For an exact tag use `tag = "v6"`. A `version = "v6"` selector can choose
  a branch or a newer tag such as `v6.1.0`. Use `branch` for a branch.
  The special value `latest` selects the default branch. Use an explicit
  tag or branch to request a literal name such as `latest` or a hex ID.
- A normal merge can save a partial list. Check every warning before
  installing. If all plugins are unsupported, migration fails. Fisher
  itself and comments are expected skips.
- Resolve unsupported sources and ambiguous revisions in a private copy
  of the list. Both `--force` and `--install` stop on unresolved input,
  including in previews. Version 0.7.0 can replace the list or install
  a subset in these cases. Avoid both options on that version.

## Source formats

| Entry in `fish_plugins` | How to migrate |
| --- | --- |
| `owner/repo` or `github.com/owner/repo` | Review the GitHub name and selector. |
| `codeberg.org/owner/repo` or `forge.example/owner/repo` | Confirm that the host serves Git over HTTPS at that path. |
| `gitlab.com/group/team/repo` | Keep the shorthand to preserve all groups in the ID. Full URLs have different IDs as described below. |
| `git@host:group/team/repo.git` | Check [SSH path handling](#ssh-paths) before changing the URL form. |
| `owner/repo//fish` | Keep the [subdirectory](configuration.md#plugin-subdirectories) in the shorthand ID. Review the files under that directory before installing. |
| `git.sr.ht/~owner/repo` | Keep the tilde in the owner. The shorthand uses HTTPS. For SSH, preserve the original SCP-style address. |
| `~/plugins/example` | Check the expanded path and directory name. Maintain the checkout yourself. Use `pez upgrade --include-local` to refresh changed copies. |

A full URL keeps the complete Git path. The repository ID uses the host
and the last two path components. For example, `a/team/plugin` and
`b/team/plugin` on the same host would share an ID and a cache path.
Migration stops if those namespaces collide in the list or during a merge.
For new GitLab.com entries, use the nested shorthand to distinguish
groups. For other hosts, use separate local checkouts with distinct IDs.
Check their installed filenames for conflicts too.

Fisher can download archives with credentials from `.netrc`. A successful
Fisher download does not establish Git access for pez. Confirm private
access in an isolated setup before switching. For SSH or a Git credential
helper, [opt in for the host](configuration.md#private-git-repositories).
Keep credentials out of URLs,
`fish_plugins`, config files and diagnostic reports.

## Command Mapping

| fisher | pez |
| --- | --- |
| `fisher install owner/repo` | `pez install owner/repo` |
| `fisher remove owner/repo` | `pez uninstall owner/repo` |
| `fisher update` | `pez upgrade` for Git plugins. Add `--include-local` to refresh local copies. |
| `fisher list` | `pez list --format table` |
| Manual checks | `pez doctor` |

## Common Pitfalls

- Without `pez activate fish | source`, install and upgrade still run, but
  hooks may not affect the current interactive shell. The wrapper refreshes
  [matching functions and completions](commands.md#activate). Check
  custom overrides, mixed completion rules and dynamic definitions in a
  fresh shell.
- As in Fisher 5, install, update and uninstall handlers receive the plugin
  as one argument. pez uses the [locked ID and selector](configuration.md#hooks-and-activation)
  or the local path. Reload the wrapper after upgrading. For compatibility
  with older pez versions, check `set -q argv[1]` before reading it.
  Use the wrapper for uninstall handlers defined in the plugin itself.
  [Direct commands](configuration.md#hooks-and-activation) start fish
  after removal. `--no-hooks` cannot prevent fish from loading `conf.d`
  on the next startup.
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

Stop both managers. If you used a separate setup, switch back to the
untouched original. Otherwise save any new edits separately and restore
the matching backup of the configuration, variables, plugin files and
pez state together. Check the inventory and startup code before resuming
Fisher. Restoring only `fish_plugins` cannot undo a transfer or reverse
side effects of plugin code.
