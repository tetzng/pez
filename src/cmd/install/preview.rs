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
        return super::restore_locked(args, "install");
    }
    prepare(args, include_upgrades)
        .await?
        .plan
        .report(&args.preview)
}

fn check_existing(
    plugin: &lock_file::Plugin,
    target: &crate::models::ResolvedInstallTarget,
    name: &str,
    data: &std::path::Path,
) -> Result<()> {
    anyhow::ensure!(
        plugin.name == name && plugin.source == target.source,
        "Configured name or source differs from the lock"
    );
    if !target.is_local {
        let cache = data.join(plugin.repo.cache_path());
        utils::check_managed_path(data, &cache)?;
        if !cache.try_exists()? {
            plugin.check_target(target, name)?;
        }
    }
    Ok(())
}

pub(super) struct PreparedPlan {
    pub(super) plan: Plan,
    pub(super) config: config::Config,
    pub(super) lock: lock_file::LockFile,
    pub(super) installs: Vec<super::PreparedInstall>,
    pub(super) upgrades: Vec<(crate::models::PluginRepo, String)>,
}

pub(super) async fn prepare(args: &InstallArgs, include_upgrades: bool) -> Result<PreparedPlan> {
    let mut installs = Vec::new();
    let mut upgrades = Vec::new();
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
        if include_upgrades
            && let Some(plugin) = previous
            && let Err(err) = check_existing(plugin, target, &name, &data)
        {
            changes.push(Change::blocked(repo, ("source", err)));
            continue;
        }
        let config_change = explicit && config.ensure_plugin_from_resolved(target);
        let prepared = if include_upgrades && target.is_local && previous.is_some() {
            Ok(None)
        } else {
            prepare_plugin_from_resolved(
                &name,
                target,
                previous,
                args.force,
                &data,
                policy,
                args.preview.dry_run,
            )
        };
        let mut change = match prepared {
            Err(err) => Change::blocked(repo, ("source", err)),
            Ok(None) if include_upgrades => {
                let change = crate::cmd::upgrade::preview_change(
                    repo,
                    &config,
                    &lock,
                    &root,
                    &mut next,
                    &mut copies,
                    true,
                )
                .await;
                if let Some(commit) = &change.to {
                    upgrades.push((repo.clone(), commit.clone()));
                }
                change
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
                    if !args.preview.dry_run {
                        installs.push(entry);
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
    Ok(PreparedPlan {
        config,
        lock,
        installs,
        upgrades,
        plan: Plan {
            requires_confirmation,
            operation: if include_upgrades { "plan" } else { "install" },
            changes,
        },
    })
}
