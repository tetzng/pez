use super::{
    ExistingRepoPolicy, InstallArgs, InstallTarget, check_cache_paths, plan_entry,
    prepare_plugin_from_resolved, unique_targets,
};
use crate::{
    config,
    copy::CopyPlan,
    lock_file,
    plan::{Change, Plan},
    utils,
};
use anyhow::{Context, Result};

pub(in crate::cmd) fn diff(args: &crate::cli::DiffArgs, config: &config::Config) -> Result<()> {
    let (lock, _) = utils::load_optional_lock_file()?;
    let lock = lock.unwrap_or_else(lock_file::init);
    lock.index()?;
    let root = utils::load_fish_config_dir()?;
    let data = utils::load_pez_data_dir()?;
    let specs = config.plugins.as_deref().unwrap_or_default();
    let targets = specs
        .iter()
        .map(config::PluginSpec::to_resolved)
        .collect::<Result<Vec<_>>>()?;
    for repo in &args.plugins {
        anyhow::ensure!(
            targets.iter().any(|t| t.plugin_repo == *repo),
            "Plugin is not configured: {repo}"
        );
    }
    check_cache_paths(&lock, &targets, &data)?;
    let mut copies = CopyPlan::new(&root, &lock);
    for (spec, target) in specs.iter().zip(&targets) {
        let repo = &target.plugin_repo;
        if !args.plugins.is_empty() && !args.plugins.contains(repo) {
            continue;
        }
        let previous = lock.get_plugin_by_repo(repo);
        let Some(mut entry) = prepare_plugin_from_resolved(
            &spec.get_name()?,
            target,
            previous,
            false,
            &data,
            ExistingRepoPolicy::InstallAll,
            true,
        )?
        else {
            continue;
        };
        plan_entry(&mut entry, &lock, &root, &mut copies)?;
        let mut change = Change::new(repo, "install");
        change.compare(&root, previous, &entry.plugin)?;
        let dir = entry.plugin.repo.asset_root(entry.source_dir())?;
        crate::cmd::upgrade::diff::show(args, &root, &dir, previous, change)?;
    }
    Ok(())
}

pub(super) async fn run(args: &InstallArgs, include_upgrades: bool) -> Result<()> {
    crate::recovery::check()?;
    if args.locked || args.offline {
        return super::restore_locked(args);
    }
    let (config, _) = utils::load_optional_config()?;
    let mut config = match config {
        Some(config) => config,
        None if args.plugins.is_some() => config::init(),
        None => anyhow::bail!("Config file not found"),
    };
    let (lock, _) = utils::load_optional_lock_file()?;
    let lock = lock.unwrap_or_else(lock_file::init);
    let data = utils::load_pez_data_dir()?;
    let root = utils::load_fish_config_dir()?;
    let explicit = args.plugins.is_some();
    let targets = if let Some(plugins) = &args.plugins {
        let resolved = plugins
            .iter()
            .map(InstallTarget::resolve)
            .collect::<Result<Vec<_>>>()?;
        unique_targets(&resolved)?
    } else {
        config
            .plugins
            .iter()
            .flatten()
            .map(config::PluginSpec::to_resolved)
            .collect::<Result<Vec<_>>>()?
    };
    check_cache_paths(&lock, &targets, &data)?;
    let mut copies = CopyPlan::new(&root, &lock);
    let mut next = lock.clone();
    let mut changes = Vec::new();
    for (index, target) in targets.iter().enumerate() {
        let repo = &target.plugin_repo;
        let (name, policy) = if explicit {
            (repo.repo.clone(), ExistingRepoPolicy::CliInstall)
        } else {
            let spec = config
                .plugins
                .as_ref()
                .and_then(|p| p.get(index))
                .context("Missing configured plugin")?;
            (spec.get_name()?, ExistingRepoPolicy::InstallAll)
        };
        let previous = lock.get_plugin_by_repo(repo);
        let config_change = explicit && config.ensure_plugin_from_resolved(target);
        let prepared = if include_upgrades && target.is_local && previous.is_some() {
            Ok(None)
        } else {
            prepare_plugin_from_resolved(&name, target, previous, args.force, &data, policy, true)
        };
        let mut change = match prepared {
            Err(err) => Change::blocked(repo, ("source", err)),
            Ok(None) if include_upgrades => {
                crate::cmd::upgrade::preview_change(
                    repo,
                    &config,
                    &lock,
                    &root,
                    &mut next,
                    &mut copies,
                    true,
                )
                .await
            }
            Ok(None) => Change::new(repo, "skip"),
            Ok(Some(mut entry)) => match plan_entry(&mut entry, &lock, &root, &mut copies) {
                Err(err) => Change::blocked(repo, ("file_conflict", err)),
                Ok(()) => {
                    let mut change = Change::new(
                        repo,
                        if previous.is_some() {
                            "reinstall"
                        } else {
                            "install"
                        },
                    );
                    change.compare(&root, previous, &entry.plugin)?;
                    if entry.checkout.is_some() {
                        change.cache = Some(data.join(repo.cache_path()));
                    }
                    change
                }
            },
        };
        change.config = config_change;
        changes.push(change);
    }
    config.validate()?;
    let mut requires_confirmation = false;
    if args.prune {
        let prune = crate::cmd::prune::preview(args.force, &config, &lock)?;
        requires_confirmation = prune.requires_confirmation;
        changes.extend(prune.changes);
    }
    Plan {
        requires_confirmation,
        operation: if include_upgrades { "plan" } else { "install" },
        changes,
    }
    .report(&args.preview)
}
