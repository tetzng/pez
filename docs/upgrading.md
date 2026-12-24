# Upgrading pez

## 0.6.0

If you already use pez, **review the files on disk before upgrading any
plugins**. This release records a SHA-256 checksum for each file it installs.
A file copied by an older version may have no recorded checksum.

### Before replacing the binary

1. Stop other pez operations. Back up `pez.toml`, `pez-lock.toml`, your
   plugin cache, and your fish configuration together. Check the
   [directory overrides](configuration.md#locations) if you use dotfiles
   or multiple fish configurations.
2. Review `conf.d` before opening a new shell. A previous install may have
   left a startup file behind after an upstream rename. Inspect untracked
   files individually. Some may be your own scripts.
3. [Install the new binary](install.md). Check `pez --version` in each shell.
   Avoid mixing writers from different versions.

### Check existing state

Run these read-only checks first.

```fish
pez config validate
pez list --format table
pez verify
pez doctor --strict
```

A nonzero result from `verify` can mean the old lockfile lacks checksums.
Compare **every** unverified file with a trusted copy from the recorded
commit or local source. Save personal edits separately. Investigate missing,
changed or unexpected files before continuing.

Only after reviewing all unverified files, run
`pez verify --record-unverified` to trust their current contents. Then
repeat `pez verify` and `pez doctor --strict`. Recording checksums does not
authenticate plugin code.

Reading a version 1 lockfile leaves it unchanged. The next save writes
version 2. An older binary may discard checksums. If you need to go back,
stop all writers and restore the matching backup together with the old
binary. See [interrupted operations](configuration.md#interrupted-operations)
if a previous command stopped midway.

### Changes that can affect scripts

- `--force` cannot overwrite edited, unverified or unrelated files. Resolve
  [file conflicts](commands.md#verify) first.
- `list --outdated` exits unsuccessfully when a comparison fails. Check the
  exit status before consuming JSON. Successful empty results are `[]`.
- Check [Git URL and selector rules](configuration.md#peztoml). Remove
  embedded credentials and resolve duplicate entries. A changed explicit
  tag requires [review](commands.md#upgrade) before upgrading.
- Refresh the [fish wrapper](commands.md#activate) with
  `pez activate fish | source` after reviewing startup scripts. The wrapper
  skips unverified hooks. Fish can still load these files at startup.
- When migrating from fisher, run `pez migrate`, `pez install`,
  `pez list --format table` and `pez doctor`. Keep fisher until the
  [migration checks](migrate-from-fisher.md) pass.
