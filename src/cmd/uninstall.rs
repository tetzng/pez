use crate::{
    cli::UninstallArgs,
    lock_file::{LockFile, Plugin},
    models::{PluginRepo, TargetDir},
    outcome::Outcome,
    plan::{Blocker, Change, FileChange, Plan},
    utils,
};

use console::Emoji;
use futures::{StreamExt, stream};
use std::{collections::HashSet, io};
use tracing::{error, info, warn};

pub(crate) async fn run(args: &UninstallArgs) -> anyhow::Result<()> {
    let jobs = utils::load_jobs().max(1);
    let mut plugins: Vec<PluginRepo> = args.plugins.clone().unwrap_or_default();
    if plugins.is_empty() && args.stdin {
        let stdin_plugins = read_plugins_from_stdin()?;
        plugins.extend(stdin_plugins);
    }
    normalize_plugins(&mut plugins);
    if plugins.is_empty() {
        anyhow::bail!("No plugins specified for uninstall");
    }
    if args.preview.dry_run {
        return preview(args, &plugins);
    }
    let (mut config, config_path) = utils::load_or_create_config()?;
    let (mut lock_file, lock_path) = utils::load_or_create_lock_file()?;
    let recovery = crate::recovery::Recovery::begin(&lock_path, "uninstall")?;
    let original_config = config
        .plugins
        .as_ref()
        .map(|_| std::fs::read_to_string(&config_path))
        .transpose()?;
    let mut removals = Vec::new();
    let mut first_error = None;
    for repo in plugins {
        info!("\n{}Uninstalling plugin: {}", Emoji("✨ ", ""), repo);
        let planned = plan_removal(&repo, &lock_file, args.force).map_err(|(reason, err)| {
            Outcome::Blocked(reason).record(&repo, "uninstall");
            err
        });
        match planned.and_then(|plan| {
            plan.stage(&recovery)
                .inspect_err(|_| Outcome::Failed("stage_failed").record(&repo, "uninstall"))
        }) {
            Ok(removal) => {
                lock_file.remove_plugin(&removal.plugin.repo);
                if let Some(specs) = &mut config.plugins {
                    specs.retain(|p| p.get_plugin_repo().map_or(true, |r| r != repo));
                }
                Outcome::Failed("save_failed").record(&repo, "uninstall");
                removals.push(removal);
            }
            Err(err) => {
                error!("Failed to uninstall {repo}: {err:#}");
                first_error.get_or_insert(err);
            }
        }
    }

    if !removals.is_empty() {
        recovery.record("save-state", &lock_path, None)?;
        if config.plugins.is_some() {
            config.save(&config_path)?;
        }
        if let Err(err) = lock_file.save(&lock_path) {
            if let Some(original) = original_config
                && let Err(restore_err) = utils::save_state_file(&config_path, &original)
            {
                warn!(
                    "Failed to restore config {} after failed uninstall: {:?}",
                    config_path.display(),
                    restore_err
                );
            }
            return Err(err);
        }
        recovery.state_saved(&lock_path);
        for removal in &removals {
            Outcome::Applied.record(&removal.plugin.repo, "uninstall");
        }
        let results = stream::iter(removals)
            .map(|removal| tokio::task::spawn_blocking(move || removal.commit()))
            .buffered(jobs)
            .collect::<Vec<_>>()
            .await;
        for result in results {
            let plugin = result?;
            for file in plugin.files.iter().filter(|f| f.dir == TargetDir::ConfD) {
                let _ = utils::emit_event(
                    &file.name,
                    &utils::Event::Uninstall,
                    &plugin.event_argument(),
                );
            }
        }
    }
    if let Some(err) = first_error {
        return Err(err);
    }
    Ok(())
}

fn normalize_plugins(plugins: &mut Vec<PluginRepo>) {
    let mut seen = HashSet::new();
    plugins.retain(|repo| seen.insert(repo.as_str()));
}

pub(crate) fn read_plugins_from_reader<R: io::Read>(
    mut reader: R,
) -> anyhow::Result<Vec<PluginRepo>> {
    let mut buf = String::new();
    reader.read_to_string(&mut buf)?;
    let mut out = Vec::new();
    for line in buf.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        match s.parse::<PluginRepo>() {
            Ok(p) => out.push(p),
            Err(_) => warn!("{}Skipping unrecognized entry on stdin", Emoji("⚠ ", "")),
        }
    }
    out.sort_by_key(|a| a.as_str());
    out.dedup_by(|a, b| a.as_str() == b.as_str());
    Ok(out)
}

