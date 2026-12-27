use super::{Manifest, restore};
use crate::cmd::lock;
use anyhow::{Context, Result};
use serde_derive::Serialize;
use std::collections::BTreeMap;

#[derive(Serialize)]
struct FileChange<'a> {
    path: &'a str,
    action: &'static str,
    content_changed: bool,
    mode_changed: bool,
}

fn file_changes<'a>(old: &'a Manifest, new: &'a Manifest) -> Result<Vec<FileChange<'a>>> {
    let mut paths = BTreeMap::new();
    for file in &old.files {
        paths.insert(&file.key, (Some(file), None));
    }
    for file in &new.files {
        paths.entry(&file.key).or_default().1 = Some(file);
    }
    let mut changes = Vec::new();
    for (key, (before, after)) in paths {
        let (action, content_changed, mode_changed) = match (before, after) {
            (Some(a), Some(b)) if a != b => ("changed", a.sha256 != b.sha256, a.mode != b.mode),
            (None, Some(_)) => ("added", true, false),
            (Some(_), None) => ("removed", true, false),
            _ => continue,
        };
        let path = key
            .relative_path()
            .to_str()
            .context("Invalid saved file name")?;
        changes.push(FileChange {
            path,
            action,
            content_changed,
            mode_changed,
        });
    }
    changes.sort_unstable_by_key(|file| file.path);
    Ok(changes)
}

pub(super) fn run(old: &str, new: &str, json: bool) -> Result<()> {
    let a = restore::named(old)?;
    let b = restore::named(new)?;
    let files = file_changes(&a.data, &b.data)?;
    let empty = crate::lock_file::init();
    let plugins = lock::plugin_changes(
        a.lock.as_ref().unwrap_or(&empty),
        b.lock.as_ref().unwrap_or(&empty),
    )?;
    if json {
        println!(
            "{}",
            serde_json::json!({"from":old,"to":new,"plugins":plugins,"files":files})
        );
        return Ok(());
    }
    if files.is_empty() && plugins.is_empty() {
        println!("No snapshot changes.");
    }
    for plugin in plugins {
        plugin.print_summary();
    }
    for file in files {
        let detail = match (file.content_changed, file.mode_changed) {
            (false, true) => " (permissions only)",
            (true, true) => " (content and permissions)",
            _ => "",
        };
        println!("{}  {}{detail}", file.action, file.path.escape_debug());
    }
    Ok(())
}
