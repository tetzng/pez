pub(crate) mod outdated;

use crate::models::displayed_source;
use crate::{cli, config, git, lock_file::Plugin, resolver, utils};
use anyhow::Context;
use std::io::Write;

use console::Emoji;
use serde_json::json;
use tabled::{Table, Tabled};
use tracing::info;

#[derive(Debug, Tabled)]
struct PluginRow {
    name: String,
    repo: String,
    source: String,
    selector: String,
    commit: String,
}

#[derive(Debug, Tabled)]
struct PluginOutdatedRow {
    name: String,
    repo: String,
    source: String,
    current: String,
    latest: String,
}

struct OutdatedPlugin {
    plugin: Plugin,
    latest: String,
}

pub(crate) fn run(args: &cli::ListArgs) -> anyhow::Result<String> {
    let mut stdout = std::io::stdout();
    run_with_writer(args, &mut stdout)
}

fn run_with_writer<W: Write>(args: &cli::ListArgs, writer: &mut W) -> anyhow::Result<String> {
    let (lock_file, _) = utils::load_optional_lock_file()?;
    let mut plugins = lock_file.map(|lock| lock.plugins).unwrap_or_default();
    let installed = !plugins.is_empty();
    match args.filter {
        Some(cli::ListFilter::Local) => plugins.retain(|p| git::is_local_source(&p.source)),
        Some(cli::ListFilter::Remote | cli::ListFilter::Unpinned) => {
            plugins.retain(|p| !git::is_local_source(&p.source))
        }
        Some(cli::ListFilter::All) | None => {}
    }
    let unpinned = matches!(args.filter, Some(cli::ListFilter::Unpinned));
    let config = if plugins.is_empty() {
        None
    } else if args.outdated || unpinned {
        utils::load_optional_config()?.0
    } else {
        utils::load_config().ok().map(|(c, _)| c)
    };
    if unpinned {
        plugins.retain(|p| !has_full_pin(p, config.as_ref()));
    }
    let format = args.format.as_ref().unwrap_or(&cli::ListFormat::Plain);
    let output = if plugins.is_empty() {
        if matches!(format, cli::ListFormat::Json) {
            "[]".to_string()
        } else {
            if installed {
                info!("No plugins match the filter.");
            } else {
                info!("No plugins installed!");
            }
            return Ok(String::new());
        }
    } else {
        match (args.outdated, format) {
            (true, cli::ListFormat::Table) => list_outdated_table(&plugins, config.as_ref())?,
            (true, cli::ListFormat::Json) => list_outdated_json(&plugins, config.as_ref())?,
            (true, cli::ListFormat::Plain) => list_outdated(&plugins, config.as_ref())?,
            (false, cli::ListFormat::Table) => list_table(&plugins, config.as_ref()),
            (false, cli::ListFormat::Json) => list_json(&plugins, config.as_ref())?,
            (false, cli::ListFormat::Plain) => list(&plugins),
        }
    };

    writer.write_all(output.as_bytes())?;
    Ok(output)
}

fn has_full_pin(plugin: &Plugin, config: Option<&config::Config>) -> bool {
    let Some(spec) = config
        .and_then(|cfg| cfg.plugins.as_ref())
        .and_then(|specs| {
            specs
                .iter()
                .find(|spec| spec.get_plugin_repo().as_ref().ok() == Some(&plugin.repo))
        })
    else {
        return false;
    };
    let (Ok(target), Ok(name)) = (spec.to_resolved(), spec.get_name()) else {
        return false;
    };
    matches!(&target.ref_kind, resolver::RefKind::Commit(sha) if sha.len() == 40)
        && plugin.check_target(&target, &name).is_ok()
}

fn list(plugins: &[Plugin]) -> String {
    render_plugins_plain(plugins)
}

fn render_plugins_plain(plugins: &[Plugin]) -> String {
    let mut output = String::new();
    for plugin in plugins {
        output.push_str(&plugin.repo.as_str());
        output.push('\n');
    }
    output
}

