use crate::resolver;
use crate::{
    cli::InstallArgs,
    config, git,
    lock_file::{LockFile, Plugin},
    models::TargetDir,
    models::{InstallTarget, ResolvedInstallTarget},
    outcome::Outcome,
    utils,
};

use anyhow::Context;
use console::Emoji;
use futures::{StreamExt, stream};
use std::{collections::HashSet, fs, path};
use tracing::{debug, info, warn};

mod preview;
pub(crate) mod sync;
pub(super) use preview::diff;

pub(crate) async fn plan(format: Option<crate::cli::ReportFormat>) -> anyhow::Result<()> {
    let args = InstallArgs {
        preview: crate::cli::PreviewArgs {
            dry_run: true,
            json: false,
            format,
        },
        prune: true,
        ..Default::default()
    };
    preview::run(&args, true).await
}

fn dev_target(raw: &str) -> anyhow::Result<InstallTarget> {
    anyhow::ensure!(
        !raw.is_empty() && !raw.contains("://") && !raw.starts_with("git@"),
        "Expected a local plugin directory"
    );
    let dir: path::PathBuf = path::absolute(config::expand_tilde(raw)?)?
        .components()
        .collect();
    let source = dir.to_str().context("Plugin path is not UTF-8")?;
    anyhow::ensure!(
        source.trim() == source
            && fs::symlink_metadata(&dir)
                .with_context(|| format!("Cannot inspect plugin directory {}", dir.display()))?
                .is_dir(),
        "Expected a local plugin directory"
    );
    let requested = InstallTarget::from_raw(source).resolve()?;
    let repo = &requested.plugin_repo;
    let mut recorded = None;
    if let (Some(config), _) = utils::load_optional_config()? {
        for spec in config.plugins.iter().flatten() {
            if spec.get_plugin_repo()? == *repo {
                let configured = spec.to_resolved()?;
                anyhow::ensure!(
                    configured.is_local && spec.get_name()? == repo.repo,
                    "Plugin {repo} has a different configured source or name"
                );
                recorded = Some(configured.source);
            }
        }
    }
    if let (Some(lock), _) = utils::load_optional_lock_file()?
        && let Some(plugin) = lock.index()?.get(&repo.as_str())
    {
        anyhow::ensure!(
            plugin.name == repo.repo && recorded.as_ref().is_none_or(|s| s == &plugin.source),
            "Conflicting registration for {repo}. Run `pez lock --check`"
        );
        recorded = Some(plugin.source.clone());
    }
    let source = recorded.as_deref().unwrap_or(source);
    let saved = path::Path::new(source);
    anyhow::ensure!(
        saved.is_absolute()
            && source.trim() == source
            && saved.file_name() == dir.file_name()
            && (saved == dir
                || (!saved.is_symlink() && saved.canonicalize()? == dir.canonicalize()?)),
        "Plugin {repo} is registered from a different directory"
    );
    anyhow::ensure!(
        !crate::copy::scan_source(&dir)?.files.is_empty(),
        "No supported plugin files found for {repo}"
    );
    Ok(InstallTarget::from_raw(source))
}

pub(crate) async fn dev(raw: &str, preview: &crate::cli::PreviewArgs) -> anyhow::Result<()> {
    run(&InstallArgs {
        plugins: Some(vec![dev_target(raw)?]),
        preview: preview.clone(),
        ..Default::default()
    })
    .await
}

pub(crate) fn read_targets(input: impl std::io::Read) -> anyhow::Result<Vec<InstallTarget>> {
    use std::io::BufRead;
    let mut targets = Vec::new();
    for (index, line) in std::io::BufReader::new(input).lines().enumerate() {
        let line = line.context("Cannot read plugin list from stdin")?;
        let raw = line.trim();
        if raw.is_empty() || raw.starts_with('#') {
            continue;
        }
        let target = InstallTarget::from_raw(raw);
        anyhow::ensure!(
            !raw.starts_with('-') && !raw.chars().any(char::is_control) && target.resolve().is_ok(),
            "Invalid plugin source on stdin line {}",
            index + 1
        );
        targets.push(target);
    }
    anyhow::ensure!(!targets.is_empty(), "No plugin sources on stdin");
    Ok(targets)
}

pub(crate) async fn run(args: &InstallArgs) -> anyhow::Result<()> {
    if args.preview.dry_run {
        return preview::run(args, false).await;
    }
    info!("{}Starting installation process...", Emoji("🔍 ", ""));

    handle_installation(args).await?;

    Ok(())
}

async fn handle_installation(args: &InstallArgs) -> anyhow::Result<()> {
    if args.locked || args.offline {
        return restore_locked(args, "install");
    }
    if let Some(plugins) = &args.plugins {
        install(plugins, &args.force).await?;
    } else {
        install_all(&args.force, &args.prune)?;
    }

    Ok(())
}

async fn install(targets: &[InstallTarget], force: &bool) -> anyhow::Result<()> {
    let (mut config, config_path) = utils::load_or_create_config()?;

    let (mut lock_file, lock_file_path) = utils::load_or_create_lock_file()?;

    let pez_data_dir = utils::load_pez_data_dir()?;
    let resolved: Vec<ResolvedInstallTarget> = targets
        .iter()
        .map(|t| t.resolve())
        .collect::<anyhow::Result<Vec<_>>>()?;
    check_cache_paths(&lock_file, &resolved, &pez_data_dir)?;
    let prepared = clone_plugins(&resolved, *force, lock_file.clone(), &pez_data_dir).await?;

    sync_plugin_files(
        prepared,
        &pez_data_dir,
        &mut lock_file,
        &lock_file_path,
        || add_plugins_to_config(&mut config, &config_path, targets),
    )?;
    Ok(())
}

fn emit_event(plugin: &Plugin, event: &utils::Event) -> anyhow::Result<()> {
    plugin
        .files
        .iter()
        .filter(|f| f.dir == TargetDir::ConfD)
        .for_each(|f| {
            let _ = utils::emit_event(&f.name, event, &plugin.event_argument());
        });

    Ok(())
}

fn ensure_repo_parent(repo_path: &path::Path) -> anyhow::Result<()> {
    if let Some(parent) = repo_path.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "failed to create parent directory for {}",
                repo_path.display()
            )
        })?;
    }
    Ok(())
}

fn resolve_install_commit(
    repo: &git2::Repository,
    ref_kind: &resolver::RefKind,
    source: &str,
) -> anyhow::Result<String> {
    let sel = resolver::selection_from_ref_kind(ref_kind);
    git::resolve_after_clone(repo, &sel)
        .with_context(|| format!("failed to resolve requested ref for repository {source}"))
}

fn add_plugins_to_config(
    config: &mut config::Config,
    config_path: &path::Path,
    targets: &[InstallTarget],
) -> anyhow::Result<()> {
    let mut added = Vec::new();
    for target in targets {
        let resolved = target.resolve()?;
        if config.ensure_plugin_from_resolved(&resolved) {
            added.push(resolved.plugin_repo);
        }
    }
    if !added.is_empty() {
        let result = config.save(config_path);
        for repo in added {
            let status = if result.is_ok() {
                Outcome::Applied
            } else {
                Outcome::Failed("save_failed")
            };
            status.record(&repo, "configure");
        }
        result?;
    }

    Ok(())
}

enum ExistingRepoPolicy {
    CliInstall,
    InstallAll,
}

#[derive(Debug)]
struct PreparedInstall {
    plugin: Plugin,
    checkout: Option<tempfile::TempDir>,
    force: bool,
}

impl PreparedInstall {
    fn source_dir(&self) -> &path::Path {
        self.checkout.as_ref().map_or_else(
            || path::Path::new(&self.plugin.source),
            tempfile::TempDir::path,
        )
    }

    fn publish(
        &self,
        data_dir: &path::Path,
        recovery: &crate::recovery::Recovery,
    ) -> anyhow::Result<Option<utils::StagedDirRemovals>> {
        let Some(checkout) = &self.checkout else {
            return Ok(None);
        };
        let path = data_dir.join(self.plugin.repo.cache_path());
        if !self.force && path.try_exists()? {
            anyhow::bail!("Repository directory already exists at {}", path.display());
        }
        let previous = utils::stage_dirs_for_removal(
            recovery,
            if self.force {
                std::slice::from_ref(&path)
            } else {
                &[]
            },
        )?;
        recovery.record("publish-cache", &path, None)?;
        fs::rename(checkout.path(), &path)
            .with_context(|| format!("Failed to install checkout at {}", path.display()))?;
        Ok(Some(previous))
    }
}

fn check_cache_paths(
    lock: &LockFile,
    targets: &[ResolvedInstallTarget],
    data: &path::Path,
) -> anyhow::Result<()> {
    for target in targets {
        Outcome::Blocked("batch_aborted").record(&target.plugin_repo, "install");
    }
    let case = utils::PathCase::at(data);
    let mut paths = std::collections::HashMap::new();
    for target in targets {
        let repo = &target.plugin_repo;
        lock.check_cache_path(repo, case)?;
        let key = case.key(&repo.cache_path());
        if let Some(previous) = paths.insert(key, repo)
            && previous != repo
        {
            anyhow::bail!("Cannot install overlapping cache paths {previous} and {repo}");
        }
    }
    for (path, repo) in &paths {
        if let Some(parent) = path.ancestors().skip(1).find_map(|p| paths.get(p)) {
            anyhow::bail!("Cannot install overlapping cache paths {parent} and {repo}");
        }
    }
    Ok(())
}

