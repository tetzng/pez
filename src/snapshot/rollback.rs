use super::{Key, Manifest, history, regular, restore, store};
use crate::{lock_file, recovery};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

pub(super) struct Change {
    path: PathBuf,
    original: Option<usize>,
    current: Option<usize>,
}

pub(super) fn changes(before: &Manifest, current: &Manifest) -> Result<Vec<Change>> {
    let mut paths = BTreeMap::new();
    for (i, file) in before.files.iter().enumerate() {
        paths.insert(&file.key, (Some(i), None));
    }
    for (i, file) in current.files.iter().enumerate() {
        paths.entry(&file.key).or_default().1 = Some(i);
    }
    let mut changes = Vec::new();
    for (key, (original, installed)) in paths {
        if let (Some(old), Some(new)) = (original, installed)
            && before.files[old] == current.files[new]
        {
            continue;
        }
        let path = key.path(&current.setup)?;
        if installed.is_none() {
            ensure!(
                !path.try_exists()?,
                "Cannot replace untracked file {}",
                path.display()
            );
        }
        changes.push(Change {
            path,
            original,
            current: installed,
        });
    }
    Ok(changes)
}

pub(crate) fn run(apply: Option<&str>) -> Result<()> {
    recovery::check()?;
    let (id, before, current) = history::latest_change()?;
    let changes = changes(&before, &current)?;
    if let Some(reviewed) = apply {
        ensure!(
            reviewed == id,
            "Latest change differs from the requested ID. Preview again"
        );
    }
    println!("Rollback {id}");
    print(&changes);
    if apply.is_none() {
        println!("Apply with pez rollback --apply {id}");
        return Ok(());
    }
    apply_reviewed(
        &store(false)?.join(&id),
        &changes,
        &before,
        &current,
        history::Action::Rollback,
    )
}

pub(super) fn print(changes: &[Change]) {
    for change in changes {
        let action = match (change.original, change.current) {
            (None, _) => "remove",
            (_, None) => "restore",
            _ => "replace",
        };
        println!("{action} {}", change.path.to_string_lossy().escape_debug());
    }
}

pub(super) fn apply_reviewed(
    dir: &Path,
    changes: &[Change],
    before: &Manifest,
    current: &Manifest,
    action: history::Action,
) -> Result<()> {
    let backup = history::start(action)?;
    let result = if current.setup == backup.data.setup && current.files == backup.data.files {
        apply_changes(dir, changes, before, current)
    } else {
        Err(anyhow::anyhow!(
            "Files changed while backing up the current setup"
        ))
    };
    if let Err(err) = backup.finish(result.is_ok()) {
        tracing::warn!("Could not finalize recovery history: {err:#}");
    }
    result
}

fn apply_changes(
    dir: &Path,
    changes: &[Change],
    before: &Manifest,
    current: &Manifest,
) -> Result<()> {
    let mut pending = Vec::new();
    for change in changes {
        if let Some(index) = change.original {
            let file = &before.files[index];
            let path = file.key.path(&before.setup)?;
            let output = restore::prepare(&dir.join(index.to_string()), file, &path)?;
            pending.push((output, path, file));
        }
    }
    pending.sort_by_key(|(_, _, file)| !matches!(file.key, Key::Asset(_)));
    let operation = if before.command.is_some() {
        "rollback"
    } else {
        "snapshot-restore"
    };
    let mut journal = recovery::Recovery::begin(&Key::Lock.path(&current.setup)?, operation)?;
    let mut staged = Vec::new();
    let result = (|| -> Result<()> {
        for change in changes {
            let Some(index) = change.current else {
                continue;
            };
            let file = &current.files[index];
            let path = file.key.path(&current.setup)?;
            let parent = path.parent().context("Missing rollback directory")?;
            let mut temp = super::private_dir(parent, ".pez-rollback-")?;
            let old = temp.path().join("original");
            journal.record("stage", &path, Some(&old))?;
            fs::rename(&path, &old)?;
            temp.disable_cleanup(true);
            staged.push((path, temp));
            let input = regular(&old)?;
            ensure!(
                super::mode(&input)? == file.mode
                    && lock_file::copy_and_hash(input, io::sink())? == file.sha256,
                "File changed during rollback or restore"
            );
        }
        restore::publish(pending, &current.setup, &mut journal)
    })();
    for (path, temp) in staged.into_iter().rev() {
        let old = temp.path().join("original");
        if result.is_err() && fs::hard_link(&old, &path).is_err() {
            journal.preserve();
            tracing::warn!("Review staged file {} before continuing", old.display());
            continue;
        }
        if let Err(err) = temp.close() {
            tracing::warn!("Could not clean up rollback staging: {err}");
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::{Saved, Setup};

    #[test]
    fn late_edit_restores_staged_files_including_the_edit() -> Result<()> {
        let root = tempfile::tempdir()?;
        let empty = || Manifest {
            version: 1,
            setup: Setup {
                config: root.path().to_owned(),
                target: root.path().to_owned(),
            },
            files: Vec::new(),
            command: None,
            created_at: 0,
        };
        let mut current = empty();
        let before = empty();
        for key in [Key::Config, Key::Lock] {
            let path = key.path(&current.setup)?;
            fs::write(&path, "old")?;
            let input = regular(&path)?;
            let mode = crate::snapshot::mode(&input)?;
            let sha256 = lock_file::copy_and_hash(input, io::sink())?;
            current.files.push(Saved { key, sha256, mode });
        }
        let plan = changes(&before, &current)?;
        let lock = root.path().join("pez-lock.toml");
        fs::write(&lock, "late edit")?;
        let error = apply_changes(root.path(), &plan, &before, &current).unwrap_err();
        assert!(error.to_string().contains("changed during rollback"));
        assert_eq!(fs::read_to_string(root.path().join("pez.toml"))?, "old");
        assert_eq!(fs::read_to_string(lock)?, "late edit");
        assert_eq!(fs::read_dir(root.path())?.count(), 2);
        Ok(())
    }
}
