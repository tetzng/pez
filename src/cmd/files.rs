use crate::cli::{Cli, Commands, FilesArgs, FilesDir, FilesFormat, FilesFrom};
use crate::cmd::uninstall;
use crate::lock_file::LockFile;
use crate::models::{InstallTarget, PluginRepo, TargetDir};
use crate::utils;
use anyhow::{Context, anyhow};
use clap::Parser;
use clap::error::ErrorKind;
use std::io::{Read, Write};
use std::path::PathBuf;

pub(crate) fn run(args: &FilesArgs) -> anyhow::Result<Vec<PathBuf>> {
    let (paths, arguments): (Vec<_>, Vec<_>) = collect_files(args)?.into_iter().unzip();
    match args.format {
        FilesFormat::Paths => {
            for line in render_paths(&paths) {
                println!("{line}");
            }
        }
        FilesFormat::Null | FilesFormat::FishHooks | FilesFormat::FishDefinitions => {
            let mut stdout = std::io::stdout().lock();
            for (path, argument) in paths.iter().zip(arguments) {
                stdout.write_all(path.as_os_str().as_encoded_bytes())?;
                stdout.write_all(&[0])?;
                if let Some(plugin) = argument {
                    stdout.write_all(plugin.as_bytes())?;
                    stdout.write_all(&[0])?;
                }
            }
            stdout.flush()?;
        }
        FilesFormat::Json => {
            println!("{}", render_paths_json(&paths)?);
        }
    }
    Ok(paths)
}

pub(crate) fn themes(json: bool) -> anyhow::Result<()> {
    #[derive(serde_derive::Serialize)]
    struct Theme {
        path: PathBuf,
        repo: String,
        status: &'static str,
    }

    let root = utils::load_fish_config_dir()?;
    let (lock, _) = utils::load_optional_lock_file()?;
    let mut themes = Vec::new();
    if let Some(lock) = lock {
        lock.index()?;
        for plugin in &lock.plugins {
            for file in plugin.files.iter().filter(|f| f.dir == TargetDir::Themes) {
                themes.push(Theme {
                    path: file.get_path(std::path::Path::new("")),
                    repo: plugin.repo.as_str(),
                    status: crate::lock_file::file_status_label(&file.status(&root)),
                });
            }
        }
    }
    themes.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    if json {
        println!("{}", serde_json::to_string_pretty(&themes)?);
    } else {
        for theme in themes {
            println!(
                "{}  {}  {}",
                theme.path.to_string_lossy().escape_debug(),
                theme.repo,
                theme.status
            );
        }
    }
    Ok(())
}

fn render_paths(paths: &[PathBuf]) -> Vec<String> {
    paths.iter().map(|p| p.display().to_string()).collect()
}

fn render_paths_json(paths: &[PathBuf]) -> anyhow::Result<String> {
    let rendered: Vec<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    Ok(serde_json::to_string_pretty(&rendered)?)
}