fn unique_targets(
    resolved_targets: &[ResolvedInstallTarget],
) -> anyhow::Result<Vec<ResolvedInstallTarget>> {
    let mut seen = std::collections::HashMap::new();
    let mut unique = Vec::new();
    for target in resolved_targets {
        if let Some(previous) = seen.insert(target.plugin_repo.as_str(), target) {
            if previous != target {
                anyhow::bail!(
                    "Conflicting installation targets for {}",
                    target.plugin_repo
                );
            }
            continue;
        }
        unique.push(target.clone());
    }
    Ok(unique)
}

async fn clone_plugins(
    resolved_targets: &[ResolvedInstallTarget],
    force: bool,
    lock_file: LockFile,
    pez_data_dir: &path::Path,
) -> anyhow::Result<Vec<PreparedInstall>> {
    let unique = unique_targets(resolved_targets)?;
    let results = stream::iter(unique.iter().cloned())
        .map(|resolved| {
            let locked = lock_file.get_plugin_by_repo(&resolved.plugin_repo).cloned();
            let data = pez_data_dir.to_owned();
            tokio::task::spawn_blocking(move || {
                prepare_plugin_from_resolved(
                    &resolved.plugin_repo.repo,
                    &resolved,
                    locked.as_ref(),
                    force,
                    &data,
                    ExistingRepoPolicy::CliInstall,
                    false,
                )
                .with_context(|| format!("failed to prepare plugin {}", resolved.plugin_repo))
            })
        })
        .buffered(utils::load_jobs().max(1))
        .collect::<Vec<_>>()
        .await;

    let mut prepared = Vec::new();
    let mut first_error = None;
    for (target, result) in unique.iter().zip(results) {
        match result.map_err(anyhow::Error::from).and_then(|entry| entry) {
            Ok(Some(plugin)) => prepared.push(plugin),
            Ok(None) => Outcome::Skipped("existing_cache").record(&target.plugin_repo, "install"),
            Err(err) => {
                Outcome::Failed("prepare_failed").record(&target.plugin_repo, "install");
                first_error.get_or_insert(err);
            }
        }
    }
    if let Some(err) = first_error {
        return Err(err);
    }
    Ok(prepared)
}

fn prepare_plugin_from_resolved(
    plugin_name: &str,
    resolved: &ResolvedInstallTarget,
    locked_plugin: Option<&Plugin>,
    force: bool,
    pez_data_dir: &path::Path,
    existing_repo_policy: ExistingRepoPolicy,
    temporary: bool,
) -> anyhow::Result<Option<PreparedInstall>> {
    let repo_for_id = resolved.plugin_repo.clone();
    let source_base = resolved.source.clone();
    let ref_kind = resolved.ref_kind.clone();
    let repo_path = pez_data_dir.join(repo_for_id.cache_path());
    let is_local_source = git::is_local_source(&source_base);
    if !is_local_source {
        utils::check_managed_path(pez_data_dir, &repo_path)?;
    }

    if !is_local_source && !force && repo_path.try_exists()? {
        if locked_plugin.is_none() && matches!(existing_repo_policy, ExistingRepoPolicy::InstallAll)
        {
            anyhow::bail!(
                "{} Plugin already exists: {} (path: {}). Use --force to reinstall",
                utils::label_error(),
                repo_for_id,
                repo_path.display()
            );
        }
        info!(
            "Skipped: {} is already installed. Use --force to reinstall",
            repo_for_id
        );
        return Ok(None);
    }

    let checkout = if is_local_source {
        None
    } else {
        if force && repo_path.try_exists()? && !fs::symlink_metadata(&repo_path)?.is_dir() {
            anyhow::bail!("Expected a cache directory at {}", repo_path.display());
        }
        if temporary {
            Some(tempfile::tempdir()?)
        } else {
            ensure_repo_parent(&repo_path)?;
            let parent = repo_path.parent().context("Missing repository directory")?;
            Some(tempfile::tempdir_in(parent)?)
        }
    };
    let (commit_sha, selector) = if let Some(dir) = &checkout {
        info!("{}Cloning repository for {}", Emoji("🔗 ", ""), repo_for_id);
        let repo = git::clone_repository(&source_base, dir.path())
            .with_context(|| format!("failed to clone repository {}", repo_for_id))?;
        let (sha, kind, selector) = if let Some(locked) = locked_plugin.filter(|_| !force) {
            info!(
                "{}Using pinned commit: {}",
                Emoji("🔄 ", ""),
                locked.commit_sha
            );
            (
                locked.commit_sha.clone(),
                "pinned commit",
                locked.selector.clone(),
            )
        } else {
            (
                resolve_install_commit(&repo, &ref_kind, &source_base)?,
                "commit",
                Some(ref_kind),
            )
        };
        git::checkout_commit(&repo, &sha).with_context(|| {
            format!("failed to checkout {kind} {sha} for repository {source_base}")
        })?;
        (sha, selector)
    } else {
        info!(
            "{}Installing from local path: {}",
            Emoji("📁 ", ""),
            source_base
        );
        ("local".to_string(), None)
    };

    debug!(
        repo = %repo_for_id,
        source = %source_base,
        commit = %commit_sha,
        "Install resolved commit"
    );

    let metadata = locked_plugin
        .filter(|locked| {
            locked.source == source_base
                && locked.commit_sha == commit_sha
                && locked.selector == selector
        })
        .map(|locked| locked.metadata.clone())
        .unwrap_or_default();
    let plugin = Plugin {
        metadata,
        name: plugin_name.to_string(),
        repo: repo_for_id,
        source: source_base.clone(),
        commit_sha,
        selector,
        files: vec![],
    };

    Ok(Some(PreparedInstall {
        plugin,
        checkout,
        force,
    }))
}

fn plan_entry(
    entry: &mut PreparedInstall,
    lock_file: &LockFile,
    root: &path::Path,
    plan: &mut crate::copy::CopyPlan<'_>,
) -> anyhow::Result<()> {
    let repo = &entry.plugin.repo;
    if let Some(installed) = lock_file.get_plugin_by_repo(repo) {
        if installed.source != entry.plugin.source {
            if !git::is_local_source(&installed.source)
                || path::Path::new(&installed.source) != path::Path::new(&entry.plugin.source)
            {
                anyhow::bail!("Plugin {repo} is already installed from a different source");
            }
            entry.plugin.source.clone_from(&installed.source);
        }
        lock_file.check_files_before_change(installed, root)?;
    }
    entry.plugin.files = plan.add(entry.source_dir(), &entry.plugin)?;
    Ok(())
}

fn sync_plugin_files(
    mut prepared: Vec<PreparedInstall>,
    data_dir: &path::Path,
    lock_file: &mut LockFile,
    lock_path: &path::Path,
    save_config: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    if prepared.is_empty() {
        return save_config();
    }
    let root = utils::load_fish_config_dir()?;
    let mut plan = crate::copy::CopyPlan::new(&root, lock_file);
    let mut previous_files = Vec::new();
    let mut repos = HashSet::new();
    for entry in &mut prepared {
        let repo = &entry.plugin.repo;
        if !repos.insert(repo.as_str()) {
            anyhow::bail!("Multiple installation targets for {repo}");
        }
        plan_entry(entry, lock_file, &root, &mut plan).inspect_err(|_| {
            Outcome::Blocked("file_conflict").record(&entry.plugin.repo, "install")
        })?;
        if let Some(installed) = lock_file.get_plugin_by_repo(&entry.plugin.repo) {
            previous_files.extend(installed.resolve_paths(&root));
        }
    }
    for entry in &prepared {
        Outcome::Failed("apply_failed").record(&entry.plugin.repo, "install");
    }
    let original_lock = if lock_path.try_exists()? {
        Some(fs::read_to_string(lock_path)?)
    } else {
        None
    };
    let recovery = crate::recovery::Recovery::begin(lock_path, "install")?;
    let staged = utils::stage_files_for_removal(&recovery, &previous_files)?;
    let copied = plan.apply(&recovery)?;
    for entry in &mut prepared {
        copied.record(&root, &mut entry.plugin)?;
    }
    let mut next = lock_file.clone();
    next.merge_plugins(prepared.iter().map(|entry| entry.plugin.clone()).collect());
    let mut published = Vec::new();
    let result = (|| {
        for entry in &prepared {
            if let Some(previous) = entry.publish(data_dir, &recovery)? {
                published.push((data_dir.join(entry.plugin.repo.cache_path()), previous));
            }
        }
        recovery.record("save-lock", lock_path, None)?;
        next.save(lock_path)?;
        if let Err(err) = save_config() {
            if let Some(original) = original_lock {
                utils::save_state_file(lock_path, &original)?;
            } else {
                utils::remove_file_if_exists(lock_path)?;
            }
            return Err(err);
        }
        Ok(())
    })();
    if let Err(err) = result {
        for (path, _) in &published {
            if let Err(cleanup_err) = utils::remove_dir_all_if_exists(path) {
                warn!("Failed to clean up {}: {cleanup_err}", path.display());
            }
        }
        return Err(err);
    }
    recovery.state_saved(lock_path);
    *lock_file = next;
    copied.commit();
    staged.commit();
    for (_, previous) in published {
        previous.commit();
    }
    for entry in &prepared {
        Outcome::Applied.record(&entry.plugin.repo, "install");
        super::activate::report_changed(&entry.plugin.repo);
        emit_event(&entry.plugin, &utils::Event::Install)?;
    }
    Ok(())
}