fn list_table(plugins: &[Plugin], config: Option<&crate::config::Config>) -> String {
    fn short7(s: &str) -> String {
        s.chars().take(7).collect()
    }
    fn selector_of(
        cfg: Option<&crate::config::Config>,
        repo: &crate::models::PluginRepo,
    ) -> String {
        let cfg = match cfg {
            Some(c) => c,
            None => return "-".into(),
        };
        let spec = match cfg.plugins.as_ref().and_then(|ps| {
            ps.iter()
                .find(|p| p.get_plugin_repo().ok().as_ref() == Some(repo))
        }) {
            Some(s) => s,
            None => return "-".into(),
        };
        match &spec.source {
            crate::config::PluginSource::Repo {
                version,
                branch,
                tag,
                commit,
                ..
            }
            | crate::config::PluginSource::Url {
                version,
                branch,
                tag,
                commit,
                ..
            } => {
                if let Some(c) = commit {
                    return format!("commit:{}", c);
                }
                if let Some(b) = branch {
                    return format!("branch:{}", b);
                }
                if let Some(t) = tag {
                    return format!("tag:{}", t);
                }
                if let Some(v) = version {
                    return format!("version:{}", v);
                }
                "-".into()
            }
            crate::config::PluginSource::Path { .. } => "local".into(),
        }
    }
    let plugin_rows = plugins
        .iter()
        .map(|p| PluginRow {
            name: p.get_name(),
            repo: p.repo.as_str().clone(),
            source: displayed_source(&p.source).to_owned(),
            selector: selector_of(config, &p.repo),
            commit: short7(&p.commit_sha),
        })
        .collect::<Vec<PluginRow>>();
    let table = Table::new(&plugin_rows);
    table.to_string()
}

fn list_outdated(plugins: &[Plugin], config: Option<&config::Config>) -> anyhow::Result<String> {
    let outdated_plugins = get_outdated_plugins(plugins, config)?;
    if outdated_plugins.is_empty() {
        info!("{}All plugins are up to date!", Emoji("🎉 ", ""));
        return Ok(String::new());
    }
    let plugins_only: Vec<Plugin> = outdated_plugins
        .into_iter()
        .map(|entry| entry.plugin)
        .collect();
    Ok(render_plugins_plain(&plugins_only))
}

fn get_outdated_plugins(
    plugins: &[Plugin],
    config: Option<&config::Config>,
) -> anyhow::Result<Vec<OutdatedPlugin>> {
    let data_dir = utils::load_pez_data_dir()?;
    let mut outdated_plugins: Vec<OutdatedPlugin> = Vec::new();

    for plugin in plugins {
        if git::is_local_source(&plugin.source) {
            continue;
        }

        let target = config
            .map(|cfg| cfg.target_for(&plugin.repo))
            .transpose()?
            .flatten();
        if target.as_ref().is_some_and(|t| t.is_local) {
            continue;
        }
        let selection = resolver::selection_from_ref_kind(selected_ref(plugin, target.as_ref()));
        crate::models::check_remote_url(&plugin.source)?;
        let repo = git::open_cache(&data_dir, plugin).map_err(|status| {
            anyhow::anyhow!("Cannot open cache for {} ({})", plugin.repo, status.label())
        })?;
        let latest = git::resolve_selection(&repo, &selection).with_context(|| {
            format!(
                "Cannot resolve {} for {}",
                describe_selection(&selection),
                plugin.repo
            )
        })?;

        if plugin.commit_sha != latest {
            outdated_plugins.push(OutdatedPlugin {
                plugin: plugin.clone(),
                latest,
            });
        }
    }

    Ok(outdated_plugins)
}

fn list_outdated_table(
    plugins: &[Plugin],
    config: Option<&config::Config>,
) -> anyhow::Result<String> {
    fn short7(s: &str) -> String {
        s.chars().take(7).collect()
    }
    let outdated_plugins = get_outdated_plugins(plugins, config)?;
    if outdated_plugins.is_empty() {
        info!("{}All plugins are up to date!", Emoji("🎉 ", ""));
        return Ok(String::new());
    }

    let plugin_rows = outdated_plugins
        .iter()
        .map(|entry| PluginOutdatedRow {
            name: entry.plugin.get_name(),
            repo: entry.plugin.repo.as_str().clone(),
            source: displayed_source(&entry.plugin.source).to_owned(),
            current: short7(&entry.plugin.commit_sha),
            latest: short7(&entry.latest),
        })
        .collect::<Vec<PluginOutdatedRow>>();
    let table = Table::new(&plugin_rows);
    Ok(table.to_string())
}

