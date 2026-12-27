use crate::{
    cli::UpgradeArgs,
    config::Config,
    git,
    lock_file::{LockFile, Plugin},
    models::{PluginRepo, TargetDir},
    outcome::Outcome,
    resolver, utils,
};

use anyhow::Context;
use console::Emoji;
use futures::{StreamExt, stream};
use std::{collections::HashSet, path::Path};
use tracing::{error, info, warn};

pub(crate) async fn run(args: &UpgradeArgs) -> anyhow::Result<()> {
    let ((installed, lock_path), (mut config, config_path)) = if args.preview.dry_run {
        crate::recovery::check()?;
        let (lock, path) = utils::load_optional_lock_file()?;
        let (config, config_path) = utils::load_optional_config()?;
        (
            (lock.unwrap_or_else(crate::lock_file::init), path),
            (config.unwrap_or_else(crate::config::init), config_path),
        )
    } else {
        info!("{}Starting upgrade process...", Emoji("🔍 ", ""));
        (
            utils::load_or_create_lock_file()?,
            utils::load_or_create_config()?,
        )
    };
    let mut added = HashSet::new();
    let mut first_error = None;
    let mut repos = Vec::new();
    if let Some(plugins) = &args.plugins {
        for repo in plugins {
            if let Some(plugin) = installed.get_plugin_by_repo(repo) {
                match restore_config_entry(&mut config, plugin) {
                    Ok(true) => {
                        added.insert(repo.as_str());
                    }
                    Ok(false) => {}
                    Err(err) => {
                        Outcome::Blocked("config_mismatch").record(repo, "upgrade");
                        error!("Cannot restore config for {repo}: {err:#}");
                        first_error.get_or_insert(err);
                        continue;
                    }
                }
            }
            repos.push(repo.clone());
        }
        if !args.preview.dry_run && !added.is_empty() {
            let saved = config.save(&config_path);
            for repo in repos.iter().filter(|r| added.contains(&r.as_str())) {
                if saved.is_ok() {
                    Outcome::Applied.record(repo, "configure");
                } else {
                    Outcome::Failed("save_failed").record(repo, "configure");
                    Outcome::Blocked("config_not_saved").record(repo, "upgrade");
                }
            }
            if let Err(err) = saved {
                error!("Failed to save newly requested plugins: {err:#}");
                first_error = Some(err);
                repos.retain(|repo| !added.contains(&repo.as_str()));
            }
        }
    } else {
        for spec in config.plugins.iter().flatten() {
            match spec.get_plugin_repo() {
                Ok(repo) => repos.push(repo),
                Err(err) => {
                    error!("Failed to identify a configured plugin: {err:#}");
                    first_error.get_or_insert(err);
                }
            }
        }
    }
    let mut seen = HashSet::new();
    repos.retain(|repo| seen.insert(repo.as_str()));

    if args.preview.dry_run {
        if let Some(err) = first_error {
            return Err(err);
        }
        config.validate()?;
        return preview::run(args, repos, &config, installed, &added).await;
    }
    let mut lock_file = installed.clone();
    let mut tasks = stream::iter(&repos)
        .map(|repo| {
            info!("{}Upgrading plugin: {}", Emoji("✨ ", ""), repo);
            let result = prepare_upgrade(repo, &config, &installed, false, args.include_local);
            async move { (repo, result.await) }
        })
        .buffered(utils::load_jobs().max(1));

    while let Some((repo, result)) = tasks.next().await {
        let err = match result {
            Ok(None) => continue,
            Ok(Some(upgrade)) => match apply_upgrade(upgrade, &mut lock_file, &lock_path) {
                Ok(()) => {
                    Outcome::Applied.record(repo, "upgrade");
                    continue;
                }
                Err(err) => {
                    Outcome::Failed("apply_failed").record(repo, "upgrade");
                    err
                }
            },
            Err(err) => {
                let reason = if installed.contains_repo(repo) {
                    "selection"
                } else {
                    "not_installed"
                };
                Outcome::Blocked(reason).record(repo, "upgrade");
                err
            }
        };
        error!("Failed to upgrade {repo}: {err:#}");
        first_error.get_or_insert(err);
    }
    if let Some(err) = first_error {
        return Err(err);
    }
    Ok(())
}