fn prepare_restore<'a>(
    args: &InstallArgs,
    target: &ResolvedInstallTarget,
    plugin: &'a Plugin,
    data: &path::Path,
    plan: &mut crate::copy::CopyPlan<'a>,
) -> anyhow::Result<Option<PreparedInstall>> {
    let id = &target.plugin_repo;
    match git::cache_status(data, plugin) {
        git::CacheStatus::Local => plan.add_locked(path::Path::new(&plugin.source), plugin)?,
        git::CacheStatus::Ready => plan.add_locked(&data.join(id.cache_path()), plugin)?,
        git::CacheStatus::Missing => {
            anyhow::ensure!(
                !args.offline,
                "Missing cache for {id}. Run `pez install --locked` with network access first"
            );
            let entry = prepare_plugin_from_resolved(
                &plugin.name,
                target,
                Some(plugin),
                false,
                data,
                ExistingRepoPolicy::InstallAll,
                args.preview.dry_run,
            )?
            .with_context(|| format!("Cache changed while restoring {id}"))?;
            plan.add_locked(entry.source_dir(), plugin)?;
            return Ok(Some(entry));
        }
        state => anyhow::bail!("Cannot restore {id} from cache ({})", state.label()),
    }
    Ok(None)
}

fn restore_locked(args: &InstallArgs, operation: &'static str) -> anyhow::Result<()> {
    use crate::plan::{Change, FileChange, Plan};
    let mut changes = Vec::new();
    let (config, _) = utils::load_config()?;
    let (lock, lock_path) = utils::load_lock_file()?;
    lock.check_config(&config)?;
    let data = utils::load_pez_data_dir()?;
    let fish = utils::load_fish_config_dir()?;
    let mut plan = crate::copy::CopyPlan::new(&fish, &lock);
    let mut checkouts = Vec::new();
    let mut restoring = Vec::new();
    for plugin in &lock.plugins {
        Outcome::Blocked("batch_aborted").record(&plugin.repo, "restore");
    }
    for spec in config.plugins.iter().flatten() {
        let target = spec.to_resolved()?;
        let id = &target.plugin_repo;
        let plugin = lock
            .get_plugin_by_repo(id)
            .context("Missing checked lock entry")?;
        let result = prepare_restore(args, &target, plugin, &data, &mut plan);
        if args.preview.dry_run {
            let entry = match result {
                Ok(entry) => entry,
                Err(err) => {
                    changes.push(Change::blocked(id, ("restore_conflict", err)));
                    continue;
                }
            };
            let files: Vec<_> = plugin
                .files
                .iter()
                .filter_map(|file| {
                    let path = file.get_path(&fish);
                    plan.restores(&path).then_some(FileChange {
                        path,
                        action: "add",
                        startup: file.dir == TargetDir::ConfD,
                    })
                })
                .collect();
            let action = if files.is_empty() && entry.is_none() {
                "skip"
            } else {
                "restore"
            };
            let mut change = Change::new(id, action);
            change.to = Some(plugin.commit_sha.clone());
            change.cache = entry.map(|_| data.join(id.cache_path()));
            change.files = files;
            changes.push(change);
        } else {
            let entry = result
                .inspect_err(|_| Outcome::Blocked("restore_conflict").record(id, "restore"))?;
            if entry.is_some()
                || plugin
                    .files
                    .iter()
                    .any(|file| plan.restores(&file.get_path(&fish)))
            {
                restoring.push(&plugin.repo);
            } else {
                Outcome::Unchanged("verified").record(id, "restore");
            }
            checkouts.extend(entry);
        }
    }
    if args.preview.dry_run {
        return Plan {
            operation,
            requires_confirmation: false,
            changes,
        }
        .report(&args.preview);
    }
    if checkouts.is_empty() && plan.is_empty() {
        info!("All locked files are present");
        return Ok(());
    }
    for id in &restoring {
        Outcome::Failed("restore_failed").record(id, "restore");
    }
    let recovery = crate::recovery::Recovery::begin(&lock_path, "restore")?;
    let copied = plan.apply(&recovery)?;
    let mut published = Vec::<path::PathBuf>::new();
    for entry in checkouts {
        if let Err(err) = entry.publish(&data, &recovery) {
            for path in published {
                if let Err(err) = utils::remove_dir_all_if_exists(&path) {
                    warn!("Cannot remove restored cache {}: {err}", path.display());
                }
            }
            return Err(err);
        }
        published.push(data.join(entry.plugin.repo.cache_path()));
    }
    recovery.state_saved(&lock_path);
    copied.commit();
    for id in restoring {
        Outcome::Applied.record(id, "restore");
    }
    info!("Restored missing files from the lockfile");
    Ok(())
}