fn read_plugins_from_stdin() -> anyhow::Result<Vec<PluginRepo>> {
    #[cfg(test)]
    if let Some(input) = take_stdin_for_tests() {
        return read_plugins_from_reader(std::io::Cursor::new(input));
    }
    let stdin = io::stdin();
    let handle = stdin.lock();
    read_plugins_from_reader(handle)
}

struct StagedUninstall {
    plugin: Plugin,
    files: utils::StagedFileRemovals,
    repo: utils::StagedDirRemovals,
}

impl StagedUninstall {
    fn commit(self) -> Plugin {
        self.files.commit();
        self.repo.commit();
        self.plugin
    }
}

struct Removal {
    plugin: Plugin,
    files: Vec<FileChange>,
    cache: Option<std::path::PathBuf>,
}

fn preview(args: &UninstallArgs, repos: &[PluginRepo]) -> anyhow::Result<()> {
    crate::recovery::check()?;
    let (config, _) = utils::load_optional_config()?;
    let (lock, _) = utils::load_optional_lock_file()?;
    let lock = lock.unwrap_or_else(crate::lock_file::init);
    let mut changes = Vec::new();
    for repo in repos {
        let change = match preview_removal(repo, &lock, args.force) {
            Ok(mut change) => {
                change.config = config.as_ref().is_some_and(|c| {
                    c.plugins
                        .iter()
                        .flatten()
                        .any(|spec| spec.get_plugin_repo().as_ref().ok() == Some(repo))
                });
                change
            }
            Err(blocker) => Change::blocked(repo, blocker),
        };
        changes.push(change);
    }
    Plan {
        operation: "uninstall",
        requires_confirmation: false,
        changes,
    }
    .report(&args.preview)
}

pub(super) fn preview_removal(
    repo: &PluginRepo,
    lock: &LockFile,
    force: bool,
) -> Result<Change, Blocker> {
    let plan = plan_removal(repo, lock, force)?;
    let mut change = Change::new(repo, "remove");
    change.lockfile = true;
    change.files = plan.files;
    change.cache = plan.cache;
    Ok(change)
}

pub(super) fn removal_cache(
    plugin: &Plugin,
    data: &std::path::Path,
) -> anyhow::Result<Option<std::path::PathBuf>> {
    let path = data.join(plugin.repo.cache_path());
    utils::check_managed_path(data, &path)?;
    if crate::git::is_local_source(&plugin.source) || plugin.commit_sha == "local" {
        warn!(
            "{} {} {} uses a local path. Its source directory will be kept.",
            Emoji("🚧 ", ""),
            utils::label_warning(),
            plugin.repo
        );
        return Ok(None);
    }
    if utils::ensure_dir_removable_if_exists(&path)? {
        return Ok(Some(path));
    }
    warn!(
        "{} {} Repository directory at {} does not exist.",
        Emoji("🚧 ", ""),
        utils::label_warning(),
        path.display()
    );
    Ok(None)
}

fn plan_removal(repo: &PluginRepo, lock: &LockFile, force: bool) -> Result<Removal, Blocker> {
    let data = utils::load_pez_data_dir().map_err(|err| ("cache_directory", err))?;
    lock.check_cache_path(repo, utils::PathCase::at(&data))
        .map_err(|err| ("cache_conflict", err))?;
    let plugin = lock.get_plugin_by_repo(repo).ok_or_else(|| {
        (
            "not_installed",
            anyhow::anyhow!("Plugin is not installed: {repo}"),
        )
    })?;
    let root = utils::load_fish_config_dir().map_err(|err| ("target_directory", err))?;
    lock.check_files_before_change(plugin, &root)
        .map_err(|err| ("file_conflict", err))?;
    let mut files = Vec::new();
    for file in &plugin.files {
        let path = file.get_path(&root);
        if utils::ensure_file_removable_if_exists(&path).map_err(|err| ("file_conflict", err))? {
            files.push(FileChange {
                path,
                action: "remove",
                startup: file.dir == TargetDir::ConfD,
            });
        }
    }
    let cache = removal_cache(plugin, &data).map_err(|err| ("cache_conflict", err))?;
    if cache.is_none() && !force {
        info!(
            "{}Detected plugin files based on pez-lock.toml:",
            Emoji("📄 ", "")
        );
        for file in &files {
            info!("   - {}", file.path.display());
        }
        error!("If you want to remove these files, use the --force flag.");
        return Err((
            "missing_cache",
            anyhow::anyhow!(
                "No Git cache for {repo}. Use --force to remove the files listed in the lockfile"
            ),
        ));
    }
    Ok(Removal {
        plugin: plugin.clone(),
        files,
        cache,
    })
}