fn list_json(plugins: &[Plugin], config: Option<&crate::config::Config>) -> anyhow::Result<String> {
    fn selector_of(
        cfg: Option<&crate::config::Config>,
        repo: &crate::models::PluginRepo,
    ) -> Option<String> {
        let cfg = cfg?;
        let spec = cfg.plugins.as_ref().and_then(|ps| {
            ps.iter()
                .find(|p| p.get_plugin_repo().ok().as_ref() == Some(repo))
        })?;
        match &spec.source {
            crate::config::PluginSource::Repo {
                version,
                branch,
                tag,
                commit,
                ..
            }
            | crate::config::PluginSource::Url {
                version,
                branch,
                tag,
                commit,
                ..
            } => {
                if let Some(c) = commit {
                    return Some(format!("commit:{}", c));
                }
                if let Some(b) = branch {
                    return Some(format!("branch:{}", b));
                }
                if let Some(t) = tag {
                    return Some(format!("tag:{}", t));
                }
                if let Some(v) = version {
                    return Some(format!("version:{}", v));
                }
                None
            }
            crate::config::PluginSource::Path { .. } => Some("local".into()),
        }
    }
    let value = json!(
        plugins
            .iter()
            .map(|p| json!({
                "name": p.get_name(),
                "repo": p.repo.as_str(),
                "source": displayed_source(&p.source),
                "selector": selector_of(config, &p.repo),
                "commit": p.commit_sha,
            }))
            .collect::<Vec<_>>()
    );
    Ok(serde_json::to_string_pretty(&value)?)
}

fn list_outdated_json(
    plugins: &[Plugin],
    config: Option<&config::Config>,
) -> anyhow::Result<String> {
    let outdated_plugins = get_outdated_plugins(plugins, config)?;
    let value = json!(
        outdated_plugins
            .iter()
            .map(|entry| {
                json!({
                    "name": entry.plugin.get_name(),
                    "repo": entry.plugin.repo.as_str(),
                    "source": displayed_source(&entry.plugin.source),
                    "current": entry.plugin.commit_sha,
                    "latest": entry.latest,
                })
            })
            .collect::<Vec<_>>()
    );
    Ok(serde_json::to_string_pretty(&value)?)
}

fn selected_ref<'a>(
    plugin: &'a Plugin,
    target: Option<&'a crate::models::ResolvedInstallTarget>,
) -> &'a resolver::RefKind {
    target
        .map(|target| &target.ref_kind)
        .or(plugin.selector.as_ref())
        .unwrap_or(&resolver::RefKind::None)
}

