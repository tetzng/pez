use super::{Config, LockFile, PluginRepo, Upgrade, prepare_upgrade};
use crate::{
    cli::PreviewArgs,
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
    args: &PreviewArgs,
    repos: Vec<PluginRepo>,
    config: &Config,
    installed: LockFile,
    added: &HashSet<String>,
) -> Result<()> {
    let root = utils::load_fish_config_dir()?;
    let mut next = installed.clone();
    let mut changes = Vec::new();
    for repo in repos {
        let mut change = match prepare_upgrade(&repo, config, &installed, true).await {
            Ok(None) => Change::new(&repo, "skip"),
            Err(err) => Change::blocked(&repo, ("selection", err)),
            Ok(Some(upgrade)) => match plan_upgrade(&upgrade, &root, &mut next) {
                Ok(change) => change,
                Err(err) => Change::blocked(&repo, ("file_conflict", err)),
            },
        };
        change.config = added.contains(&repo.as_str());
        changes.push(change);
    }
    Plan {
        operation: "upgrade",
        changes,
        requires_confirmation: false,
    }
    .report(args)
}

fn plan_upgrade(upgrade: &Upgrade<'_>, root: &Path, lock: &mut LockFile) -> Result<Change> {
    let installed = upgrade.installed;
    if installed.commit_sha == upgrade.commit {
        let mut change = Change::new(&installed.repo, "selector");
        change.lockfile = true;
        change.from = Some(installed.commit_sha.clone());
        change.to = Some(upgrade.commit.clone());
        return Ok(change);
    }
    lock.check_files_before_change(installed, root)?;
    let mut candidate = upgrade.candidate();
    let source = upgrade.repo.workdir().context("Missing preview checkout")?;
    candidate.files = CopyPlan::new(root, lock).add(source, &candidate)?;
    let mut change = Change::new(&installed.repo, "upgrade");
    change.compare(root, Some(installed), &candidate)?;
    change.cache = Some(utils::load_pez_data_dir()?.join(installed.repo.as_str()));
    lock.upsert_plugin_by_repo(candidate)?;
    Ok(change)
}