fn restore_config_entry(config: &mut Config, plugin: &Plugin) -> anyhow::Result<bool> {
    if config.target_for(&plugin.repo)?.is_some() {
        return Ok(false);
    }
    let mut spec =
        crate::config::PluginSpec::from_resolved(&crate::models::ResolvedInstallTarget {
            plugin_repo: plugin.repo.clone(),
            source: plugin.source.clone(),
            ref_kind: plugin.selector.clone().unwrap_or(resolver::RefKind::None),
            is_local: git::is_local_source(&plugin.source),
        });
    if plugin.name != plugin.repo.repo {
        spec.name = Some(plugin.name.clone());
    }
    let target = spec.to_resolved()?;
    anyhow::ensure!(
        target.plugin_repo == plugin.repo,
        "Source does not match the locked repository"
    );
    plugin.check_target(&target, &spec.get_name()?)?;
    config.plugins.get_or_insert_with(Vec::new).push(spec);
    Ok(true)
}

fn resolve_upgrade_commit(
    repo: &git2::Repository,
    plugin_repo: &PluginRepo,
    ref_kind: &resolver::RefKind,
) -> anyhow::Result<String> {
    let sel = resolver::selection_from_ref_kind(ref_kind);
    git::resolve_selection(repo, &sel)
        .with_context(|| format!("failed to resolve requested ref for plugin {plugin_repo}"))
}

pub(crate) mod diff;
mod preview;
pub(super) use preview::preview_change;

struct Upgrade<'a> {
    installed: &'a Plugin,
    checkout: Option<GitUpdate>,
}

struct GitUpdate {
    repo: git2::Repository,
    commit: String,
    selector: resolver::RefKind,
    _temporary: Option<tempfile::TempDir>,
}

impl Upgrade<'_> {
    fn source_dir(&self) -> anyhow::Result<&Path> {
        match &self.checkout {
            Some(git) => git.repo.workdir().context("Missing plugin checkout"),
            None => Ok(Path::new(&self.installed.source)),
        }
    }

    fn selector_only(&self) -> bool {
        self.checkout
            .as_ref()
            .is_some_and(|git| git.commit == self.installed.commit_sha)
    }

    fn candidate(&self) -> Plugin {
        let mut candidate = self.installed.clone();
        candidate.files.clear();
        candidate.metadata = Default::default();
        if let Some(git) = &self.checkout {
            candidate.commit_sha.clone_from(&git.commit);
            candidate.selector = Some(git.selector.clone());
        }
        candidate
    }
}

fn prepare_local<'a>(
    installed: &'a Plugin,
    config: &Config,
) -> anyhow::Result<Option<Upgrade<'a>>> {
    let repo = &installed.repo;
    let spec = config
        .plugins
        .iter()
        .flatten()
        .find(|spec| spec.get_plugin_repo().as_ref().ok() == Some(repo))
        .context("Missing local plugin configuration")?;
    let target = spec.to_resolved()?;
    installed.check_target(&target, &spec.get_name()?)?;
    let root = Path::new(&installed.source);
    anyhow::ensure!(
        target.is_local && std::fs::symlink_metadata(root)?.is_dir(),
        "Expected a local plugin directory for {repo}"
    );
    let assets = crate::copy::scan_source(root)?;
    anyhow::ensure!(!assets.files.is_empty(), "No plugin files found for {repo}");
    let paths: HashSet<_> = assets
        .files
        .iter()
        .map(|file| file.get_path(root))
        .collect();
    let mut changed = paths.len() != installed.files.len();
    for file in &installed.files {
        if !paths.contains(&file.get_path(root))
            || !matches!(file.status(root)?, crate::lock_file::FileStatus::Verified)
        {
            changed = true;
            break;
        }
    }
    if !changed {
        Outcome::Unchanged("up_to_date").record(repo, "upgrade");
        return Ok(None);
    }
    Ok(Some(Upgrade {
        installed,
        checkout: None,
    }))
}

