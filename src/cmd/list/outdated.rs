use super::{describe_selection, selected_ref};
use crate::{
    cli, config,
    git::{self, CacheStatus},
    lock_file::Plugin,
    resolver, utils,
};
use serde_derive::Serialize;
use std::path::Path;

#[derive(Serialize)]
struct Row<'a> {
    repo: String,
    selector: Option<String>,
    current: Option<&'a str>,
    latest: Option<String>,
    status: &'static str,
    reason: Option<&'static str>,
}

impl<'a> Row<'a> {
    fn check(plugin: &'a Plugin, config: Option<&config::Config>, data: &Path) -> Self {
        let mut row = Self {
            repo: plugin.repo.as_str(),
            selector: None,
            current: git::valid_commit_prefix(&plugin.commit_sha).then_some(&plugin.commit_sha),
            latest: None,
            status: "current",
            reason: None,
        };
        if let Err((status, reason)) = row.compare(plugin, config, data) {
            row.status = status;
            row.reason = Some(reason);
        }
        row
    }

    fn compare(
        &mut self,
        plugin: &Plugin,
        config: Option<&config::Config>,
        data: &Path,
    ) -> Result<(), (&'static str, &'static str)> {
        if git::is_local_source(&plugin.source) {
            return Err(("skipped", "local_source"));
        }
        let target = config
            .map(|cfg| cfg.target_for(&plugin.repo))
            .transpose()
            .map_err(|_| ("blocked", "invalid_target"))?
            .flatten();
        if target.as_ref().is_some_and(|t| t.source != plugin.source) {
            return Err(("blocked", "source_mismatch"));
        }
        let kind = selected_ref(plugin, target.as_ref());
        let selection = resolver::selection_from_ref_kind(kind);
        self.selector = Some(describe_selection(&selection));
        crate::models::check_remote_url(&plugin.source)
            .map_err(|_| ("blocked", "invalid_source"))?;
        let repo = git::locked_checkout(data, plugin).map_err(|state| match state {
            CacheStatus::Missing => ("skipped", "missing_cache"),
            CacheStatus::OriginMismatch => ("blocked", "origin_mismatch"),
            CacheStatus::RevisionMismatch => ("blocked", "revision_mismatch"),
            CacheStatus::Unsafe => ("blocked", "unsafe_cache"),
            _ => ("blocked", "invalid_cache"),
        })?;
        let latest = git::resolve_selection(&repo, &selection).map_err(|err| {
            if err.is::<git::MissingRef>() {
                ("failed", "missing_ref")
            } else {
                ("failed", "resolution_failed")
            }
        })?;
        let changed = latest != plugin.commit_sha;
        self.latest = Some(latest);
        if changed
            && let resolver::RefKind::Tag(tag) = kind
            && !plugin.switches_tag_to(tag)
        {
            return Err(("blocked", "tag_changed"));
        }
        if changed {
            self.status = "available";
        } else if plugin.selector.as_ref().unwrap_or(&resolver::RefKind::None) != kind {
            self.status = "available";
            self.reason = Some("selector_changed");
        }
        Ok(())
    }

    fn print(&self) {
        print!("{}  {}", self.repo, self.status);
        if let Some(reason) = self.reason {
            print!(" ({reason})");
        }
        if let Some(selector) = &self.selector {
            print!("  {}", selector.escape_debug());
        }
        if let Some(current) = self.current {
            print!("  {current}");
        }
        if let Some(latest) = &self.latest
            && self.current != Some(latest)
        {
            print!(" -> {latest}");
        }
        println!();
    }
}

pub(crate) fn run(format: Option<&cli::ReportFormat>) -> anyhow::Result<()> {
    let (config, _) = utils::load_optional_config()?;
    let lock = utils::load_optional_lock_file()?
        .0
        .unwrap_or_else(crate::lock_file::init);
    lock.index()?;
    let data = utils::load_pez_data_dir()?;
    let rows = lock
        .plugins
        .iter()
        .map(|p| Row::check(p, config.as_ref(), &data))
        .collect::<Vec<_>>();
    if matches!(format, Some(cli::ReportFormat::Json)) {
        println!("{}", serde_json::to_string(&rows)?);
    } else {
        for row in &rows {
            row.print();
        }
    }
    anyhow::ensure!(
        rows.iter()
            .all(|row| matches!(row.status, "current" | "available")
                || row.reason == Some("local_source")),
        "Some remote plugins could not be checked or upgraded safely. Review the reported reasons."
    );
    Ok(())
}
