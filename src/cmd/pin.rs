use crate::{
    cli::PinArgs,
    config::PluginSource,
    git,
    lock_file::FileStatus,
    recovery::Recovery,
    resolver::{self, RefKind},
    utils,
};
use anyhow::{Context, Result, ensure};
use std::fs;

pub(crate) enum Change {
    Pin,
    Restore,
    DefaultBranch,
}

pub(crate) fn run(args: &PinArgs, change: Change) -> Result<()> {
    crate::recovery::check()?;
    let repo = &args.repo;
    let action = if matches!(change, Change::Pin) {
        "pin"
    } else {
        "unpin"
    };
    let (mut config, config_path) = utils::load_config()?;
    let (mut lock, lock_path) = utils::load_lock_file()?;
    lock.index()?;
    let spec = config
        .plugins
        .iter_mut()
        .flatten()
        .find(|p| p.get_plugin_repo().as_ref().ok() == Some(repo))
        .with_context(|| format!("No configuration entry for {repo}"))?;
    let target = spec.to_resolved()?;
    ensure!(
        !target.is_local,
        "Local plugins have no Git revision to pin"
    );
    let plugin = lock
        .plugins
        .iter_mut()
        .find(|p| &p.repo == repo)
        .with_context(|| format!("No installed plugin for {repo}"))?;
    plugin.check_target(&target, &spec.get_name()?)?;
    git::locked_checkout(&utils::load_pez_data_dir()?, plugin).map_err(|status| {
        anyhow::anyhow!(
            "Cannot {action} {repo} ({}). Run pez status",
            status.label()
        )
    })?;
    let root = utils::load_fish_config_dir()?;
    for file in &plugin.files {
        ensure!(
            matches!(file.status(&root)?, FileStatus::Verified),
            "Cannot {action} {repo} with unverified, modified or missing files. Run pez verify"
        );
    }
    let sha = plugin.commit_sha.clone();
    let selector = match change {
        Change::Pin => {
            if matches!(&target.ref_kind, RefKind::Commit(id) if id.eq_ignore_ascii_case(&sha)) {
                println!("{repo} is already pinned to {sha}");
                return Ok(());
            }
            plugin.metadata.pinned_from = match target.ref_kind {
                RefKind::Commit(_) => None,
                other => Some(other),
            };
            RefKind::Commit(sha.clone())
        }
        Change::Restore | Change::DefaultBranch => {
            ensure!(
                matches!(target.ref_kind, RefKind::Commit(_)),
                "{repo} has no commit pin"
            );
            let previous = plugin.metadata.pinned_from.take();
            if matches!(change, Change::DefaultBranch) {
                RefKind::None
            } else {
                previous.filter(|kind| !matches!(kind, RefKind::Commit(_)))
                    .context("No previous tracking selector. Use --default-branch to track the remote default branch explicitly")?
            }
        }
    };
    let policy = super::list::describe_selection(&resolver::selection_from_ref_kind(&selector));
    spec.source = match &spec.source {
        PluginSource::Url { url, subdir, .. } => {
            resolver::ref_kind_to_url_source(url, subdir.as_deref(), &selector)
        }
        PluginSource::Repo { repo, .. } => resolver::ref_kind_to_repo_source(repo, &selector),
        PluginSource::Path { .. } => anyhow::bail!("Expected a Git source"),
    };
    plugin.selector = Some(selector);
    plugin.check_target(&spec.to_resolved()?, &spec.get_name()?)?;
    if args.dry_run {
        println!(
            "Would {action} {repo} at {sha} using {}",
            policy.escape_debug()
        );
        return Ok(());
    }
    let original = fs::read_to_string(&config_path)?;
    let mut recovery = Recovery::begin(&lock_path, action)?;
    recovery.record("save-state", &lock_path, None)?;
    config.save(&config_path)?;
    if let Err(err) = lock.save(&lock_path) {
        if let Err(rollback) = utils::save_state_file(&config_path, &original) {
            recovery.preserve();
            return Err(err.context(format!(
                "Cannot restore configuration ({rollback}). Check recovery files"
            )));
        }
        return Err(err);
    }
    recovery.state_saved(&lock_path);
    println!("{repo} at {sha} now uses {}", policy.escape_debug());
    Ok(())
}