async fn prepare_upgrade<'a>(
    plugin_repo: &PluginRepo,
    config: &Config,
    lock_file: &'a LockFile,
    preview: bool,
    include_local: bool,
) -> anyhow::Result<Option<Upgrade<'a>>> {
    let installed = lock_file
        .get_plugin_by_repo(plugin_repo)
        .with_context(|| format!("Plugin is not installed: {plugin_repo}"))?;
    if git::is_local_source(&installed.source) {
        if include_local {
            return prepare_local(installed, config);
        }
        Outcome::Skipped("local_source").record(plugin_repo, "upgrade");
        info!(
            "{} {} Plugin {} is a local source; skipping upgrade.",
            Emoji("🚧 ", ""),
            utils::label_info(),
            plugin_repo
        );
        return Ok(None);
    }
    let data_dir = utils::load_pez_data_dir()?;
    let path = data_dir.join(plugin_repo.cache_path());
    lock_file.check_cache_path(plugin_repo, utils::PathCase::at(&data_dir))?;
    utils::check_managed_path(&data_dir, &path)?;
    if !path.exists() {
        Outcome::Skipped("missing_cache").record(plugin_repo, "upgrade");
        warn!(
            "{} {} Repository directory at {} does not exist.",
            Emoji("🚧 ", ""),
            utils::label_warning(),
            path.display()
        );
        warn!("{}You need to install the plugin first.", Emoji("🚧 ", ""));
        return Ok(None);
    }

    let repo = git::locked_checkout(&data_dir, installed).map_err(|status| {
        anyhow::anyhow!(
            "Cannot upgrade {plugin_repo} from cache ({}). Run pez status",
            status.label()
        )
    })?;
    let target = config.target_for(plugin_repo)?;
    if let Some(target) = &target {
        anyhow::ensure!(
            target.source == installed.source,
            "Configured source differs from the lock for {plugin_repo}"
        );
    }
    let ref_kind = target.map_or(resolver::RefKind::None, |target| target.ref_kind);
    let switching_tags =
        matches!(&ref_kind, resolver::RefKind::Tag(tag) if installed.switches_tag_to(tag));
    let id = plugin_repo.clone();
    let locked = installed.commit_sha.clone();
    let (repo, commit, selector, temporary) = tokio::task::spawn_blocking(move || {
        let (repo, temporary) = if preview {
            let (checkout, dir) = preview::isolated_checkout(&repo)?;
            (checkout, Some(dir))
        } else { (repo, None) };
        let commit = resolve_upgrade_commit(&repo, &id, &ref_kind)?;
        if let resolver::RefKind::Tag(tag) = &ref_kind
            && !switching_tags && commit != locked
        {
            anyhow::bail!(
                "Tag {tag} for {id} points to {commit}, which differs from the locked commit {locked}. Review the change and set commit to the trusted ID in pez.toml before upgrading."
            );
        }
        if preview && commit != locked {
            git::checkout_commit(&repo, &commit)?;
        }
        Ok::<_, anyhow::Error>((repo, commit, ref_kind, temporary))
    })
    .await??;
    if commit == installed.commit_sha {
        info!(
            "{} {} Plugin {} is already up to date.",
            Emoji("🚀 ", ""),
            utils::label_info(),
            plugin_repo
        );
        if installed.selector.as_ref() == Some(&selector)
            || (installed.selector.is_none() && selector == resolver::RefKind::None)
        {
            Outcome::Unchanged("up_to_date").record(plugin_repo, "upgrade");
            return Ok(None);
        }
    }
    Ok(Some(Upgrade {
        installed,
        checkout: Some(GitUpdate {
            repo,
            commit,
            selector,
            _temporary: temporary,
        }),
    }))
}

pub(super) async fn apply_planned(
    expected: &[(PluginRepo, String)],
    config: &Config,
    lock: &mut LockFile,
    lock_path: &Path,
) -> anyhow::Result<()> {
    let installed = lock.clone();
    for (repo, commit) in expected {
        let upgrade = prepare_upgrade(repo, config, &installed, false, true)
            .await?
            .with_context(|| format!("Plan changed for {repo}. Preview again"))?;
        if let Some(git) = &upgrade.checkout {
            anyhow::ensure!(
                &git.commit == commit,
                "Revision changed for {repo}. Preview again"
            );
        }
        apply_upgrade(upgrade, lock, lock_path)?;
    }
    Ok(())
}

