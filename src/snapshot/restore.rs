use super::{Key, Manifest, Saved, Setup, manifest, regular, store, valid_name};
use crate::{config, lock_file, recovery};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

fn hash(path: &Path) -> Result<String> {
    lock_file::copy_and_hash(regular(path)?, io::sink())
}

pub(super) struct Named {
    dir: PathBuf,
    pub(super) data: Manifest,
    pub(super) lock: Option<lock_file::LockFile>,
}

pub(super) fn named(name: &str) -> Result<Named> {
    ensure!(valid_name(name), "Invalid snapshot name");
    let dir = store(false)?.join(name);
    let data = manifest(&dir).with_context(|| format!("Cannot read snapshot {name}"))?;
    ensure!(data.command.is_none(), "Expected a named snapshot");
    let lock = validate(&dir, &data).with_context(|| format!("Cannot validate snapshot {name}"))?;
    Ok(Named { dir, data, lock })
}

pub(super) fn validate(dir: &Path, data: &Manifest) -> Result<Option<lock_file::LockFile>> {
    ensure!(
        data.setup == Setup::current()?,
        "Snapshot belongs to another setup"
    );
    let mut expected = BTreeMap::new();
    let mut actual = BTreeMap::new();
    let mut keys = BTreeSet::new();
    let mut records = None;
    let mut saved_lock = None;
    for (i, file) in data.files.iter().enumerate() {
        let blob = dir.join(i.to_string());
        ensure!(hash(&blob)? == file.sha256, "Damaged snapshot file {i}");
        ensure!(keys.insert(&file.key), "Duplicate snapshot path");
        match &file.key {
            Key::Config => {
                config::load(&blob)?;
            }
            Key::Lock => {
                let lock = lock_file::load(&blob)?;
                lock.index()?;
                for plugin in &lock.plugins {
                    plugin.check_source_digest()?;
                    for file in &plugin.files {
                        expected.insert(
                            file.get_path(Path::new("")),
                            file.sha256.clone().context("Missing file hash")?,
                        );
                    }
                }
                saved_lock = Some(lock);
            }
            Key::Asset(path) => {
                actual.insert(path.clone(), file.sha256.clone());
            }
            Key::FisherRecords => records = Some(blob),
            Key::FishPlugins | Key::Startup => {}
        }
    }
    let fisher = records.is_some();
    ensure!(
        !fisher || data.command.is_none(),
        "Unexpected fisher records in automatic backup"
    );
    ensure!(
        fisher == keys.contains(&Key::FishPlugins) && (fisher || !keys.contains(&Key::Startup)),
        "Incomplete fisher backup"
    );
    ensure!(
        data.command.is_some()
            || fisher
            || keys.contains(&Key::Config)
            || keys.contains(&Key::Lock),
        "Empty snapshot"
    );
    if let Some(records) = records {
        for asset in super::fisher_assets(&records, expected.keys())? {
            ensure!(actual.remove(&asset).is_some(), "Missing fisher asset");
        }
    }
    if data
        .command
        .is_some_and(super::history::Action::accepts_missing)
    {
        expected.retain(|key, _| actual.contains_key(key));
    }
    ensure!(expected == actual, "Snapshot does not match its lockfile");
    Ok(saved_lock)
}

pub(super) fn prepare(blob: &Path, file: &Saved, path: &Path) -> Result<NamedTempFile> {
    let parent = path.parent().context("Missing restore directory")?;
    fs::create_dir_all(parent)?;
    let output = NamedTempFile::new_in(parent)?;
    let digest = lock_file::copy_and_hash(regular(blob)?, output.as_file())?;
    ensure!(digest == file.sha256, "Snapshot changed during restore");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        output
            .as_file()
            .set_permissions(fs::Permissions::from_mode(file.mode & 0o777))?;
    }
    #[cfg(not(unix))]
    {
        let mut permissions = output.as_file().metadata()?.permissions();
        permissions.set_readonly(file.mode != 0);
        output.as_file().set_permissions(permissions)?;
    }
    output.as_file().sync_all()?;
    Ok(output)
}

pub(super) fn publish(
    pending: Vec<(NamedTempFile, PathBuf, &Saved)>,
    setup: &Setup,
    recovery: &mut recovery::Recovery,
) -> Result<()> {
    let mut created: Vec<(PathBuf, &Saved)> = Vec::new();
    for (temp, path, file) in pending {
        let result = (|| -> Result<()> {
            file.key.path(setup)?;
            recovery.record("copy", &path, None)?;
            temp.persist_noclobber(&path)
                .with_context(|| format!("Cannot restore {}", path.display()))?;
            Ok(())
        })();
        if let Err(err) = result {
            for (path, file) in created.into_iter().rev() {
                if file.key.path(setup).is_err()
                    || !hash(&path).is_ok_and(|sha| sha == file.sha256)
                    || fs::remove_file(&path).is_err()
                {
                    recovery.preserve();
                    tracing::warn!("Check {} after failed restore", path.display());
                }
            }
            return Err(err);
        }
        created.push((path, file));
    }
    recovery.state_saved(&setup.config.join("pez-lock.toml"));
    Ok(())
}

