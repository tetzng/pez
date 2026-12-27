use crate::lock_file::{self, LockFile, Plugin};
use anyhow::{Context, Result};
use serde_derive::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
};

#[derive(Serialize)]
struct Report<'a> {
    from_version: u32,
    to_version: u32,
    plugins: Vec<Change<'a>>,
}

#[derive(Serialize)]
pub(crate) struct Change<'a> {
    repo: String,
    action: &'static str,
    from: Option<&'a str>,
    to: Option<&'a str>,
    fields: Vec<&'static str>,
    files: Vec<FileChange<'a>>,
}

#[derive(Serialize)]
struct FileChange<'a> {
    action: &'static str,
    path: String,
    previous_path: Option<String>,
    from: Option<&'a str>,
    to: Option<&'a str>,
}

pub(super) fn run(old: &Path, new: &Path, json: bool) -> Result<()> {
    let read = |path: &Path| {
        lock_file::load(path).with_context(|| format!("Cannot read lockfile {}", path.display()))
    };
    let before = read(old)?;
    let after = read(new)?;
    let report = Report {
        from_version: before.version,
        to_version: after.version,
        plugins: plugin_changes(&before, &after)?,
    };
    if json {
        println!("{}", serde_json::to_string(&report)?);
    } else {
        report.print();
    }
    Ok(())
}

pub(crate) fn plugin_changes<'a>(old: &'a LockFile, new: &'a LockFile) -> Result<Vec<Change<'a>>> {
    let before = old.index()?;
    let after = new.index()?;
    let repos = before.keys().chain(after.keys()).collect::<BTreeSet<_>>();
    let mut plugins = Vec::new();
    for repo in repos {
        let left = before.get(repo).copied();
        let right = after.get(repo).copied();
        let files = file_changes(left, right);
        let mut fields = Vec::new();
        let action = match (left, right) {
            (Some(a), Some(b)) => {
                for (field, changed) in [
                    ("source", a.source != b.source),
                    ("name", a.name != b.name),
                    ("commit_sha", a.commit_sha != b.commit_sha),
                    ("selector", a.selector != b.selector),
                    (
                        "pinned_from",
                        a.metadata.pinned_from != b.metadata.pinned_from,
                    ),
                    (
                        "source_sha256",
                        a.metadata.source_sha256 != b.metadata.source_sha256,
                    ),
                ] {
                    if changed {
                        fields.push(field);
                    }
                }
                if fields.is_empty() && files.is_empty() {
                    continue;
                }
                if a.source != b.source {
                    "moved"
                } else {
                    "changed"
                }
            }
            (None, Some(_)) => "added",
            (Some(_), None) => "removed",
            (None, None) => continue,
        };
        plugins.push(Change {
            repo: repo.clone(),
            action,
            from: left.map(revision),
            to: right.map(revision),
            fields,
            files,
        });
    }
    Ok(plugins)
}

fn revision(plugin: &Plugin) -> &str {
    let id = &plugin.commit_sha;
    if id == "local" || crate::git::valid_commit_prefix(id) {
        id
    } else {
        "<invalid>"
    }
}

type Files<'a> = BTreeMap<String, Option<&'a str>>;

fn files(plugin: Option<&Plugin>) -> Files<'_> {
    plugin
        .into_iter()
        .flat_map(|p| &p.files)
        .map(|file| {
            let path = file.get_path(Path::new("")).to_string_lossy().into_owned();
            (path, file.sha256.as_deref())
        })
        .collect()
}

fn unique_paths<'a>(files: &Files<'a>) -> HashMap<&'a str, Option<String>> {
    let mut paths = HashMap::new();
    for (path, hash) in files {
        if let Some(hash) = hash {
            paths
                .entry(*hash)
                .and_modify(|entry| *entry = None)
                .or_insert_with(|| Some(path.clone()));
        }
    }
    paths
}

fn file_changes<'a>(old: Option<&'a Plugin>, new: Option<&'a Plugin>) -> Vec<FileChange<'a>> {
    let before = files(old);
    let mut after = files(new);
    let old_paths = unique_paths(&before);
    let new_paths = unique_paths(&after);
    let mut changes = Vec::new();
    for (path, &from) in &before {
        if let Some(to) = after.remove(path) {
            if from != to {
                changes.push(FileChange {
                    action: "changed",
                    path: path.clone(),
                    previous_path: None,
                    from,
                    to,
                });
            }
        } else if let Some(hash) = from
            && let Some(Some(_)) = old_paths.get(hash)
            && let Some(Some(dest)) = new_paths.get(hash)
            && !before.contains_key(dest)
        {
            after.remove(dest);
            changes.push(FileChange {
                action: "moved",
                path: dest.clone(),
                previous_path: Some(path.clone()),
                from,
                to: from,
            });
        } else {
            changes.push(FileChange {
                action: "removed",
                path: path.clone(),
                previous_path: None,
                from,
                to: None,
            });
        }
    }
    changes.extend(after.into_iter().map(|(path, to)| FileChange {
        action: "added",
        path,
        previous_path: None,
        from: None,
        to,
    }));
    changes.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    changes
}

impl Change<'_> {
    pub(crate) fn print_summary(&self) {
        println!(
            "{}  {}  {} -> {}",
            self.action,
            self.repo,
            self.from.unwrap_or("-"),
            self.to.unwrap_or("-")
        );
        if !self.fields.is_empty() {
            println!("  {}", self.fields.join(", "));
        }
    }
}

impl Report<'_> {
    fn print(&self) {
        if self.from_version != self.to_version {
            println!(
                "Lockfile version  {} -> {}",
                self.from_version, self.to_version
            );
        } else if self.plugins.is_empty() {
            println!("No lockfile changes.");
        }
        for plugin in &self.plugins {
            plugin.print_summary();
            for file in &plugin.files {
                let path = file.path.escape_debug();
                if let Some(previous) = &file.previous_path {
                    println!("  {}  {} -> {path}", file.action, previous.escape_debug());
                } else if file.action == "changed" {
                    println!(
                        "  changed  {path}  {} -> {}",
                        file.from.unwrap_or("unverified"),
                        file.to.unwrap_or("unverified")
                    );
                } else {
                    println!("  {}  {path}", file.action);
                }
            }
        }
    }
}