fn collect_files(args: &FilesArgs) -> anyhow::Result<Vec<(PathBuf, Option<String>)>> {
    let hooks = args.format == FilesFormat::FishHooks;
    let definitions = args.format == FilesFormat::FishDefinitions;
    if hooks || definitions {
        anyhow::ensure!(
            args.verified_only && args.from.is_some(),
            "Expected verified shell lookup"
        );
    }
    let command = if let Some(from) = &args.from {
        let Some(command) = parse_from(from, &args.passthrough)? else {
            return Ok(vec![]);
        };
        Some(command)
    } else {
        None
    };

    let (lock_file, _) = utils::load_lock_file()?;

    let config_dir = utils::load_fish_config_dir()?;
    let dir_filter = match args.dir {
        FilesDir::All => None,
        FilesDir::ConfD => Some(TargetDir::ConfD),
        FilesDir::Themes => Some(TargetDir::Themes),
    };

    let repos_opt: Option<Vec<PluginRepo>> = if let Some(command) = command {
        repos_from_command(command, &lock_file, args.verified_only, None)?
    } else if args.all {
        Some(lock_file.plugins.iter().map(|p| p.repo.clone()).collect())
    } else {
        let list = args
            .plugins
            .as_ref()
            .ok_or_else(|| anyhow!("No plugins specified; pass --all or plugin names"))?;
        Some(
            list.iter()
                .map(|s| parse_plugin_arg(s))
                .collect::<Result<_, _>>()?,
        )
    };

    let repos = match repos_opt {
        Some(repos) => repos,
        None => return Ok(vec![]),
    };
    if repos.is_empty() {
        anyhow::bail!("No plugins are installed.");
    }

    if hooks || definitions {
        lock_file.index()?;
    }
    let mut paths = std::collections::BTreeMap::new();
    for repo in repos {
        let Some(plugin) = lock_file.get_plugin_by_repo(&repo) else {
            if definitions {
                continue;
            }
            anyhow::bail!("Plugin is not installed: {repo}");
        };
        let argument = hooks.then(|| plugin.event_argument());
        for file in &plugin.files {
            if (hooks && file.dir != TargetDir::ConfD)
                || (definitions
                    && !matches!(file.dir, TargetDir::Functions | TargetDir::Completions))
                || dir_filter.as_ref().is_some_and(|dir| dir != &file.dir)
            {
                continue;
            }
            if args.verified_only
                && !matches!(
                    file.status(&config_dir),
                    Ok(crate::lock_file::FileStatus::Verified)
                )
            {
                continue;
            }
            if definitions {
                if let Some(names) = definition_names(&config_dir, file) {
                    paths.insert(file.get_path(&config_dir), Some(names));
                }
            } else {
                paths.insert(file.get_path(&config_dir), argument.clone());
            }
        }
    }
    Ok(paths.into_iter().collect())
}

fn definition_names(root: &std::path::Path, file: &crate::lock_file::PluginFile) -> Option<String> {
    let stem = file.name.strip_suffix(".fish")?;
    if stem.contains(['/', '\\']) {
        return None;
    }
    let relative = file.get_path(std::path::Path::new(""));
    let text = super::definitions::read_text(root, &relative).ok()?;
    let found = super::definitions::Definitions::scan(&text);
    match file.dir {
        TargetDir::Functions => {
            let mut functions = found.functions;
            functions.lines.remove(stem)?;
            if functions.uncertain || functions.lines.keys().any(|name| !name.starts_with('_')) {
                return None;
            }
            let mut names: Vec<_> = functions.lines.into_keys().collect();
            names.push(stem.to_owned());
            Some(names.join(" "))
        }
        TargetDir::Completions
            if !found.changes_completion_state
                && found.functions.lines.is_empty()
                && !found.functions.uncertain
                && !found.completions.uncertain
                && found.completions.lines.len() == 1
                && found.completions.lines.contains_key(stem) =>
        {
            Some(stem.to_owned())
        }
        _ => None,
    }
}

fn repos_from_command(
    command: Commands,
    lock_file: &LockFile,
    verified_only: bool,
    stdin_reader: Option<&mut dyn Read>,
) -> anyhow::Result<Option<Vec<PluginRepo>>> {
    match command {
        Commands::Install(args) => {
            let targets = if args.stdin {
                let mut input = std::io::stdin().lock();
                super::install::read_targets(stdin_reader.unwrap_or(&mut input))?
            } else if let Some(plugins) = args.plugins {
                plugins
            } else {
                return Ok(Some(
                    lock_file.plugins.iter().map(|p| p.repo.clone()).collect(),
                ));
            };
            targets
                .iter()
                .map(|t| t.resolve().map(|r| r.plugin_repo))
                .collect::<Result<Vec<_>, _>>()
                .map(Some)
        }
        Commands::Upgrade(upgrade_args) => {
            if let Some(list) = &upgrade_args.plugins {
                Ok(Some(list.clone()))
            } else {
                Ok(Some(
                    lock_file.plugins.iter().map(|p| p.repo.clone()).collect(),
                ))
            }
        }
        Commands::Uninstall(uninstall_args) => {
            let mut repos = if let Some(list) = uninstall_args.plugins {
                list
            } else if uninstall_args.stdin {
                if let Some(reader) = stdin_reader {
                    uninstall::read_plugins_from_reader(reader)?
                } else {
                    uninstall::read_plugins_from_reader(std::io::stdin().lock())?
                }
            } else {
                anyhow::bail!("No plugins specified for uninstall/remove")
            };
            if verified_only {
                crate::recovery::check()?;
                utils::load_optional_config()?;
                repos.retain(|repo| {
                    uninstall::preview_removal(repo, lock_file, uninstall_args.force).is_ok()
                });
                if repos.is_empty() {
                    return Ok(None);
                }
            }
            Ok(Some(repos))
        }
        other => anyhow::bail!("Unsupported --from target: {:?}", other),
    }
}

