use super::{Manifest, history};
use crate::recovery;
use anyhow::{Result, ensure};
use std::{collections::BTreeMap, path::PathBuf};

struct Change {
    path: PathBuf,
    original: Option<usize>,
    current: Option<usize>,
}

fn changes(before: &Manifest, current: &Manifest) -> Result<Vec<Change>> {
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

pub(crate) fn run() -> Result<()> {
    recovery::check()?;
    let (id, before, current) = history::latest_change()?;
    let changes = changes(&before, &current)?;
    println!("Rollback {id}");
    for change in &changes {
        let action = match (change.original, change.current) {
            (None, _) => "remove",
            (_, None) => "restore",
            _ => "replace",
        };
        println!("{action} {}", change.path.to_string_lossy().escape_debug());
    }
    Ok(())
}
