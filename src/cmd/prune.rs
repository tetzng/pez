use crate::{
    cli::PruneArgs,
    config,
    lock_file::{LockFile, Plugin},
    outcome::Outcome,
    utils,
};
use console::Emoji;
use futures::{StreamExt, stream};
use std::{collections::HashSet, io, path};
use tracing::{info, warn};

struct PruneContext<'a> {
    selected: Option<&'a HashSet<String>>,
    fish_config_dir: &'a path::Path,
    data_dir: &'a path::Path,
    config: &'a config::Config,
    lock_file: &'a mut LockFile,
    lock_file_path: &'a path::Path,
}

pub(crate) async fn run(args: &PruneArgs) -> anyhow::Result<()> {
    let fish_config_dir = utils::load_fish_config_dir()?;
    let data_dir = utils::load_pez_data_dir()?;
    let (config, _) = utils::load_config()?;
    let (mut lock_file, lock_file_path) = utils::load_lock_file()?;
    let mut ctx = PruneContext {
        selected: None,
        fish_config_dir: &fish_config_dir,
        data_dir: &data_dir,
        config: &config,
        lock_file: &mut lock_file,
        lock_file_path: &lock_file_path,
    };

    if args.preview.dry_run {
        crate::recovery::check()?;
        let mut plan = preview(args.force, ctx.config, ctx.lock_file)?;
        plan.requires_confirmation &= !args.yes;
        plan.report(&args.preview)?;
    } else {
        info!("{}Starting prune process...", Emoji("🔍 ", ""));
        prune_parallel(args.force, args.yes, &mut ctx).await?;
    }

    Ok(())
}

pub(super) async fn after_sync(
    config: &config::Config,
    lock_file: &mut LockFile,
    lock_file_path: &path::Path,
    selected: &HashSet<String>,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        utils::load_config()?.0 == *config
            && utils::load_lock_file()?.0.plugins == lock_file.plugins,
        "State changed before pruning. Preview again"
    );
    let mut ctx = PruneContext {
        selected: Some(selected),
        fish_config_dir: &utils::load_fish_config_dir()?,
        data_dir: &utils::load_pez_data_dir()?,
        config,
        lock_file,
        lock_file_path,
    };
    prune_parallel(false, false, &mut ctx).await
}

pub(super) fn confirm_removal() -> anyhow::Result<bool> {
    eprintln!("Remove all plugins listed in pez-lock.toml? [y/N]");
    let mut input = String::new();
    #[cfg(test)]
    if let Some(forced) = take_confirm_input_for_tests() {
        input = forced;
    } else {
        io::stdin().read_line(&mut input)?;
    }
    #[cfg(not(test))]
    {
        io::stdin().read_line(&mut input)?;
    }
    Ok(input.trim().to_lowercase() == "y")
}

pub(super) fn find_unused_plugins(
    config: &config::Config,
    lock_file: &LockFile,
) -> anyhow::Result<Vec<Plugin>> {
    let configured = config
        .plugins
        .iter()
        .flatten()
        .map(config::PluginSpec::get_plugin_repo)
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(lock_file
        .plugins
        .iter()
        .filter(|plugin| !configured.contains(&plugin.repo))
        .cloned()
        .collect())
}

fn warn_if_empty(config: &config::Config) -> bool {
    if config
        .plugins
        .as_ref()
        .is_some_and(|plugins| !plugins.is_empty())
    {
        return false;
    }
    warn!("No plugins are defined in pez.toml. Pruning targets all plugins in pez-lock.toml.");
    true
}

pub(super) fn confirm_if_empty(
    config: &config::Config,
    yes: bool,
    confirm: impl FnOnce() -> anyhow::Result<bool>,
) -> anyhow::Result<()> {
    if warn_if_empty(config) && !yes && !confirm()? {
        anyhow::bail!("{}Prune process aborted.", Emoji("🚧 ", ""));
    }
    Ok(())
}

async fn prune_parallel(force: bool, yes: bool, ctx: &mut PruneContext<'_>) -> anyhow::Result<()> {
    prune_parallel_with_confirm(force, yes, ctx, confirm_removal).await
}