fn build_from_argv(from: &FilesFrom, passthrough: &[String]) -> Vec<String> {
    let subcmd = match from {
        FilesFrom::Install => "install",
        FilesFrom::Update => "upgrade",
        FilesFrom::Upgrade => "upgrade",
        FilesFrom::Uninstall => "uninstall",
        FilesFrom::Remove => "uninstall",
    };

    let mut argv = Vec::with_capacity(passthrough.len() + 2);
    argv.push("pez".to_string());
    argv.push(subcmd.to_string());
    argv.extend_from_slice(passthrough);
    argv
}

fn parse_from(from: &FilesFrom, passthrough: &[String]) -> anyhow::Result<Option<Commands>> {
    let cli = match Cli::try_parse_from(build_from_argv(from, passthrough)) {
        Ok(cli) => cli,
        Err(err) if is_display_help_or_version(&err) => return Ok(None),
        Err(err) => return Err(anyhow!(err.to_string())),
    };
    let skip = cli.no_hooks
        || match &cli.command {
            Commands::Install(args) => args.preview.dry_run || args.locked || args.offline,
            Commands::Upgrade(args) => args.preview.dry_run,
            Commands::Uninstall(args) => args.preview.dry_run,
            _ => false,
        };
    Ok((!skip).then_some(cli.command))
}

fn is_display_help_or_version(err: &clap::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
    )
}