fn replace(saved: &Named, name: &str, apply: Option<&str>) -> Result<()> {
    let Named { dir, data, lock } = saved;
    ensure!(
        !data.files.iter().any(|f| f.key == Key::FisherRecords),
        "Fisher snapshots support missing-file restoration only"
    );
    let index = data
        .files
        .iter()
        .position(|f| f.key == Key::Config)
        .context("Managed replacement requires a saved configuration")?;
    let config = config::load(&dir.join(index.to_string()))?;
    lock.as_ref()
        .context("Managed replacement requires a saved lockfile")?
        .check_config(&config)?;
    let current = super::capture(None, None)?;
    ensure!(current.setup == data.setup, "Setup changed during review");
    let live_config = config::load(&Key::Config.path(&current.setup)?)
        .context("Managed replacement requires the current configuration")?;
    lock_file::load(&Key::Lock.path(&current.setup)?)
        .context("Managed replacement requires the current lockfile")?
        .check_config(&live_config)?;
    let reviewed = serde_json::to_vec(&(name, data, &current.files))?;
    let id = lock_file::copy_and_hash(&reviewed[..], io::sink())?;
    if let Some(requested) = apply {
        ensure!(requested == id, "Restore plan changed. Preview again");
    }
    let changes = super::rollback::changes(data, &current)?;
    if changes.is_empty() {
        println!("No files to restore");
        return Ok(());
    }
    super::rollback::print(&changes);
    if apply.is_none() {
        println!(
            "This plan can replace config edits and remove tracked files. A reverse backup will be saved."
        );
        println!("Apply with pez snapshot restore {name} --replace-managed --apply {id}");
        return Ok(());
    }
    super::rollback::apply_reviewed(
        dir,
        &changes,
        data,
        &current,
        super::history::Action::Restore,
    )
}

pub(super) fn run(
    name: &str,
    dry_run: bool,
    replace_managed: bool,
    apply: Option<&str>,
) -> Result<()> {
    recovery::check()?;
    let saved = named(name)?;
    if replace_managed {
        return replace(&saved, name, apply);
    }
    let Named { dir, data, .. } = saved;

    let mut missing = Vec::new();
    for (i, file) in data.files.iter().enumerate() {
        let path = file.key.path(&data.setup)?;
        if path.try_exists()? {
            ensure!(
                hash(&path)? == file.sha256,
                "Refusing to overwrite changed file {}",
                path.display()
            );
        } else {
            missing.push((i, path, file));
        }
    }
    if missing.is_empty() {
        println!("No files to restore");
        return Ok(());
    }
    missing.sort_by_key(|(_, _, file)| !matches!(file.key, Key::Asset(_)));
    for (_, path, _) in &missing {
        println!("restore {}", path.to_string_lossy().escape_debug());
    }
    if dry_run {
        return Ok(());
    }

    let mut pending = Vec::new();
    for (i, path, file) in missing {
        file.key.path(&data.setup)?;
        let output = prepare(&dir.join(i.to_string()), file, &path)?;
        pending.push((output, path, file));
    }
    Key::Config.path(&data.setup)?;
    let lock = Key::Lock.path(&data.setup)?;
    let mut recovery = recovery::Recovery::begin(&lock, "snapshot-restore")?;
    publish(pending, &data.setup, &mut recovery)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn late_collision_keeps_the_new_file_and_reverts_earlier_copies() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let setup = Setup {
            config: temp.path().to_owned(),
            target: temp.path().to_owned(),
        };
        let first = Saved {
            key: Key::Config,
            sha256: lock_file::copy_and_hash(&b"original"[..], io::sink())?,
            mode: 0o600,
        };
        let second = Saved {
            key: Key::Lock,
            sha256: first.sha256.clone(),
            mode: 0o600,
        };
        let mut pending = Vec::new();
        for file in [&first, &second] {
            let mut output = NamedTempFile::new_in(temp.path())?;
            output.write_all(b"original")?;
            pending.push((output, file.key.path(&setup)?, file));
        }
        fs::write(second.key.path(&setup)?, "concurrent change")?;
        let mut recovery = recovery::Recovery::begin(&second.key.path(&setup)?, "restore")?;
        assert!(publish(pending, &setup, &mut recovery).is_err());
        assert!(!first.key.path(&setup)?.exists());
        assert_eq!(
            fs::read_to_string(second.key.path(&setup)?)?,
            "concurrent change"
        );
        Ok(())
    }
}