async fn prune_parallel_with_confirm<F>(
    force: bool,
    yes: bool,
    ctx: &mut PruneContext<'_>,
    confirm_removal: F,
) -> anyhow::Result<()>
where
    F: Fn() -> anyhow::Result<bool>,
{
    info!("{}Checking for unused plugins...", Emoji("🔍 ", ""));

    let mut remove_plugins = find_unused_plugins(ctx.config, ctx.lock_file)?;
    if let Some(selected) = ctx.selected {
        remove_plugins.retain(|plugin| selected.contains(&plugin.repo.as_str()));
    }
    if remove_plugins.is_empty() {
        info!(
            "{}No unused plugins found. Your environment is clean!",
            Emoji("🎉 ", "")
        );
        return Ok(());
    }

    for plugin in &remove_plugins {
        Outcome::Blocked("batch_aborted").record(&plugin.repo, "prune");
    }
    confirm_if_empty(ctx.config, yes, confirm_removal)?;

    let jobs = utils::load_jobs().max(1);
    let fish_config_dir = ctx.fish_config_dir.to_path_buf();
    let data_dir = ctx.data_dir.to_path_buf();

    ctx.lock_file
        .check_prune(&remove_plugins, &fish_config_dir, &data_dir)?;
    let recovery = std::sync::Arc::new(crate::recovery::Recovery::begin(
        ctx.lock_file_path,
        "prune",
    )?);
    let tasks = stream::iter(remove_plugins.iter())
        .map(|plugin| {
            let recovery = recovery.clone();
            let plugin = plugin.clone();
            let fish_config_dir = fish_config_dir.clone();
            let data_dir = data_dir.clone();
            async move {
                let cache = super::uninstall::removal_cache(&plugin, &data_dir)?;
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
                    for dest_path in &file_paths {
                        info!("   - {}", dest_path.display());
                    }
                    Outcome::Skipped("missing_cache").record(&plugin.repo, "prune");
                    return Ok::<_, anyhow::Error>(None);
                }

                let (staged_file_removals, staged_repo_removals) =
                    tokio::task::spawn_blocking(move || {
                        let staged_file_removals =
                            utils::stage_files_for_removal(&recovery, &file_paths)?;
                        let staged_repo_removals =
                            utils::stage_dirs_for_removal(&recovery, cache.as_slice())?;
                        Ok::<_, anyhow::Error>((staged_file_removals, staged_repo_removals))
                    })
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|staged| staged)
                    .inspect_err(|_| {
                        Outcome::Failed("stage_failed").record(&plugin.repo, "prune")
                    })?;

                info!(
                    "{}Removing plugin files based on pez-lock.toml:",
                    Emoji("🗑️  ", ""),
                );
                for dest_path in staged_file_removals.removed_paths() {
                    info!("   - {}", dest_path.display());
                }

                Ok(Some((plugin, staged_file_removals, staged_repo_removals)))
            }
        })
        .buffer_unordered(jobs);

    let mut staged = Vec::new();
    futures::pin_mut!(tasks);
    while let Some(result) = tasks.next().await {
        if let Some(item) = result? {
            staged.push(item);
        }
    }
    if !staged.is_empty() {
        for (plugin, _, _) in &staged {
            ctx.lock_file.remove_plugin(&plugin.repo);
            Outcome::Failed("save_failed").record(&plugin.repo, "prune");
        }
        recovery.record("save-lock", ctx.lock_file_path, None)?;
        ctx.lock_file.save(ctx.lock_file_path)?;
        recovery.state_saved(ctx.lock_file_path);
        for (plugin, files, cache) in staged {
            files.commit();
            cache.commit();
            Outcome::Applied.record(&plugin.repo, "prune");
        }
    }

    Ok(())
}

pub(super) fn preview(
    force: bool,
    config: &config::Config,
    lock: &LockFile,
) -> anyhow::Result<crate::plan::Plan> {
    use crate::plan::{Change, Plan};

    let unused = find_unused_plugins(config, lock)?;
    let requires_confirmation = !unused.is_empty() && warn_if_empty(config);
    let mut changes = Vec::new();
    for plugin in unused {
        let repo = &plugin.repo;
        changes.push(match super::uninstall::preview_removal(repo, lock, force) {
            Ok(change) => change,
            Err(("missing_cache", _)) => Change::new(repo, "skip"),
            Err(blocker) => Change::blocked(repo, blocker),
        });
    }
    Ok(Plan {
        operation: "prune",
        requires_confirmation,
        changes,
    })
}

#[cfg(test)]
fn confirm_input_store() -> &'static std::sync::Mutex<Option<String>> {
    static CONFIRM_INPUT: std::sync::OnceLock<std::sync::Mutex<Option<String>>> =
        std::sync::OnceLock::new();
    CONFIRM_INPUT.get_or_init(|| std::sync::Mutex::new(None))
}

#[cfg(test)]
fn take_confirm_input_for_tests() -> Option<String> {
    confirm_input_store().lock().unwrap().take()
}

#[cfg(test)]
pub(super) struct ConfirmInputGuard {
    prev: Option<String>,
}