pub(super) fn describe_selection(selection: &resolver::Selection) -> String {
    match selection {
        resolver::Selection::DefaultHead => "origin/HEAD".to_string(),
        resolver::Selection::Latest => "latest".to_string(),
        resolver::Selection::Branch(name) => format!("branch:{name}"),
        resolver::Selection::Tag(name) => format!("tag:{name}"),
        resolver::Selection::Commit(sha) => format!("commit:{sha}"),
        resolver::Selection::Version(version) => format!("version:{version}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{self, PluginSpec};
    use crate::lock_file::{LockFile, Plugin};
    use crate::models::PluginRepo;
    use crate::tests_support::env::TestEnvironmentSetup;
    use crate::tests_support::log::env_lock;
    use git2::Direction;
    use std::path::Path;

    #[test]
    fn test_display_plugins() {
        let plugins = vec![
            Plugin {
                name: "name".to_string(),
                repo: PluginRepo {
                    host: None,
                    owner: "owner".to_string(),
                    repo: "repo".to_string(),
                },
                source: "source".to_string(),
                commit_sha: "commit_sha".to_string(),
                selector: None,
                metadata: Default::default(),
                files: vec![],
            },
            Plugin {
                name: "name2".to_string(),
                repo: PluginRepo {
                    host: None,
                    owner: "owner".to_string(),
                    repo: "repo2".to_string(),
                },
                source: "source2".to_string(),
                commit_sha: "commit_sha2".to_string(),
                selector: None,
                metadata: Default::default(),
                files: vec![],
            },
        ];

        let output = render_plugins_plain(&plugins);
        assert_eq!(output, "owner/repo\nowner/repo2\n");
    }

    #[test]
    fn list_run_filters_remote_sources() {
        let mut env = TestEnvironmentSetup::new();
        let (_remote_repo, _local_repo) = setup_list_env(&mut env);
        let args = cli::ListArgs {
            format: Some(cli::ListFormat::Plain),
            outdated: false,
            filter: Some(cli::ListFilter::Remote),
        };

        let output = with_env(&env, || run(&args).unwrap());
        assert!(output.contains("owner/remote"));
        assert!(!output.contains("owner/local"));
    }

    #[test]
    fn list_run_writes_output() {
        let mut env = TestEnvironmentSetup::new();
        setup_list_env(&mut env);
        let args = cli::ListArgs {
            format: Some(cli::ListFormat::Plain),
            outdated: false,
            filter: Some(cli::ListFilter::Remote),
        };

        let mut buffer = Vec::new();
        let output = with_env(&env, || run_with_writer(&args, &mut buffer).unwrap());
        let printed = String::from_utf8(buffer).unwrap();
        assert_eq!(printed, output);
        assert!(!printed.is_empty());
    }

    #[test]
    fn list_table_includes_selector_and_short_commit() {
        let mut env = TestEnvironmentSetup::new();
        setup_list_env(&mut env);
        let args = cli::ListArgs {
            format: Some(cli::ListFormat::Table),
            outdated: false,
            filter: None,
        };

        let output = with_env(&env, || run(&args).unwrap());
        assert!(output.contains("branch:main"));
        assert!(output.contains("abcdefg"));
    }

    #[test]
    fn list_json_includes_selector() {
        let mut env = TestEnvironmentSetup::new();
        let (remote_repo, _local_repo) = setup_list_env(&mut env);
        let args = cli::ListArgs {
            format: Some(cli::ListFormat::Json),
            outdated: false,
            filter: None,
        };

        let output = with_env(&env, || run(&args).unwrap());
        let remote = remote_repo.as_str();
        let value: serde_json::Value = serde_json::from_str(output.trim()).unwrap();
        let plugin = value
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["repo"].as_str() == Some(remote.as_str()))
            .expect("remote plugin missing");
        assert_eq!(plugin["selector"].as_str(), Some("branch:main"));
    }

    #[test]
    fn list_table_selector_matches_repo() {
        let repo = PluginRepo {
            host: None,
            owner: "owner".to_string(),
            repo: "remote".to_string(),
        };
        let repo_str = repo.as_str();
        let config = config::Config {
            plugins: Some(vec![PluginSpec {
                name: None,
                source: config::PluginSource::Repo {
                    repo: repo.clone(),
                    version: None,
                    branch: Some("main".to_string()),
                    tag: None,
                    commit: None,
                },
            }]),
        };
        let plugins = vec![Plugin {
            name: "remote".to_string(),
            repo: repo.clone(),
            source: repo.default_remote_source(),
            commit_sha: "abcdefghi".to_string(),
            selector: None,
            metadata: Default::default(),
            files: vec![],
        }];

        let output = list_table(&plugins, Some(&config));
        assert!(output.contains("branch:main"));
        assert!(output.contains(repo_str.as_str()));
    }

    #[test]
    fn describe_selection_formats_variants() {
        assert_eq!(
            describe_selection(&resolver::Selection::DefaultHead),
            "origin/HEAD"
        );
        assert_eq!(describe_selection(&resolver::Selection::Latest), "latest");
        assert_eq!(
            describe_selection(&resolver::Selection::Branch("main".into())),
            "branch:main"
        );
        assert_eq!(
            describe_selection(&resolver::Selection::Tag("v1".into())),
            "tag:v1"
        );
        assert_eq!(
            describe_selection(&resolver::Selection::Commit("abc".into())),
            "commit:abc"
        );
        assert_eq!(
            describe_selection(&resolver::Selection::Version("1.2.3".into())),
            "version:1.2.3"
        );
    }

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

    fn with_env<F: FnOnce() -> R, R>(env: &TestEnvironmentSetup, f: F) -> R {
        let _lock = env_lock().lock().unwrap();
        let _guard = EnvOverride::new(&["__fish_config_dir", "PEZ_CONFIG_DIR", "PEZ_DATA_DIR"]);
        unsafe {
            std::env::set_var("__fish_config_dir", &env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &env.data_dir);
        }
        f()
    }

    fn setup_list_env(env: &mut TestEnvironmentSetup) -> (PluginRepo, PluginRepo) {
        let remote_repo = PluginRepo {
            host: None,
            owner: "owner".to_string(),
            repo: "remote".to_string(),
        };
        let local_repo = PluginRepo {
            host: None,
            owner: "owner".to_string(),
            repo: "local".to_string(),
        };
        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![
                Plugin {
                    name: "remote".to_string(),
                    repo: remote_repo.clone(),
                    source: remote_repo.default_remote_source(),
                    commit_sha: "abcdefghi".to_string(),
                    selector: None,
                    metadata: Default::default(),
                    files: vec![],
                },
                Plugin {
                    name: "local".to_string(),
                    repo: local_repo.clone(),
                    source: "/tmp/local".to_string(),
                    commit_sha: "localsha".to_string(),
                    selector: None,
                    metadata: Default::default(),
                    files: vec![],
                },
            ],
        });
        env.setup_config(config::Config {
            plugins: Some(vec![PluginSpec {
                name: None,
                source: config::PluginSource::Repo {
                    repo: remote_repo.clone(),
                    version: None,
                    branch: Some("main".to_string()),
                    tag: None,
                    commit: None,
                },
            }]),
        });
        (remote_repo, local_repo)
    }

    fn clone_into_data_dir(origin: &Path, env: &TestEnvironmentSetup, repo: &PluginRepo) -> String {
        let repo_path = env.data_dir.join(repo.as_str());
        if let Some(parent) = repo_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let remote = format!("file://{}", origin.display());
        crate::git::clone_repository(&remote, &repo_path).unwrap();
        remote
    }

    fn init_remote_with_branch(
        branch: &str,
    ) -> (tempfile::TempDir, std::path::PathBuf, String, String) {
        let tmp = tempfile::tempdir().unwrap();
        let origin_path = tmp.path().join("origin.git");
        let work_path = tmp.path().join("work");
        let origin = git2::Repository::init_bare(&origin_path).unwrap();
        let work = git2::Repository::init(&work_path).unwrap();
        {
            let mut cfg = work.config().unwrap();
            cfg.set_str("user.name", "tester").unwrap();
            cfg.set_str("user.email", "tester@example.com").unwrap();
        }
        std::fs::write(work_path.join("README.md"), "initial").unwrap();
        let mut index = work.index().unwrap();
        index.add_path(Path::new("README.md")).unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = work.find_tree(tree_id).unwrap();
        let sig = work.signature().unwrap();
        let base_commit = work
            .commit(Some("refs/heads/main"), &sig, &sig, "initial", &tree, &[])
            .unwrap();
        work.remote("origin", origin_path.to_str().unwrap())
            .unwrap();
        {
            let mut remote = work.find_remote("origin").unwrap();
            remote.connect(Direction::Push).unwrap();
            remote
                .push(&["refs/heads/main:refs/heads/main"], None)
                .unwrap();
            remote.disconnect().ok();
        }
        origin.set_head("refs/heads/main").unwrap();

        work.branch(branch, &work.find_commit(base_commit).unwrap(), false)
            .unwrap();
        work.set_head(&format!("refs/heads/{branch}")).unwrap();
        work.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
            .unwrap();
        std::fs::write(work_path.join("FEATURE"), "feature branch").unwrap();
        let mut index = work.index().unwrap();
        index.add_path(Path::new("FEATURE")).unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = work.find_tree(tree_id).unwrap();
        let branch_commit = work
            .commit(
                Some("HEAD"),
                &sig,
                &sig,
                "feature commit",
                &tree,
                &[&work.find_commit(base_commit).unwrap()],
            )
            .unwrap();
        {
            let mut remote = work.find_remote("origin").unwrap();
            remote.connect(Direction::Push).unwrap();
            remote
                .push(&[&format!("refs/heads/{branch}:refs/heads/{branch}")], None)
                .unwrap();
            remote.disconnect().ok();
        }

        (
            tmp,
            origin_path,
            base_commit.to_string(),
            branch_commit.to_string(),
        )
    }

    fn init_remote_with_tags() -> (tempfile::TempDir, std::path::PathBuf, String, String) {
        let tmp = tempfile::tempdir().unwrap();
        let origin_path = tmp.path().join("origin.git");
        let work_path = tmp.path().join("work");
        let origin = git2::Repository::init_bare(&origin_path).unwrap();
        let work = git2::Repository::init(&work_path).unwrap();
        {
            let mut cfg = work.config().unwrap();
            cfg.set_str("user.name", "tester").unwrap();
            cfg.set_str("user.email", "tester@example.com").unwrap();
        }
        std::fs::write(work_path.join("README.md"), "initial").unwrap();
        let mut index = work.index().unwrap();
        index.add_path(Path::new("README.md")).unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = work.find_tree(tree_id).unwrap();
        let sig = work.signature().unwrap();
        let v1_commit = work
            .commit(Some("refs/heads/main"), &sig, &sig, "v1.0.0", &tree, &[])
            .unwrap();
        let base_obj = work.find_object(v1_commit, None).unwrap();
        work.tag("v1.0.0", &base_obj, &sig, "", false).unwrap();

        std::fs::write(work_path.join("CHANGELOG.md"), "updates").unwrap();
        let mut index = work.index().unwrap();
        index.add_path(Path::new("CHANGELOG.md")).unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = work.find_tree(tree_id).unwrap();
        let v1_1_commit = work
            .commit(
                Some("refs/heads/main"),
                &sig,
                &sig,
                "v1.1.0",
                &tree,
                &[&work.find_commit(v1_commit).unwrap()],
            )
            .unwrap();
        let latest_obj = work.find_object(v1_1_commit, None).unwrap();
        work.tag("v1.1.0", &latest_obj, &sig, "", false).unwrap();

        work.remote("origin", origin_path.to_str().unwrap())
            .unwrap();
        {
            let mut remote = work.find_remote("origin").unwrap();
            remote.connect(Direction::Push).unwrap();
            remote
                .push(&["refs/heads/main:refs/heads/main"], None)
                .unwrap();
            remote
                .push(
                    &[
                        "refs/tags/v1.0.0:refs/tags/v1.0.0",
                        "refs/tags/v1.1.0:refs/tags/v1.1.0",
                    ],
                    None,
                )
                .unwrap();
            remote.disconnect().ok();
        }
        origin.set_head("refs/heads/main").unwrap();

        (
            tmp,
            origin_path,
            v1_commit.to_string(),
            v1_1_commit.to_string(),
        )
    }

    fn configure_env(env: &TestEnvironmentSetup) -> EnvOverride {
        let guard = EnvOverride::new(&[
            "PEZ_CONFIG_DIR",
            "PEZ_DATA_DIR",
            "__fish_config_dir",
            "PEZ_TARGET_DIR",
            "NO_COLOR",
        ]);
        unsafe {
            std::env::set_var("PEZ_CONFIG_DIR", &env.config_dir);
            std::env::set_var("PEZ_DATA_DIR", &env.data_dir);
            std::env::set_var("__fish_config_dir", &env.fish_config_dir);
            std::env::remove_var("PEZ_TARGET_DIR");
            std::env::set_var("NO_COLOR", "1");
        }
        guard
    }

    #[test]
    fn list_outdated_emits_plain_output() {
        let _lock = env_lock().lock().unwrap();
        let (tmp, origin_path, base_commit, branch_commit) = init_remote_with_branch("feature");
        let env = TestEnvironmentSetup::new();
        let _env_guard = configure_env(&env);

        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "pkg".into(),
        };
        let repo_str = repo.as_str();
        let remote = clone_into_data_dir(&origin_path, &env, &repo);

        let config = config::Config {
            plugins: Some(vec![PluginSpec {
                name: None,
                source: config::PluginSource::Repo {
                    repo: repo.clone(),
                    version: None,
                    branch: Some("feature".into()),
                    tag: None,
                    commit: None,
                },
            }]),
        };

        let plugins = vec![Plugin {
            name: "pkg".into(),
            repo: repo.clone(),
            source: remote,
            commit_sha: base_commit.clone(),
            selector: None,
            metadata: Default::default(),
            files: vec![],
        }];

        let output = list_outdated(&plugins, Some(&config)).unwrap();
        assert_eq!(output, format!("{}\n", repo_str));
        assert_ne!(base_commit, branch_commit);
        drop(tmp);
    }

    #[test]
    fn list_outdated_table_includes_short_commits() {
        let _lock = env_lock().lock().unwrap();
        let (tmp, origin_path, base_commit, branch_commit) = init_remote_with_branch("feature");
        let env = TestEnvironmentSetup::new();
        let _env_guard = configure_env(&env);

        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "pkg".into(),
        };
        let remote = clone_into_data_dir(&origin_path, &env, &repo);

        let config = config::Config {
            plugins: Some(vec![PluginSpec {
                name: None,
                source: config::PluginSource::Repo {
                    repo: repo.clone(),
                    version: None,
                    branch: Some("feature".into()),
                    tag: None,
                    commit: None,
                },
            }]),
        };

        let plugins = vec![Plugin {
            name: "pkg".into(),
            repo: repo.clone(),
            source: remote,
            commit_sha: base_commit.clone(),
            selector: None,
            metadata: Default::default(),
            files: vec![],
        }];

        let output = list_outdated_table(&plugins, Some(&config)).unwrap();
        assert!(output.contains(&base_commit[..7]));
        assert!(output.contains(&branch_commit[..7]));
        drop(tmp);
    }

    #[test]
    fn list_outdated_json_includes_commits() {
        let _lock = env_lock().lock().unwrap();
        let (tmp, origin_path, base_commit, branch_commit) = init_remote_with_branch("feature");
        let env = TestEnvironmentSetup::new();
        let _env_guard = configure_env(&env);

        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "pkg".into(),
        };
        let repo_str = repo.as_str();
        let remote = clone_into_data_dir(&origin_path, &env, &repo);

        let config = config::Config {
            plugins: Some(vec![PluginSpec {
                name: None,
                source: config::PluginSource::Repo {
                    repo: repo.clone(),
                    version: None,
                    branch: Some("feature".into()),
                    tag: None,
                    commit: None,
                },
            }]),
        };

        let plugins = vec![Plugin {
            name: "pkg".into(),
            repo: repo.clone(),
            source: remote,
            commit_sha: base_commit.clone(),
            selector: None,
            metadata: Default::default(),
            files: vec![],
        }];

        let output = list_outdated_json(&plugins, Some(&config)).unwrap();
        let value: serde_json::Value = serde_json::from_str(output.trim()).unwrap();
        let entry = value.as_array().unwrap().first().unwrap();
        assert_eq!(entry["repo"].as_str(), Some(repo_str.as_str()));
        assert_eq!(entry["current"].as_str(), Some(base_commit.as_str()));
        assert_eq!(entry["latest"].as_str(), Some(branch_commit.as_str()));
        drop(tmp);
    }

    #[test]
    fn list_outdated_respects_branch_selector() {
        let _lock = env_lock().lock().unwrap();
        let (tmp, origin_path, base_commit, branch_commit) = init_remote_with_branch("feature");
        let mut env = TestEnvironmentSetup::new();
        let _env_guard = configure_env(&env);

        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "pkg".into(),
        };
        let remote = clone_into_data_dir(&origin_path, &env, &repo);

        let config = config::Config {
            plugins: Some(vec![PluginSpec {
                name: None,
                source: config::PluginSource::Repo {
                    repo: repo.clone(),
                    version: None,
                    branch: Some("feature".into()),
                    tag: None,
                    commit: None,
                },
            }]),
        };
        env.setup_config(config.clone());

        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![Plugin {
                name: "pkg".into(),
                repo: repo.clone(),
                source: remote.clone(),
                commit_sha: base_commit.clone(),
                selector: None,
                metadata: Default::default(),
                files: vec![],
            }],
        });

        let plugins = env.lock_file.as_ref().unwrap().plugins.clone();
        let outdated = get_outdated_plugins(&plugins, Some(&config)).unwrap();
        assert_eq!(outdated.len(), 1);
        assert_eq!(outdated[0].latest, branch_commit);

        // keep tmp alive
        drop(tmp);
    }

    #[test]
    fn list_outdated_prefers_an_explicit_tag_over_a_same_named_branch() {
        let _lock = env_lock().lock().unwrap();
        let (tmp, origin_path, tag_commit, head_commit) = init_remote_with_tags();
        let mut env = TestEnvironmentSetup::new();
        let _env_guard = configure_env(&env);

        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "pkg".into(),
        };
        let origin = git2::Repository::open_bare(&origin_path).unwrap();
        let head = origin
            .find_commit(git2::Oid::from_str(&head_commit).unwrap())
            .unwrap();
        origin.branch("v1.0.0", &head, false).unwrap();
        let remote = clone_into_data_dir(&origin_path, &env, &repo);

        let config = config::Config {
            plugins: Some(vec![PluginSpec {
                name: None,
                source: config::PluginSource::Repo {
                    repo: repo.clone(),
                    version: None,
                    branch: None,
                    tag: Some("v1.0.0".into()),
                    commit: None,
                },
            }]),
        };
        env.setup_config(config.clone());

        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![Plugin {
                name: "pkg".into(),
                repo: repo.clone(),
                source: remote.clone(),
                commit_sha: tag_commit.clone(),
                selector: None,
                metadata: Default::default(),
                files: vec![],
            }],
        });

        let plugins = env.lock_file.as_ref().unwrap().plugins.clone();
        let outdated = get_outdated_plugins(&plugins, Some(&config)).unwrap();
        assert!(outdated.is_empty());

        // ensure fixture not dropped early
        assert_ne!(tag_commit, head_commit);
        drop(tmp);
    }

    #[test]
    fn list_outdated_respects_version_selector() {
        let _lock = env_lock().lock().unwrap();
        let (tmp, origin_path, v1_commit, latest_commit) = init_remote_with_tags();
        let mut env = TestEnvironmentSetup::new();
        let _env_guard = configure_env(&env);

        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "pkg".into(),
        };
        let remote = clone_into_data_dir(&origin_path, &env, &repo);

        let config = config::Config {
            plugins: Some(vec![PluginSpec {
                name: None,
                source: config::PluginSource::Repo {
                    repo: repo.clone(),
                    version: Some("v1".into()),
                    branch: None,
                    tag: None,
                    commit: None,
                },
            }]),
        };
        env.setup_config(config.clone());

        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![Plugin {
                name: "pkg".into(),
                repo: repo.clone(),
                source: remote.clone(),
                commit_sha: v1_commit.clone(),
                selector: None,
                metadata: Default::default(),
                files: vec![],
            }],
        });

        let plugins = env.lock_file.as_ref().unwrap().plugins.clone();
        let outdated = get_outdated_plugins(&plugins, Some(&config)).unwrap();
        assert_eq!(outdated.len(), 1);
        assert_eq!(outdated[0].latest, latest_commit);
        drop(tmp);
    }

    #[test]
    fn list_outdated_reports_the_missing_selector() {
        let _lock = env_lock().lock().unwrap();
        let (tmp, origin_path, base_commit, _) = init_remote_with_branch("feature");
        let mut env = TestEnvironmentSetup::new();
        let _env_guard = configure_env(&env);

        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "pkg".into(),
        };
        let remote = clone_into_data_dir(&origin_path, &env, &repo);

        let config = config::Config {
            plugins: Some(vec![PluginSpec {
                name: None,
                source: config::PluginSource::Repo {
                    repo: repo.clone(),
                    version: None,
                    branch: Some("missing".into()),
                    tag: None,
                    commit: None,
                },
            }]),
        };
        env.setup_config(config.clone());

        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![Plugin {
                name: "pkg".into(),
                repo: repo.clone(),
                source: remote,
                commit_sha: base_commit.clone(),
                selector: None,
                metadata: Default::default(),
                files: vec![],
            }],
        });

        let plugins = env.lock_file.as_ref().unwrap().plugins.clone();
        let err = get_outdated_plugins(&plugins, Some(&config)).err().unwrap();
        let message = format!("{err:#}");
        assert!(message.contains("branch:missing"), "{message}");
        assert!(message.contains("owner/pkg"), "{message}");

        drop(tmp);
    }
}