impl Removal {
    fn stage(self, recovery: &crate::recovery::Recovery) -> anyhow::Result<StagedUninstall> {
        let paths: Vec<_> = self.files.into_iter().map(|file| file.path).collect();
        let files = utils::stage_files_for_removal(recovery, &paths)?;
        let repo = utils::stage_dirs_for_removal(recovery, self.cache.as_slice())?;
        info!(
            "{}Removing plugin files based on pez-lock.toml:",
            Emoji("🗑️  ", "")
        );
        for path in files.removed_paths() {
            info!("   - {}", path.display());
        }
        Ok(StagedUninstall {
            plugin: self.plugin,
            files,
            repo,
        })
    }
}

#[cfg(test)]
fn stdin_store() -> &'static std::sync::Mutex<Option<String>> {
    static STDIN_INPUT: std::sync::OnceLock<std::sync::Mutex<Option<String>>> =
        std::sync::OnceLock::new();
    STDIN_INPUT.get_or_init(|| std::sync::Mutex::new(None))
}

#[cfg(test)]
fn take_stdin_for_tests() -> Option<String> {
    stdin_store().lock().unwrap().take()
}

#[cfg(test)]
struct StdinGuard {
    prev: Option<String>,
}

#[cfg(test)]
impl StdinGuard {
    fn new(value: Option<String>) -> Self {
        let store = stdin_store();
        let mut guard = store.lock().unwrap();
        let prev = guard.take();
        *guard = value;
        Self { prev }
    }
}

