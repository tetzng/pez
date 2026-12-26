use crate::{cli::PreviewArgs, models::PluginRepo};
use anyhow::Result;
use serde_derive::Serialize;
use std::path::PathBuf;

pub(crate) type Blocker = (&'static str, anyhow::Error);

#[derive(Serialize)]
pub(crate) struct FileChange {
    pub(crate) path: PathBuf,
    pub(crate) action: &'static str,
    pub(crate) startup: bool,
}

#[derive(Serialize)]
pub(crate) struct Change {
    repo: String,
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
    pub(crate) operation: &'static str,
    pub(crate) changes: Vec<Change>,
}

impl Plan {
    pub(crate) fn report(mut self, args: &PreviewArgs) -> Result<()> {
        for change in &mut self.changes {
            change.files.sort_by(|a, b| a.path.cmp(&b.path));
        }
        if args.format.is_some() {
            println!("{}", serde_json::to_string_pretty(&self)?);
        } else if self.changes.is_empty() {
            println!("No changes.");
        } else {
            for change in &self.changes {
                change.print();
            }
        }
        anyhow::ensure!(
            !self.changes.iter().any(|c| c.action == "blocked"),
            "Some changes are blocked"
        );
        Ok(())
    }
}
