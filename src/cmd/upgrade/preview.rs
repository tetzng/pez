use super::{Config, LockFile, PluginRepo, Upgrade, prepare_upgrade};
use crate::{
    cli::UpgradeArgs,
    copy::CopyPlan,
    plan::{Change, Plan},
    utils,
};
use anyhow::{Context, Result};
use std::{collections::HashSet, path::Path};

pub(super) fn isolated_checkout(
    cache: &git2::Repository,
) -> Result<(git2::Repository, tempfile::TempDir)> {
    let dir = tempfile::tempdir()?;
    let repo = git2::Repository::init(dir.path())?;
    let objects = cache.path().join("objects");
    repo.odb()?
        .add_disk_alternate(objects.to_str().context("Git object path is not UTF-8")?)?;
    repo.remote("origin", cache.find_remote("origin")?.url()?)?;
    Ok((repo, dir))
}

pub(super) async fn run(
    args: &UpgradeArgs,
    repos: Vec<PluginRepo>,
    config: &Config,
    installed: LockFile,
    added: &HashSet<String>,
) -> Result<()> {
    let root = utils::load_fish_config_dir()?;
    let mut next = installed.clone();
    let mut copies = CopyPlan::new(&root, &installed);
    let mut changes = Vec::new();
    for repo in repos {
        let mut change = preview_change(
            &repo,
            config,
            &installed,
            &root,
            &mut next,
            &mut copies,
            args.include_local,
        )
        .await;
        change.config = added.contains(&repo.as_str());
        changes.push(change);
    }
    Plan {
        operation: "upgrade",
        changes,
        requires_confirmation: false,
    }
    .report(&args.preview)
}

pub(in crate::cmd) async fn preview_change(
    repo: &PluginRepo,
    config: &Config,
    installed: &LockFile,
    root: &Path,
    next: &mut LockFile,
    copies: &mut CopyPlan<'_>,
    include_local: bool,
) -> Change {
    match prepare_upgrade(repo, config, installed, true, include_local).await {
        Ok(None) => Change::new(repo, "skip"),
        Err(err) => Change::blocked(repo, ("selection", err)),
        Ok(Some(upgrade)) => match plan_upgrade(&upgrade, root, next, copies) {
            Ok(change) => change,
            Err(err) => Change::blocked(repo, ("file_conflict", err)),
        },
    }
}

pub(super) fn plan_upgrade(
    upgrade: &Upgrade<'_>,
    root: &Path,
    lock: &mut LockFile,
    copies: &mut CopyPlan<'_>,
) -> Result<Change> {
    let installed = upgrade.installed;
    if upgrade.selector_only() {
        let mut change = Change::new(&installed.repo, "selector");
        change.lockfile = true;
        change.from = Some(installed.commit_sha.clone());
        change.to = Some(installed.commit_sha.clone());
        return Ok(change);
    }
    lock.check_files_before_change(installed, root)?;
    let mut candidate = upgrade.candidate();
    let source = upgrade.source_dir()?;
    candidate.files = copies.add(source, &candidate)?;
    let mut change = Change::new(&installed.repo, "upgrade");
    change.compare(root, Some(installed), &candidate)?;
    if upgrade.checkout.is_some() {
        change.cache = Some(utils::load_pez_data_dir()?.join(installed.repo.cache_path()));
    }
    lock.upsert_plugin_by_repo(candidate)?;
    Ok(change)
}