fn parse_plugin_arg(raw: &str) -> anyhow::Result<PluginRepo> {
    // Try full InstallTarget parsing to allow URLs and @ref, but ignore ref in the lookup.
    let target = InstallTarget::from_raw(raw.to_string());
    match target.resolve() {
        Ok(resolved) => Ok(resolved.plugin_repo),
        Err(_) => raw
            .parse::<PluginRepo>()
            .map_err(|e| anyhow!(e))
            .context("Failed to parse plugin identifier"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::cli::{FilesArgs, FilesDir, FilesFormat, FilesFrom};
    use crate::lock_file::{LockFile, Plugin, PluginFile};
    use crate::models::{PluginRepo, TargetDir};
    use crate::tests_support::env::TestEnvironmentSetup;

    fn collect_paths(args: &FilesArgs) -> anyhow::Result<Vec<PathBuf>> {
        Ok(collect_files(args)?
            .into_iter()
            .map(|(path, _)| path)
            .collect())
    }

    fn with_env<F: FnOnce() -> anyhow::Result<()>>(env: &TestEnvironmentSetup, f: F) {
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let prev_fc = std::env::var_os("__fish_config_dir");
        let prev_pc = std::env::var_os("PEZ_CONFIG_DIR");
        unsafe {
            std::env::set_var("__fish_config_dir", &env.fish_config_dir);
            std::env::set_var("PEZ_CONFIG_DIR", &env.config_dir);
        }
        let res = f();
        // restore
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
        }
        res.expect("test case failed");
    }

    #[test]
    fn lists_conf_d_paths_sorted_and_deduped() {
        let mut env = TestEnvironmentSetup::new();
        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "pkg".into(),
        };
        let lock = LockFile {
            version: 1,
            plugins: vec![Plugin {
                name: "pkg".into(),
                repo: repo.clone(),
                source: repo.default_remote_source(),
                commit_sha: "abc".into(),
                selector: None,
                metadata: Default::default(),
                files: vec![
                    PluginFile {
                        sha256: None,
                        dir: TargetDir::ConfD,
                        name: "b.fish".into(),
                    },
                    PluginFile {
                        sha256: None,
                        dir: TargetDir::ConfD,
                        name: "a.fish".into(),
                    },
                    PluginFile {
                        sha256: None,
                        dir: TargetDir::Functions,
                        name: "noop.fish".into(),
                    },
                ],
            }],
        };
        env.setup_lock_file(lock);
        // create dummy paths to mirror real layout
        let confd = env.fish_config_dir.join(TargetDir::ConfD.as_str());
        std::fs::create_dir_all(&confd).unwrap();
        std::fs::write(confd.join("a.fish"), "").unwrap();
        std::fs::write(confd.join("b.fish"), "").unwrap();

        let args = FilesArgs {
            verified_only: false,
            plugins: Some(vec!["owner/pkg@v1".into()]),
            all: false,
            dir: FilesDir::ConfD,
            format: FilesFormat::Paths,
            from: None,
            passthrough: vec![],
        };

        with_env(&env, || {
            let paths = collect_paths(&args)?;
            assert_eq!(
                paths,
                vec![
                    env.fish_config_dir.join("conf.d/a.fish"),
                    env.fish_config_dir.join("conf.d/b.fish")
                ]
            );
            Ok(())
        });
    }

    #[test]
    fn errors_without_plugins_and_not_all() {
        let mut env = TestEnvironmentSetup::new();
        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![],
        });
        let args = FilesArgs {
            verified_only: false,
            plugins: None,
            all: false,
            dir: FilesDir::All,
            format: FilesFormat::Paths,
            from: None,
            passthrough: vec![],
        };
        with_env(&env, || {
            let err = collect_paths(&args).expect_err("should fail");
            assert!(err.to_string().contains("No plugins")); // from lock empty
            Ok(())
        });
    }

    #[test]
    fn from_install_parses_targets_with_options() {
        let mut env = TestEnvironmentSetup::new();
        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "pkg".into(),
        };
        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![Plugin {
                name: "pkg".into(),
                repo: repo.clone(),
                source: repo.default_remote_source(),
                commit_sha: "abc".into(),
                selector: None,
                metadata: Default::default(),
                files: vec![PluginFile {
                    sha256: None,
                    dir: TargetDir::ConfD,
                    name: "a.fish".into(),
                }],
            }],
        });
        let confd = env.fish_config_dir.join(TargetDir::ConfD.as_str());
        std::fs::create_dir_all(&confd).unwrap();
        std::fs::write(confd.join("a.fish"), "").unwrap();

        let args = FilesArgs {
            verified_only: false,
            plugins: None,
            all: false,
            dir: FilesDir::ConfD,
            format: FilesFormat::Paths,
            from: Some(FilesFrom::Install),
            passthrough: vec!["--force".into(), "owner/pkg@v1".into()],
        };

        with_env(&env, || {
            let paths = collect_paths(&args)?;
            assert_eq!(paths.len(), 1);
            assert!(paths[0].ends_with("conf.d/a.fish"));
            Ok(())
        });
    }

    #[test]
    fn from_install_without_plugins_uses_lock() {
        let mut env = TestEnvironmentSetup::new();
        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "pkg".into(),
        };
        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![Plugin {
                name: "pkg".into(),
                repo: repo.clone(),
                source: repo.default_remote_source(),
                commit_sha: "abc".into(),
                selector: None,
                metadata: Default::default(),
                files: vec![PluginFile {
                    sha256: None,
                    dir: TargetDir::ConfD,
                    name: "a.fish".into(),
                }],
            }],
        });
        let confd = env.fish_config_dir.join(TargetDir::ConfD.as_str());
        std::fs::create_dir_all(&confd).unwrap();
        std::fs::write(confd.join("a.fish"), "").unwrap();

        let args = FilesArgs {
            verified_only: false,
            plugins: None,
            all: false,
            dir: FilesDir::ConfD,
            format: FilesFormat::Paths,
            from: Some(FilesFrom::Install),
            passthrough: vec![],
        };

        with_env(&env, || {
            let paths = collect_paths(&args)?;
            assert_eq!(paths.len(), 1);
            assert!(paths[0].ends_with("conf.d/a.fish"));
            Ok(())
        });
    }

    #[test]
    fn from_uninstall_with_stdin_reads_reader() {
        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "pkg".into(),
        };
        let other = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "other".into(),
        };
        let lock_file = LockFile {
            version: 1,
            plugins: vec![
                Plugin {
                    name: "pkg".into(),
                    repo: repo.clone(),
                    source: repo.default_remote_source(),
                    commit_sha: "abc".into(),
                    selector: None,
                    metadata: Default::default(),
                    files: vec![PluginFile {
                        sha256: None,
                        dir: TargetDir::ConfD,
                        name: "a.fish".into(),
                    }],
                },
                Plugin {
                    name: "other".into(),
                    repo: other.clone(),
                    source: other.default_remote_source(),
                    commit_sha: "def".into(),
                    selector: None,
                    metadata: Default::default(),
                    files: vec![],
                },
            ],
        };

        let mut input = std::io::Cursor::new("owner/pkg\n");
        let command = parse_from(&FilesFrom::Uninstall, &["--stdin".into()])
            .unwrap()
            .unwrap();
        let repos = repos_from_command(command, &lock_file, false, Some(&mut input))
            .expect("stdin repos should parse");
        let repos = repos.expect("repos should be available");
        assert_eq!(repos.len(), 1);
        assert_eq!(repos[0].as_str(), "owner/pkg");
    }

    #[test]
    fn hook_lookups_skip_non_mutating_and_suppressed_commands() {
        for (from, option) in [
            (FilesFrom::Install, "--help"),
            (FilesFrom::Install, "--locked"),
            (FilesFrom::Install, "--frozen"),
            (FilesFrom::Upgrade, "--dry-run"),
            (FilesFrom::Uninstall, "--dry-run"),
            (FilesFrom::Remove, "--no-hooks"),
        ] {
            assert!(parse_from(&from, &[option.into()]).unwrap().is_none());
        }
    }

    #[test]
    fn hook_lookups_reject_invalid_arguments() {
        assert!(parse_from(&FilesFrom::Install, &["--nope".into()]).is_err());
    }

    #[test]
    fn run_outputs_json_paths() {
        let mut env = TestEnvironmentSetup::new();
        let repo = PluginRepo {
            host: None,
            owner: "owner".into(),
            repo: "pkg".into(),
        };
        env.setup_lock_file(LockFile {
            version: 1,
            plugins: vec![Plugin {
                name: "pkg".into(),
                repo: repo.clone(),
                source: repo.default_remote_source(),
                commit_sha: "abc".into(),
                selector: None,
                metadata: Default::default(),
                files: vec![PluginFile {
                    sha256: None,
                    dir: TargetDir::ConfD,
                    name: "a.fish".into(),
                }],
            }],
        });
        let confd = env.fish_config_dir.join(TargetDir::ConfD.as_str());
        std::fs::create_dir_all(&confd).unwrap();
        std::fs::write(confd.join("a.fish"), "").unwrap();

        let args = FilesArgs {
            verified_only: false,
            plugins: Some(vec!["owner/pkg".into()]),
            all: false,
            dir: FilesDir::ConfD,
            format: FilesFormat::Json,
            from: None,
            passthrough: vec![],
        };

        with_env(&env, || {
            let paths = run(&args).unwrap();
            let json = render_paths_json(&paths).unwrap();
            let paths: Vec<String> = serde_json::from_str(&json).unwrap();
            assert_eq!(paths.len(), 1);
            assert!(paths[0].ends_with("conf.d/a.fish"));
            Ok(())
        });
    }

    #[test]
    fn render_paths_returns_display_strings() {
        let paths = vec![PathBuf::from("alpha/beta"), PathBuf::from("gamma")];
        let expected: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
        assert_eq!(render_paths(&paths), expected);
    }
}