fn apply_upgrade(
    upgrade: Upgrade<'_>,
    lock_file: &mut LockFile,
    lock_path: &Path,
) -> anyhow::Result<()> {
    let mut updated = upgrade.candidate();
    let installed = upgrade.installed;
    if upgrade.selector_only() {
        let mut next = lock_file.clone();
        let entry = next
            .plugins
            .iter_mut()
            .find(|p| p.repo == installed.repo)
            .context("Missing lock entry during selector update")?;
        entry.selector = updated.selector;
        entry.metadata.pinned_from = None;
        next.save(lock_path)?;
        *lock_file = next;
        return Ok(());
    }
    let config_dir = utils::load_fish_config_dir()?;
    let repo_path = upgrade.source_dir()?;
    lock_file.check_files_before_change(installed, &config_dir)?;
    let recovery = crate::recovery::Recovery::begin(lock_path, "upgrade")?;
    let staged = utils::stage_files_for_removal(&recovery, &installed.resolve_paths(&config_dir))?;
    for path in staged.removed_paths() {
        info!("   - {}", path.display());
    }

    let mut next = lock_file.clone();
    let result = (|| {
        if let Some(git) = &upgrade.checkout {
            recovery.record("checkout", repo_path, None)?;
            git::checkout_commit(&git.repo, &updated.commit_sha).with_context(|| {
                format!(
                    "Failed to check out {} for {}",
                    updated.commit_sha, updated.repo
                )
            })?;
        }
        let mut plan = crate::copy::CopyPlan::new(&config_dir, lock_file);
        updated.files = plan.add(repo_path, &updated)?;
        anyhow::ensure!(
            upgrade.checkout.is_some() || !updated.files.is_empty(),
            "Local plugin no longer has installable files"
        );
        let copied = plan.apply(&recovery)?;
        copied.record(&config_dir, &mut updated)?;
        next.upsert_plugin_by_repo(updated.clone())?;
        recovery.record("save-lock", lock_path, None)?;
        next.save(lock_path)?;
        recovery.state_saved(lock_path);
        copied.commit();
        Ok::<_, anyhow::Error>(())
    })();
    if let Err(err) = result {
        if let Some(git) = &upgrade.checkout
            && let Err(restore_err) = git::checkout_commit(&git.repo, &installed.commit_sha)
        {
            warn!(
                "Failed to restore repo checkout for {} to {} after failed upgrade: {:?}",
                installed.repo, installed.commit_sha, restore_err
            );
        }
        return Err(err);
    }

    *lock_file = next;
    staged.commit();
    super::activate::report_changed(&updated.repo);
    for file in updated.files.iter().filter(|f| f.dir == TargetDir::ConfD) {
        if let Err(e) =
            utils::emit_event(&file.name, &utils::Event::Update, &updated.event_argument())
        {
            error!("Failed to emit event for {}: {:?}", file.name, e);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;
    use crate::lock_file::{self, LockFile, PluginFile};
    use crate::tests_support::env::TestEnvironmentSetup;
    use crate::tests_support::log::capture_logs;
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    fn upgrade_plugin(repo: &PluginRepo) -> anyhow::Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .build()?
            .block_on(run(&UpgradeArgs {
                include_local: false,
                preview: Default::default(),
                plugins: Some(vec![repo.clone()]),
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

    fn commit_paths(repo: &git2::Repository, paths: &[&str], message: &str) -> String {
        let mut index = repo.index().unwrap();
        let workdir = repo.workdir().map(|p| p.to_path_buf());
        for path in paths {
            let rel = Path::new(path);
            let exists = workdir
                .as_ref()
                .map(|wd| wd.join(rel).exists())
                .unwrap_or(true);
            if exists {
                index.add_path(rel).unwrap();
            } else {
                let _ = index.remove_path(rel);
            }
        }
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let sig = git2::Signature::now("tester", "tester@example.com").unwrap();
        let parent = repo
            .find_reference("refs/heads/main")
            .ok()
            .and_then(|head| head.target())
            .and_then(|oid| repo.find_commit(oid).ok())
            .or_else(|| {
                repo.head()
                    .ok()
                    .and_then(|head| head.target())
                    .and_then(|oid| repo.find_commit(oid).ok())
            });
        let commit_id = match parent {
            Some(ref parent) => repo
                .commit(
                    Some("refs/heads/main"),
                    &sig,
                    &sig,
                    message,
                    &tree,
                    &[parent],
                )
                .unwrap(),
            None => repo
                .commit(Some("refs/heads/main"), &sig, &sig, message, &tree, &[])
                .unwrap(),
        };
        commit_id.to_string()
    }

    fn push_origin_refs(repo: &git2::Repository, refs: &[&str]) {
        let mut remote = repo.find_remote("origin").unwrap();
        remote
            .connect(git2::Direction::Push)
            .and_then(|_| remote.push(refs, None))
            .unwrap();
    }

    fn push_origin(repo: &git2::Repository) {
        push_origin_refs(repo, &["refs/heads/main:refs/heads/main"]);
    }

    fn init_origin_with_two_commits() -> (tempfile::TempDir, PathBuf, String, String) {
        let tmp = tempfile::tempdir().unwrap();
        let origin_path = tmp.path().join("owner/upgrade.git");
        let workdir_path = tmp.path().join("work");
        let origin = git2::Repository::init_bare(&origin_path).unwrap();
        let work = git2::Repository::init(&workdir_path).unwrap();

        std::fs::create_dir_all(workdir_path.join(TargetDir::ConfD.as_str())).unwrap();
        std::fs::create_dir_all(workdir_path.join(TargetDir::Functions.as_str())).unwrap();
        std::fs::write(
            workdir_path
                .join(TargetDir::ConfD.as_str())
                .join("alpha.fish"),
            "echo one\n",
        )
        .unwrap();
        std::fs::write(
            workdir_path
                .join(TargetDir::Functions.as_str())
                .join("beta.fish"),
            "echo beta\n",
        )
        .unwrap();

        let first = commit_paths(
            &work,
            &["conf.d/alpha.fish", "functions/beta.fish"],
            "first commit",
        );
        work.remote("origin", origin_path.to_str().unwrap())
            .unwrap();
        let first_commit = work
            .find_commit(git2::Oid::from_str(&first).unwrap())
            .unwrap();
        work.branch("pinned", &first_commit, false).unwrap();
        push_origin_refs(
            &work,
            &[
                "refs/heads/main:refs/heads/main",
                "refs/heads/pinned:refs/heads/pinned",
            ],
        );
        origin.set_head("refs/heads/main").unwrap();

        std::fs::write(
            workdir_path
                .join(TargetDir::ConfD.as_str())
                .join("alpha.fish"),
            "echo two\n",
        )
        .unwrap();
        std::fs::remove_file(
            workdir_path
                .join(TargetDir::Functions.as_str())
                .join("beta.fish"),
        )
        .unwrap();
        let second = commit_paths(
            &work,
            &["conf.d/alpha.fish", "functions/beta.fish"],
            "second commit",
        );
        push_origin(&work);
        origin.set_head("refs/heads/main").unwrap();

        (tmp, origin_path, first, second)
    }

    struct UpgradeFixture {
        _origin_tmp: tempfile::TempDir,
        env: TestEnvironmentSetup,
        repo: PluginRepo,
        source: String,
        first_commit: String,
        second_commit: String,
    }

    impl UpgradeFixture {
        fn new(include_in_config: bool) -> Self {
            let (origin_tmp, origin_path, first, second) = init_origin_with_two_commits();
            let mut env = TestEnvironmentSetup::new();
            let repo = PluginRepo {
                host: None,
                owner: "owner".into(),
                repo: "upgrade".into(),
            };
            let repo_path = env.data_dir.join(repo.cache_path());
            let source = url::Url::from_file_path(&origin_path).unwrap().to_string();
            let cache = crate::git::clone_repository(&source, &repo_path).unwrap();
            crate::git::checkout_commit(&cache, &first).unwrap();

            let config = if include_in_config {
                config::Config {
                    plugins: Some(vec![config::PluginSpec {
                        name: None,
                        source: config::PluginSource::Url {
                            url: source.clone(),
                            subdir: None,
                            version: None,
                            branch: None,
                            tag: None,
                            commit: None,
                            include_prereleases: None,
                        },
                    }]),
                }
            } else {
                config::Config { plugins: None }
            };
            env.setup_config(config);

            env.setup_lock_file(LockFile {
                version: 1,
                plugins: vec![crate::lock_file::Plugin {
                    name: "upgrade".into(),
                    repo: repo.clone(),
                    source: source.clone(),
                    commit_sha: first.clone(),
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

            Self {
                _origin_tmp: origin_tmp,
                env,
                repo,
                source,
                first_commit: first,
                second_commit: second,
            }
        }
    }

    #[test]
    fn test_upgrade_logs_already_up_to_date() {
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

        // Local origin + work repo with one commit on main
        let tmp = tempfile::tempdir().unwrap();
        let origin_path = tmp.path().join("owner/pkg.git");
        let workdir_path = tmp.path().join("work");
        let origin = git2::Repository::init_bare(&origin_path).unwrap();
        let work = git2::Repository::init(&workdir_path).unwrap();
        {
            let mut cfg = work.config().unwrap();
            cfg.set_str("user.name", "tester").unwrap();
            cfg.set_str("user.email", "tester@example.com").unwrap();
        }
        std::fs::create_dir_all(&workdir_path).unwrap();
        std::fs::write(workdir_path.join("README.md"), "hello").unwrap();
        let mut index = work.index().unwrap();
        index.add_path(std::path::Path::new("README.md")).unwrap();
        let tree_oid = index.write_tree().unwrap();
        let tree = work.find_tree(tree_oid).unwrap();
        let sig = work.signature().unwrap();
        let commit_oid = work
            .commit(Some("refs/heads/main"), &sig, &sig, "init", &tree, &[])
            .unwrap();
        work.remote("origin", origin_path.to_str().unwrap())
            .unwrap();
        {
            let mut remote = work.find_remote("origin").unwrap();
            remote
                .connect(git2::Direction::Push)
                .and_then(|_| remote.push(&["refs/heads/main:refs/heads/main"], None))
                .unwrap();
        }
        origin.set_head("refs/heads/main").unwrap();

        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "pkg".into(),
        };
        let repo_path = env.data_dir.join(repo.cache_path());
        let source = url::Url::from_file_path(&origin_path).unwrap().to_string();
        crate::git::clone_repository(&source, &repo_path).unwrap();

        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![crate::lock_file::Plugin {
                name: "pkg".into(),
                repo: repo.clone(),
                source: source.clone(),
                commit_sha: commit_oid.to_string(),
                selector: None,
                metadata: Default::default(),
                files: vec![PluginFile {
                    sha256: None,
                    dir: TargetDir::Functions,
                    name: "hello.fish".into(),
                }],
            }],
        });
        env.setup_config(config::Config {
            plugins: Some(vec![config::PluginSpec {
                name: None,
                source: config::PluginSource::Url {
                    url: source.clone(),
                    subdir: None,
                    version: None,
                    branch: None,
                    tag: None,
                    commit: None,
                    include_prereleases: None,
                },
            }]),
        });

        let (logs, res) = capture_logs(|| upgrade_plugin(&repo));
        assert!(res.is_ok());
        let joined = logs.join("\n");
        assert!(joined.contains("Plugin owner/pkg is already up to date."));
        assert!(joined.contains("[Info]"));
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
    fn upgrade_plugin_uses_pinned_selection_for_repo() {
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        crate::utils::clear_cli_jobs_override_for_tests();
        let mut fixture = UpgradeFixture::new(false);
        let _override = EnvOverride::new(&[
            "PEZ_SUPPRESS_EMIT",
            "__fish_config_dir",
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
        ]);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
            std::env::set_var("__fish_config_dir", &fixture.env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &fixture.env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &fixture.env.data_dir);
        }

        fixture.env.setup_config(config::Config {
            plugins: Some(vec![config::PluginSpec {
                name: None,
                source: config::PluginSource::Url {
                    url: fixture.source.clone(),
                    subdir: None,
                    version: None,
                    branch: Some("pinned".into()),
                    tag: None,
                    commit: None,
                    include_prereleases: None,
                },
            }]),
        });

        upgrade_plugin(&fixture.repo).expect("upgrade should succeed");

        let lock = lock_file::load(&fixture.env.lock_file_path).unwrap();
        let updated = lock.get_plugin_by_repo(&fixture.repo).unwrap();
        assert_eq!(updated.commit_sha, fixture.first_commit);
    }

    #[test]
    fn upgrade_plugin_fails_when_explicit_selector_is_unresolved() {
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        crate::utils::clear_cli_jobs_override_for_tests();
        let mut fixture = UpgradeFixture::new(false);
        let _override = EnvOverride::new(&[
            "PEZ_SUPPRESS_EMIT",
            "__fish_config_dir",
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
        ]);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
            std::env::set_var("__fish_config_dir", &fixture.env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &fixture.env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &fixture.env.data_dir);
        }

        fixture.env.setup_config(config::Config {
            plugins: Some(vec![config::PluginSpec {
                name: None,
                source: config::PluginSource::Url {
                    url: fixture.source.clone(),
                    subdir: None,
                    version: None,
                    branch: Some("missing-branch".into()),
                    tag: None,
                    commit: None,
                    include_prereleases: None,
                },
            }]),
        });

        let err = upgrade_plugin(&fixture.repo).expect_err("upgrade should fail");
        let err_text = format!("{:#}", err);
        assert!(err_text.contains("missing-branch"), "{err_text}");

        let lock = lock_file::load(&fixture.env.lock_file_path).unwrap();
        let updated = lock.get_plugin_by_repo(&fixture.repo).unwrap();
        assert_eq!(updated.commit_sha, fixture.first_commit);
    }

    #[test]
    fn upgrade_plugin_updates_repo_checkout_and_files() {
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        crate::utils::clear_cli_jobs_override_for_tests();
        let fixture = UpgradeFixture::new(false);
        let _override = EnvOverride::new(&[
            "PEZ_SUPPRESS_EMIT",
            "__fish_config_dir",
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
        ]);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
            std::env::set_var("__fish_config_dir", &fixture.env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &fixture.env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &fixture.env.data_dir);
        }

        fixture.env.setup_fish_config();

        let repo_path = fixture.env.data_dir.join(fixture.repo.as_str());
        let repo = git2::Repository::open(&repo_path).unwrap();
        crate::git::checkout_commit(&repo, &fixture.first_commit).unwrap();

        upgrade_plugin(&fixture.repo).expect("upgrade should succeed");

        let alpha_path = fixture
            .env
            .fish_config_dir
            .join(TargetDir::ConfD.as_str())
            .join("alpha.fish");
        let alpha_contents = std::fs::read_to_string(alpha_path).unwrap();
        assert_eq!(alpha_contents, "echo two\n");

        let beta_path = fixture
            .env
            .fish_config_dir
            .join(TargetDir::Functions.as_str())
            .join("beta.fish");
        assert!(!beta_path.exists());
    }

    #[test]
    fn upgrade_plugin_preserves_lock_when_old_file_removal_fails() {
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        crate::utils::clear_cli_jobs_override_for_tests();
        let fixture = UpgradeFixture::new(false);
        let _override = EnvOverride::new(&[
            "PEZ_SUPPRESS_EMIT",
            "__fish_config_dir",
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
        ]);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
            std::env::set_var("__fish_config_dir", &fixture.env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &fixture.env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &fixture.env.data_dir);
        }

        fixture.env.setup_fish_config();
        let alpha_path = fixture
            .env
            .fish_config_dir
            .join(TargetDir::ConfD.as_str())
            .join("alpha.fish");
        assert!(alpha_path.exists());
        let beta_path = fixture
            .env
            .fish_config_dir
            .join(TargetDir::Functions.as_str())
            .join("beta.fish");
        let functions_dir = beta_path.parent().unwrap();
        let original_perms = std::fs::metadata(functions_dir).unwrap().permissions();
        let mut read_only_perms = original_perms.clone();
        read_only_perms.set_mode(0o500);
        std::fs::set_permissions(functions_dir, read_only_perms).unwrap();

        let repo_path = fixture.env.data_dir.join(fixture.repo.as_str());
        let repo = git2::Repository::open(&repo_path).unwrap();
        crate::git::checkout_commit(&repo, &fixture.first_commit).unwrap();

        let err =
            upgrade_plugin(&fixture.repo).expect_err("file removal failure should abort upgrade");
        std::fs::set_permissions(functions_dir, original_perms).unwrap();
        let err_text = format!("{:#}", err);
        assert!(err_text.contains("Failed to remove"), "{err_text}");

        let saved_lock = lock_file::load(&fixture.env.lock_file_path).unwrap();
        let saved_plugin = saved_lock.get_plugin_by_repo(&fixture.repo).unwrap();
        assert_eq!(saved_plugin.commit_sha, fixture.first_commit);
        assert!(
            saved_plugin
                .files
                .iter()
                .any(|file| file.dir == TargetDir::Functions && file.name == "beta.fish")
        );
        assert!(
            alpha_path.exists(),
            "earlier removable files should remain when another file is rejected"
        );
        assert!(beta_path.is_file());
        assert_eq!(
            crate::git::get_latest_commit_sha(&repo).unwrap(),
            fixture.first_commit,
            "repo checkout should not advance when old file removal is rejected"
        );
    }

    #[test]
    fn upgrade_plugin_rolls_back_when_lock_upsert_fails() {
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        crate::utils::clear_cli_jobs_override_for_tests();
        let mut fixture = UpgradeFixture::new(false);
        let _override = EnvOverride::new(&[
            "PEZ_SUPPRESS_EMIT",
            "__fish_config_dir",
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
        ]);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
            std::env::set_var("__fish_config_dir", &fixture.env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &fixture.env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &fixture.env.data_dir);
        }

        let conflict_repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "conflict".into(),
        };
        let mut lock = lock_file::load(&fixture.env.lock_file_path).unwrap();
        lock.plugins.push(crate::lock_file::Plugin {
            name: "upgrade".into(),
            repo: conflict_repo.clone(),
            source: "https://example.com/owner/conflict".into(),
            commit_sha: fixture.first_commit.clone(),
            selector: None,
            metadata: Default::default(),
            files: vec![],
        });
        fixture.env.setup_lock_file(lock);
        fixture.env.setup_fish_config();

        let repo_path = fixture.env.data_dir.join(fixture.repo.as_str());
        let repo = git2::Repository::open(&repo_path).unwrap();
        crate::git::checkout_commit(&repo, &fixture.first_commit).unwrap();

        let err = upgrade_plugin(&fixture.repo).expect_err("lock upsert failure should abort");
        let err_text = format!("{:#}", err);
        assert!(err_text.contains("Plugin already exists"), "{err_text}");

        let saved_lock = lock_file::load(&fixture.env.lock_file_path).unwrap();
        let saved_plugin = saved_lock.get_plugin_by_repo(&fixture.repo).unwrap();
        assert_eq!(saved_plugin.commit_sha, fixture.first_commit);
        assert!(
            saved_lock
                .plugins
                .iter()
                .any(|plugin| plugin.repo == conflict_repo && plugin.name == "upgrade")
        );

        let alpha_path = fixture
            .env
            .fish_config_dir
            .join(TargetDir::ConfD.as_str())
            .join("alpha.fish");
        let beta_path = fixture
            .env
            .fish_config_dir
            .join(TargetDir::Functions.as_str())
            .join("beta.fish");
        assert_eq!(std::fs::read_to_string(alpha_path).unwrap(), "");
        assert!(beta_path.is_file());
        assert_eq!(
            crate::git::get_latest_commit_sha(&repo).unwrap(),
            fixture.first_commit,
            "repo checkout should be restored when lock upsert fails"
        );
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test(flavor = "multi_thread")]
    async fn run_upgrades_selected_plugins_and_emits_events() {
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        crate::utils::clear_cli_jobs_override_for_tests();
        let fixture = UpgradeFixture::new(false);
        let _override = EnvOverride::new(&[
            "PATH",
            "PEZ_SUPPRESS_EMIT",
            "__fish_config_dir",
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
            "PEZ_JOBS",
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
            std::env::set_var("__fish_config_dir", &fixture.env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &fixture.env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &fixture.env.data_dir);
            std::env::set_var("PEZ_JOBS", "1");
        }

        let args = UpgradeArgs {
            include_local: false,
            preview: Default::default(),
            plugins: Some(vec![fixture.repo.clone()]),
        };
        run(&args).await.expect("run should succeed");

        let cfg = config::load(&fixture.env.config_path).unwrap();
        assert!(
            cfg.plugins
                .unwrap_or_default()
                .iter()
                .any(|p| p.get_plugin_repo().ok().as_ref() == Some(&fixture.repo))
        );

        let lock = lock_file::load(&fixture.env.lock_file_path).unwrap();
        let updated = lock.get_plugin_by_repo(&fixture.repo).unwrap();
        assert_eq!(updated.commit_sha, fixture.second_commit);

        let log_contents = std::fs::read_to_string(&log_path).unwrap_or_default();
        assert!(log_contents.contains("alpha_update"));
        assert!(!log_contents.contains("beta_update"));
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test(flavor = "multi_thread")]
    async fn run_upgrades_all_plugins() {
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        crate::utils::clear_cli_jobs_override_for_tests();
        let fixture = UpgradeFixture::new(true);
        let _override = EnvOverride::new(&[
            "PEZ_SUPPRESS_EMIT",
            "__fish_config_dir",
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
            "PEZ_JOBS",
        ]);
        unsafe {
            std::env::set_var("PEZ_SUPPRESS_EMIT", "1");
            std::env::set_var("__fish_config_dir", &fixture.env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &fixture.env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &fixture.env.data_dir);
            std::env::set_var("PEZ_JOBS", "1");
        }

        let args = UpgradeArgs {
            include_local: false,
            preview: Default::default(),
            plugins: None,
        };
        run(&args).await.expect("run should succeed");

        let lock = lock_file::load(&fixture.env.lock_file_path).unwrap();
        let updated = lock.get_plugin_by_repo(&fixture.repo).unwrap();
        assert_eq!(updated.commit_sha, fixture.second_commit);
    }
}