fn install_all(force: &bool, prune: &bool) -> anyhow::Result<()> {
    let (mut lock_file, lock_file_path) = utils::load_or_create_lock_file()?;
    let (config, _) = utils::load_config()?;
    let pez_data_dir = utils::load_pez_data_dir()?;
    let fish_config_dir = utils::load_fish_config_dir()?;

    let specs = config.plugins.as_deref().unwrap_or_default();
    let targets = specs
        .iter()
        .map(|spec| spec.to_resolved())
        .collect::<anyhow::Result<Vec<_>>>()?;
    check_cache_paths(&lock_file, &targets, &pez_data_dir)?;
    let mut prepared = Vec::new();
    for (spec, resolved) in specs.iter().zip(targets) {
        if let Some(entry) = prepare_plugin_from_resolved(
            &spec.get_name()?,
            &resolved,
            lock_file.get_plugin_by_repo(&resolved.plugin_repo),
            *force,
            &pez_data_dir,
            ExistingRepoPolicy::InstallAll,
            false,
        )
        .inspect_err(|_| {
            Outcome::Failed("prepare_failed").record(&resolved.plugin_repo, "install")
        })? {
            prepared.push(entry);
        } else {
            Outcome::Skipped("existing_cache").record(&resolved.plugin_repo, "install");
        }
    }
    sync_plugin_files(
        prepared,
        &pez_data_dir,
        &mut lock_file,
        &lock_file_path,
        || Ok(()),
    )?;

    let ignored_lock_file_plugins = super::prune::find_unused_plugins(&config, &lock_file)?;

    if !ignored_lock_file_plugins.is_empty() {
        if *prune {
            for plugin in &ignored_lock_file_plugins {
                Outcome::Blocked("batch_aborted").record(&plugin.repo, "prune");
            }
            super::prune::confirm_if_empty(&config, false, super::prune::confirm_removal)?;
            lock_file.check_prune(&ignored_lock_file_plugins, &fish_config_dir, &pez_data_dir)?;
            for plugin in ignored_lock_file_plugins {
                info!("{}Removing plugin: {}", Emoji("🐟 ", ""), &plugin.name);
                let cache = super::uninstall::removal_cache(&plugin, &pez_data_dir)?;
                let file_paths: Vec<_> = plugin
                    .files
                    .iter()
                    .map(|file| file.get_path(&fish_config_dir))
                    .collect();

                if cache.is_none() && !force {
                    info!(
                        "{}Detected plugin files based on pez-lock.toml:",
                        Emoji("📄 ", ""),
                    );

                    file_paths
                        .iter()
                        .for_each(|dest_path| info!("   - {}", dest_path.display()));
                    info!("If you want to remove these files, use the --force flag.");
                    Outcome::Skipped("missing_cache").record(&plugin.repo, "prune");
                    continue;
                }

                Outcome::Failed("remove_failed").record(&plugin.repo, "prune");
                let recovery = crate::recovery::Recovery::begin(&lock_file_path, "install-prune")?;
                let staged_file_removals = utils::stage_files_for_removal(&recovery, &file_paths)?;
                let staged_repo_removals =
                    utils::stage_dirs_for_removal(&recovery, cache.as_slice())?;

                info!(
                    "{}Removing plugin files based on pez-lock.toml:",
                    Emoji("🗑️  ", ""),
                );

                for dest_path in staged_file_removals.removed_paths() {
                    info!("   - {}", dest_path.display());
                }

                lock_file.remove_plugin(&plugin.repo);
                recovery.record("save-lock", &lock_file_path, None)?;
                lock_file.save(&lock_file_path)?;
                recovery.state_saved(&lock_file_path);
                staged_file_removals.commit();
                staged_repo_removals.commit();
                Outcome::Applied.record(&plugin.repo, "prune");
                emit_event(&plugin, &utils::Event::Uninstall)?;
            }
        } else {
            info!(
                "{} The following plugins are in pez-lock.toml but not in pez.toml:",
                crate::utils::label_notice()
            );
            for plugin in ignored_lock_file_plugins {
                info!("  - {}", plugin.name);
            }
            info!("If you want to remove them completely, please run:");
            info!("  pez install --prune");
            info!("or:");
            info!("  pez prune");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use config::{PluginSource, PluginSpec};

    use super::*;
    use crate::lock_file::PluginFile;
    use crate::models::PluginRepo;
    use crate::tests_support::env::TestEnvironmentSetup;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    struct EnvOverride {
        entries: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }

    impl EnvOverride {
        fn new(keys: &[&'static str]) -> Self {
            let entries = keys
                .iter()
                .map(|&key| (key, std::env::var_os(key)))
                .collect();
            Self { entries }
        }
    }

    impl Drop for EnvOverride {
        fn drop(&mut self) {
            for (key, value) in &self.entries {
                if let Some(v) = value {
                    unsafe {
                        std::env::set_var(key, v);
                    }
                } else {
                    unsafe {
                        std::env::remove_var(key);
                    }
                }
            }
        }
    }

    fn set_test_env_vars(test_env: &TestEnvironmentSetup) {
        unsafe {
            std::env::set_var("PEZ_CONFIG_DIR", &test_env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &test_env.data_dir);
            std::env::set_var("PEZ_TARGET_DIR", &test_env.fish_config_dir);
            std::env::set_var("HOME", test_env._temp_dir.path());
            std::env::remove_var("__fish_config_dir");
            std::env::remove_var("XDG_CONFIG_HOME");
            std::env::remove_var("__fish_user_data_dir");
            std::env::remove_var("XDG_DATA_HOME");
        }
    }

    fn init_remote_repo(path: &Path) -> String {
        std::fs::create_dir_all(path).unwrap();
        let repo = git2::Repository::init(path).unwrap();
        let conf_dir = path.join(TargetDir::ConfD.as_str());
        std::fs::create_dir_all(&conf_dir).unwrap();
        std::fs::write(conf_dir.join("force-test.fish"), "echo force test\n").unwrap();

        let mut index = repo.index().unwrap();
        index.add_path(Path::new("conf.d/force-test.fish")).unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let sig = git2::Signature::now("pez", "pez@example.com").unwrap();
        let commit_id = repo
            .commit(Some("HEAD"), &sig, &sig, "initial commit", &tree, &[])
            .unwrap();
        commit_id.to_string()
    }

    fn init_remote_repo_with_conf_file(path: &Path, conf_file_name: &str) -> String {
        std::fs::create_dir_all(path).unwrap();
        let repo = git2::Repository::init(path).unwrap();
        let conf_dir = path.join(TargetDir::ConfD.as_str());
        std::fs::create_dir_all(&conf_dir).unwrap();
        std::fs::write(conf_dir.join(conf_file_name), "echo host test\n").unwrap();

        let rel_path = Path::new("conf.d").join(conf_file_name);
        let mut index = repo.index().unwrap();
        index.add_path(&rel_path).unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let sig = git2::Signature::now("pez", "pez@example.com").unwrap();
        let commit_id = repo
            .commit(Some("HEAD"), &sig, &sig, "initial commit", &tree, &[])
            .unwrap();
        commit_id.to_string()
    }

    fn commit_file(repo: &git2::Repository, rel_path: &Path, message: &str) -> String {
        let mut index = repo.index().unwrap();
        index.add_path(rel_path).unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let sig = git2::Signature::now("pez", "pez@example.com").unwrap();
        let parent = repo
            .head()
            .ok()
            .and_then(|head| head.target())
            .and_then(|oid| repo.find_commit(oid).ok());
        let commit_id = match parent {
            Some(ref parent) => repo
                .commit(Some("HEAD"), &sig, &sig, message, &tree, &[parent])
                .unwrap(),
            None => repo
                .commit(Some("HEAD"), &sig, &sig, message, &tree, &[])
                .unwrap(),
        };
        commit_id.to_string()
    }

    fn init_remote_repo_with_two_commits(path: &Path) -> (String, String) {
        std::fs::create_dir_all(path).unwrap();
        let repo = git2::Repository::init(path).unwrap();
        let conf_dir = path.join(TargetDir::ConfD.as_str());
        std::fs::create_dir_all(&conf_dir).unwrap();
        let rel_path = Path::new("conf.d/sequence-test.fish");
        std::fs::write(path.join(rel_path), "echo one\n").unwrap();
        let first = commit_file(&repo, rel_path, "first commit");
        std::fs::write(path.join(rel_path), "echo two\n").unwrap();
        let second = commit_file(&repo, rel_path, "second commit");
        (first, second)
    }

    struct TestDataBuilder {
        new_plugin_spec: PluginSpec,
        added_plugin_spec: PluginSpec,
    }

    impl TestDataBuilder {
        fn new() -> Self {
            Self {
                new_plugin_spec: PluginSpec {
                    name: None,
                    source: PluginSource::Repo {
                        repo: PluginRepo {
                            host: None,
                            owner: "owner".to_string(),
                            repo: "new-repo".to_string(),
                        },
                        version: None,
                        branch: None,
                        tag: None,
                        commit: None,
                        include_prereleases: None,
                    },
                },
                added_plugin_spec: PluginSpec {
                    name: None,
                    source: PluginSource::Repo {
                        repo: PluginRepo {
                            host: None,
                            owner: "owner".to_string(),
                            repo: "added-repo".to_string(),
                        },
                        version: None,
                        branch: None,
                        tag: None,
                        commit: None,
                        include_prereleases: None,
                    },
                },
            }
        }
        fn build(self) -> TestData {
            TestData {
                new_plugin_spec: self.new_plugin_spec,
                added_plugin_spec: self.added_plugin_spec,
            }
        }
    }

    struct TestData {
        #[allow(dead_code)]
        new_plugin_spec: PluginSpec,
        added_plugin_spec: PluginSpec,
    }

    #[test]
    fn test_add_plugin_in_empty_config() {
        let mut test_env = TestEnvironmentSetup::new();
        let _test_data = TestDataBuilder::new().build();
        test_env.setup_config(config::Config { plugins: None });

        let config = test_env.config.as_mut().expect("Config is not initialized");
        let targets = vec![crate::models::InstallTarget::from_raw("owner/new-repo")];

        let result = add_plugins_to_config(config, &test_env.config_path, &targets);
        assert!(result.is_ok());

        let updated_config = config::load(&test_env.config_path).unwrap();
        let updated_plugin_specs = updated_config.plugins.unwrap();
        assert_eq!(updated_plugin_specs.len(), 1);
        assert_eq!(
            updated_plugin_specs[0].get_plugin_repo().unwrap().as_str(),
            "owner/new-repo"
        );
    }

    #[test]
    fn test_add_existing_plugin_to_config() {
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        test_env.setup_config(config::Config {
            plugins: Some(vec![test_data.added_plugin_spec.clone()]),
        });

        let config = test_env.config.as_mut().expect("Config is not initialized");
        assert_eq!(config.plugins.as_ref().unwrap().len(), 1);

        let targets = vec![crate::models::InstallTarget::from_raw("owner/added-repo")];

        let result = add_plugins_to_config(config, &test_env.config_path, &targets);
        assert!(result.is_ok());

        let updated_config = config::load(&test_env.config_path).unwrap();
        let updated_plugin_specs = updated_config.plugins.unwrap();
        assert_eq!(updated_plugin_specs.len(), 1);
        assert_eq!(
            updated_plugin_specs[0].get_plugin_repo().unwrap().as_str(),
            "owner/added-repo"
        );
    }

    #[test]
    fn test_add_new_plugin_to_existing_config() {
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        test_env.setup_config(config::Config {
            plugins: Some(vec![test_data.added_plugin_spec.clone()]),
        });

        let config = test_env.config.as_mut().expect("Config is not initialized");
        assert_eq!(config.plugins.as_ref().unwrap().len(), 1);

        let targets = vec![crate::models::InstallTarget::from_raw("owner/new-repo")];

        let result = add_plugins_to_config(config, &test_env.config_path, &targets);
        assert!(result.is_ok());

        let updated_config = config::load(&test_env.config_path).unwrap();
        let updated_plugin_specs = updated_config.plugins.unwrap();
        assert_eq!(updated_plugin_specs.len(), 2);
        assert!(updated_plugin_specs.iter().any(|p| {
            p.get_plugin_repo()
                .map(|r| r.as_str() == "owner/added-repo")
                .unwrap_or(false)
        }));
        assert!(updated_plugin_specs.iter().any(|p| {
            p.get_plugin_repo()
                .map(|r| r.as_str() == "owner/new-repo")
                .unwrap_or(false)
        }));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn run_installs_local_plugin_and_updates_lock() {
        let _env_lock = crate::tests_support::log::env_lock().lock().unwrap();
        let test_env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "PATH",
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
            "PEZ_TARGET_DIR",
            "__fish_config_dir",
            "XDG_CONFIG_HOME",
            "__fish_user_data_dir",
            "XDG_DATA_HOME",
            "HOME",
            "PEZ_SUPPRESS_EMIT",
        ]);

        let source_dir = test_env._temp_dir.path().join("local-plugin");
        let conf_dir = source_dir.join(TargetDir::ConfD.as_str());
        std::fs::create_dir_all(&conf_dir).unwrap();
        std::fs::write(conf_dir.join("local-plugin.fish"), "echo local\n").unwrap();

        set_test_env_vars(&test_env);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
        }

        let args = InstallArgs {
            preview: Default::default(),
            plugins: Some(vec![InstallTarget::from_raw(
                source_dir.to_string_lossy().to_string(),
            )]),
            ..Default::default()
        };

        tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(run(&args)))
            .unwrap();

        let updated_config = config::load(&test_env.config_path).unwrap();
        let plugin_specs = updated_config.plugins.unwrap();
        assert_eq!(plugin_specs.len(), 1);
        let repo = plugin_specs[0].get_plugin_repo().unwrap();
        assert_eq!(repo.owner, "local");
        assert_eq!(repo.repo, "local-plugin");

        let saved_lock = crate::lock_file::load(&test_env.lock_file_path).unwrap();
        let locked_plugin = saved_lock.get_plugin_by_repo(&repo).unwrap();
        assert_eq!(locked_plugin.commit_sha, "local");

        let fish_file = test_env
            .fish_config_dir
            .join(TargetDir::ConfD.as_str())
            .join("local-plugin.fish");
        assert!(fish_file.exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn run_install_fails_when_target_dir_is_file() {
        let _env_lock = crate::tests_support::log::env_lock().lock().unwrap();
        let test_env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
            "PEZ_TARGET_DIR",
            "__fish_config_dir",
            "XDG_CONFIG_HOME",
            "__fish_user_data_dir",
            "XDG_DATA_HOME",
            "HOME",
            "PEZ_SUPPRESS_EMIT",
        ]);

        let source_dir = test_env._temp_dir.path().join("local-plugin-fail");
        let conf_dir = source_dir.join(TargetDir::ConfD.as_str());
        std::fs::create_dir_all(&conf_dir).unwrap();
        std::fs::write(conf_dir.join("local-plugin-fail.fish"), "echo local\n").unwrap();

        std::fs::remove_dir_all(&test_env.fish_config_dir).unwrap();
        std::fs::write(&test_env.fish_config_dir, "not-a-directory").unwrap();

        set_test_env_vars(&test_env);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
        }

        let args = InstallArgs {
            preview: Default::default(),
            plugins: Some(vec![InstallTarget::from_raw(
                source_dir.to_string_lossy().to_string(),
            )]),
            ..Default::default()
        };

        let result =
            tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(run(&args)));
        assert!(
            result.is_err(),
            "install should fail when target dir is not a directory"
        );
    }

    #[test]
    fn run_installs_multi_host_same_owner_repo_with_distinct_paths_and_lock_rows() {
        let _env_lock = crate::tests_support::log::env_lock().lock().unwrap();
        let test_env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
            "PEZ_TARGET_DIR",
            "__fish_config_dir",
            "XDG_CONFIG_HOME",
            "__fish_user_data_dir",
            "XDG_DATA_HOME",
            "HOME",
            "PEZ_SUPPRESS_EMIT",
        ]);

        let remote_root = test_env._temp_dir.path().join("remotes");
        let github_repo_path = remote_root.join("github.com").join("owner").join("repo");
        let gitlab_repo_path = remote_root.join("gitlab.com").join("owner").join("repo");
        init_remote_repo_with_conf_file(&github_repo_path, "github-repo.fish");
        init_remote_repo_with_conf_file(&gitlab_repo_path, "gitlab-repo.fish");

        set_test_env_vars(&test_env);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
        }

        let mut github_target = InstallTarget::from_raw("github.com/owner/repo")
            .resolve()
            .unwrap();
        let mut gitlab_target = InstallTarget::from_raw("gitlab.com/owner/repo")
            .resolve()
            .unwrap();
        github_target.source = format!("file://{}", github_repo_path.display());
        gitlab_target.source = format!("file://{}", gitlab_repo_path.display());

        let rt = tokio::runtime::Runtime::new().unwrap();
        let cloned_plugins = rt
            .block_on(clone_plugins(
                &[github_target, gitlab_target],
                false,
                LockFile {
                    version: 1,
                    plugins: vec![],
                },
                &test_env.data_dir,
            ))
            .unwrap();
        let mut lock_file = crate::lock_file::init();
        sync_plugin_files(
            cloned_plugins,
            &test_env.data_dir,
            &mut lock_file,
            &test_env.lock_file_path,
            || Ok(()),
        )
        .unwrap();

        let github_clone = test_env
            .data_dir
            .join("github.com")
            .join("owner")
            .join("repo");
        let gitlab_clone = test_env
            .data_dir
            .join("gitlab.com")
            .join("owner")
            .join("repo");
        assert!(github_clone.join(".git").exists());
        assert!(gitlab_clone.join(".git").exists());

        let saved_lock = crate::lock_file::load(&test_env.lock_file_path).unwrap();
        let lock_repos = saved_lock
            .plugins
            .iter()
            .map(|p| p.repo.as_str())
            .collect::<Vec<_>>();
        assert!(
            lock_repos
                .iter()
                .any(|repo| repo == "github.com/owner/repo")
        );
        assert!(
            lock_repos
                .iter()
                .any(|repo| repo == "gitlab.com/owner/repo")
        );

        let fish_conf_d = test_env.fish_config_dir.join(TargetDir::ConfD.as_str());
        assert!(fish_conf_d.join("github-repo.fish").exists());
        assert!(fish_conf_d.join("gitlab-repo.fish").exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn clone_plugins_prefers_locked_commit_when_not_forced() {
        let temp_dir = tempfile::tempdir().unwrap();
        let remote_repo_path = temp_dir.path().join("owner").join("sequence-repo");
        let (first, second) = init_remote_repo_with_two_commits(&remote_repo_path);
        let remote_url = format!("file://{}", remote_repo_path.display());

        let resolved = InstallTarget::from_raw(remote_url.clone())
            .resolve()
            .unwrap();
        let lock_plugin = Plugin {
            name: resolved.plugin_repo.repo.clone(),
            repo: resolved.plugin_repo.clone(),
            source: remote_url.clone(),
            commit_sha: first.clone(),
            selector: None,
            metadata: Default::default(),
            files: vec![],
        };
        let lock_file = LockFile {
            version: 1,
            plugins: vec![lock_plugin],
        };
        let data_dir = temp_dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();

        let plugins = clone_plugins(&[resolved], false, lock_file, &data_dir)
            .await
            .unwrap();
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].plugin.commit_sha, first);
        assert_ne!(plugins[0].plugin.commit_sha, second);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn clone_plugins_rejects_a_resolved_commit_that_cannot_be_checked_out() {
        let tmp = tempfile::tempdir().unwrap();
        let remote = tmp.path().join("owner/repo");
        let head = init_remote_repo(&remote);
        let repo = git2::Repository::open(&remote).unwrap();
        let mut builder = repo.treebuilder(None).unwrap();
        let blob = repo.blob(b"content").unwrap();
        builder.insert("x".repeat(300), blob, 0o100644).unwrap();
        let tree = repo.find_tree(builder.write().unwrap()).unwrap();
        let sig = git2::Signature::now("pez", "pez@example.com").unwrap();
        let commit = repo
            .commit(
                Some("refs/heads/too-long"),
                &sig,
                &sig,
                "long filename",
                &tree,
                &[],
            )
            .unwrap();
        let mut target = InstallTarget::from_raw(format!("file://{}", remote.display()))
            .resolve()
            .unwrap();
        target.ref_kind = resolver::RefKind::Commit(commit.to_string());
        let data = tmp.path().join("data");
        let installed = Plugin {
            name: target.plugin_repo.repo.clone(),
            repo: target.plugin_repo.clone(),
            source: target.source.clone(),
            commit_sha: head,
            selector: None,
            metadata: Default::default(),
            files: vec![],
        };
        for (force, plugins) in [(false, vec![]), (true, vec![installed])] {
            let lock = LockFile {
                version: 1,
                plugins,
            };
            let err = clone_plugins(std::slice::from_ref(&target), force, lock, &data)
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains(&format!("failed to checkout commit {commit}")),
                "{err:#}"
            );
            assert!(!data.join(target.plugin_repo.as_str()).exists());
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn clone_plugins_fails_when_locked_commit_checkout_fails() {
        let temp_dir = tempfile::tempdir().unwrap();
        let remote_repo_path = temp_dir.path().join("owner").join("broken-pinned");
        let remote_url = format!("file://{}", remote_repo_path.display());
        init_remote_repo(&remote_repo_path);

        let resolved = InstallTarget::from_raw(remote_url.clone())
            .resolve()
            .unwrap();
        let lock_file = LockFile {
            version: 1,
            plugins: vec![Plugin {
                name: resolved.plugin_repo.repo.clone(),
                repo: resolved.plugin_repo.clone(),
                source: remote_url,
                commit_sha: "deadbeef".to_string(),
                selector: None,
                metadata: Default::default(),
                files: vec![],
            }],
        };
        let data_dir = temp_dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();

        let err = clone_plugins(&[resolved], false, lock_file, &data_dir)
            .await
            .unwrap_err();
        let err_text = format!("{:#}", err);

        assert!(err_text.contains("failed to prepare plugin"));
        assert!(err_text.contains("failed to checkout pinned commit deadbeef"));
        assert!(!data_dir.join("owner").join("broken-pinned").exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn clone_plugins_fails_when_explicit_selector_is_unresolved() {
        let temp_dir = tempfile::tempdir().unwrap();
        let remote_repo_path = temp_dir.path().join("owner").join("missing-selector");
        let remote_url = format!("file://{}", remote_repo_path.display());
        init_remote_repo(&remote_repo_path);

        let mut resolved = InstallTarget::from_raw(remote_url.clone())
            .resolve()
            .unwrap();
        resolved.ref_kind = resolver::RefKind::Branch("missing-branch".to_string());
        let data_dir = temp_dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();

        let err = clone_plugins(
            &[resolved.clone()],
            false,
            crate::lock_file::init(),
            &data_dir,
        )
        .await
        .unwrap_err();
        let err_text = format!("{:#}", err);

        assert!(err_text.contains("failed to prepare plugin"));
        assert!(err_text.contains("Branch not found: missing-branch"));
        assert!(!data_dir.join(resolved.plugin_repo.as_str()).exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn clone_plugins_rolls_back_successful_remote_clones_when_another_target_fails() {
        let temp_dir = tempfile::tempdir().unwrap();
        let good_remote_repo_path = temp_dir.path().join("owner").join("good-repo");
        let bad_remote_repo_path = temp_dir.path().join("owner").join("broken-pinned");
        let good_remote_url = format!("file://{}", good_remote_repo_path.display());
        let bad_remote_url = format!("file://{}", bad_remote_repo_path.display());
        init_remote_repo(&good_remote_repo_path);
        init_remote_repo(&bad_remote_repo_path);

        let good_resolved = InstallTarget::from_raw(good_remote_url.clone())
            .resolve()
            .unwrap();
        let bad_resolved = InstallTarget::from_raw(bad_remote_url.clone())
            .resolve()
            .unwrap();
        let lock_file = LockFile {
            version: 1,
            plugins: vec![Plugin {
                name: bad_resolved.plugin_repo.repo.clone(),
                repo: bad_resolved.plugin_repo.clone(),
                source: bad_remote_url,
                commit_sha: "deadbeef".to_string(),
                selector: None,
                metadata: Default::default(),
                files: vec![],
            }],
        };
        let data_dir = temp_dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();

        let err = clone_plugins(
            &[good_resolved.clone(), bad_resolved],
            false,
            lock_file,
            &data_dir,
        )
        .await
        .unwrap_err();
        let err_text = format!("{:#}", err);

        assert!(err_text.contains("failed to prepare plugin"));
        assert!(err_text.contains("failed to checkout pinned commit deadbeef"));
        assert!(!data_dir.join(good_resolved.plugin_repo.as_str()).exists());
        assert!(!data_dir.join("owner").join("broken-pinned").exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn clone_plugins_skips_existing_repo_for_cli_install_without_force() {
        let temp_dir = tempfile::tempdir().unwrap();
        let remote_repo_path = temp_dir.path().join("owner").join("repeatable-repo");
        let remote_url = format!("file://{}", remote_repo_path.display());
        init_remote_repo(&remote_repo_path);

        let resolved = InstallTarget::from_raw(remote_url).resolve().unwrap();
        let data_dir = temp_dir.path().join("data");
        let existing_repo_path = data_dir.join(resolved.plugin_repo.as_str());
        std::fs::create_dir_all(&existing_repo_path).unwrap();

        let plugins = clone_plugins(
            &[resolved],
            false,
            LockFile {
                version: 1,
                plugins: vec![],
            },
            &data_dir,
        )
        .await
        .unwrap();

        assert!(plugins.is_empty());
        assert!(existing_repo_path.exists());
    }

    #[test]
    fn ensure_repo_parent_creates_missing_parent() {
        let temp_dir = tempfile::tempdir().unwrap();
        let repo_path = temp_dir.path().join("missing").join("repo");
        let parent = repo_path.parent().unwrap();
        assert!(!parent.exists());

        ensure_repo_parent(&repo_path).unwrap();
        assert!(parent.exists());
    }

    #[test]
    fn ensure_repo_parent_skips_existing_parent_file() {
        let temp_dir = tempfile::tempdir().unwrap();
        let parent_file = temp_dir.path().join("not-a-dir");
        std::fs::write(&parent_file, "file").unwrap();
        let repo_path = parent_file.join("repo");

        let result = ensure_repo_parent(&repo_path);
        assert!(result.is_ok());
        assert!(parent_file.exists());
    }

    #[test]
    fn emit_event_only_for_conf_d() {
        let _env_lock = crate::tests_support::log::env_lock().lock().unwrap();
        let _override = EnvOverride::new(&["PATH", "PEZ_SUPPRESS_EMIT", "PEZ_TEST_FISH_LOG"]);
        let temp_dir = tempfile::tempdir().unwrap();
        let bin_dir = temp_dir.path().join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let log_path = temp_dir.path().join("fish.log");
        let fish_path = bin_dir.join("fish");
        let script = format!("#!/bin/sh\n\necho \"$@\" >> \"{}\"\n", log_path.display());
        std::fs::write(&fish_path, script).unwrap();
        let mut perms = std::fs::metadata(&fish_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fish_path, perms).unwrap();

        let existing_path = std::env::var("PATH").unwrap_or_default();
        unsafe {
            std::env::set_var("PATH", format!("{}:{}", bin_dir.display(), existing_path));
            std::env::remove_var("PEZ_SUPPRESS_EMIT");
            std::env::set_var("PEZ_TEST_FISH_LOG", &log_path);
        }

        let repo = PluginRepo::new(None, "owner".to_string(), "repo".to_string()).unwrap();
        let plugin = Plugin {
            name: "repo".to_string(),
            repo,
            source: "source".to_string(),
            commit_sha: "sha".to_string(),
            selector: None,
            metadata: Default::default(),
            files: vec![
                PluginFile {
                    sha256: None,
                    dir: TargetDir::ConfD,
                    name: "alpha.fish".to_string(),
                },
                PluginFile {
                    sha256: None,
                    dir: TargetDir::Functions,
                    name: "beta.fish".to_string(),
                },
            ],
        };

        emit_event(&plugin, &utils::Event::Install).unwrap();

        let log_contents = std::fs::read_to_string(&log_path).unwrap_or_default();
        assert!(log_contents.contains("alpha_install"));
        assert!(!log_contents.contains("beta_install"));
    }

    #[test]
    fn install_all_clones_when_repo_missing_for_locked_plugin() {
        let _env_lock = crate::tests_support::log::env_lock().lock().unwrap();
        let mut test_env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
            "PEZ_TARGET_DIR",
            "__fish_config_dir",
            "XDG_CONFIG_HOME",
            "__fish_user_data_dir",
            "XDG_DATA_HOME",
            "HOME",
            "PEZ_SUPPRESS_EMIT",
        ]);

        let remote_root = tempfile::tempdir().unwrap();
        let remote_repo_path = remote_root.path().join("owner").join("locked-repo");
        let expected_commit = init_remote_repo(&remote_repo_path);
        let remote_url = format!("file://{}", remote_repo_path.display());

        let plugin_spec = PluginSpec {
            name: None,
            source: PluginSource::Url {
                url: remote_url.clone(),
                subdir: None,
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        let repo_for_id = plugin_spec.get_plugin_repo().unwrap();
        test_env.setup_config(config::Config {
            plugins: Some(vec![plugin_spec]),
        });
        test_env.setup_lock_file(crate::lock_file::LockFile {
            version: 1,
            plugins: vec![Plugin {
                name: repo_for_id.repo.clone(),
                repo: repo_for_id.clone(),
                source: remote_url.clone(),
                commit_sha: expected_commit.clone(),
                selector: None,
                metadata: Default::default(),
                files: vec![],
            }],
        });

        set_test_env_vars(&test_env);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
        }

        let force = false;
        let prune = false;
        let result = install_all(&force, &prune);
        assert!(result.is_ok());

        let repo_path = test_env.data_dir.join(repo_for_id.cache_path());
        assert!(repo_path.join(".git").exists());
    }

    #[test]
    fn install_all_fails_when_pinned_commit_checkout_fails() {
        let _env_lock = crate::tests_support::log::env_lock().lock().unwrap();
        let mut test_env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
            "PEZ_TARGET_DIR",
            "__fish_config_dir",
            "XDG_CONFIG_HOME",
            "__fish_user_data_dir",
            "XDG_DATA_HOME",
            "HOME",
            "PEZ_SUPPRESS_EMIT",
        ]);

        let remote_root = tempfile::tempdir().unwrap();
        let remote_repo_path = remote_root.path().join("owner").join("broken-pinned");
        init_remote_repo(&remote_repo_path);
        let remote_url = format!("file://{}", remote_repo_path.display());

        let plugin_spec = PluginSpec {
            name: None,
            source: PluginSource::Url {
                url: remote_url.clone(),
                subdir: None,
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        let repo_for_id = plugin_spec.get_plugin_repo().unwrap();
        let repo_path = test_env.data_dir.join(repo_for_id.cache_path());
        test_env.setup_config(config::Config {
            plugins: Some(vec![plugin_spec]),
        });
        test_env.setup_lock_file(crate::lock_file::LockFile {
            version: 1,
            plugins: vec![Plugin {
                name: repo_for_id.repo.clone(),
                repo: repo_for_id,
                source: remote_url,
                commit_sha: "deadbeef".to_string(),
                selector: None,
                metadata: Default::default(),
                files: vec![],
            }],
        });

        set_test_env_vars(&test_env);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
        }

        let force = false;
        let prune = false;
        let result = install_all(&force, &prune);
        assert!(
            result.is_err(),
            "install_all should fail on invalid pinned commit"
        );
        let err_text = format!("{:#}", result.unwrap_err());
        assert!(err_text.contains("failed to checkout pinned commit"));
        assert!(!repo_path.exists());
    }

    #[test]
    fn install_all_force_keeps_local_data_dir() {
        let _env_lock = crate::tests_support::log::env_lock().lock().unwrap();
        let mut test_env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
            "PEZ_TARGET_DIR",
            "__fish_config_dir",
            "XDG_CONFIG_HOME",
            "__fish_user_data_dir",
            "XDG_DATA_HOME",
            "HOME",
            "PEZ_SUPPRESS_EMIT",
        ]);

        let source_dir = test_env._temp_dir.path().join("local-keep");
        let conf_dir = source_dir.join(TargetDir::ConfD.as_str());
        std::fs::create_dir_all(&conf_dir).unwrap();
        std::fs::write(conf_dir.join("local-keep.fish"), "echo keep\n").unwrap();

        let plugin_spec = PluginSpec {
            name: None,
            source: PluginSource::Path {
                path: source_dir.to_string_lossy().to_string(),
                local_id: None,
            },
        };
        let repo_for_id = plugin_spec.get_plugin_repo().unwrap();
        test_env.setup_config(config::Config {
            plugins: Some(vec![plugin_spec]),
        });
        test_env.setup_lock_file(crate::lock_file::LockFile {
            version: 1,
            plugins: vec![Plugin {
                name: repo_for_id.repo.clone(),
                repo: repo_for_id.clone(),
                source: source_dir.to_string_lossy().to_string(),
                commit_sha: "local".to_string(),
                selector: None,
                metadata: Default::default(),
                files: vec![],
            }],
        });

        let repo_path = test_env.data_dir.join(repo_for_id.cache_path());
        std::fs::create_dir_all(&repo_path).unwrap();
        std::fs::write(repo_path.join("sentinel.txt"), "keep").unwrap();

        set_test_env_vars(&test_env);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
        }

        let force = true;
        let prune = false;
        let result = install_all(&force, &prune);
        assert!(result.is_ok());
        assert!(repo_path.join("sentinel.txt").exists());
    }

    #[test]
    fn install_all_new_remote_repo_no_force_does_not_bail() {
        let _env_lock = crate::tests_support::log::env_lock().lock().unwrap();
        let mut test_env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
            "PEZ_TARGET_DIR",
            "__fish_config_dir",
            "XDG_CONFIG_HOME",
            "__fish_user_data_dir",
            "XDG_DATA_HOME",
            "HOME",
            "PEZ_SUPPRESS_EMIT",
        ]);

        let remote_root = tempfile::tempdir().unwrap();
        let remote_repo_path = remote_root.path().join("owner").join("new-remote");
        init_remote_repo(&remote_repo_path);
        let remote_url = format!("file://{}", remote_repo_path.display());

        let plugin_spec = PluginSpec {
            name: None,
            source: PluginSource::Url {
                url: remote_url.clone(),
                subdir: None,
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        let repo_for_id = plugin_spec.get_plugin_repo().unwrap();
        test_env.setup_config(config::Config {
            plugins: Some(vec![plugin_spec]),
        });
        test_env.setup_lock_file(crate::lock_file::LockFile {
            version: 1,
            plugins: vec![],
        });

        set_test_env_vars(&test_env);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
        }

        let force = false;
        let prune = false;
        let result = install_all(&force, &prune);
        assert!(result.is_ok());

        let repo_path = test_env.data_dir.join(repo_for_id.cache_path());
        assert!(repo_path.join(".git").exists());
    }

    #[test]
    fn install_all_local_repo_existing_path_no_force() {
        let _env_lock = crate::tests_support::log::env_lock().lock().unwrap();
        let mut test_env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
            "PEZ_TARGET_DIR",
            "__fish_config_dir",
            "XDG_CONFIG_HOME",
            "__fish_user_data_dir",
            "XDG_DATA_HOME",
            "HOME",
            "PEZ_SUPPRESS_EMIT",
        ]);

        let source_dir = test_env._temp_dir.path().join("local-new");
        let conf_dir = source_dir.join(TargetDir::ConfD.as_str());
        std::fs::create_dir_all(&conf_dir).unwrap();
        std::fs::write(conf_dir.join("local-new.fish"), "echo new\n").unwrap();

        let plugin_spec = PluginSpec {
            name: None,
            source: PluginSource::Path {
                path: source_dir.to_string_lossy().to_string(),
                local_id: None,
            },
        };
        let repo_for_id = plugin_spec.get_plugin_repo().unwrap();
        test_env.setup_config(config::Config {
            plugins: Some(vec![plugin_spec]),
        });
        test_env.setup_lock_file(crate::lock_file::LockFile {
            version: 1,
            plugins: vec![],
        });

        let repo_path = test_env.data_dir.join(repo_for_id.cache_path());
        std::fs::create_dir_all(&repo_path).unwrap();
        std::fs::write(repo_path.join("sentinel.txt"), "exists").unwrap();

        set_test_env_vars(&test_env);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
        }

        let force = false;
        let prune = false;
        let result = install_all(&force, &prune);
        assert!(result.is_ok());
        assert!(repo_path.join("sentinel.txt").exists());
    }

    #[test]
    fn install_all_reports_ignored_lock_plugins_when_prune_false() {
        let _env_lock = crate::tests_support::log::env_lock().lock().unwrap();
        let mut test_env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
            "PEZ_TARGET_DIR",
            "__fish_config_dir",
            "XDG_CONFIG_HOME",
            "__fish_user_data_dir",
            "XDG_DATA_HOME",
            "HOME",
            "PEZ_SUPPRESS_EMIT",
        ]);

        let repo_keep = PluginRepo::new(None, "owner".to_string(), "keep".to_string()).unwrap();
        let repo_extra = PluginRepo::new(None, "owner".to_string(), "extra".to_string()).unwrap();
        test_env.setup_config(config::Config {
            plugins: Some(vec![PluginSpec {
                name: None,
                source: PluginSource::Repo {
                    repo: repo_keep.clone(),
                    version: None,
                    branch: None,
                    tag: None,
                    commit: None,
                    include_prereleases: None,
                },
            }]),
        });
        test_env.setup_lock_file(crate::lock_file::LockFile {
            version: 1,
            plugins: vec![
                Plugin {
                    name: repo_keep.repo.clone(),
                    repo: repo_keep.clone(),
                    source: repo_keep.default_remote_source(),
                    commit_sha: "keep-sha".to_string(),
                    selector: None,
                    metadata: Default::default(),
                    files: vec![],
                },
                Plugin {
                    name: repo_extra.repo.clone(),
                    repo: repo_extra.clone(),
                    source: repo_extra.default_remote_source(),
                    commit_sha: "extra-sha".to_string(),
                    selector: None,
                    metadata: Default::default(),
                    files: vec![],
                },
            ],
        });

        let repo_path = test_env.data_dir.join(repo_keep.as_str());
        std::fs::create_dir_all(&repo_path).unwrap();

        set_test_env_vars(&test_env);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
        }

        let force = false;
        let prune = false;
        let (logs, result) =
            crate::tests_support::log::capture_logs(|| install_all(&force, &prune));
        assert!(result.is_ok());
        assert!(
            logs.iter()
                .any(|line| line.contains("pez-lock.toml but not in pez.toml"))
        );
        let ignored_lines: Vec<_> = logs
            .iter()
            .filter(|line| line.starts_with("  - "))
            .collect();
        assert!(ignored_lines.iter().any(|line| line.contains("extra")));
        assert!(!ignored_lines.iter().any(|line| line.contains("keep")));
    }

    #[test]
    fn install_all_prune_preserves_lock_when_plugin_file_removal_fails() {
        let _env_lock = crate::tests_support::log::env_lock().lock().unwrap();
        let _confirmation = crate::cmd::prune::ConfirmInputGuard::new(Some("y".into()));
        let mut test_env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "PATH",
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
            "PEZ_TARGET_DIR",
            "__fish_config_dir",
            "XDG_CONFIG_HOME",
            "__fish_user_data_dir",
            "XDG_DATA_HOME",
            "HOME",
            "PEZ_SUPPRESS_EMIT",
        ]);
        let temp_dir = tempfile::tempdir().unwrap();
        let bin_dir = temp_dir.path().join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let log_path = temp_dir.path().join("fish.log");
        let fish_path = bin_dir.join("fish");
        let script = format!("#!/bin/sh\n\necho \"$@\" >> \"{}\"\n", log_path.display());
        std::fs::write(&fish_path, script).unwrap();
        let mut perms = std::fs::metadata(&fish_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fish_path, perms).unwrap();

        let repo = PluginRepo::new(None, "owner".to_string(), "blocked".to_string()).unwrap();
        test_env.setup_config(config::Config {
            plugins: Some(vec![]),
        });
        test_env.setup_lock_file(crate::lock_file::LockFile {
            version: 1,
            plugins: vec![Plugin {
                name: repo.repo.clone(),
                repo: repo.clone(),
                source: repo.default_remote_source(),
                commit_sha: "blocked-sha".to_string(),
                selector: None,
                metadata: Default::default(),
                files: vec![PluginFile {
                    sha256: Some(crate::tests_support::env::checksum(b"echo blocked\n")),
                    dir: TargetDir::ConfD,
                    name: "blocked.fish".to_string(),
                }],
            }],
        });
        let repo_path = test_env.data_dir.join(repo.cache_path());
        std::fs::create_dir_all(&repo_path).unwrap();

        let blocked_path = test_env
            .fish_config_dir
            .join(TargetDir::ConfD.as_str())
            .join("blocked.fish");
        std::fs::create_dir_all(blocked_path.parent().unwrap()).unwrap();
        std::fs::write(&blocked_path, "echo blocked\n").unwrap();
        let conf_d_dir = blocked_path.parent().unwrap();
        let original_perms = std::fs::metadata(conf_d_dir).unwrap().permissions();
        let mut read_only_perms = original_perms.clone();
        read_only_perms.set_mode(0o500);
        std::fs::set_permissions(conf_d_dir, read_only_perms).unwrap();

        set_test_env_vars(&test_env);
        let existing_path = std::env::var("PATH").unwrap_or_default();
        unsafe {
            std::env::set_var("PATH", format!("{}:{}", bin_dir.display(), existing_path));
            std::env::remove_var("PEZ_SUPPRESS_EMIT");
        }

        let force = true;
        let prune = true;
        let err = install_all(&force, &prune).expect_err("file removal failure should abort prune");
        std::fs::set_permissions(conf_d_dir, original_perms).unwrap();
        let err_text = format!("{:#}", err);
        assert!(err_text.contains("Failed to remove"), "{err_text}");

        let saved_lock = crate::lock_file::load(&test_env.lock_file_path).unwrap();
        assert!(saved_lock.get_plugin_by_repo(&repo).is_some());
        assert!(blocked_path.is_file());
        assert!(
            repo_path.exists(),
            "repo directory should remain when file deletion is rejected"
        );
        assert!(
            !log_path.exists(),
            "uninstall event should not be emitted when deletion is rejected"
        );
    }

    #[test]
    fn install_all_prune_preserves_repo_when_lock_save_fails() {
        let _env_lock = crate::tests_support::log::env_lock().lock().unwrap();
        let _confirmation = crate::cmd::prune::ConfirmInputGuard::new(Some("y".into()));
        let mut test_env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
            "PEZ_TARGET_DIR",
            "__fish_config_dir",
            "XDG_CONFIG_HOME",
            "__fish_user_data_dir",
            "XDG_DATA_HOME",
            "HOME",
            "PEZ_SUPPRESS_EMIT",
        ]);

        let repo = PluginRepo::new(None, "owner".to_string(), "blocked".to_string()).unwrap();
        test_env.setup_config(config::Config {
            plugins: Some(vec![]),
        });
        test_env.setup_lock_file(crate::lock_file::LockFile {
            version: 1,
            plugins: vec![Plugin {
                name: repo.repo.clone(),
                repo: repo.clone(),
                source: repo.default_remote_source(),
                commit_sha: "blocked-sha".to_string(),
                selector: None,
                metadata: Default::default(),
                files: vec![PluginFile {
                    sha256: Some(crate::tests_support::env::checksum(b"echo blocked\n")),
                    dir: TargetDir::ConfD,
                    name: "blocked.fish".to_string(),
                }],
            }],
        });
        let repo_path = test_env.data_dir.join(repo.cache_path());
        std::fs::create_dir_all(&repo_path).unwrap();
        let plugin_file = test_env
            .fish_config_dir
            .join(TargetDir::ConfD.as_str())
            .join("blocked.fish");
        std::fs::create_dir_all(plugin_file.parent().unwrap()).unwrap();
        std::fs::write(&plugin_file, "echo blocked\n").unwrap();

        set_test_env_vars(&test_env);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
        }
        let original_perms = std::fs::metadata(&test_env.lock_file_path)
            .unwrap()
            .permissions();
        let mut read_only_perms = original_perms.clone();
        read_only_perms.set_mode(0o400);
        std::fs::set_permissions(&test_env.lock_file_path, read_only_perms).unwrap();

        let err = install_all(&true, &true).expect_err("lock save failure should abort prune");
        std::fs::set_permissions(&test_env.lock_file_path, original_perms).unwrap();
        let err_text = format!("{:#}", err);
        assert!(err_text.contains("Permission denied"), "{err_text}");
        assert!(
            repo_path.exists(),
            "repo directory should remain when lock save fails"
        );
        assert!(
            plugin_file.exists(),
            "staged plugin files should be restored when lock save fails"
        );
        let saved_lock = crate::lock_file::load(&test_env.lock_file_path).unwrap();
        assert!(saved_lock.get_plugin_by_repo(&repo).is_some());
    }

    #[test]
    fn install_all_force_reclones_remote_repo() {
        let _log_lock = crate::tests_support::log::env_lock().lock().unwrap();
        let mut test_env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
            "PEZ_TARGET_DIR",
            "__fish_config_dir",
            "XDG_CONFIG_HOME",
            "HOME",
            "PEZ_SUPPRESS_EMIT",
        ]);

        let remote_root = tempfile::tempdir().unwrap();
        let remote_repo_path = remote_root.path().join("owner").join("force-repo");
        let expected_commit = init_remote_repo(&remote_repo_path);
        let remote_url = format!("file://{}", remote_repo_path.display());

        let plugin_repo = PluginRepo {
            host: None,
            owner: "owner".to_string(),
            repo: "force-repo".to_string(),
        };

        let plugin_spec = PluginSpec {
            name: None,
            source: PluginSource::Url {
                url: remote_url.clone(),
                subdir: None,
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        test_env.setup_config(config::Config {
            plugins: Some(vec![plugin_spec]),
        });

        let lock_plugin = Plugin {
            name: "force-repo".to_string(),
            repo: plugin_repo.clone(),
            source: remote_url.clone(),
            commit_sha: "old-lock-sha".to_string(),
            selector: None,
            metadata: Default::default(),
            files: vec![],
        };
        test_env.setup_lock_file(crate::lock_file::LockFile {
            version: 1,
            plugins: vec![lock_plugin],
        });

        let repo_path = test_env.data_dir.join(plugin_repo.cache_path());
        std::fs::create_dir_all(&repo_path).unwrap();
        std::fs::write(repo_path.join("stale.txt"), b"stale").unwrap();

        unsafe {
            std::env::set_var("PEZ_CONFIG_DIR", &test_env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &test_env.data_dir);
            std::env::set_var("PEZ_TARGET_DIR", &test_env.fish_config_dir);
            std::env::remove_var("__fish_config_dir");
            std::env::remove_var("XDG_CONFIG_HOME");
            std::env::set_var("HOME", test_env._temp_dir.path());
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
        }

        let force = true;
        let prune = false;
        let result = install_all(&force, &prune);
        assert!(
            result.is_ok(),
            "install_all should succeed with --force when repo exists"
        );

        assert!(repo_path.join(".git").exists());
        assert!(!repo_path.join("stale.txt").exists());

        let fish_file = test_env
            .fish_config_dir
            .join(TargetDir::ConfD.as_str())
            .join("force-test.fish");
        assert!(fish_file.exists());

        let saved_lock = crate::lock_file::load(&test_env.lock_file_path).unwrap();
        let updated_plugin = saved_lock.get_plugin_by_repo(&plugin_repo).unwrap();
        assert_eq!(updated_plugin.commit_sha, expected_commit);
        assert_eq!(updated_plugin.source, remote_url);
    }

    #[test]
    fn install_all_force_unresolvable_selector_fails() {
        let _log_lock = crate::tests_support::log::env_lock().lock().unwrap();
        let mut test_env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
            "PEZ_TARGET_DIR",
            "__fish_config_dir",
            "XDG_CONFIG_HOME",
            "HOME",
            "PEZ_SUPPRESS_EMIT",
        ]);

        let remote_root = tempfile::tempdir().unwrap();
        let remote_repo_path = remote_root
            .path()
            .join("owner")
            .join("force-missing-selector");
        let (first_commit, _head_commit) = init_remote_repo_with_two_commits(&remote_repo_path);
        let remote_url = format!("file://{}", remote_repo_path.display());

        let plugin_repo = PluginRepo {
            host: None,
            owner: "owner".to_string(),
            repo: "force-missing-selector".to_string(),
        };

        let plugin_spec = PluginSpec {
            name: None,
            source: PluginSource::Url {
                url: remote_url.clone(),
                subdir: None,
                version: None,
                branch: Some("missing-branch".to_string()),
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        test_env.setup_config(config::Config {
            plugins: Some(vec![plugin_spec]),
        });

        let lock_plugin = Plugin {
            name: plugin_repo.repo.clone(),
            repo: plugin_repo.clone(),
            source: remote_url.clone(),
            commit_sha: first_commit.clone(),
            selector: None,
            metadata: Default::default(),
            files: vec![],
        };
        test_env.setup_lock_file(crate::lock_file::LockFile {
            version: 1,
            plugins: vec![lock_plugin],
        });

        unsafe {
            std::env::set_var("PEZ_CONFIG_DIR", &test_env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &test_env.data_dir);
            std::env::set_var("PEZ_TARGET_DIR", &test_env.fish_config_dir);
            std::env::remove_var("__fish_config_dir");
            std::env::remove_var("XDG_CONFIG_HOME");
            std::env::set_var("HOME", test_env._temp_dir.path());
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
        }

        let cached = test_env.data_dir.join(plugin_repo.cache_path());
        std::fs::create_dir_all(&cached).unwrap();
        std::fs::write(cached.join("previous"), "cached content").unwrap();

        let force = true;
        let prune = false;
        let result = install_all(&force, &prune);
        let err_text = format!("{:#}", result.unwrap_err());
        assert!(err_text.contains("missing-branch"), "{err_text}");

        assert_eq!(
            std::fs::read_to_string(cached.join("previous")).unwrap(),
            "cached content"
        );
        let saved_lock = crate::lock_file::load(&test_env.lock_file_path).unwrap();
        let locked_plugin = saved_lock.get_plugin_by_repo(&plugin_repo).unwrap();
        assert_eq!(locked_plugin.commit_sha, first_commit);
    }
}