#[cfg(test)]
impl ConfirmInputGuard {
    pub(super) fn new(value: Option<String>) -> Self {
        let store = confirm_input_store();
        let mut guard = store.lock().unwrap();
        let prev = guard.take();
        *guard = value;
        Self { prev }
    }
}

#[cfg(test)]
impl Drop for ConfirmInputGuard {
    fn drop(&mut self) {
        let store = confirm_input_store();
        let mut guard = store.lock().unwrap();
        *guard = self.prev.take();
    }
}

#[cfg(test)]
mod tests {
    use std::{ffi::OsString, fs, future::Future, vec};

    use super::*;
    use crate::tests_support::log::{capture_logs, env_lock};
    use crate::{
        lock_file::{self, PluginFile},
        models::PluginRepo,
        models::TargetDir,
        tests_support::env::TestEnvironmentSetup,
    };
    use config::{PluginSource, PluginSpec};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    struct EnvOverride {
        keys: Vec<&'static str>,
        previous: Vec<Option<OsString>>,
    }

    impl EnvOverride {
        fn new(keys: &[&'static str]) -> Self {
            let previous = keys.iter().map(std::env::var_os).collect();
            Self {
                keys: keys.to_vec(),
                previous,
            }
        }
    }

    impl Drop for EnvOverride {
        fn drop(&mut self) {
            for (key, prev) in self.keys.iter().zip(self.previous.drain(..)) {
                match prev {
                    Some(value) => unsafe {
                        std::env::set_var(key, value);
                    },
                    None => unsafe {
                        std::env::remove_var(key);
                    },
                }
            }
        }
    }

    #[allow(clippy::await_holding_lock)]
    async fn with_env_async<F, Fut, R>(env: &TestEnvironmentSetup, f: F) -> R
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = R>,
    {
        let _lock = env_lock().lock().unwrap();
        let _guard = EnvOverride::new(&["__fish_config_dir", "PEZ_CONFIG_DIR", "PEZ_DATA_DIR"]);
        unsafe {
            std::env::set_var("__fish_config_dir", &env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &env.data_dir);
        }
        f().await
    }

    struct JobsGuard;

    impl JobsGuard {
        fn set(value: usize) -> Self {
            utils::set_cli_jobs_override(Some(value));
            Self
        }
    }

    impl Drop for JobsGuard {
        fn drop(&mut self) {
            utils::clear_cli_jobs_override_for_tests();
        }
    }

    struct TestDataBuilder {
        used_plugin: Plugin,
        unused_plugin: Plugin,
        used_plugin_spec: PluginSpec,
    }

    impl TestDataBuilder {
        fn new() -> Self {
            Self {
                used_plugin: Plugin {
                    name: "used-repo".to_string(),
                    repo: PluginRepo {
                        host: None,
                        owner: "owner".to_string(),
                        repo: "used-repo".to_string(),
                    },
                    source: "https://example.com/owner/used-repo".to_string(),
                    commit_sha: "sha".to_string(),
                    selector: None,
                    metadata: Default::default(),
                    files: vec![PluginFile {
                        sha256: Some(crate::tests_support::env::checksum(b"")),
                        dir: TargetDir::Functions,
                        name: "used.fish".to_string(),
                    }],
                },
                unused_plugin: Plugin {
                    name: "unused-repo".to_string(),
                    repo: PluginRepo {
                        host: None,
                        owner: "owner".to_string(),
                        repo: "unused-repo".to_string(),
                    },
                    source: "https://example.com/owner/unused-repo".to_string(),
                    commit_sha: "sha".to_string(),
                    selector: None,
                    metadata: Default::default(),
                    files: vec![PluginFile {
                        sha256: Some(crate::tests_support::env::checksum(b"")),
                        dir: TargetDir::Functions,
                        name: "unused.fish".to_string(),
                    }],
                },
                used_plugin_spec: PluginSpec {
                    name: None,
                    source: PluginSource::Repo {
                        repo: PluginRepo {
                            host: None,
                            owner: "owner".to_string(),
                            repo: "used-repo".to_string(),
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
                used_plugin: self.used_plugin,
                unused_plugin: self.unused_plugin,
                used_plugin_spec: self.used_plugin_spec,
            }
        }
    }

    struct TestData {
        used_plugin: Plugin,
        unused_plugin: Plugin,
        used_plugin_spec: PluginSpec,
    }

    impl TestEnvironmentSetup {
        fn create_context<'a>(&'a mut self) -> PruneContext<'a> {
            PruneContext {
                selected: None,
                fish_config_dir: &self.fish_config_dir,
                data_dir: &self.data_dir,
                config: self.config.as_ref().expect("Config is not initialized"),
                lock_file: self
                    .lock_file
                    .as_mut()
                    .expect("Lock file is not initialized"),
                lock_file_path: &self.lock_file_path,
            }
        }
    }

