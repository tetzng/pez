use crate::{cli::PreviewArgs, models::PluginRepo};
use crate::{lock_file::Plugin, models::TargetDir};
use anyhow::Result;
use serde_derive::Serialize;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

pub(crate) type Blocker = (&'static str, anyhow::Error);

#[derive(Serialize)]
pub(crate) struct FileChange {
    pub(crate) path: PathBuf,
    pub(crate) action: &'static str,
    pub(crate) startup: bool,
}

#[derive(Serialize)]
pub(crate) struct Change {
    pub(crate) repo: String,
    action: &'static str,
    pub(crate) from: Option<String>,
    pub(crate) to: Option<String>,
    pub(crate) cache: Option<PathBuf>,
    pub(crate) config: bool,
    pub(crate) lockfile: bool,
    pub(crate) files: Vec<FileChange>,
    reason: Option<&'static str>,
    details: Option<String>,
}

impl Change {
    pub(crate) fn new(repo: &PluginRepo, action: &'static str) -> Self {
        Self {
            repo: repo.as_str(),
            action,
            from: None,
            to: None,
            cache: None,
            config: false,
            lockfile: false,
            files: vec![],
            reason: None,
            details: None,
        }
    }

    pub(crate) fn blocked(repo: &PluginRepo, (reason, err): Blocker) -> Self {
        Self {
            reason: Some(reason),
            details: Some(err.to_string()),
            ..Self::new(repo, "blocked")
        }
    }

    pub(crate) fn compare(
        &mut self,
        root: &Path,
        previous: Option<&Plugin>,
        candidate: &Plugin,
    ) -> Result<()> {
        self.from = previous.map(|p| p.commit_sha.clone());
        self.to = Some(candidate.commit_sha.clone());
        self.lockfile = true;
        let mut selected = HashSet::new();
        for file in &candidate.files {
            let path = file.get_path(root);
            selected.insert(path.clone());
            let action = if path.try_exists()? { "replace" } else { "add" };
            self.files.push(FileChange {
                path,
                action,
                startup: file.dir == TargetDir::ConfD,
            });
        }
        for file in previous.into_iter().flat_map(|p| &p.files) {
            let path = file.get_path(root);
            if !selected.contains(&path) && path.try_exists()? {
                self.files.push(FileChange {
                    path,
                    action: "remove",
                    startup: file.dir == TargetDir::ConfD,
                });
            }
        }
        Ok(())
    }

    fn print(&self) {
        println!("{} {}", self.action, self.repo);
        if let (Some(reason), Some(details)) = (self.reason, &self.details) {
            println!("  {reason}  {details}");
        }
        if let Some(from) = &self.from {
            println!("  from {from}");
        }
        if let Some(to) = &self.to {
            println!("  to {to}");
        }
        if self.config {
            println!("  update pez.toml");
        }
        if self.lockfile {
            println!("  update pez-lock.toml");
        }
        if let Some(cache) = &self.cache {
            println!("  cache {}", cache.display());
        }
        for file in &self.files {
            let kind = if file.startup { " [startup]" } else { "" };
            println!("  {} {}{kind}", file.action, file.path.display());
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Plan {
    pub(crate) requires_confirmation: bool,
    pub(crate) operation: &'static str,
    pub(crate) changes: Vec<Change>,
}

fn print_counts(label: &str, actions: impl Iterator<Item = &'static str>) {
    let mut counts = std::collections::BTreeMap::new();
    for action in actions {
        *counts.entry(action).or_insert(0usize) += 1;
    }
    if !counts.is_empty() {
        let text = counts
            .into_iter()
            .map(|(action, n)| format!("{action} {n}"))
            .collect::<Vec<_>>()
            .join(", ");
        println!("{label}  {text}");
    }
}

impl Plan {
    pub(crate) fn removals(&self) -> HashSet<String> {
        self.changes
            .iter()
            .filter(|c| c.action == "remove")
            .map(|c| c.repo.clone())
            .collect()
    }

    pub(crate) fn report(mut self, args: &PreviewArgs) -> Result<()> {
        for change in &mut self.changes {
            change.files.sort_by(|a, b| a.path.cmp(&b.path));
        }
        if args.json || args.format.is_some() {
            println!("{}", serde_json::to_string_pretty(&self)?);
        } else if self.changes.is_empty() {
            println!("No changes.");
        } else {
            if self.requires_confirmation {
                println!("Removing all plugins will require confirmation.");
            }
            for change in &self.changes {
                change.print();
            }
            if matches!(self.operation, "plan" | "sync") {
                print_counts("Plugins", self.changes.iter().map(|c| c.action));
                print_counts(
                    "Files",
                    self.changes.iter().flat_map(|c| &c.files).map(|f| f.action),
                );
            }
        }
        anyhow::ensure!(
            !self.changes.iter().any(|c| c.action == "blocked"),
            "Some changes are blocked"
        );
        Ok(())
    }
}