#[cfg(test)]
impl Drop for StdinGuard {
    fn drop(&mut self) {
        let store = stdin_store();
        let mut guard = store.lock().unwrap();
        *guard = self.prev.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;
    use crate::lock_file::{self, LockFile, PluginFile};
    use crate::tests_support::env::TestEnvironmentSetup;
    use crate::tests_support::log::capture_logs;
    use std::ffi::OsString;
    use std::io::Cursor;
    use std::os::unix::fs::PermissionsExt;

    fn uninstall(repo: &PluginRepo, force: bool) -> anyhow::Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .build()?
            .block_on(run(&UninstallArgs {
                preview: Default::default(),
                plugins: Some(vec![repo.clone()]),
                force,
                stdin: false,
            }))
    }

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
                if let Some(value) = prev {
                    unsafe {
                        std::env::set_var(key, value);
                    }
                } else {
                    unsafe {
                        std::env::remove_var(key);
                    }
                }
            }
        }
    }

    #[test]
    fn read_plugins_from_reader_filters_and_sorts_entries() {
        let input = r"

# comment line
owner/plugin-a
invalid entry
owner/plugin-b
owner/plugin-a
";

        let (logs, result) = capture_logs(|| read_plugins_from_reader(Cursor::new(input)));
        let plugins = result.expect("parsing should succeed");
        let names: Vec<String> = plugins.iter().map(|p| p.as_str()).collect();
        assert_eq!(names, vec!["owner/plugin-a", "owner/plugin-b"]);
        let warnings = logs
            .iter()
            .filter(|msg| msg.contains("Skipping unrecognized entry"))
            .count();
        assert_eq!(warnings, 1, "logs: {:?}", logs);
    }

    #[test]
    fn normalize_plugins_removes_duplicates_preserving_first_occurrence() {
        let mut plugins = vec![
            "owner/one".parse::<PluginRepo>().unwrap(),
            "owner/two".parse::<PluginRepo>().unwrap(),
            "owner/one".parse::<PluginRepo>().unwrap(),
            "owner/three".parse::<PluginRepo>().unwrap(),
            "owner/two".parse::<PluginRepo>().unwrap(),
        ];

        normalize_plugins(&mut plugins);

        let names: Vec<String> = plugins.iter().map(|p| p.as_str()).collect();
        assert_eq!(names, vec!["owner/one", "owner/two", "owner/three"]);
    }

    #[test]
    fn test_uninstall_removes_repo_and_files_and_updates_lock_and_config() {
        // Setup isolated test environment
        let mut env = TestEnvironmentSetup::new();

        // Ensure pez uses our isolated dirs
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let prev_fc = std::env::var_os("__fish_config_dir");
        let prev_pc = std::env::var_os("PEZ_CONFIG_DIR");
        let prev_pd = std::env::var_os("PEZ_DATA_DIR");
        unsafe {
            std::env::set_var("__fish_config_dir", &env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &env.data_dir);
        }

        // Create config with one plugin spec
        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "pkg".into(),
        };
        let spec = config::PluginSpec {
            name: None,
            source: config::PluginSource::Repo {
                repo: repo.clone(),
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        env.setup_config(config::Config {
            plugins: Some(vec![spec]),
        });

        // Create repo dir and a file record in lockfile that points to a functions file
        env.setup_data_repo(vec![repo.clone()]);
        let functions_dir = env.fish_config_dir.join(TargetDir::Functions.as_str());
        std::fs::create_dir_all(&functions_dir).unwrap();
        let dest_file = functions_dir.join("hello.fish");
        std::fs::File::create(&dest_file).unwrap();

        let plugin = crate::lock_file::Plugin {
            name: "pkg".into(),
            repo: repo.clone(),
            source: repo.default_remote_source(),
            commit_sha: "abc1234".into(),
            selector: None,
            metadata: Default::default(),
            files: vec![PluginFile {
                sha256: Some(crate::tests_support::env::checksum(b"")),
                dir: TargetDir::Functions,
                name: "hello.fish".into(),
            }],
        };
        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![plugin],
        });

        // Act: uninstall with --force (true)
        let res = uninstall(&repo, true);
        assert!(res.is_ok());

        // Assert: repo directory removed
        assert!(std::fs::metadata(env.data_dir.join(repo.cache_path())).is_err());
        // Assert: destination file removed
        assert!(std::fs::metadata(&dest_file).is_err());
        // Assert: lock file updated (plugin removed)
        let lock = lock_file::load(&env.lock_file_path).unwrap();
        assert!(lock.plugins.is_empty());
        // Assert: config updated (plugin spec removed)
        let cfg = config::load(&env.config_path).unwrap();
        assert!(
            cfg.plugins
                .unwrap()
                .into_iter()
                .all(|p| p.get_plugin_repo().unwrap() != repo)
        );

        // restore env
        unsafe {
            if let Some(v) = prev_fc {
                std::env::set_var("__fish_config_dir", v)
            } else {
                std::env::remove_var("__fish_config_dir")
            }
            if let Some(v) = prev_pc {
                std::env::set_var("PEZ_CONFIG_DIR", v)
            } else {
                std::env::remove_var("PEZ_CONFIG_DIR")
            }
            if let Some(v) = prev_pd {
                std::env::set_var("PEZ_DATA_DIR", v)
            } else {
                std::env::remove_var("PEZ_DATA_DIR")
            }
        }
    }

    #[test]
    fn test_uninstall_honors_target_dir_override() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();

        let prev_fc = std::env::var_os("__fish_config_dir");
        let prev_pc = std::env::var_os("PEZ_CONFIG_DIR");
        let prev_pd = std::env::var_os("PEZ_DATA_DIR");
        let prev_pt = std::env::var_os("PEZ_TARGET_DIR");

        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "alt".into(),
        };

        let override_dir = env.fish_config_dir.join("alt_target");
        std::fs::create_dir_all(&override_dir).unwrap();

        unsafe {
            std::env::remove_var("__fish_config_dir");
            std::env::set_var("PEZ_CONFIG_DIR", &env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &env.data_dir);
            std::env::set_var("PEZ_TARGET_DIR", &override_dir);
        }

        let spec = config::PluginSpec {
            name: None,
            source: config::PluginSource::Repo {
                repo: repo.clone(),
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        env.setup_config(config::Config {
            plugins: Some(vec![spec]),
        });
        env.setup_data_repo(vec![repo.clone()]);

        let target_dir = override_dir.join(TargetDir::Functions.as_str());
        std::fs::create_dir_all(&target_dir).unwrap();
        let target_file = target_dir.join("alt.fish");
        std::fs::write(&target_file, "echo hi").unwrap();

        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![crate::lock_file::Plugin {
                name: "alt".into(),
                repo: repo.clone(),
                source: repo.default_remote_source(),
                commit_sha: "abc1234".into(),
                selector: None,
                metadata: Default::default(),
                files: vec![PluginFile {
                    sha256: Some(crate::tests_support::env::checksum(b"echo hi")),
                    dir: TargetDir::Functions,
                    name: "alt.fish".into(),
                }],
            }],
        });

        uninstall(&repo, true).expect("uninstall should succeed");

        assert!(std::fs::metadata(&target_file).is_err());

        unsafe {
            if let Some(v) = prev_fc {
                std::env::set_var("__fish_config_dir", v);
            } else {
                std::env::remove_var("__fish_config_dir");
            }
            if let Some(v) = prev_pc {
                std::env::set_var("PEZ_CONFIG_DIR", v);
            } else {
                std::env::remove_var("PEZ_CONFIG_DIR");
            }
            if let Some(v) = prev_pd {
                std::env::set_var("PEZ_DATA_DIR", v);
            } else {
                std::env::remove_var("PEZ_DATA_DIR");
            }
            if let Some(v) = prev_pt {
                std::env::set_var("PEZ_TARGET_DIR", v);
            } else {
                std::env::remove_var("PEZ_TARGET_DIR");
            }
        }
    }

    #[test]
    fn test_uninstall_logs_repo_missing_without_force() {
        // Setup isolated test environment
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let prev_fc = std::env::var_os("__fish_config_dir");
        let prev_pc = std::env::var_os("PEZ_CONFIG_DIR");
        let prev_pd = std::env::var_os("PEZ_DATA_DIR");
        let prev_nc = std::env::var_os("NO_COLOR");
        unsafe {
            std::env::set_var("__fish_config_dir", &env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &env.data_dir);
            std::env::set_var("NO_COLOR", "1");
        }

        // Create config with one plugin and lockfile with one file entry
        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "missing".into(),
        };
        env.setup_config(config::Config {
            plugins: Some(vec![config::PluginSpec {
                name: None,
                source: config::PluginSource::Repo {
                    repo: repo.clone(),
                    version: None,
                    branch: None,
                    tag: None,
                    commit: None,
                    include_prereleases: None,
                },
            }]),
        });
        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![crate::lock_file::Plugin {
                name: "missing".into(),
                repo: repo.clone(),
                source: repo.default_remote_source(),
                commit_sha: "abc1234".into(),
                selector: None,
                metadata: Default::default(),
                files: vec![PluginFile {
                    sha256: None,
                    dir: TargetDir::Functions,
                    name: "hello.fish".into(),
                }],
            }],
        });

        // Act: repo dir does not exist and force = false
        let (logs, res) = capture_logs(|| uninstall(&repo, false));
        assert!(res.is_err());
        let joined = logs.join("\n");
        assert!(joined.contains("[Warning]"));
        assert!(joined.contains("Repository directory at"));
        assert!(joined.contains("Detected plugin files based on pez-lock.toml"));
        assert!(!joined.contains("\u{1b}["));

        // restore env
        unsafe {
            if let Some(v) = prev_fc {
                std::env::set_var("__fish_config_dir", v)
            } else {
                std::env::remove_var("__fish_config_dir")
            }
            if let Some(v) = prev_pc {
                std::env::set_var("PEZ_CONFIG_DIR", v)
            } else {
                std::env::remove_var("PEZ_CONFIG_DIR")
            }
            if let Some(v) = prev_pd {
                std::env::set_var("PEZ_DATA_DIR", v)
            } else {
                std::env::remove_var("PEZ_DATA_DIR")
            }
            if let Some(v) = prev_nc {
                std::env::set_var("NO_COLOR", v)
            } else {
                std::env::remove_var("NO_COLOR")
            }
        }
    }

    #[test]
    fn uninstall_preserves_state_when_plugin_file_removal_fails() {
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let mut env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "PATH",
            "PEZ_SUPPRESS_EMIT",
            "__fish_config_dir",
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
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

        let existing_path = std::env::var("PATH").unwrap_or_default();
        unsafe {
            std::env::set_var("PATH", format!("{}:{}", bin_dir.display(), existing_path));
            std::env::remove_var("PEZ_SUPPRESS_EMIT");
            std::env::set_var("__fish_config_dir", &env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &env.data_dir);
        }

        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "blocked".into(),
        };
        env.setup_config(config::Config {
            plugins: Some(vec![config::PluginSpec {
                name: None,
                source: config::PluginSource::Repo {
                    repo: repo.clone(),
                    version: None,
                    branch: None,
                    tag: None,
                    commit: None,
                    include_prereleases: None,
                },
            }]),
        });
        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![crate::lock_file::Plugin {
                name: "blocked".into(),
                repo: repo.clone(),
                source: repo.default_remote_source(),
                commit_sha: "abc1234".into(),
                selector: None,
                metadata: Default::default(),
                files: vec![PluginFile {
                    sha256: Some(crate::tests_support::env::checksum(b"echo blocked\n")),
                    dir: TargetDir::ConfD,
                    name: "blocked.fish".into(),
                }],
            }],
        });
        env.setup_data_repo(vec![repo.clone()]);

        let blocked_path = env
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

        let err = uninstall(&repo, true).expect_err("file removal failure should abort uninstall");
        std::fs::set_permissions(conf_d_dir, original_perms).unwrap();
        let err_text = format!("{:#}", err);
        assert!(err_text.contains("Failed to remove"), "{err_text}");

        let saved_lock = lock_file::load(&env.lock_file_path).unwrap();
        assert!(saved_lock.get_plugin_by_repo(&repo).is_some());

        let saved_config = config::load(&env.config_path).unwrap();
        assert!(
            saved_config.plugins.unwrap_or_default().iter().any(|p| p
                .get_plugin_repo()
                .ok()
                .as_ref()
                == Some(&repo))
        );
        assert!(blocked_path.is_file());
        assert!(
            env.data_dir.join(repo.cache_path()).exists(),
            "repo directory should remain when file deletion fails"
        );
        assert!(
            !log_path.exists(),
            "uninstall event should not be emitted when deletion is rejected"
        );
    }

    #[test]
    fn uninstall_preserves_repo_when_lock_save_fails() {
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let mut env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "PEZ_SUPPRESS_EMIT",
            "__fish_config_dir",
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
        ]);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
            std::env::set_var("__fish_config_dir", &env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &env.data_dir);
        }

        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "blocked".into(),
        };
        env.setup_config(config::Config {
            plugins: Some(vec![config::PluginSpec {
                name: None,
                source: config::PluginSource::Repo {
                    repo: repo.clone(),
                    version: None,
                    branch: None,
                    tag: None,
                    commit: None,
                    include_prereleases: None,
                },
            }]),
        });
        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![crate::lock_file::Plugin {
                name: "blocked".into(),
                repo: repo.clone(),
                source: repo.default_remote_source(),
                commit_sha: "abc1234".into(),
                selector: None,
                metadata: Default::default(),
                files: vec![PluginFile {
                    sha256: Some(crate::tests_support::env::checksum(b"")),
                    dir: TargetDir::ConfD,
                    name: "blocked.fish".into(),
                }],
            }],
        });
        env.setup_data_repo(vec![repo.clone()]);
        env.setup_fish_config();
        let repo_path = env.data_dir.join(repo.cache_path());
        let plugin_file = env
            .fish_config_dir
            .join(TargetDir::ConfD.as_str())
            .join("blocked.fish");
        let original_perms = std::fs::metadata(&env.lock_file_path)
            .unwrap()
            .permissions();
        let mut read_only_perms = original_perms.clone();
        read_only_perms.set_mode(0o400);
        std::fs::set_permissions(&env.lock_file_path, read_only_perms).unwrap();

        let err = uninstall(&repo, true).expect_err("lock save failure should abort uninstall");
        std::fs::set_permissions(&env.lock_file_path, original_perms).unwrap();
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
        let saved_lock = lock_file::load(&env.lock_file_path).unwrap();
        assert!(saved_lock.get_plugin_by_repo(&repo).is_some());
        let saved_config = config::load(&env.config_path).unwrap();
        assert!(
            saved_config.plugins.unwrap_or_default().iter().any(|p| p
                .get_plugin_repo()
                .ok()
                .as_ref()
                == Some(&repo))
        );
    }

    #[test]
    fn uninstall_preserves_state_when_config_save_fails() {
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let mut env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "PEZ_SUPPRESS_EMIT",
            "__fish_config_dir",
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
        ]);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
            std::env::set_var("__fish_config_dir", &env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &env.data_dir);
        }

        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "blocked".into(),
        };
        env.setup_config(config::Config {
            plugins: Some(vec![config::PluginSpec {
                name: None,
                source: config::PluginSource::Repo {
                    repo: repo.clone(),
                    version: None,
                    branch: None,
                    tag: None,
                    commit: None,
                    include_prereleases: None,
                },
            }]),
        });
        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![crate::lock_file::Plugin {
                name: "blocked".into(),
                repo: repo.clone(),
                source: repo.default_remote_source(),
                commit_sha: "abc1234".into(),
                selector: None,
                metadata: Default::default(),
                files: vec![PluginFile {
                    sha256: Some(crate::tests_support::env::checksum(b"")),
                    dir: TargetDir::ConfD,
                    name: "blocked.fish".into(),
                }],
            }],
        });
        env.setup_data_repo(vec![repo.clone()]);
        env.setup_fish_config();
        let repo_path = env.data_dir.join(repo.cache_path());
        let plugin_file = env
            .fish_config_dir
            .join(TargetDir::ConfD.as_str())
            .join("blocked.fish");
        let original_perms = std::fs::metadata(&env.config_path).unwrap().permissions();
        let mut read_only_perms = original_perms.clone();
        read_only_perms.set_mode(0o400);
        std::fs::set_permissions(&env.config_path, read_only_perms).unwrap();

        let err = uninstall(&repo, true).expect_err("config save failure should abort uninstall");
        std::fs::set_permissions(&env.config_path, original_perms).unwrap();
        let err_text = format!("{:#}", err);
        assert!(err_text.contains("Permission denied"), "{err_text}");
        assert!(
            repo_path.exists(),
            "repo directory should remain when config save fails"
        );
        assert!(
            plugin_file.exists(),
            "staged plugin files should be restored when config save fails"
        );
        let saved_lock = lock_file::load(&env.lock_file_path).unwrap();
        assert!(saved_lock.get_plugin_by_repo(&repo).is_some());
        let saved_config = config::load(&env.config_path).unwrap();
        assert!(
            saved_config.plugins.unwrap_or_default().iter().any(|p| p
                .get_plugin_repo()
                .ok()
                .as_ref()
                == Some(&repo))
        );
    }

    #[test]
    fn uninstall_removes_original_repo_path_when_staged_cleanup_fails() {
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let mut env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "PEZ_SUPPRESS_EMIT",
            "__fish_config_dir",
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
        ]);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
            std::env::set_var("__fish_config_dir", &env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &env.data_dir);
        }

        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "blocked".into(),
        };
        env.setup_config(config::Config {
            plugins: Some(vec![config::PluginSpec {
                name: None,
                source: config::PluginSource::Repo {
                    repo: repo.clone(),
                    version: None,
                    branch: None,
                    tag: None,
                    commit: None,
                    include_prereleases: None,
                },
            }]),
        });
        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![crate::lock_file::Plugin {
                name: "blocked".into(),
                repo: repo.clone(),
                source: repo.default_remote_source(),
                commit_sha: "abc1234".into(),
                selector: None,
                metadata: Default::default(),
                files: vec![PluginFile {
                    sha256: Some(crate::tests_support::env::checksum(b"")),
                    dir: TargetDir::ConfD,
                    name: "blocked.fish".into(),
                }],
            }],
        });
        env.setup_data_repo(vec![repo.clone()]);
        env.setup_fish_config();
        let repo_path = env.data_dir.join(repo.cache_path());
        let repo_file = repo_path.join("repo-file");
        std::fs::write(&repo_file, "repo data").unwrap();
        let original_perms = std::fs::metadata(&repo_path).unwrap().permissions();
        let mut restricted_perms = original_perms.clone();
        restricted_perms.set_mode(0o500);
        std::fs::set_permissions(&repo_path, restricted_perms).unwrap();

        let result = uninstall(&repo, true);
        let owner_dir = repo_path.parent().unwrap();
        if repo_path.exists() {
            std::fs::set_permissions(&repo_path, original_perms.clone()).unwrap();
        }
        for entry in std::fs::read_dir(owner_dir).unwrap() {
            let entry = entry.unwrap();
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with(".pez-removing-")
            {
                std::fs::set_permissions(entry.path(), original_perms.clone()).unwrap();
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }

        result.expect("staged repo cleanup should not fail uninstall after state is persisted");
        assert!(
            !repo_path.exists(),
            "original repo directory should not remain after uninstall"
        );
        let lock = lock_file::load(&env.lock_file_path).unwrap();
        assert!(lock.get_plugin_by_repo(&repo).is_none());
    }

    #[test]
    fn uninstall_emits_events_only_for_conf_d_files() {
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let mut env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "PATH",
            "PEZ_SUPPRESS_EMIT",
            "__fish_config_dir",
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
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

        let existing_path = std::env::var("PATH").unwrap_or_default();
        unsafe {
            std::env::set_var("PATH", format!("{}:{}", bin_dir.display(), existing_path));
            std::env::remove_var("PEZ_SUPPRESS_EMIT");
            std::env::set_var("__fish_config_dir", &env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &env.data_dir);
        }

        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "emit".into(),
        };
        let spec = config::PluginSpec {
            name: None,
            source: config::PluginSource::Repo {
                repo: repo.clone(),
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        env.setup_config(config::Config {
            plugins: Some(vec![spec]),
        });
        env.setup_data_repo(vec![repo.clone()]);

        let conf_dir = env.fish_config_dir.join(TargetDir::ConfD.as_str());
        std::fs::create_dir_all(&conf_dir).unwrap();
        std::fs::File::create(conf_dir.join("alpha.fish")).unwrap();
        let func_dir = env.fish_config_dir.join(TargetDir::Functions.as_str());
        std::fs::create_dir_all(&func_dir).unwrap();
        std::fs::File::create(func_dir.join("beta.fish")).unwrap();

        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![crate::lock_file::Plugin {
                name: "emit".into(),
                repo: repo.clone(),
                source: repo.default_remote_source(),
                commit_sha: "abc1234".into(),
                selector: None,
                metadata: Default::default(),
                files: vec![
                    PluginFile {
                        sha256: Some(crate::tests_support::env::checksum(b"")),
                        dir: TargetDir::ConfD,
                        name: "alpha.fish".into(),
                    },
                    PluginFile {
                        sha256: Some(crate::tests_support::env::checksum(b"")),
                        dir: TargetDir::Functions,
                        name: "beta.fish".into(),
                    },
                ],
            }],
        });

        uninstall(&repo, true).expect("uninstall should succeed");

        let log_contents = std::fs::read_to_string(&log_path).unwrap_or_default();
        assert!(log_contents.contains("alpha_uninstall"));
        assert!(!log_contents.contains("beta_uninstall"));
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test(flavor = "multi_thread")]
    async fn run_bails_without_plugins_or_stdin() {
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        crate::utils::clear_cli_jobs_override_for_tests();
        let _guard = StdinGuard::new(Some("owner/from-stdin\n".to_string()));
        let args = UninstallArgs {
            preview: Default::default(),
            plugins: None,
            force: false,
            stdin: false,
        };
        let err = run(&args).await.expect_err("expected failure");
        assert!(
            err.to_string()
                .contains("No plugins specified for uninstall")
        );
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test(flavor = "multi_thread")]
    async fn run_reads_plugins_from_stdin() {
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        crate::utils::clear_cli_jobs_override_for_tests();
        let mut env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "__fish_config_dir",
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
            "PEZ_JOBS",
        ]);
        unsafe {
            std::env::set_var("__fish_config_dir", &env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &env.data_dir);
            std::env::set_var("PEZ_JOBS", "1");
        }

        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "stdin".into(),
        };
        let spec = config::PluginSpec {
            name: None,
            source: config::PluginSource::Repo {
                repo: repo.clone(),
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        env.setup_config(config::Config {
            plugins: Some(vec![spec]),
        });
        env.setup_data_repo(vec![repo.clone()]);

        let target_dir = env.fish_config_dir.join(TargetDir::Functions.as_str());
        std::fs::create_dir_all(&target_dir).unwrap();
        let target_file = target_dir.join("stdin.fish");
        std::fs::File::create(&target_file).unwrap();

        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![crate::lock_file::Plugin {
                name: "stdin".into(),
                repo: repo.clone(),
                source: repo.default_remote_source(),
                commit_sha: "abc1234".into(),
                selector: None,
                metadata: Default::default(),
                files: vec![PluginFile {
                    sha256: Some(crate::tests_support::env::checksum(b"")),
                    dir: TargetDir::Functions,
                    name: "stdin.fish".into(),
                }],
            }],
        });

        let _guard = StdinGuard::new(Some(format!("{}\n", repo.as_str())));
        let args = UninstallArgs {
            preview: Default::default(),
            plugins: None,
            force: true,
            stdin: true,
        };
        run(&args).await.expect("run should succeed");

        assert!(std::fs::metadata(&target_file).is_err());
        let lock = lock_file::load(&env.lock_file_path).unwrap();
        assert!(lock.plugins.is_empty());
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test(flavor = "multi_thread")]
    async fn run_uninstalls_plugins_from_args() {
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        crate::utils::clear_cli_jobs_override_for_tests();
        let mut env = TestEnvironmentSetup::new();
        let _override = EnvOverride::new(&[
            "__fish_config_dir",
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
            "PEZ_JOBS",
        ]);
        unsafe {
            std::env::set_var("__fish_config_dir", &env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &env.data_dir);
            std::env::set_var("PEZ_JOBS", "1");
        }

        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "args".into(),
        };
        let spec = config::PluginSpec {
            name: None,
            source: config::PluginSource::Repo {
                repo: repo.clone(),
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        env.setup_config(config::Config {
            plugins: Some(vec![spec]),
        });
        env.setup_data_repo(vec![repo.clone()]);

        let target_dir = env.fish_config_dir.join(TargetDir::Functions.as_str());
        std::fs::create_dir_all(&target_dir).unwrap();
        let target_file = target_dir.join("args.fish");
        std::fs::File::create(&target_file).unwrap();

        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![crate::lock_file::Plugin {
                name: "args".into(),
                repo: repo.clone(),
                source: repo.default_remote_source(),
                commit_sha: "abc1234".into(),
                selector: None,
                metadata: Default::default(),
                files: vec![PluginFile {
                    sha256: Some(crate::tests_support::env::checksum(b"")),
                    dir: TargetDir::Functions,
                    name: "args.fish".into(),
                }],
            }],
        });

        let args = UninstallArgs {
            preview: Default::default(),
            plugins: Some(vec![repo.clone()]),
            force: true,
            stdin: false,
        };
        run(&args).await.expect("run should succeed");

        assert!(std::fs::metadata(&target_file).is_err());
        let lock = lock_file::load(&env.lock_file_path).unwrap();
        assert!(lock.plugins.is_empty());
    }
}