    #[test]
    fn test_find_unused_plugins() {
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        test_env.setup_config(config::Config {
            plugins: Some(vec![test_data.used_plugin_spec]),
        });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.used_plugin, test_data.unused_plugin],
        });
        let ctx = test_env.create_context();

        let result = find_unused_plugins(ctx.config, ctx.lock_file);
        assert!(result.is_ok());

        let unused_plugins = result.unwrap();
        assert_eq!(unused_plugins.len(), 1, "Only one plugin should be unused");
        assert_eq!(
            unused_plugins[0].repo.as_str(),
            "owner/unused-repo",
            "owner/unused-repo should be unused"
        );
    }

    #[test]
    fn confirm_removal_accepts_yes_input() {
        let _lock = env_lock().lock().unwrap();
        let _guard = ConfirmInputGuard::new(Some("y\n".to_string()));
        assert!(confirm_removal().unwrap());
    }

    #[test]
    fn confirm_removal_rejects_non_yes_input() {
        let _lock = env_lock().lock().unwrap();
        let _guard = ConfirmInputGuard::new(Some("no\n".to_string()));
        assert!(!confirm_removal().unwrap());
    }

    #[tokio::test]
    async fn test_prune() {
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        test_env.setup_config(config::Config {
            plugins: Some(vec![test_data.used_plugin_spec]),
        });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.used_plugin, test_data.unused_plugin],
        });
        test_env.setup_data_repo(test_env.lock_file.as_ref().unwrap().get_plugin_repos());

        let mut ctx = test_env.create_context();

        let result = prune_parallel_with_confirm(false, false, &mut ctx, || Ok(false)).await;
        assert!(result.is_ok());

        let saved_lock_file = lock_file::load(ctx.lock_file_path).unwrap();
        assert_eq!(
            saved_lock_file.plugins.len(),
            1,
            "Only one plugin should remain"
        );
        assert_eq!(
            saved_lock_file.plugins[0].repo.as_str(),
            "owner/used-repo",
            "owner/used-repo should remain"
        );
        assert!(
            fs::metadata(ctx.data_dir.join("owner/unused-repo")).is_err(),
            "Unused repo directory should be deleted"
        );
        assert!(
            fs::metadata(ctx.data_dir.join("owner/used-repo")).is_ok(),
            "Used repo directory should still exist"
        );
    }

    #[tokio::test]
    async fn test_prune_empty_remove_plugins() {
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        test_env.setup_config(config::Config {
            plugins: Some(vec![test_data.used_plugin_spec]),
        });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.used_plugin],
        });
        test_env.setup_data_repo(test_env.lock_file.as_ref().unwrap().get_plugin_repos());

        let mut ctx = test_env.create_context();
        let prev_plugins_len = ctx.lock_file.plugins.len();

        let result = prune_parallel_with_confirm(false, false, &mut ctx, || Ok(false)).await;
        assert!(result.is_ok());

        let saved_lock_file = lock_file::load(ctx.lock_file_path).unwrap();
        assert_eq!(
            saved_lock_file.plugins.len(),
            prev_plugins_len,
            "No plugins should be removed"
        );
        assert!(
            fs::metadata(ctx.data_dir.join("owner/used-repo")).is_ok(),
            "Used repo directory should still exist"
        );
    }

    #[tokio::test]
    async fn test_prune_empty_config_without_yes_and_confirm_removal_true() {
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        test_env.setup_config(config::Config { plugins: None });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.unused_plugin],
        });
        test_env.setup_data_repo(test_env.lock_file.as_ref().unwrap().get_plugin_repos());

        let mut ctx = test_env.create_context();

        let result = prune_parallel_with_confirm(false, false, &mut ctx, || Ok(true)).await;
        assert!(result.is_ok());

        let lock_file = lock_file::load(ctx.lock_file_path).unwrap();
        assert_eq!(lock_file.plugins.len(), 0, "All plugins should be removed");
        assert!(
            fs::metadata(ctx.data_dir.join("owner/unused-repo")).is_err(),
            "Unused repo directory should be deleted"
        );
    }

    #[tokio::test]
    async fn test_prune_empty_config_without_yes_and_confirm_removal_false() {
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        test_env.setup_config(config::Config { plugins: None });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.unused_plugin],
        });
        test_env.setup_data_repo(test_env.lock_file.as_ref().unwrap().get_plugin_repos());

        let mut ctx = test_env.create_context();
        let prev_plugins_len = ctx.lock_file.plugins.len();

        let result = prune_parallel_with_confirm(false, false, &mut ctx, || Ok(false)).await;
        assert!(result.is_err_and(|e| e.to_string().contains("Prune process aborted.")));

        let lock_file = lock_file::load(ctx.lock_file_path).unwrap();
        assert_eq!(
            lock_file.plugins.len(),
            prev_plugins_len,
            "No plugins should be removed"
        );
        assert!(
            fs::metadata(ctx.data_dir.join("owner/unused-repo")).is_ok(),
            "Unused repo directory should still exist"
        );
    }

    #[tokio::test]
    async fn test_prune_empty_config_with_yes() {
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        test_env.setup_config(config::Config { plugins: None });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.unused_plugin],
        });
        test_env.setup_data_repo(test_env.lock_file.as_ref().unwrap().get_plugin_repos());

        let mut ctx = test_env.create_context();

        let result = prune_parallel_with_confirm(false, true, &mut ctx, || Ok(false)).await;
        assert!(result.is_ok());

        let lock_file = lock_file::load(ctx.lock_file_path).unwrap();
        assert_eq!(lock_file.plugins.len(), 0, "All plugins should be removed");
        assert!(
            fs::metadata(ctx.data_dir.join("owner/unused-repo")).is_err(),
            "Unused repo directory should be deleted"
        );
    }

    #[tokio::test]
    async fn test_prune_empty_config_missing_data_dir_with_force() {
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        test_env.setup_config(config::Config {
            plugins: Some(vec![test_data.used_plugin_spec]),
        });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.used_plugin, test_data.unused_plugin],
        });
        test_env.setup_fish_config();
        assert!(
            fs::metadata(test_env.fish_config_dir.join("functions/unused.fish")).is_ok(),
            "Unused plugin file should exist"
        );

        let mut ctx = test_env.create_context();

        let result = prune_parallel_with_confirm(true, false, &mut ctx, || Ok(false)).await;
        assert!(result.is_ok());

        let lock_file = lock_file::load(ctx.lock_file_path).unwrap();
        assert_eq!(
            lock_file.plugins.len(),
            1,
            "Unused plugin should be removed"
        );
        assert!(
            fs::metadata(test_env.fish_config_dir.join("functions/unused.fish")).is_err(),
            "Unused plugin file should be deleted"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn prune_preserves_repo_when_plugin_file_removal_fails() {
        let mut test_env = TestEnvironmentSetup::new();
        let mut test_data = TestDataBuilder::new().build();
        test_data.unused_plugin.files[0].sha256 =
            Some(crate::tests_support::env::checksum(b"echo blocked\n"));
        let unused_repo = test_data.unused_plugin.repo.clone();
        test_env.setup_config(config::Config {
            plugins: Some(vec![test_data.used_plugin_spec]),
        });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.used_plugin, test_data.unused_plugin],
        });
        test_env.setup_data_repo(test_env.lock_file.as_ref().unwrap().get_plugin_repos());

        let blocked_path = test_env
            .fish_config_dir
            .join(TargetDir::Functions.as_str())
            .join("unused.fish");
        std::fs::create_dir_all(blocked_path.parent().unwrap()).unwrap();
        std::fs::write(&blocked_path, "echo blocked\n").unwrap();
        let functions_dir = blocked_path.parent().unwrap();
        let original_perms = std::fs::metadata(functions_dir).unwrap().permissions();
        let mut read_only_perms = original_perms.clone();
        read_only_perms.set_mode(0o500);
        std::fs::set_permissions(functions_dir, read_only_perms).unwrap();

        let mut ctx = test_env.create_context();

        let err = prune_parallel_with_confirm(true, false, &mut ctx, || Ok(false))
            .await
            .expect_err("file removal failure should abort prune");
        std::fs::set_permissions(functions_dir, original_perms).unwrap();
        let err_text = format!("{:#}", err);
        assert!(err_text.contains("Failed to remove"), "{err_text}");

        let lock_file = lock_file::load(ctx.lock_file_path).unwrap();
        assert!(lock_file.get_plugin_by_repo(&unused_repo).is_some());
        assert!(
            fs::metadata(ctx.data_dir.join("owner/unused-repo")).is_ok(),
            "Unused repo directory should remain when file deletion is rejected"
        );
        assert!(blocked_path.is_file());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn prune_preserves_repo_when_lock_save_fails() {
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        let unused_repo = test_data.unused_plugin.repo.clone();
        test_env.setup_config(config::Config {
            plugins: Some(vec![test_data.used_plugin_spec]),
        });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.used_plugin, test_data.unused_plugin],
        });
        test_env.setup_data_repo(test_env.lock_file.as_ref().unwrap().get_plugin_repos());
        test_env.setup_fish_config();

        let plugin_file = test_env
            .fish_config_dir
            .join(TargetDir::Functions.as_str())
            .join("unused.fish");
        let repo_path = test_env.data_dir.join(unused_repo.as_str());
        let mut ctx = test_env.create_context();
        let original_perms = std::fs::metadata(ctx.lock_file_path).unwrap().permissions();
        let mut read_only_perms = original_perms.clone();
        read_only_perms.set_mode(0o400);
        std::fs::set_permissions(ctx.lock_file_path, read_only_perms).unwrap();

        let err = prune_parallel_with_confirm(true, false, &mut ctx, || Ok(false))
            .await
            .expect_err("lock save failure should abort prune");
        std::fs::set_permissions(ctx.lock_file_path, original_perms).unwrap();
        let err_text = format!("{:#}", err);
        assert!(err_text.contains("Permission denied"), "{err_text}");

        let saved = lock_file::load(ctx.lock_file_path).unwrap();
        assert!(saved.get_plugin_by_repo(&unused_repo).is_some());
        assert!(
            repo_path.exists(),
            "unused repo directory should remain when lock save fails"
        );
        assert!(
            plugin_file.exists(),
            "staged plugin files should be restored when lock save fails"
        );
    }

    #[tokio::test]
    async fn test_prune_empty_config_missing_data_dir_without_force() {
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        test_env.setup_config(config::Config {
            plugins: Some(vec![test_data.used_plugin_spec]),
        });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.used_plugin, test_data.unused_plugin],
        });
        test_env.setup_fish_config();

        let mut ctx = test_env.create_context();

        let result = prune_parallel_with_confirm(false, false, &mut ctx, || Ok(false)).await;
        assert!(result.is_ok());

        let lock_file = lock_file::load(ctx.lock_file_path).unwrap();
        assert_eq!(lock_file.plugins.len(), 2, "No plugins should be removed");
        assert!(
            fs::metadata(test_env.fish_config_dir.join("functions/unused.fish")).is_ok(),
            "Unused plugin file should still exist"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn prune_parallel_missing_repo_with_force_removes_plugin() {
        let _jobs = JobsGuard::set(1);
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        test_env.setup_config(config::Config {
            plugins: Some(vec![test_data.used_plugin_spec]),
        });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.used_plugin, test_data.unused_plugin],
        });
        test_env.setup_fish_config();

        let mut ctx = test_env.create_context();
        let result = prune_parallel(true, true, &mut ctx).await;
        assert!(result.is_ok());

        let lock_file = lock_file::load(ctx.lock_file_path).unwrap();
        assert_eq!(
            lock_file.plugins.len(),
            1,
            "Unused plugin should be removed when --force is set"
        );
        assert_eq!(lock_file.plugins[0].repo.as_str(), "owner/used-repo");
        assert!(
            fs::metadata(test_env.fish_config_dir.join("functions/unused.fish")).is_err(),
            "Unused plugin file should be deleted"
        );
        assert!(
            fs::metadata(test_env.fish_config_dir.join("functions/used.fish")).is_ok(),
            "Used plugin file should still exist"
        );
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn prune_parallel_preserves_lock_when_plugin_file_removal_fails() {
        let _jobs = JobsGuard::set(1);
        let mut test_env = TestEnvironmentSetup::new();
        let mut test_data = TestDataBuilder::new().build();
        test_data.unused_plugin.files[0].sha256 =
            Some(crate::tests_support::env::checksum(b"echo blocked\n"));
        let unused_repo = test_data.unused_plugin.repo.clone();
        test_env.setup_config(config::Config {
            plugins: Some(vec![test_data.used_plugin_spec]),
        });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.used_plugin, test_data.unused_plugin],
        });
        test_env.setup_data_repo(test_env.lock_file.as_ref().unwrap().get_plugin_repos());

        let blocked_path = test_env
            .fish_config_dir
            .join(TargetDir::Functions.as_str())
            .join("unused.fish");
        std::fs::create_dir_all(blocked_path.parent().unwrap()).unwrap();
        std::fs::write(&blocked_path, "echo blocked\n").unwrap();
        let functions_dir = blocked_path.parent().unwrap();
        let original_perms = std::fs::metadata(functions_dir).unwrap().permissions();
        let mut read_only_perms = original_perms.clone();
        read_only_perms.set_mode(0o500);
        std::fs::set_permissions(functions_dir, read_only_perms).unwrap();

        let mut ctx = test_env.create_context();
        let err = prune_parallel_with_confirm(true, true, &mut ctx, || Ok(true))
            .await
            .expect_err("file removal failure should abort prune");
        std::fs::set_permissions(functions_dir, original_perms).unwrap();
        let err_text = format!("{:#}", err);
        assert!(err_text.contains("Failed to remove"), "{err_text}");

        let saved = lock_file::load(ctx.lock_file_path).unwrap();
        assert!(saved.get_plugin_by_repo(&unused_repo).is_some());
        assert!(blocked_path.is_file());
        assert!(
            fs::metadata(ctx.data_dir.join("owner/unused-repo")).is_ok(),
            "Unused repo directory should remain when file deletion is rejected"
        );
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn prune_parallel_preserves_repo_when_lock_save_fails() {
        let _jobs = JobsGuard::set(1);
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        let unused_repo = test_data.unused_plugin.repo.clone();
        test_env.setup_config(config::Config {
            plugins: Some(vec![test_data.used_plugin_spec]),
        });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.used_plugin, test_data.unused_plugin],
        });
        test_env.setup_data_repo(test_env.lock_file.as_ref().unwrap().get_plugin_repos());
        test_env.setup_fish_config();

        let plugin_file = test_env
            .fish_config_dir
            .join(TargetDir::Functions.as_str())
            .join("unused.fish");
        let repo_path = test_env.data_dir.join(unused_repo.as_str());
        let mut ctx = test_env.create_context();
        let original_perms = std::fs::metadata(ctx.lock_file_path).unwrap().permissions();
        let mut read_only_perms = original_perms.clone();
        read_only_perms.set_mode(0o400);
        std::fs::set_permissions(ctx.lock_file_path, read_only_perms).unwrap();

        let err = prune_parallel_with_confirm(true, true, &mut ctx, || Ok(true))
            .await
            .expect_err("lock save failure should abort prune");
        std::fs::set_permissions(ctx.lock_file_path, original_perms).unwrap();
        let err_text = format!("{:#}", err);
        assert!(err_text.contains("Permission denied"), "{err_text}");

        let saved = lock_file::load(ctx.lock_file_path).unwrap();
        assert!(saved.get_plugin_by_repo(&unused_repo).is_some());
        assert!(
            repo_path.exists(),
            "unused repo directory should remain when lock save fails"
        );
        assert!(
            plugin_file.exists(),
            "staged plugin files should be restored when lock save fails"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn prune_parallel_does_not_save_when_no_sources_removed() {
        let _jobs = JobsGuard::set(1);
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        test_env.setup_config(config::Config {
            plugins: Some(vec![test_data.used_plugin_spec]),
        });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.used_plugin, test_data.unused_plugin],
        });

        let mut perms = fs::metadata(&test_env.lock_file_path)
            .unwrap()
            .permissions();
        perms.set_readonly(true);
        fs::set_permissions(&test_env.lock_file_path, perms).unwrap();

        let mut ctx = test_env.create_context();
        let result = prune_parallel(false, true, &mut ctx).await;
        assert!(result.is_ok());

        let lock_file = lock_file::load(ctx.lock_file_path).unwrap();
        assert_eq!(
            lock_file.plugins.len(),
            2,
            "Lock file should remain unchanged when no sources are removed"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn prune_parallel_aborts_without_yes_when_confirm_false() {
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        test_env.setup_config(config::Config { plugins: None });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.unused_plugin],
        });

        let mut ctx = test_env.create_context();
        let result = prune_parallel_with_confirm(false, false, &mut ctx, || Ok(false)).await;
        assert!(result.is_err_and(|e| e.to_string().contains("Prune process aborted.")));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn prune_parallel_skips_confirm_when_yes() {
        let _jobs = JobsGuard::set(1);
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        test_env.setup_config(config::Config { plugins: None });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.unused_plugin],
        });
        test_env.setup_data_repo(test_env.lock_file.as_ref().unwrap().get_plugin_repos());
        test_env.setup_fish_config();

        let mut ctx = test_env.create_context();
        let result = prune_parallel_with_confirm(true, true, &mut ctx, || Ok(false)).await;
        assert!(result.is_ok());

        let lock_file = lock_file::load(ctx.lock_file_path).unwrap();
        assert_eq!(lock_file.plugins.len(), 0, "All plugins should be removed");
        assert!(
            fs::metadata(ctx.data_dir.join("owner/unused-repo")).is_err(),
            "Unused repo directory should be deleted"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn prune_parallel_missing_repo_without_force_keeps_lock() {
        let _jobs = JobsGuard::set(1);
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        test_env.setup_config(config::Config {
            plugins: Some(vec![test_data.used_plugin_spec]),
        });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.used_plugin, test_data.unused_plugin],
        });
        test_env.setup_data_repo(vec![
            test_env.lock_file.as_ref().unwrap().plugins[0].repo.clone(),
        ]);

        let mut ctx = test_env.create_context();
        let result = prune_parallel_with_confirm(false, true, &mut ctx, || Ok(true)).await;
        assert!(result.is_ok());

        let lock_file = lock_file::load(ctx.lock_file_path).unwrap();
        assert_eq!(
            lock_file.plugins.len(),
            2,
            "Unused plugin should not be removed without --force"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn prune_parallel_removes_unused_plugin_and_keeps_used() {
        let _jobs = JobsGuard::set(1);
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        test_env.setup_config(config::Config {
            plugins: Some(vec![test_data.used_plugin_spec]),
        });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.used_plugin, test_data.unused_plugin],
        });
        test_env.setup_data_repo(test_env.lock_file.as_ref().unwrap().get_plugin_repos());
        test_env.setup_fish_config();

        let mut ctx = test_env.create_context();
        let result = prune_parallel_with_confirm(false, true, &mut ctx, || Ok(true)).await;
        assert!(result.is_ok());

        let lock_file = lock_file::load(ctx.lock_file_path).unwrap();
        assert_eq!(
            lock_file.plugins.len(),
            1,
            "Unused plugin should be removed"
        );
        assert_eq!(lock_file.plugins[0].repo.as_str(), "owner/used-repo");
        assert!(
            fs::metadata(ctx.data_dir.join("owner/unused-repo")).is_err(),
            "Unused repo directory should be deleted"
        );
        assert!(
            fs::metadata(ctx.data_dir.join("owner/used-repo")).is_ok(),
            "Used repo directory should still exist"
        );
    }

    #[tokio::test]
    async fn prune_preview_selects_only_unused_and_skips_missing_caches() {
        let mut env = TestEnvironmentSetup::new();
        let data = TestDataBuilder::new().build();
        env.setup_config(config::Config {
            plugins: Some(vec![data.used_plugin_spec]),
        });
        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![data.used_plugin, data.unused_plugin],
        });
        let report = |env: &TestEnvironmentSetup| {
            let plan = preview(
                false,
                env.config.as_ref().unwrap(),
                env.lock_file.as_ref().unwrap(),
            )
            .unwrap();
            serde_json::to_value(plan).unwrap()
        };
        let (logs, skipped) =
            with_env_async(&env, || async { capture_logs(|| report(&env)) }).await;
        assert!(logs.join("\n").contains("Repository directory at"));
        assert_eq!(skipped["changes"][0]["action"], "skip");
        env.setup_data_repo(env.lock_file.as_ref().unwrap().get_plugin_repos());
        let planned = with_env_async(&env, || async { report(&env) }).await;
        assert_eq!(planned["changes"].as_array().unwrap().len(), 1);
        assert_eq!(planned["changes"][0]["repo"], "owner/unused-repo");
        assert_eq!(planned["changes"][0]["action"], "remove");
        assert_eq!(
            lock_file::load(&env.lock_file_path).unwrap().plugins.len(),
            2
        );
        assert!(env.data_dir.join("owner/unused-repo").is_dir());
        assert!(env.data_dir.join("owner/used-repo").is_dir());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn run_removes_unused_plugin() {
        let _jobs = JobsGuard::set(1);
        let mut test_env = TestEnvironmentSetup::new();
        let test_data = TestDataBuilder::new().build();
        test_env.setup_config(config::Config {
            plugins: Some(vec![test_data.used_plugin_spec]),
        });
        test_env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![test_data.used_plugin, test_data.unused_plugin],
        });
        test_env.setup_data_repo(test_env.lock_file.as_ref().unwrap().get_plugin_repos());
        test_env.setup_fish_config();

        let args = PruneArgs {
            force: false,
            preview: Default::default(),
            yes: true,
        };

        let result = with_env_async(&test_env, || run(&args)).await;
        assert!(result.is_ok());

        let lock_file = lock_file::load(&test_env.lock_file_path).unwrap();
        assert_eq!(
            lock_file.plugins.len(),
            1,
            "Unused plugin should be removed"
        );
        assert_eq!(lock_file.plugins[0].repo.as_str(), "owner/used-repo");
    }
}
