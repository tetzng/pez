use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use serde_json::Value;
use tempfile::tempdir;

fn pez_command() -> Command {
    Command::new(env!("CARGO_BIN_EXE_pez"))
}

fn apply_test_env(
    cmd: &mut Command,
    config_dir: &std::path::Path,
    data_dir: &std::path::Path,
    target_dir: &std::path::Path,
) {
    cmd.env("PEZ_CONFIG_DIR", config_dir)
        .env("PEZ_DATA_DIR", data_dir)
        .env("PEZ_TARGET_DIR", target_dir)
        .env("__fish_config_dir", target_dir)
        .env("PEZ_SUPPRESS_EMIT", "1")
        .env_remove("PEZ_HISTORY")
        .env_remove("RUST_LOG");
}

fn output_text(output: &Output) -> String {
    let mut combined = String::new();
    combined.push_str(&String::from_utf8_lossy(&output.stdout));
    combined.push_str(&String::from_utf8_lossy(&output.stderr));
    combined
}

fn run_pez(args: &[&str], config_dir: &Path, data_dir: &Path, target_dir: &Path) -> Output {
    let mut cmd = pez_command();
    apply_test_env(&mut cmd, config_dir, data_dir, target_dir);
    for arg in args {
        cmd.arg(arg);
    }
    cmd.output().unwrap()
}

fn assert_success(output: &Output, context: &str) {
    assert!(
        output.status.success(),
        "{context} failed: {}",
        output_text(output)
    );
}

fn make_local_plugin(base: &Path, name: &str) -> PathBuf {
    let plugin_dir = base.join(name);
    let conf_dir = plugin_dir.join("conf.d");
    fs::create_dir_all(&conf_dir).unwrap();
    fs::write(conf_dir.join(format!("{name}.fish")), "echo installed\n").unwrap();
    plugin_dir
}

fn parse_json_stdout(output: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&stdout).unwrap_or_else(|err| {
        panic!("failed to parse JSON output: {err}; raw stdout: {stdout}");
    })
}

#[cfg(unix)]
#[test]
fn cli_no_hooks_suppresses_fish_for_just_one_command() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let plugin = make_local_plugin(root, "test-plugin");
    let stub = root.join("fish");
    fs::write(
        &stub,
        "#!/bin/sh\necho HOOK_OUTPUT\nprintf '%s\\n' \"$@\" >> \"$HOOK_LOG\"\n",
    )
    .unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    let log = root.join("events");
    let run = |args: &[&str]| {
        let mut cmd = pez_command();
        apply_test_env(
            &mut cmd,
            &root.join("config"),
            &root.join("data"),
            &root.join("target"),
        );
        cmd.env_remove("PEZ_SUPPRESS_EMIT")
            .env("PATH", root)
            .env("HOOK_LOG", &log)
            .args(args)
            .output()
            .unwrap()
    };
    assert_success(
        &run(&["install", "--no-hooks", plugin.to_str().unwrap()]),
        "silent install",
    );
    assert!(!log.exists());
    assert!(root.join("target/conf.d/test-plugin.fish").exists());
    assert_success(&run(&["dev", plugin.to_str().unwrap()]), "silent refresh");
    assert!(!log.exists());
    fs::write(plugin.join("conf.d/test-plugin.fish"), "echo refreshed").unwrap();
    assert_success(&run(&["sync", "--apply"]), "silent sync");
    assert_eq!(
        fs::read_to_string(root.join("target/conf.d/test-plugin.fish")).unwrap(),
        "echo refreshed"
    );
    assert!(!log.exists());
    let out = run(&["uninstall", "--force", "--json", "local/test-plugin"]);
    assert_success(&out, "normal uninstall");
    assert_eq!(parse_json_stdout(&out)["success"], true);
    assert!(String::from_utf8_lossy(&out.stderr).contains("HOOK_OUTPUT"));
    assert!(
        fs::read_to_string(log)
            .unwrap()
            .contains("test-plugin_uninstall")
    );
}

#[test]
fn cli_install_stdin_validates_the_full_input_before_installing() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("config");
    let fish = root.join("fish");
    let data = root.join("data");
    let input = root.join("targets");
    let run = |args: &[&str], contents: &str| {
        fs::write(&input, contents).unwrap();
        let mut cmd = pez_command();
        apply_test_env(&mut cmd, &config, &data, &fish);
        cmd.current_dir(root)
            .stdin(fs::File::open(&input).unwrap())
            .args(args)
            .output()
            .unwrap()
    };
    let one = make_local_plugin(&root.join("my plugins"), "one");
    make_local_plugin(root, "two");
    let install = ["install", "--stdin"];
    for bad in [
        "# only comments\n",
        "./two\ninvalid",
        "./two\n--force",
        "./two\nhttps://SECRET@example.org/u/r",
    ] {
        let out = run(&install, bad);
        assert!(!out.status.success());
        assert!(!output_text(&out).contains("SECRET"));
        assert!(!fish.exists() && !config.exists() && !data.exists());
    }
    for arg in ["--locked", "--offline", "--prune", "./two"] {
        assert!(!run(&["install", "--stdin", arg], "./two").status.success());
    }
    let targets = "# install\r\n./my plugins/one\r\n\n./two\n./two";
    let preview = run(&["install", "--stdin", "--dry-run", "--json"], targets);
    assert_success(&preview, "preview stdin");
    assert_eq!(
        parse_json_stdout(&preview)["changes"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(!fish.exists());
    assert_success(&run(&install, targets), "install stdin");
    assert_eq!(read_plugins(&config.join("pez-lock.toml")).len(), 2);
    let selected = run(&["files", "--from", "install", "--", "--stdin"], "./two");
    assert_success(&selected, "select stdin files");
    let output = String::from_utf8(selected.stdout).unwrap();
    assert!(output.contains("two.fish") && !output.contains("one.fish"));
    fs::write(one.join("conf.d/one.fish"), "changed").unwrap();
    assert!(!run(&install, "").status.success());
    assert_eq!(
        fs::read_to_string(fish.join("conf.d/one.fish")).unwrap(),
        "echo installed\n"
    );
}

#[test]
fn cli_dev_previews_registers_and_refreshes_local_copies() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("fish");
    let work = root.join("my plugins");
    let source = make_local_plugin(&work, "example");
    let run = |cwd: &Path, args: &[&str]| {
        let mut cmd = pez_command();
        apply_test_env(&mut cmd, &config, &data, &fish);
        cmd.current_dir(cwd).args(args).output().unwrap()
    };
    let preview = run(&source, &["dev", ".", "--dry-run", "--json"]);
    assert_success(&preview, "dev preview");
    assert_eq!(
        parse_json_stdout(&preview)["changes"][0]["repo"],
        "local/example"
    );
    assert!(!config.exists() && !data.exists() && !fish.exists());

    let first = run(&work, &["dev", "example", "--json"]);
    assert_success(&first, "dev registration");
    assert_eq!(parse_json_stdout(&first)["success"], true);
    assert_eq!(parse_json_stdout(&first)["operation"], "install");
    let installed = fish.join("conf.d/example.fish");
    fs::write(source.join("conf.d/example.fish"), "echo changed").unwrap();
    assert_eq!(fs::read_to_string(&installed).unwrap(), "echo installed\n");
    assert_success(&run(&source, &["dev", "."]), "refresh");
    assert_eq!(fs::read_to_string(&installed).unwrap(), "echo changed");
    assert_success(&run(&work, &["lock", "--check"]), "one matching entry");

    fs::write(config.join("pez.toml"), "plugins = []\n").unwrap();
    assert_success(
        &run(&work, &["dev", "../my plugins/example"]),
        "register again",
    );
    assert_success(&run(&work, &["lock", "--check"]), "recorded spelling");

    let other = make_local_plugin(root, "example");
    assert!(!run(&other, &["dev", "."]).status.success());
    fs::remove_file(source.join("conf.d/example.fish")).unwrap();
    assert!(!run(&source, &["dev", "."]).status.success());
    assert_eq!(fs::read_to_string(&installed).unwrap(), "echo changed");

    fs::write(source.join("conf.d/example.fish"), "new change").unwrap();
    fs::write(&installed, "local edit").unwrap();
    for args in [vec!["dev", ".", "--dry-run"], vec!["dev", "."]] {
        assert!(!run(&source, &args).status.success());
    }
    assert_eq!(fs::read_to_string(&installed).unwrap(), "local edit");
}

#[test]
fn cli_dev_rejects_invalid_directories_and_configured_name_collisions() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("fish");
    let dev = |path: &str| run_pez(&["dev", path], &config, &data, &fish);
    for path in [
        "",
        "https://example.invalid/owner/pkg",
        "no-such-owner/no-such-repo",
        root.to_str().unwrap(),
    ] {
        assert!(!dev(path).status.success(), "{path}");
    }
    let plugin = make_local_plugin(root, "pkg");
    fs::create_dir_all(&config).unwrap();
    let file = config.join("pez.toml");
    let original = "[[plugins]]\nrepo = \"local/pkg\"\n";
    fs::write(&file, original).unwrap();
    let result = dev(plugin.to_str().unwrap());
    assert!(!result.status.success());
    assert!(output_text(&result).contains("local/pkg"));
    assert_eq!(fs::read_to_string(file).unwrap(), original);
    assert!(!config.join("pez-lock.toml").exists());
    assert!(!fish.join("conf.d/pkg.fish").exists());
}

#[test]
fn cli_checks_git_timeout_before_starting_workers() {
    for value in ["0", "-1", "2147484", "bad"] {
        let output = pez_command()
            .env("PEZ_GIT_TIMEOUT_SECONDS", value)
            .arg("--version")
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output_text(&output).contains("PEZ_GIT_TIMEOUT_SECONDS"));
    }
    let valid = pez_command()
        .env("PEZ_GIT_TIMEOUT_SECONDS", "1")
        .arg("--version")
        .output()
        .unwrap();
    assert_success(&valid, "valid Git timeout");
}

#[test]
fn cli_validates_the_git_retry_limit_before_writing() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let run = |value: &str, command: &str| {
        let mut cmd = pez_command();
        apply_test_env(
            &mut cmd,
            &root.join("config"),
            &root.join("data"),
            &root.join("fish"),
        );
        cmd.env("PEZ_GIT_RETRIES", value)
            .arg(command)
            .output()
            .unwrap()
    };
    for raw in ["", "-1", "1.5", "6", "256"] {
        let out = run(raw, "init");
        assert!(!out.status.success(), "{raw}");
        assert!(output_text(&out).contains("PEZ_GIT_RETRIES"));
    }
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    for raw in ["0", "1", "5"] {
        assert_success(&run(raw, "--version"), "valid retries");
    }
}

#[test]
fn cli_preserves_toml_when_adding_and_removing_plugins() {
    for body in [
        "[[plugins]]\r\nrepo='owner/keep' # a note\r\n",
        "[[plugins]]\nrepo='owner/keep' # a note",
        "[[plugins]] # keep this entry\nrepo  = 'owner/keep'    # a note\n",
        "plugins = [ {repo='owner/keep'} ] # a note\n",
        "",
    ] {
        let tmp = tempdir().unwrap();
        let root = tmp.path();
        let data = root.join("data");
        let fish = root.join("fish");
        let local = root.join("added");
        let file = root.join("pez.toml");
        let original = format!("# my fish plugins\n\n{body}");
        fs::write(&file, &original).unwrap();
        fs::create_dir_all(local.join("functions")).unwrap();
        fs::write(local.join("functions/extra.fish"), "true").unwrap();

        let run = |args: &[&str]| run_pez(args, root, &data, &fish);
        assert_success(&run(&["install", local.to_str().unwrap()]), "install");
        let changed = fs::read_to_string(&file).unwrap();
        assert!(changed.starts_with("# my fish plugins\n\n"), "{changed}");
        if !body.is_empty() {
            assert!(
                changed.contains("'owner/keep'") && changed.contains("# a note"),
                "{changed}"
            );
        }
        assert_success(&run(&["config", "validate"]), "validate edit");
        assert_success(&run(&["uninstall", "--force", "local/added"]), "uninstall");
        let restored = fs::read_to_string(&file).unwrap();
        if body.is_empty() {
            assert!(restored.starts_with(&original));
        } else {
            assert_eq!(restored, original);
        }
    }
}

#[test]
fn cli_restores_config_bytes_if_uninstall_cannot_save_the_lock() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let fish = root.join("fish");
    let local = make_local_plugin(root, "sample");
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    assert_success(&run(&["install", local.to_str().unwrap()]), "install");
    let file = root.join("pez.toml");
    let lock = root.join("pez-lock.toml");
    let before = format!(
        "# my note\n[[plugins]]\npath   = '{}' # keep\n",
        local.display()
    );
    fs::write(&file, &before).unwrap();
    let original = fs::metadata(&lock).unwrap().permissions();
    let mut readonly = original.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&lock, readonly).unwrap();
    let result = run(&["uninstall", "--force", "local/sample"]);
    fs::set_permissions(&lock, original).unwrap();
    assert!(!result.status.success());
    assert!(output_text(&result).contains("read-only"));
    assert_eq!(fs::read_to_string(&file).unwrap(), before);
    assert!(fish.join("conf.d/sample.fish").exists());
}

#[test]
fn cli_preserves_comments_on_migrated_selectors() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let file = root.join("pez.toml");
    let before =
        "# prompt\n[[plugins]]\nrepo = 'owner/prompt'\nversion = \"v1\"  # review on upgrade\n";
    fs::write(&file, before).unwrap();
    fs::write(root.join("fish_plugins"), "owner/prompt@v2\n").unwrap();
    let result = run_pez(&["migrate"], root, &root.join("data"), root);
    assert_success(&result, "migrate");
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        before.replace("v1", "v2")
    );
}

#[test]
fn cli_validates_config_without_mutating_or_connecting() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("fish");
    let path = config.join("pez.toml");
    let validate = || run_pez(&["config", "validate"], &config, &data, &fish);
    assert!(!validate().status.success());
    assert!(!config.exists());
    fs::create_dir(&config).unwrap();
    for (text, expected) in [
        (
            "[[plugins]]\nrepo='owner/pkg'\n[[plugins]]\nurl='https://github.com/owner/pkg.git'",
            "repository",
        ),
        (
            "[[plugins]]\nrepo='owner/pkg'\n[[plugins]]\nrepo='github.com/owner/pkg'",
            "source",
        ),
        (
            "[[plugins]]\nrepo='owner/pkg'\n[[plugins]]\nrepo='other/tool'\nname='pkg'",
            "name",
        ),
        (
            "[[plugins]]\nrepo='other/tool'\nname='pkg'\n[[plugins]]\nrepo='owner/pkg'",
            "name",
        ),
    ] {
        fs::write(&path, text).unwrap();
        let result = validate();
        assert!(!result.status.success());
        let error = output_text(&result);
        assert!(
            error.contains(expected)
                && error.contains("plugins[0]")
                && error.contains("plugins[1]"),
            "{error}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }
    for selector in ["commit='HEAD'", "branch='a..b'", "tag='x^1'", "version=''"] {
        fs::write(&path, format!("[[plugins]]\nrepo='owner/pkg'\n{selector}")).unwrap();
        assert!(!validate().status.success(), "{selector}");
    }
    fs::write(&path, "sensitive_marker = 'hidden'").unwrap();
    let invalid = validate();
    assert!(!invalid.status.success());
    assert!(!output_text(&invalid).contains("sensitive_marker"));
    let valid = "[[plugins]]\nrepo='owner/pkg'\n[[plugins]]\nrepo='other/pkg'\n[[plugins]]\npath='/missing/plugin'";
    fs::write(&path, valid).unwrap();
    assert_success(&validate(), "validate distinct repositories");
    assert_eq!(fs::read_to_string(&path).unwrap(), valid);
    assert!(!config.join("pez-lock.toml").exists());
    assert!(!data.exists() && !fish.exists());
}

#[test]
fn cli_keeps_credentials_out_of_output_and_new_state() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let fish = root.join("fish");
    fs::create_dir(&fish).unwrap();
    let run = |args: &[&str]| {
        let output = run_pez(args, root, &data, &fish);
        assert!(
            !output_text(&output).contains("SYNTHETIC_SECRET"),
            "{}",
            args[0]
        );
        output
    };
    let sources = [
        "https://SYNTHETIC_SECRET@127.0.0.1:1/owner/pkg",
        "ssh://git:SYNTHETIC_SECRET@127.0.0.1:1/owner/pkg",
        "https://127.0.0.1:1/owner/pkg?token=SYNTHETIC_SECRET",
        "https://127.0.0.1:1/owner/pkg#SYNTHETIC_SECRET",
    ];
    for source in sources {
        let install = run(&["install", "-vv", source]);
        assert!(!install.status.success());
        assert!(output_text(&install).contains("URL"));
        assert!(!run(&["upgrade", source]).status.success());
    }
    fs::write(
        fish.join("fish_plugins"),
        format!("{}\n{}@ref\nowner/safe\n", sources.join("\n"), sources[0]),
    )
    .unwrap();
    assert_success(&run(&["migrate", "--dry-run"]), "preview migration");
    assert_success(&run(&["migrate"]), "migrate");
    let saved = fs::read_to_string(root.join("pez.toml")).unwrap();
    assert!(saved.contains("owner/safe") && !saved.contains("SYNTHETIC_SECRET"));
    assert!(!root.join("pez-lock.toml").exists());
    for source in sources {
        fs::write(
            root.join("pez.toml"),
            format!("[[plugins]]\nurl = \"{source}\"\n"),
        )
        .unwrap();
        assert!(!run(&["install", "-vv"]).status.success());
        fs::write(root.join("pez-lock.toml"), format!(
            "version = 1\n[[plugins]]\nname = \"\"\nrepo = \"owner/pkg\"\nsource = \"{source}\"\ncommit_sha = \"abc\"\nfiles = []\n"
        )).unwrap();
        let json = run(&["list", "--format", "json"]);
        assert_success(&json, "read legacy lockfile");
        assert_eq!(parse_json_stdout(&json)[0]["source"], "[redacted]");
        assert_success(&run(&["list", "--format", "table"]), "read table");
    }
    fs::write(root.join("pez.toml"), "plugins = []").unwrap();
    let cached = git2::Repository::init(data.join("owner/pkg")).unwrap();
    cached.remote("origin", sources[0]).unwrap();
    let outdated = run(&["list", "--outdated", "--format", "json"]);
    assert!(!outdated.status.success());
    assert!(outdated.stdout.is_empty());
    assert!(output_text(&outdated).contains("Git URL"));
    fs::write(root.join("pez.toml"), "url = 'SYNTHETIC_SECRET'\n").unwrap();
    assert!(!run(&["install", "invalid"]).status.success());
}

#[test]
fn cli_list_json_returns_empty_arrays() {
    let temp = tempdir().unwrap();
    let config = temp.path();
    let data = config.join("data");
    let fish = config.join("fish");
    let assert_empty = |args: &[&str]| {
        let output = run_pez(args, config, &data, &fish);
        assert_success(&output, "list");
        assert_eq!(parse_json_stdout(&output), serde_json::json!([]));
        output
    };

    for lock in [None, Some("version = 1\nplugins = []\n")] {
        if let Some(contents) = lock {
            fs::write(config.join("pez-lock.toml"), contents).unwrap();
        }
        assert_empty(&["list", "--format", "json"]);
        assert_empty(&["list", "--outdated", "--format", "json"]);
    }

    fs::write(
        config.join("pez-lock.toml"),
        r#"
version = 1
[[plugins]]
name = "test"
repo = "owner/test"
source = "https://example.com/owner/test"
commit_sha = "abc"
files = []
"#,
    )
    .unwrap();
    assert_empty(&["list", "--format", "json", "--filter", "local"]);
    for expected in ["owner/test", "pez.toml"] {
        let output = run_pez(
            &["list", "--outdated", "--format", "json"],
            config,
            &data,
            &fish,
        );
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
        fs::write(config.join("pez.toml"), "plugins = false").unwrap();
    }
}

#[test]
fn cli_list_regex_matches_names_and_ids_before_remote_checks() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    fs::write(
        root.join("pez-lock.toml"),
        r#"
version = 1
[[plugins]]
name = "prompt"
repo = "owner/tide"
source = "https://example.com/owner/tide"
commit_sha = "abc"
files = []
[[plugins]]
name = "local-theme"
repo = "local/theme"
source = "/tmp/private"
commit_sha = "local"
files = []
"#,
    )
    .unwrap();
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), &root.join("fish"));
    for pattern in ["^owner/", "^(prompt|other)$"] {
        let out = run(&["list", "--regex", pattern]);
        assert_success(&out, "match a plugin");
        assert_eq!(out.stdout, b"owner/tide\n");
    }
    let local = run(&[
        "list", "--filter", "local", "--regex", "theme$", "--format", "json",
    ]);
    assert_eq!(parse_json_stdout(&local)[0]["repo"], "local/theme");
    let skipped = run(&[
        "list",
        "--outdated",
        "--regex",
        "private",
        "--format",
        "json",
    ]);
    assert_success(&skipped, "ignore source paths and unmatched remote plugins");
    assert_eq!(parse_json_stdout(&skipped), serde_json::json!([]));
    assert!(!run(&["list", "--regex", "["]).status.success());
}

#[test]
fn cli_list_rejects_invalid_or_unreadable_lock() {
    for directory in [false, true] {
        let temp = tempdir().unwrap();
        let config = temp.path();
        let lock = config.join("pez-lock.toml");
        if directory {
            fs::create_dir(lock).unwrap();
        } else {
            fs::write(lock, "plugins = 'sensitive-content'").unwrap();
        }
        for args in [
            &["list", "--format", "json"][..],
            &["list", "--outdated", "--format", "json"],
        ] {
            let output = run_pez(args, config, &config.join("data"), &config.join("fish"));
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains("pez-lock.toml"));
            assert!(!stderr.contains("sensitive-content"));
        }
    }
}

#[test]
fn cli_doctor_report_only_shares_platform_and_check_results() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("PRIVATE_HOME");
    let data = root.join("PRIVATE_CACHE");
    let fish = root.join("fish");
    fs::create_dir_all(&fish).unwrap();
    let config = root.join("pez.toml");
    let lock = root.join("pez-lock.toml");
    let source = "https://private-host.example/PRIVATE_OWNER/PRIVATE_PLUGIN";
    let input = format!("[[plugins]]\nurl = '{source}'\n");
    let entry = format!(
        "version = 2\n[[plugins]]\nname = 'PRIVATE_NAME'\nrepo = 'private-host.example/PRIVATE_OWNER/PRIVATE_PLUGIN'\nsource = '{source}'\ncommit_sha = 'abcdef0'\nfiles = []\n"
    );
    fs::write(&config, &input).unwrap();
    fs::write(&lock, &entry).unwrap();
    let run = |args: &[&str]| {
        let mut cmd = pez_command();
        apply_test_env(&mut cmd, &root, &data, &fish);
        cmd.env("RUST_LOG", "trace")
            .env("HOME", &root)
            .args(args)
            .output()
            .unwrap()
    };
    let detailed = run(&["doctor", "--format", "json"]);
    assert_success(&detailed, "detailed checks");
    let checks = parse_json_stdout(&detailed);
    assert!(
        checks
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "repos")
    );
    let statuses: Vec<Value> = checks
        .as_array()
        .unwrap()
        .iter()
        .map(|c| serde_json::json!({"name": c["name"], "status": c["status"]}))
        .collect();
    let expected = serde_json::json!({
        "schema_version": 1,
        "pez_version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "checks": statuses,
    });
    let output = run(&["doctor", "--report"]);
    assert_success(&output, "report");
    assert_eq!(parse_json_stdout(&output), expected);
    assert!(output.stderr.is_empty());
    let strict = run(&["doctor", "--report", "--format", "json", "--strict"]);
    assert!(!strict.status.success());
    assert_eq!(parse_json_stdout(&strict), expected);
    for out in [&output, &strict] {
        let text = output_text(out);
        assert!(
            !text.contains("PRIVATE") && !text.contains("abcdef0") && !text.contains("https://")
        );
    }
    assert!(
        !run(&["doctor", "--report", "--fix", "--apply"])
            .status
            .success()
    );
    assert_eq!(fs::read_to_string(&config).unwrap(), input);
    assert_eq!(fs::read_to_string(lock).unwrap(), entry);
    assert!(!data.exists());
    fs::write(config, "plugins = PRIVATE_BAD_TOML").unwrap();
    let invalid = run(&["doctor", "--report"]);
    assert_success(&invalid, "invalid config report");
    assert_eq!(parse_json_stdout(&invalid)["checks"][0]["status"], "error");
    assert!(!output_text(&invalid).contains("PRIVATE"));
}

#[test]
fn cli_doctor_distinguishes_missing_invalid_and_unreadable_files() {
    for (problem, expected) in [
        ("not found", "warn"),
        ("invalid", "error"),
        ("cannot read", "error"),
    ] {
        let temp = tempdir().unwrap();
        let config = temp.path();
        let data = config.join("data");
        let fish = config.join("fish");
        fs::create_dir(&data).unwrap();
        fs::create_dir(&fish).unwrap();
        fs::write(fish.join("config.fish"), "pez activate fish | source\n").unwrap();
        let files = [("config", "pez.toml"), ("lock_file", "pez-lock.toml")];
        for (_, file) in files {
            match problem {
                "invalid" => fs::write(config.join(file), "plugins = 'sensitive-content'").unwrap(),
                "cannot read" => fs::create_dir(config.join(file)).unwrap(),
                _ => {}
            }
        }

        let output = run_pez(&["doctor", "--format", "json"], config, &data, &fish);
        assert_success(&output, "doctor");
        assert!(!output_text(&output).contains("sensitive-content"));
        let checks = parse_json_stdout(&output);
        for (name, file) in files {
            let check = checks
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["name"] == name)
                .unwrap();
            assert_eq!(check["status"], expected);
            let details = check["details"].as_str().unwrap();
            assert!(
                details.contains(file) && details.to_lowercase().contains(problem),
                "{details}"
            );
        }

        let strict = run_pez(
            &["doctor", "--strict", "--format", "json"],
            config,
            &data,
            &fish,
        );
        assert!(!strict.status.success());
        assert_eq!(parse_json_stdout(&strict), checks);
        assert!(!output_text(&strict).contains("sensitive-content"));
    }
}

#[test]
fn cli_doctor_detects_config_drift_and_reports_ambiguous_files() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let fish = root.join("fish");
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    let plugin = make_local_plugin(root, "example");
    assert_success(&run(&["install", plugin.to_str().unwrap()]), "install");
    fs::write(fish.join("config.fish"), "pez activate fish | source\n").unwrap();
    fs::write(root.join("pez.toml"), "plugins = []").unwrap();
    let doctor = run(&["doctor", "--strict", "--format", "json"]);
    assert!(!doctor.status.success(), "{}", output_text(&doctor));
    assert!(
        parse_json_stdout(&doctor)
            .as_array()
            .unwrap()
            .iter()
            .any(|check| check["name"] == "config_lock"
                && check["status"] == "warn"
                && check["details"].as_str().unwrap().contains("local/example"))
    );

    let path = root.join("pez-lock.toml");
    let mut lock: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let files = lock["plugins"][0]["files"].as_array_mut().unwrap();
    files.push(files[0].clone());
    let before = toml::to_string(&lock).unwrap();
    fs::write(&path, &before).unwrap();
    for args in [
        &["status"][..],
        &["verify"],
        &["verify", "--record-unverified"],
    ] {
        let output = run(args);
        assert!(!output.status.success(), "{args:?}");
        assert!(output_text(&output).contains("Duplicate locked file"));
    }
    assert_eq!(fs::read_to_string(path).unwrap(), before);
}

#[test]
fn cli_doctor_compares_fisher_records_without_trusting_paths() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("fish config");
    let plugin = make_local_plugin(root, "shared");
    assert_success(
        &run_pez(
            &["install", plugin.to_str().unwrap()],
            &config,
            &data,
            &fish,
        ),
        "install",
    );
    fs::write(fish.join("config.fish"), "pez activate fish | source\n").unwrap();
    fs::write(fish.join("fish_plugins"), "local/shared\n").unwrap();
    let records = fish.join("fisher_records");
    let doctor = || {
        let mut cmd = pez_command();
        apply_test_env(&mut cmd, &config, &data, &fish);
        cmd.env("HOME", root)
            .args(["doctor", "--strict", "--format", "json"])
            .output()
            .unwrap()
    };

    let report = |output: &Output| {
        parse_json_stdout(output)
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "fisher_files")
            .expect("fisher check")
            .clone()
    };
    let unknown = doctor();
    assert!(!unknown.status.success());
    assert!(
        report(&unknown)["details"]
            .as_str()
            .unwrap()
            .contains("unknown")
    );
    for contents in ["", "plugin=SECRET", "plugin=SECRET file=/outside/SECRET"] {
        fs::write(&records, contents).unwrap();
        let incomplete = doctor();
        assert!(!incomplete.status.success());
        assert_eq!(report(&incomplete)["status"], "warn");
        assert!(!output_text(&incomplete).contains("SECRET"));
    }
    let inventory = "plugin=SECRET_INPUT file=~/fish%20config/conf.d/shared.fish file=~/fish%20config/themes/night%20sky.theme file=~/fish%20config/completions/pkg.fish file=~/fish%20config/functions/missing.fish file=/outside/SECRET_FILE";
    fs::write(&records, inventory).unwrap();
    let conflicts = doctor();
    assert!(!conflicts.status.success());
    assert!(!output_text(&conflicts).contains("SECRET"));
    let check = report(&conflicts);
    assert_eq!(check["status"], "warn");
    let details = check["details"].as_str().unwrap();
    for issue in [
        "conf.d/shared.fish (pez: local/shared)",
        "outside the install target",
        "missing: themes/night sky.theme",
        "missing: completions/pkg.fish",
        "missing: functions/missing.fish",
    ] {
        assert!(details.contains(issue), "{details}");
    }
    assert_eq!(fs::read_to_string(&records).unwrap(), inventory);
    fs::create_dir_all(fish.join("functions")).unwrap();
    fs::write(fish.join("functions/safe.fish"), "").unwrap();
    fs::write(
        &records,
        "plugin=x file=~/fish%20config/functions/safe.fish\n",
    )
    .unwrap();
    assert_success(&doctor(), "disjoint inventories");
    fs::write(
        &records,
        "plugin=one file=~/fish%20config/functions/safe.fish\nplugin=SECRET commit=deadbee\n",
    )
    .unwrap();
    let partial = doctor();
    assert_eq!(report(&partial)["status"], "warn");
    assert!(!output_text(&partial).contains("SECRET"));

    fs::write(
        &records,
        "plugin=SECRET file=~/fish%20config/functions/../SECRET\n",
    )
    .unwrap();
    let unsafe_path = doctor();
    assert_eq!(report(&unsafe_path)["status"], "warn");
    assert!(!output_text(&unsafe_path).contains("SECRET"));
    #[cfg(unix)]
    {
        fs::remove_file(&records).unwrap();
        std::os::unix::fs::symlink(fish.join("fish_plugins"), &records).unwrap();
        assert_eq!(report(&doctor())["status"], "warn");
    }
}

#[test]
fn cli_doctor_checks_fisher_directory_claims_without_traversing_them() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let fish = root.join("fish");
    let plugin = root.join("example");
    let nested = plugin.join("functions/group");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("helper.fish"), "echo hello").unwrap();
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), &fish);
    assert_success(&run(&["install", plugin.to_str().unwrap()]), "install");
    fs::write(fish.join("config.fish"), "pez activate fish | source\n").unwrap();
    let group = fish.join("functions/group");
    fs::write(
        fish.join("fisher_records"),
        format!(
            "plugin=x file={}\n",
            group.display().to_string().replace(' ', "%20")
        ),
    )
    .unwrap();
    assert_success(&run(&["status", "--strict"]), "strict status");
    for present in [true, false] {
        if !present {
            fs::rename(&group, fish.join("aside")).unwrap();
        }
        let out = run(&["doctor", "--strict"]);
        assert!(!out.status.success());
        let text = output_text(&out);
        assert!(
            text.contains("listed by both managers") && text.contains("local/example"),
            "{text}"
        );
        assert!(
            text.contains(if present { "regular file" } else { "missing:" }),
            "{text}"
        );
    }
}

#[test]
fn cli_fisher_backup_counts_each_destination_once() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let fish = root.join("fish");
    let run = |args: &[&str]| {
        let mut cmd = pez_command();
        apply_test_env(&mut cmd, root, &root.join("data"), &fish);
        cmd.env("HOME", root).args(args).output().unwrap()
    };
    install_local_plugin(root);
    let installed = fish.join("conf.d/plugin.fish");
    let alias = fish.join("conf.d/PLUGIN.fish");
    let shared = alias.exists();
    if !shared {
        fs::write(&alias, "independent").unwrap();
    }
    fs::write(fish.join("fish_plugins"), "example/other\n").unwrap();
    fs::write(
        fish.join("fisher_records"),
        "plugin=other file=~/fish/conf.d/PLUGIN.fish\n",
    )
    .unwrap();
    let report = run(&["doctor", "--format", "json"]);
    assert_success(&report, "doctor");
    assert_eq!(
        output_text(&report).contains("listed by both managers"),
        shared
    );
    assert_success(&run(&["snapshot", "create", "mixed", "--fisher"]), "backup");
    let list = parse_json_stdout(&run(&["snapshot", "list", "--format", "json"]));
    assert_eq!(list[0]["files"], if shared { 5 } else { 6 });
    fs::remove_file(&installed).unwrap();
    if !shared {
        fs::remove_file(&alias).unwrap();
    }
    assert_success(&run(&["snapshot", "restore", "mixed"]), "restore");
    assert_eq!(fs::read_to_string(installed).unwrap(), "echo installed\n");
    assert_eq!(
        fs::read_to_string(alias).unwrap(),
        if shared {
            "echo installed\n"
        } else {
            "independent"
        }
    );
}

#[test]
fn cli_doctor_strict_accepts_local_plugins_without_a_cache() {
    let temp = tempdir().unwrap();
    let config = temp.path().join("config");
    let data = temp.path().join("data");
    let fish = temp.path().join("fish");
    let plugin = make_local_plugin(temp.path(), "local-plugin");
    let install = run_pez(
        &["install", plugin.to_str().unwrap()],
        &config,
        &data,
        &fish,
    );
    assert_success(&install, "install");
    fs::write(fish.join("config.fish"), "pez activate fish | source\n").unwrap();
    let doctor = run_pez(
        &["doctor", "--strict", "--format", "json"],
        &config,
        &data,
        &fish,
    );
    assert_success(&doctor, "doctor --strict");
    let checks = parse_json_stdout(&doctor);
    let readiness = checks
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["name"] == "event_hook_readiness")
        .unwrap();
    assert!(
        readiness["details"]
            .as_str()
            .unwrap()
            .contains("unconfirmed")
    );
    let raw = run_pez(&["activate", "fish", "--check"], &config, &data, &fish);
    assert_eq!(raw.status.code(), Some(1));
    assert!(raw.stdout.is_empty());
    assert!(output_text(&raw).contains("unconfirmed"));
    assert!(
        checks
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["status"] == "ok")
    );
}

#[test]
fn pruning_all_plugins_requires_confirmation_even_with_force() {
    for config in ["", "plugins = []\n"] {
        let tmp = tempdir().unwrap();
        let config_dir = tmp.path().join("config");
        let data_dir = tmp.path().join("data");
        let target_dir = tmp.path().join("fish");
        let plugin = make_local_plugin(tmp.path(), "keep");
        let run = |args: &[&str]| run_pez(args, &config_dir, &data_dir, &target_dir);
        assert_success(&run(&["install", plugin.to_str().unwrap()]), "install");
        fs::write(config_dir.join("pez.toml"), config).unwrap();
        let lock = config_dir.join("pez-lock.toml");
        let before = fs::read(&lock).unwrap();
        let installed = target_dir.join("conf.d/keep.fish");

        let plain = run(&["prune", "--dry-run", "--force"]);
        assert_success(&plain, "preview");
        assert!(
            String::from_utf8(plain.stdout)
                .unwrap()
                .contains("remove local/keep")
        );
        let to_remove = run(&["prune", "--dry-run", "--force", "--format", "json"]);
        assert_success(&to_remove, "preview JSON");
        let report = parse_json_stdout(&to_remove);
        assert_eq!(report["operation"], "prune");
        assert_eq!(report["requires_confirmation"], true);
        assert_eq!(report["changes"][0]["files"][0]["startup"], true);
        let skip = run(&["prune", "--dry-run", "--format", "json"]);
        assert_success(&skip, "preview skip");
        assert_eq!(parse_json_stdout(&skip)["changes"][0]["action"], "skip");
        fs::write(&installed, "edited").unwrap();
        let blocked = run(&["prune", "--dry-run", "--force", "--format", "json"]);
        assert!(!blocked.status.success());
        assert_eq!(
            parse_json_stdout(&blocked)["changes"][0]["reason"],
            "file_conflict"
        );
        assert_eq!(fs::read(&lock).unwrap(), before);
        fs::write(&installed, "echo installed\n").unwrap();
        for args in [
            &["prune", "--force"][..],
            &["install", "--prune", "--force"][..],
        ] {
            let output = run(args);
            assert!(!output.status.success(), "{args:?} with {config:?}");
            assert!(output_text(&output).contains("Prune process aborted"));
            assert_eq!(fs::read(&lock).unwrap(), before);
            assert_eq!(fs::read_to_string(&installed).unwrap(), "echo installed\n");
        }
        assert_success(&run(&["prune", "--force", "--yes"]), "confirmed prune");
        assert!(!installed.exists());
        assert!(plugin.join("conf.d/keep.fish").exists());
    }
}

#[test]
fn writers_cannot_share_config_cache_or_fish_files() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    let tmp = tempdir().unwrap();
    let base = tmp.path();
    let config = base.join("config");
    let data = base.join("data");
    let fish = base.join("fish");
    let plugin = make_local_plugin(base, "keep");
    let install = ["install", plugin.to_str().unwrap()];
    assert_success(&run_pez(&install, &config, &data, &fish), "initial install");
    fs::write(config.join("pez.toml"), "plugins = []\n").unwrap();
    let before = fs::read(config.join("pez-lock.toml")).unwrap();

    let mut command = pez_command();
    apply_test_env(&mut command, &config, &data, &fish);
    let mut writer = command
        .args(["prune", "--force"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let errors = BufReader::new(writer.stderr.take().unwrap());
    assert!(errors.lines().any(|line| line.unwrap().contains("[y/N]")));

    let other = make_local_plugin(base, "other");
    let second = ["install", other.to_str().unwrap()];
    let independent = base.join("independent");
    for (config_root, cache_root, fish_root) in [
        (&config, &independent, &independent),
        (&independent, &data, &independent),
        (&independent, &independent, &fish),
    ] {
        let out = run_pez(&second, config_root, cache_root, fish_root);
        assert!(!out.status.success(), "{}", output_text(&out));
        assert!(
            output_text(&out).contains("another pez"),
            "{}",
            output_text(&out)
        );
    }
    #[cfg(unix)]
    {
        let alternate = base.join("linked-config");
        fs::create_dir(&alternate).unwrap();
        std::os::unix::fs::symlink(config.join("pez.toml"), alternate.join("pez.toml")).unwrap();
        let out = run_pez(&second, &alternate, &independent, &independent);
        assert!(!out.status.success());
        assert!(output_text(&out).contains("another pez"));
    }
    assert_success(
        &run_pez(&["verify"], &config, &data, &fish),
        "read-only verify",
    );
    assert_success(
        &run_pez(&second, &independent, &independent, &independent),
        "separate roots",
    );
    assert_eq!(fs::read(config.join("pez-lock.toml")).unwrap(), before);
    assert!(!fish.join("conf.d/other.fish").exists());
    writer.kill().unwrap();
    writer.wait().unwrap();
    assert_success(
        &run_pez(&second, &config, &data, &fish),
        "retry after process exit",
    );
}

#[test]
fn cli_init_creates_config() {
    let temp = tempdir().unwrap();
    let config_dir = temp.path().join("config");
    let data_dir = temp.path().join("data");
    let target_dir = temp.path().join("fish");

    let mut cmd = pez_command();
    apply_test_env(&mut cmd, &config_dir, &data_dir, &target_dir);
    let output = cmd.arg("init").output().unwrap();

    assert!(
        output.status.success(),
        "init failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(config_dir.join("pez.toml").exists());
}

fn install_local_plugin(root: &Path) -> PathBuf {
    let plugin = make_local_plugin(root, "plugin");
    let output = run_pez(
        &["install", plugin.to_str().unwrap()],
        root,
        &root.join("data"),
        &root.join("fish"),
    );
    assert_success(&output, "install");
    plugin
}

fn assert_install_rejected(root: &Path, args: &[&str]) {
    let state = || {
        ["pez.toml", "pez-lock.toml"]
            .map(|file| fs::read_to_string(root.join(file)).map_err(|e| e.kind()))
    };
    let before = state();
    let output = run_pez(args, root, &root.join("data"), &root.join("fish"));
    assert!(
        !output.status.success(),
        "{args:?} {}",
        output_text(&output)
    );
    assert_eq!(state(), before, "{args:?}");
}

#[test]
fn cli_info_describes_locked_assets_without_config_or_source() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("fish");
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let plugin = make_local_plugin(root, "demo");
    fs::create_dir_all(plugin.join("themes")).unwrap();
    fs::write(plugin.join("themes/night sky.theme"), "SECRET").unwrap();
    fs::create_dir_all(plugin.join("functions")).unwrap();
    fs::write(plugin.join("functions/demo.fish"), "echo hello").unwrap();
    assert_success(&run(&["dev", plugin.to_str().unwrap()]), "dev");
    fs::remove_dir_all(&plugin).unwrap();
    fs::remove_file(config.join("pez.toml")).unwrap();
    fs::remove_file(fish.join("conf.d/demo.fish")).unwrap();
    fs::write(fish.join("functions/demo.fish"), "SECRET").unwrap();

    let out = run(&["info", "local/demo", "--format", "json"]);
    assert_success(&out, "local info");
    let info = parse_json_stdout(&out);
    assert_eq!(info["repo"], "local/demo");
    assert_eq!(info["name"], "demo");
    assert_eq!(info["source"], serde_json::json!(plugin));
    assert_eq!(info["commit"], "local");
    assert_eq!(info["source_sha256"].as_str().unwrap().len(), 64);
    assert_eq!(info["target_dir"], serde_json::json!(fish));
    assert!(info["description"].as_str().unwrap().contains("1 theme"));
    assert_eq!(
        info["files"],
        serde_json::json!([
            {"path": Path::new("conf.d").join("demo.fish"), "status":"missing"},
            {"path": Path::new("functions").join("demo.fish"), "status":"modified"},
            {"path": Path::new("themes").join("night sky.theme"), "status":"verified"}
        ])
    );
    assert!(!output_text(&out).contains("SECRET"));
    assert!(!config.join("pez.toml").exists() && !plugin.exists());
    assert!(!fish.join("conf.d/demo.fish").exists());
}

#[test]
fn cli_info_uses_the_locked_selector_and_hides_unsafe_source_urls() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let fish = root.join("fish");
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    let report = || run(&["info", "owner/demo", "--format", "json"]);
    let lock = root.join("pez-lock.toml");
    let sha = "a".repeat(40);
    let contents = format!(
        r#"version = 2
[[plugins]]
name = "demo\nline"
repo = "owner/demo"
source = "https://SECRET@example.org/owner/demo"
commit_sha = "{sha}"
selector = {{ tag = "v2" }}
files = []
"#
    );
    fs::write(&lock, &contents).unwrap();
    fs::write(
        root.join("pez.toml"),
        "plugins = [{repo='owner/demo',branch='main'}]",
    )
    .unwrap();
    let out = report();
    assert_success(&out, "remote info");
    let info = parse_json_stdout(&out);
    assert_eq!(info["source"], "[redacted]");
    assert_eq!(info["selector"], "tag:v2");
    assert_eq!(info["commit"], sha);
    let text = run(&["info", "owner/demo"]);
    assert_success(&text, "text");
    let text = output_text(&text);
    assert!(text.contains("tag:v2") && text.contains(r"demo\nline"));
    assert!(!text.contains("SECRET") && !output_text(&out).contains("SECRET"));
    assert!(!data.exists() && !fish.exists());

    let legacy = contents
        .replace("selector = { tag = \"v2\" }", "")
        .replace(&sha, "invalid");
    fs::write(&lock, legacy).unwrap();
    let out = report();
    assert_success(&out, "unknown revision and selector");
    let info = parse_json_stdout(&out);
    assert!(info["commit"].is_null() && info["selector"].is_null());

    let missing = run(&["info", "owner/other", "--format", "json"]);
    assert!(!missing.status.success() && missing.stdout.is_empty());
    fs::write(&lock, contents.replace("version = 2", "version = 999")).unwrap();
    let invalid = report();
    assert!(!invalid.status.success() && invalid.stdout.is_empty());
}

#[test]
fn cli_themes_reports_only_managed_themes_in_path_order() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("target");
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let themes = || run(&["themes", "--format", "json"]);
    let empty = themes();
    assert_success(&empty, "no lockfile");
    assert_eq!(parse_json_stdout(&empty), serde_json::json!([]));
    assert!(!config.exists() && !data.exists() && !fish.exists());

    let first = make_local_plugin(root, "first");
    let second = make_local_plugin(root, "second");
    for (plugin, name) in [(&first, "z.theme"), (&second, "dark/night sky.theme")] {
        let path = plugin.join("themes").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "SECRET").unwrap();
        assert_success(&run(&["install", plugin.to_str().unwrap()]), "install");
    }
    let night = Path::new("themes").join("dark/night sky.theme");
    let last = Path::new("themes").join("z.theme");
    fs::write(fish.join("themes/other.theme"), "unmanaged").unwrap();
    fs::write(config.join("pez.toml"), "invalid live config").unwrap();
    fs::remove_dir_all(first).unwrap();
    fs::write(fish.join(&last), "local edit").unwrap();

    let listed = themes();
    assert_success(&listed, "list themes");
    assert_eq!(
        parse_json_stdout(&listed),
        serde_json::json!([
            {"path":night,"repo":"local/second","status":"verified"},
            {"path":last,"repo":"local/first","status":"modified"}
        ])
    );
    let paths = run(&[
        "files",
        "--all",
        "--dir",
        "themes",
        "--format",
        "json",
        "--verified-only",
    ]);
    assert_success(&paths, "verified themes");
    assert_eq!(
        parse_json_stdout(&paths),
        serde_json::json!([fish.join(&night)])
    );
    fs::remove_file(fish.join(&night)).unwrap();
    let text = run(&["themes"]);
    assert_success(&text, "missing theme");
    assert!(output_text(&text).contains("missing"));
    assert!(!output_text(&text).contains("SECRET"));
    assert_eq!(fs::read_to_string(fish.join(last)).unwrap(), "local edit");
    assert!(!fish.join(&night).exists());

    fs::write(config.join("pez-lock.toml"), "invalid").unwrap();
    let bad = themes();
    assert!(!bad.status.success() && bad.stdout.is_empty());
}

#[test]
fn cli_distinguishes_local_plugins_with_the_same_directory_name() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let fish = root.join("fish");
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    let first = make_local_plugin(&root.join("one"), "demo");
    let other = make_local_plugin(&root.join("two"), "demo");
    let config = root.join("pez.toml");
    let sources = format!(
        "[[plugins]]\npath = '{}'\n[[plugins]]\npath = '{}'\n",
        first.display(),
        other.display()
    );
    fs::write(&config, &sources).unwrap();
    assert_install_rejected(root, &["install"]);
    for id in ["", "..", "../outside", "local/other", "demo"] {
        fs::write(&config, format!("{sources}local_id = '{id}'\n")).unwrap();
        assert_install_rejected(root, &["install"]);
    }

    fs::write(&config, format!("{sources}local_id = 'second'\n")).unwrap();
    assert_success(&run(&["config", "validate"]), "distinct local IDs");
    assert_install_rejected(root, &["install"]);
    assert!(!fish.join("conf.d/demo.fish").exists());
    fs::rename(
        other.join("conf.d/demo.fish"),
        other.join("conf.d/two.fish"),
    )
    .unwrap();
    assert_success(&run(&["install"]), "install");
    assert_success(&run(&["lock", "--check"]), "check");
    fs::remove_file(fish.join("conf.d/two.fish")).unwrap();
    assert_success(&run(&["install", "--locked"]), "locked install");
    assert!(fish.join("conf.d/two.fish").is_file());
    assert_success(
        &run(&["uninstall", "--force", "local/demo"]),
        "remove first",
    );
    assert!(!fish.join("conf.d/demo.fish").exists());
    assert!(fish.join("conf.d/two.fish").is_file());
    assert!(fs::read_to_string(&config).unwrap().contains("local_id"));
    assert_success(&run(&["lock", "--check"]), "check remaining");
    assert_success(
        &run(&["uninstall", "--force", "local/second"]),
        "remove other",
    );
    assert!(!fish.join("conf.d/two.fish").exists());
    assert!(first.join("conf.d/demo.fish").is_file());
    assert!(other.join("conf.d/two.fish").is_file());
}

#[test]
fn cli_reports_excluded_plugin_files_without_copying_or_naming_them() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let source = make_local_plugin(root, "demo");
    let dir = source.join("functions/assets");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("PRIVATE.json"), "SECRET").unwrap();
    fs::write(dir.join("helper.fish"), "true").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("/does/not/exist", source.join("themes")).unwrap();
    let fish = root.join("fish");
    let path = source.to_str().unwrap();
    for args in [
        &["install", path, "--dry-run", "--format", "json"][..],
        &["install", path, "--json"],
    ] {
        let output = run_pez(args, root, &root.join("data"), &fish);
        assert_success(&output, "check excluded files");
        parse_json_stdout(&output);
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(
            diagnostic.contains("local/demo")
                && diagnostic.contains(if cfg!(unix) { "links (2)" } else { "links (1)" }),
            "{diagnostic}"
        );
        let text = output_text(&output);
        assert!(!text.contains("PRIVATE") && !text.contains("SECRET"));
    }
    assert!(fish.join("functions/assets/helper.fish").is_file());
    assert!(!fish.join("functions/assets/PRIVATE.json").exists());
    assert!(!fish.join("themes").is_symlink());
    let lock = fs::read_to_string(root.join("pez-lock.toml")).unwrap();
    assert!(lock.contains("helper.fish") && !lock.contains("PRIVATE"));
}

#[test]
fn cli_local_upgrade_refreshes_only_requested_changes() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let plugin = install_local_plugin(root);
    let file = root.join("fish/conf.d/plugin.fish");
    let source = plugin.join("conf.d/plugin.fish");
    let lock = root.join("pez-lock.toml");
    let original = fs::read(&lock).unwrap();
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), &root.join("fish"));
    let refresh = ["upgrade", "--include-local", "local/plugin"];
    let plan = || run(&["plan", "--json"]);
    assert_eq!(parse_json_stdout(&plan())["changes"][0]["action"], "skip");
    fs::write(&source, "updated\n").unwrap();
    assert_eq!(
        parse_json_stdout(&plan())["changes"][0]["action"],
        "upgrade"
    );
    assert_success(&run(&["upgrade"]), "default skip");
    let diff = run(&["diff", "--include-local", "local/plugin"]);
    assert_success(&diff, "local diff");
    assert!(output_text(&diff).contains("+updated"));
    assert_success(
        &run(&["upgrade", "--include-local", "--dry-run"]),
        "preview",
    );
    assert_eq!(fs::read(&lock).unwrap(), original);
    assert_eq!(fs::read_to_string(&file).unwrap(), "echo installed\n");
    assert_success(&run(&refresh), "apply");
    assert_eq!(fs::read_to_string(&file).unwrap(), "updated\n");
    assert_success(&run(&["lock", "--check"]), "verify source digest");
    let updated = fs::read(&lock).unwrap();
    let same = run(&["upgrade", "--include-local", "--json"]);
    assert_success(&same, "unchanged");
    assert!(parse_json_stdout(&same).to_string().contains("up_to_date"));
    assert_eq!(fs::read(&lock).unwrap(), updated);
    fs::remove_file(&source).unwrap();
    assert!(!plan().status.success());
    assert!(!run(&refresh).status.success());
    assert!(file.is_file());
    fs::write(plugin.join("conf.d/new.fish"), "renamed\n").unwrap();
    fs::write(&file, "edited\n").unwrap();
    assert!(!run(&refresh).status.success());
    assert_eq!(fs::read_to_string(&file).unwrap(), "edited\n");
    assert_eq!(fs::read(&lock).unwrap(), updated);
    fs::write(&file, "updated\n").unwrap();
    assert_success(&run(&refresh), "rename");
    assert!(!file.exists());
    assert_eq!(
        fs::read_to_string(root.join("fish/conf.d/new.fish")).unwrap(),
        "renamed\n"
    );
}

#[test]
fn cli_install_local_plugin_copies_files() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let plugin = install_local_plugin(root);
    let fish = root.join("fish");
    let installed = fish.join("conf.d/plugin.fish");
    assert_eq!(fs::read_to_string(&installed).unwrap(), "echo installed\n");
    assert!(root.join("pez.toml").exists());
    assert!(root.join("pez-lock.toml").exists());

    fs::write(plugin.join("conf.d/plugin.fish"), "updated").unwrap();
    let output = run_pez(&["install", "--force"], root, &root.join("data"), &fish);
    assert_success(&output, "reinstall");
    assert_eq!(fs::read_to_string(installed).unwrap(), "updated");
}

#[test]
fn cli_install_rejects_unmanaged_files_before_copying_any_plugin() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let first = make_local_plugin(root, "first");
    let last = make_local_plugin(root, "last");
    let conf = root.join("fish/conf.d");
    fs::create_dir_all(&conf).unwrap();
    let unmanaged = conf.join("last.fish");
    fs::write(&unmanaged, "personal").unwrap();

    let first = first.to_str().unwrap();
    let last = last.to_str().unwrap();
    assert_install_rejected(root, &["install", "--force", first, last]);
    assert!(!conf.join("first.fish").exists());
    assert_eq!(fs::read_to_string(unmanaged).unwrap(), "personal");
}

#[test]
fn cli_install_rejects_two_plugins_claiming_the_same_file() {
    for from_config in [false, true] {
        let temp = tempdir().unwrap();
        let root = temp.path();
        let first = make_local_plugin(root, "first");
        let last = make_local_plugin(root, "last");
        fs::write(last.join("conf.d/first.fish"), "conflict").unwrap();
        let first = first.to_str().unwrap();
        let last = last.to_str().unwrap();
        if from_config {
            let config = format!("[[plugins]]\npath = '{first}'\n[[plugins]]\npath = '{last}'\n");
            fs::write(root.join("pez.toml"), config).unwrap();
            assert_install_rejected(root, &["install"]);
        } else {
            assert_install_rejected(root, &["install", first, last]);
        }
        assert!(!root.join("fish/conf.d/first.fish").exists());
        assert!(!root.join("fish/conf.d/last.fish").exists());
    }
}

#[test]
fn cli_install_checks_case_aliases_before_copying() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let first = make_local_plugin(root, "first");
    let second = make_local_plugin(root, "second");
    fs::write(second.join("conf.d/FIRST.fish"), "different").unwrap();
    let config = root.join("pez.toml");
    let specs = format!(
        "plugins = [{{path = '{}'}}, {{path = '{}'}}]",
        first.display(),
        second.display()
    );
    fs::write(&config, &specs).unwrap();
    let insensitive = root.join("FIRST").exists();
    let fish = root.join("fish");
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), &fish);
    for args in [
        &["plan", "--json"][..],
        &["install", "--dry-run", "--format", "json"],
    ] {
        let out = run(args);
        assert_eq!(out.status.success(), !insensitive, "{}", output_text(&out));
        let report = parse_json_stdout(&out);
        let last = &report["changes"][1];
        if insensitive {
            assert_eq!(last["reason"], "file_conflict");
            let details = last["details"].as_str().unwrap();
            assert!(details.contains("FIRST.fish") && details.contains("first.fish"));
        } else {
            assert_eq!(last["action"], "install");
        }
        assert!(!fish.exists() && !root.join("data").exists());
    }
    let out = run(&["install"]);
    assert_eq!(out.status.success(), !insensitive, "{}", output_text(&out));
    assert_eq!(fs::read_to_string(&config).unwrap(), specs);
    if insensitive {
        assert!(!fish.join("conf.d").exists());
        assert!(output_text(&out).contains("FIRST.fish"));
    } else {
        assert_eq!(
            fs::read_to_string(fish.join("conf.d/FIRST.fish")).unwrap(),
            "different"
        );
        assert_eq!(
            fs::read_to_string(fish.join("conf.d/first.fish")).unwrap(),
            "echo installed\n"
        );
    }
}

#[test]
fn cli_preserves_case_aliases_owned_by_another_plugin() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let fish = root.join("fish");
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), &fish);
    install_local_plugin(root);
    let insensitive = root.join("FISH").exists();
    let other = make_local_plugin(root, "other");
    fs::write(other.join("conf.d/PLUGIN.fish"), "another copy").unwrap();
    let path = fish.join("conf.d/plugin.fish");
    fs::remove_file(&path).unwrap();
    let preview = run(&["install", "--dry-run", other.to_str().unwrap()]);
    assert_eq!(
        preview.status.success(),
        !insensitive,
        "{}",
        output_text(&preview)
    );
    assert!(!path.exists());

    fs::write(&path, "echo installed\n").unwrap();
    let lock = root.join("pez-lock.toml");
    let mut state: toml::Value = toml::from_str(&fs::read_to_string(&lock).unwrap()).unwrap();
    let mut alias = state["plugins"][0].clone();
    alias["source"] = other.to_str().unwrap().into();
    alias["repo"] = "local/other".into();
    alias["name"] = "other".into();
    alias["files"][0]["name"] = "PLUGIN.fish".into();
    state["plugins"].as_array_mut().unwrap().push(alias);
    fs::write(&lock, toml::to_string(&state).unwrap()).unwrap();
    let before = fs::read(&lock).unwrap();
    let checks = parse_json_stdout(&run(&["doctor", "--format", "json"]));
    let duplicate = checks
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "duplicates")
        .unwrap();
    assert_eq!(
        duplicate["status"],
        if insensitive { "error" } else { "ok" }
    );
    let focused = run(&["doctor", "--plugin", "local/plugin"]);
    assert_eq!(
        output_text(&focused).contains("conflicting destinations"),
        insensitive
    );
    let verify = run(&["verify"]);
    assert_eq!(
        output_text(&verify).contains("Duplicate locked file"),
        insensitive
    );
    let preview = run(&[
        "uninstall",
        "--dry-run",
        "--force",
        "--format",
        "json",
        "local/plugin",
    ]);
    assert_eq!(
        preview.status.success(),
        !insensitive,
        "{}",
        output_text(&preview)
    );
    let change = &parse_json_stdout(&preview)["changes"][0];
    if insensitive {
        assert_eq!(change["reason"], "file_conflict");
        assert!(
            !run(&["uninstall", "--force", "local/plugin"])
                .status
                .success()
        );
    } else {
        assert_eq!(change["action"], "remove");
    }
    assert_eq!(fs::read(&lock).unwrap(), before);
    assert_eq!(fs::read_to_string(path).unwrap(), "echo installed\n");
}

#[test]
fn cli_why_file_reports_every_recorded_owner_without_writing() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let fish = root.join("fish");
    install_local_plugin(root);
    let lock = root.join("pez-lock.toml");
    let dest = fish.join("conf.d/plugin.fish");
    let run = |file: &str| {
        let mut cmd = pez_command();
        apply_test_env(&mut cmd, root, &root.join("absent-data"), &fish);
        cmd.env("PEZ_HISTORY", "1")
            .args(["why", "--file", file, "--format", "json"])
            .output()
            .unwrap()
    };
    let found = run(dest.to_str().unwrap());
    assert_success(&found, "absolute lookup");
    let expected = parse_json_stdout(&found);
    assert_eq!(expected["matches"][0]["repo"], "local/plugin");
    assert_eq!(expected["matches"][0]["status"], "verified");
    assert_eq!(expected["matches"][0]["commit"], "local");
    assert_eq!(expected, parse_json_stdout(&run("./conf.d/plugin.fish")));
    assert_eq!(
        run("conf.d/PLUGIN.fish").status.success(),
        fish.join("conf.d/PLUGIN.fish").exists()
    );

    let mut state: toml::Value = toml::from_str(&fs::read_to_string(&lock).unwrap()).unwrap();
    let mut extra = state["plugins"][0].clone();
    extra["repo"] = "another/owner".into();
    extra["source"] = "https://SECRET@example.org/another/owner".into();
    extra["commit_sha"] = "SECRET".into();
    state["plugins"].as_array_mut().unwrap().push(extra);
    fs::write(&lock, toml::to_string(&state).unwrap()).unwrap();
    let initial = fs::read(&lock).unwrap();
    fs::write(&dest, "SECRET edited contents").unwrap();
    let out = run("conf.d/plugin.fish");
    assert_success(&out, "shared owner");
    assert!(!output_text(&out).contains("SECRET"));
    let owners = parse_json_stdout(&out);
    assert_eq!(owners["matches"].as_array().unwrap().len(), 2);
    assert_eq!(owners["matches"][0]["repo"], "another/owner");
    assert_eq!(owners["matches"][1]["status"], "modified");
    fs::remove_file(&dest).unwrap();
    let missing = run("conf.d/plugin.fish");
    assert_eq!(
        parse_json_stdout(&missing)["matches"][0]["status"],
        "missing"
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&lock, &dest).unwrap();
        let out = run("conf.d/plugin.fish");
        assert_eq!(parse_json_stdout(&out)["matches"][0]["status"], "unsafe");
    }
    let unknown = run("functions/untracked.fish");
    assert!(!unknown.status.success());
    assert_eq!(
        parse_json_stdout(&unknown)["matches"],
        serde_json::json!([])
    );
    for path in [
        "../fish/conf.d/plugin.fish",
        "conf.d/../conf.d/plugin.fish",
        lock.to_str().unwrap(),
    ] {
        let out = run(path);
        assert!(!out.status.success() && out.stdout.is_empty());
    }
    assert_eq!(fs::read(lock).unwrap(), initial);
    assert!(!root.join("absent-data").exists());
}

#[test]
fn cli_conflicts_collects_all_claims_and_incomplete_checks() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let fish = root.join("fish");
    let data = root.join("no-cache");
    let plugin = install_local_plugin(root);
    let run = |strict| {
        let mut args = vec!["conflicts", "--format", "json"];
        if strict {
            args.push("--strict");
        }
        run_pez(&args, root, &data, &fish)
    };
    assert_success(&run(true), "matching source and lockfile");
    let other = make_local_plugin(root, "other");
    let config = root.join("pez.toml");
    let lock = root.join("pez-lock.toml");
    let initial = fs::read(&lock).unwrap();
    fs::write(&config, format!("plugins = [{{path='{}'}}, {{path='{}'}}, {{repo='upstream/absent'}}, {{path='{}/gone'}}]", plugin.display(), other.display(),root.display())).unwrap();
    fs::remove_file(fish.join("conf.d/plugin.fish")).unwrap();
    fs::write(other.join("conf.d/plugin.fish"), "SECRET").unwrap();
    fs::write(fish.join("conf.d/other.fish"), "SECRET").unwrap();
    fs::write(
        fish.join("fisher_records"),
        format!("plugin=SECRET file={}/conf.d/plugin.fish\n", fish.display()),
    )
    .unwrap();
    for source in [&plugin, &other] {
        fs::create_dir_all(source.join("themes")).unwrap();
        fs::write(source.join("themes/shared.theme"), "SECRET").unwrap();
    }
    fs::create_dir_all(other.join("conf.d/tree.fish")).unwrap();
    fs::write(other.join("conf.d/tree.fish/child.fish"), "").unwrap();
    fs::write(plugin.join("conf.d/tree.fish"), "").unwrap();
    let out = run(false);
    assert_success(&out, "all collisions");
    assert!(!output_text(&out).contains("SECRET"));
    let report = parse_json_stdout(&out);
    let rows = report["conflicts"].as_array().unwrap();
    assert_eq!(rows.len(), 5, "{report}");
    for (kind, path) in [
        ("unmanaged", "conf.d/other.fish"),
        ("shared", "conf.d/plugin.fish"),
        ("fisher", "conf.d/plugin.fish"),
        ("directory", "conf.d/tree.fish"),
        ("shared", "themes/shared.theme"),
    ] {
        assert!(
            rows.iter().any(|r| r["kind"] == kind && r["path"] == path),
            "{report}"
        );
    }
    assert_eq!(
        rows.last().unwrap()["repos"],
        serde_json::json!(["local/other", "local/plugin"])
    );
    assert_eq!(
        report["unchecked"],
        serde_json::json!(["local/gone", "upstream/absent"])
    );
    let strict = run(true);
    assert!(!strict.status.success());
    assert_eq!(parse_json_stdout(&strict), report);
    assert_eq!(fs::read(&lock).unwrap(), initial);
    assert!(!data.exists());
    assert!(!fish.join("themes").exists());
}

#[cfg(unix)]
#[test]
fn cli_conflicts_checks_unsafe_paths_and_unknown_fisher_ownership() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let fish = root.join("fish");
    let data = root.join("no-cache");
    let plugin = make_local_plugin(root, "local");
    fs::write(
        root.join("pez.toml"),
        format!("plugins = [{{path='{}'}}]", plugin.display()),
    )
    .unwrap();
    fs::create_dir(&fish).unwrap();
    fs::write(fish.join("fish_plugins"), "SECRET\n").unwrap();
    let run = || {
        run_pez(
            &["conflicts", "--strict", "--format", "json"],
            root,
            &data,
            &fish,
        )
    };
    let partial = run();
    assert!(!partial.status.success());
    assert_eq!(
        parse_json_stdout(&partial)["unchecked"],
        serde_json::json!(["fisher"])
    );
    std::os::unix::fs::symlink(&plugin, fish.join("conf.d")).unwrap();
    std::os::unix::fs::symlink(root.join("pez.toml"), fish.join("fisher_records")).unwrap();
    let report = parse_json_stdout(&run());
    assert_eq!(report["unchecked"], serde_json::json!(["fisher"]));
    assert!(
        report["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["kind"] == "unsafe" && r["path"] == "conf.d")
    );
    assert!(!root.join("pez-lock.toml").exists());
}

#[test]
fn cli_why_distinguishes_declared_names_from_autoload_filenames() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let fish = root.join("fish");
    let plugin = make_local_plugin(root, "toolbox");
    let extra = make_local_plugin(root, "extra");
    for dir in ["functions", "completions"] {
        fs::create_dir(plugin.join(dir)).unwrap();
    }
    let marker = root.join("executed");
    fs::write(
        plugin.join("functions/greet.fish"),
        format!("touch {}\nfunction $name\nend\n", marker.display()),
    )
    .unwrap();
    fs::write(
        plugin.join("completions/git.fish"),
        "complete -c $command\n",
    )
    .unwrap();
    fs::write(
        extra.join("conf.d/extra.fish"),
        "# function ignored\nfunction greet; echo SECRET; end\ncomplete -c git -a SECRET\n",
    )
    .unwrap();
    let installed = run_pez(
        &["install", plugin.to_str().unwrap(), extra.to_str().unwrap()],
        root,
        &data,
        &fish,
    );
    assert_success(&installed, "install");
    let run = |args: &[&str]| {
        let mut cmd = pez_command();
        apply_test_env(&mut cmd, root, &data, &fish);
        cmd.args(["why", "--format", "json"])
            .args(args)
            .output()
            .unwrap()
    };
    for (args, line) in [(vec!["greet"], 2), (vec!["--completion", "git"], 3)] {
        let out = run(&args);
        assert_success(&out, "name lookup");
        assert!(!output_text(&out).contains("SECRET"));
        let report = parse_json_stdout(&out);
        let matches = report["matches"].as_array().unwrap();
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0]["repo"], "local/extra");
        assert_eq!(matches[0]["evidence"], "declaration");
        assert_eq!(matches[0]["line"], line);
        assert_eq!(matches[1]["evidence"], "filename");
        assert!(matches[1]["line"].is_null());
        assert!(!report["unchecked"].as_array().unwrap().is_empty());
    }
    for args in [
        vec![],
        vec!["greet", "--completion", "git"],
        vec!["--file", "functions/greet.fish", "greet"],
    ] {
        assert!(!run(&args).status.success());
    }
    fs::remove_file(fish.join("functions/greet.fish")).unwrap();
    let report = parse_json_stdout(&run(&["greet"]));
    assert_eq!(report["matches"][1]["status"], "missing");
    let path = fish.join("conf.d/extra.fish");
    for text in [
        "function greet\0end".to_owned(),
        "function greet\n".repeat(80_000),
    ] {
        fs::write(&path, text).unwrap();
        assert_eq!(
            parse_json_stdout(&run(&["greet"]))["matches"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    #[cfg(unix)]
    {
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(extra.join("conf.d/extra.fish"), &path).unwrap();
        assert_eq!(
            parse_json_stdout(&run(&["greet"]))["matches"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    assert!(!marker.exists());
}

#[test]
fn cli_conflicts_compares_distinct_function_providers_per_view() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let fish = root.join("fish");
    let one = make_local_plugin(root, "one");
    let two = make_local_plugin(root, "two");
    fs::create_dir(one.join("functions")).unwrap();
    fs::write(one.join("functions/hint.fish"), "function solo; end\n").unwrap();
    let first = one.join("conf.d/one.fish");
    let second = two.join("conf.d/two.fish");
    fs::write(
        &first,
        "function solo; end\nfunction greet; echo SECRET; end\ncomplete -c git -a one\n",
    )
    .unwrap();
    fs::write(
        &second,
        "function hint; end\nfunction greet; end\ncomplete -c git -a two\n",
    )
    .unwrap();
    let run = || {
        run_pez(
            &["conflicts", "--format", "json", "--strict"],
            root,
            &data,
            &fish,
        )
    };
    fs::write(
        root.join("pez.toml"),
        format!(
            "plugins = [{{path='{}'}}, {{path='{}'}}]",
            one.display(),
            two.display()
        ),
    )
    .unwrap();
    let report = run();
    assert!(!report.status.success());
    assert!(!output_text(&report).contains("SECRET"));
    let report = parse_json_stdout(&report);
    assert_eq!(report["conflicts"], serde_json::json!([]));
    let duplicates = report["duplicate_functions"].as_array().unwrap();
    assert_eq!(duplicates.len(), 1);
    assert_eq!(duplicates[0]["name"], "greet");
    assert_eq!(duplicates[0]["scope"], "candidate");
    assert_eq!(duplicates[0]["providers"][0]["repo"], "local/one");
    assert_eq!(duplicates[0]["providers"][1]["path"], "conf.d/two.fish");
    assert_eq!(duplicates[0]["providers"][1]["line"], 2);
    assert_success(&run_pez(&["install"], root, &data, &fish), "install");
    let installed = parse_json_stdout(&run());
    assert_eq!(
        installed["duplicate_functions"].as_array().unwrap().len(),
        1
    );
    assert_eq!(installed["duplicate_functions"][0]["scope"], "installed");
    fs::write(&first, "function solo; end\n").unwrap();
    fs::write(&second, "function $dynamic; end\n").unwrap();
    let changed = parse_json_stdout(&run());
    assert_eq!(
        changed["duplicate_functions"],
        installed["duplicate_functions"]
    );
    assert_eq!(changed["unchecked"], serde_json::json!(["local/two"]));
    fs::write(
        fish.join("conf.d/two.fish"),
        "function hint; end\nfunction renamed; end\n",
    )
    .unwrap();
    fs::write(&second, "function greet; end\n").unwrap();
    assert_success(
        &run(),
        "no false duplicate when a name moves between plugins",
    );
    fs::write(&second, vec![0xff]).unwrap();
    let partial = run();
    assert!(!partial.status.success());
    let report = parse_json_stdout(&partial);
    assert_eq!(report["duplicate_functions"], serde_json::json!([]));
    assert_eq!(report["unchecked"], serde_json::json!(["local/two"]));
}

#[test]
fn cli_conflicts_diff_only_shows_explicit_shared_text() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("no-cache");
    let fish = root.join("fish");
    let one = make_local_plugin(root, "one");
    let two = make_local_plugin(root, "two");
    let third = make_local_plugin(root, "three");
    let path = "conf.d/shared.fish";
    fs::write(
        root.join("pez.toml"),
        format!(
            "plugins = [{{path='{}'}},{{path='{}'}},{{path='{}'}}]",
            two.display(),
            one.display(),
            third.display()
        ),
    )
    .unwrap();
    fs::write(
        one.join(path),
        "function PRIVATE_HEADER\necho BEFORE\necho PRIVATE_CONTEXT\nend\n",
    )
    .unwrap();
    fs::write(
        two.join(path),
        "function PRIVATE_HEADER\necho AFTER\u{1b}[31m\u{202e}\necho PRIVATE_CONTEXT\nend\n",
    )
    .unwrap();
    fs::copy(one.join(path), third.join(path)).unwrap();
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    for args in [vec!["conflicts"], vec!["conflicts", "--format", "json"]] {
        let out = run(&args);
        assert_success(&out, "summary");
        let text = output_text(&out);
        assert!(!text.contains("BEFORE") && !text.contains("AFTER"));
    }
    let diff = run(&["conflicts", "--diff", path]);
    assert_success(&diff, "shared local text");
    let text = output_text(&diff);
    for expected in [
        "local/one",
        "local/three",
        "local/two",
        "-echo BEFORE",
        "+echo AFTER",
        "identical",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    assert!(!text.contains(['\u{1b}', '\u{202e}']));
    assert!(!text.contains("PRIVATE_CONTEXT"));
    assert!(!text.contains("PRIVATE_HEADER"));
    assert_eq!(
        diff.stdout,
        run(&["conflicts", "--diff", fish.join(path).to_str().unwrap()]).stdout
    );
    for args in [
        vec!["conflicts", "--diff", "conf.d/one.fish"],
        vec!["conflicts", "--diff", "conf.d/../conf.d/shared.fish"],
        vec!["conflicts", "--diff", path, "--format", "json"],
        vec!["conflicts", "--diff", path, "--strict"],
    ] {
        let out = run(&args);
        assert!(!out.status.success() && out.stdout.is_empty());
    }
    for bytes in [
        vec![0xff],
        b"SECRET\0".to_vec(),
        vec![b'x'; 1024 * 1024 + 1],
    ] {
        fs::write(two.join(path), bytes).unwrap();
        let out = run(&["conflicts", "--diff", path]);
        assert!(!out.status.success() && out.stdout.is_empty());
        assert!(!output_text(&out).contains("SECRET"));
    }
    assert!(!data.exists() && !fish.exists() && !root.join("pez-lock.toml").exists());
}

#[test]
fn cli_conflicts_diff_protects_private_and_changed_targets() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let fish = root.join("fish");
    let data = root.join("no-cache");
    let plugin = install_local_plugin(root);
    let other = make_local_plugin(root, "other");
    let path = "conf.d/plugin.fish";
    fs::write(
        root.join("pez.toml"),
        format!("plugins = [{{path='{}'}}]", other.display()),
    )
    .unwrap();
    fs::write(other.join(path), "echo candidate\n").unwrap();
    let run = || run_pez(&["conflicts", "--diff", path], root, &data, &fish);
    let out = run();
    assert_success(&out, "verified installed file");
    assert!(output_text(&out).contains("-echo installed"));
    assert!(output_text(&out).contains("+echo candidate"));
    let reject = || {
        let out = run();
        assert!(!out.status.success() && out.stdout.is_empty());
        assert!(!output_text(&out).contains("PRIVATE"));
    };
    let dest = fish.join(path);
    let records = fish.join("fisher_records");
    fs::write(
        &records,
        format!("plugin=PRIVATE file={}\n", dest.display()),
    )
    .unwrap();
    reject();
    fs::remove_file(records).unwrap();
    fs::write(&dest, "PRIVATE").unwrap();
    reject();
    let lock = root.join("pez-lock.toml");
    let mut state: toml::Value = toml::from_str(&fs::read_to_string(&lock).unwrap()).unwrap();
    state["plugins"][0]["files"][0]
        .as_table_mut()
        .unwrap()
        .remove("sha256");
    fs::write(&lock, toml::to_string(&state).unwrap()).unwrap();
    reject();
    fs::remove_file(lock).unwrap();
    fs::write(
        root.join("pez.toml"),
        format!(
            "plugins = [{{path='{}'}},{{path='{}'}}]",
            other.display(),
            plugin.display()
        ),
    )
    .unwrap();
    reject();
    assert_eq!(fs::read_to_string(&dest).unwrap(), "PRIVATE");
    #[cfg(unix)]
    {
        fs::remove_file(&dest).unwrap();
        std::os::unix::fs::symlink(plugin.join(path), &dest).unwrap();
        reject();
    }
    assert!(!data.exists());
}

#[test]
fn cli_install_respects_lock_ownership_of_missing_files() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    install_local_plugin(root);
    let other = make_local_plugin(root, "other");
    let conf = root.join("fish/conf.d");
    fs::remove_file(conf.join("plugin.fish")).unwrap();
    fs::write(other.join("conf.d/plugin.fish"), "conflict").unwrap();

    assert_install_rejected(root, &["install", other.to_str().unwrap()]);
    assert!(!conf.join("plugin.fish").exists());
    assert!(!conf.join("other.fish").exists());
}

#[cfg(unix)]
#[test]
fn cli_install_force_rejects_symlinks_even_for_owned_paths() {
    for name in ["conf.d", "conf.d/plugin.fish"] {
        let temp = tempdir().unwrap();
        let root = temp.path();
        let plugin = install_local_plugin(root);
        let fish = root.join("fish");
        let link = fish.join(name);
        let outside = root.join("outside");
        fs::rename(&link, &outside).unwrap();
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        fs::write(plugin.join("conf.d/plugin.fish"), "changed").unwrap();

        assert_install_rejected(root, &["install", "--force"]);
        assert_eq!(fs::read_link(link).unwrap(), outside);
        assert_eq!(
            fs::read_to_string(fish.join("conf.d/plugin.fish")).unwrap(),
            "echo installed\n"
        );
    }
}

#[test]
fn cli_records_the_digest_of_each_installed_file() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let plugin = make_local_plugin(root, "example");
    fs::write(plugin.join("conf.d/example.fish"), "abc").unwrap();
    let output = run_pez(
        &["install", plugin.to_str().unwrap()],
        root,
        &root.join("data"),
        &root.join("fish"),
    );
    assert_success(&output, "install");
    let lock: toml::Table = fs::read_to_string(root.join("pez-lock.toml"))
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(lock["version"].as_integer(), Some(2));
    assert_eq!(
        lock["plugins"][0]["files"][0]["sha256"].as_str(),
        Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
    );
}

#[test]
fn cli_rejects_unsupported_lock_versions_before_removing_files() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    install_local_plugin(root);
    let lock = root.join("pez-lock.toml");
    let changed = fs::read_to_string(&lock)
        .unwrap()
        .replace("version = 2", "version = 999");
    fs::write(&lock, &changed).unwrap();
    let config = root.join("pez.toml");
    let before = fs::read(&config).unwrap();
    let upgrade = run_pez(
        &["upgrade", "owner/new"],
        root,
        &root.join("data"),
        &root.join("fish"),
    );
    assert!(!upgrade.status.success());
    assert!(output_text(&upgrade).contains("Unsupported lockfile version"));
    assert_eq!(fs::read(config).unwrap(), before);
    let output = run_pez(
        &["uninstall", "--force", "local/plugin"],
        root,
        &root.join("data"),
        &root.join("fish"),
    );
    assert!(!output.status.success());
    assert!(output_text(&output).contains("Unsupported lockfile version"));
    assert!(root.join("fish/conf.d/plugin.fish").is_file());
    assert_eq!(fs::read_to_string(lock).unwrap(), changed);
}

fn keep_another_plugin(root: &Path) {
    let kept = root.join("keep");
    fs::create_dir(&kept).unwrap();
    let spec = format!("[[plugins]]\npath = '{}'\n", kept.display());
    fs::write(root.join("pez.toml"), spec).unwrap();
    let result = run_pez(&["install"], root, &root.join("data"), &root.join("fish"));
    assert_success(&result, "install kept plugin");
}

#[test]
fn cli_protects_local_edits_even_with_force() {
    for args in [
        &["install", "--force"][..],
        &["prune", "--force", "--dry-run"],
        &["uninstall", "--force", "local/plugin"],
        &["prune", "--force", "--yes"],
        &["install", "--prune", "--force"],
    ] {
        let temp = tempdir().unwrap();
        let root = temp.path();
        install_local_plugin(root);
        if args.contains(&"--prune") || args[0] == "prune" {
            keep_another_plugin(root);
        }
        let path = root.join("fish/conf.d/plugin.fish");
        fs::write(&path, "my edits").unwrap();
        let state = || ["pez-lock.toml", "pez.toml"].map(|name| fs::read(root.join(name)).unwrap());
        let before = state();
        let out = run_pez(args, root, &root.join("data"), &root.join("fish"));
        assert!(!out.status.success(), "{args:?}");
        let message = output_text(&out);
        assert!(
            message.contains("modified") && message.contains("plugin.fish"),
            "{message}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "my edits");
        assert_eq!(state(), before);
    }
}

#[test]
fn cli_requires_explicit_review_of_existing_unverified_files() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let plugin = install_local_plugin(root);
    let lock = root.join("pez-lock.toml");
    let old = fs::read_to_string(&lock)
        .unwrap()
        .lines()
        .filter(|line| !line.trim_start().starts_with("sha256 ="))
        .collect::<Vec<_>>()
        .join("\n")
        .replace("version = 2", "version = 1");
    fs::write(&lock, &old).unwrap();
    let fish = root.join("fish");
    let installed = fish.join("conf.d/plugin.fish");
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), &fish);
    fs::write(plugin.join("conf.d/plugin.fish"), "new").unwrap();
    for args in [
        &["install", "--force", plugin.to_str().unwrap()][..],
        &["uninstall", "--force", "local/plugin"],
    ] {
        let out = run(args);
        assert!(!out.status.success(), "{args:?}");
        assert!(
            output_text(&out).contains("pez verify --record-unverified"),
            "{}",
            output_text(&out)
        );
        assert_eq!(fs::read_to_string(&lock).unwrap(), old);
        assert_eq!(fs::read_to_string(&installed).unwrap(), "echo installed\n");
    }
    assert_success(&run(&["verify", "--record-unverified"]), "record");
    assert_success(&run(&["install", "--force"]), "reinstall");
    assert_eq!(fs::read_to_string(&installed).unwrap(), "new");
    assert_success(&run(&["verify"]), "verify");
    fs::remove_file(&installed).unwrap();
    assert_success(
        &run(&["uninstall", "--force", "local/plugin"]),
        "remove missing file",
    );
}

#[test]
fn cli_diff_reads_install_candidates_before_creating_a_lockfile() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let fish = root.join("fish");
    let local = make_local_plugin(root, "local");
    let marker = root.join("executed");
    fs::write(
        local.join("conf.d/local.fish"),
        format!("touch '{}'\n", marker.display()),
    )
    .unwrap();
    let origin = root.join("owner/remote");
    let repo = git2::Repository::init(&origin).unwrap();
    fs::create_dir_all(origin.join("conf.d")).unwrap();
    fs::write(origin.join("conf.d/remote.fish"), "echo remote\n").unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new("conf.d/remote.fish")).unwrap();
    index.write().unwrap();
    let first = commit_plugin(&origin, "echo function\n");
    let url = url::Url::from_file_path(&origin).unwrap();
    let specs = format!(
        "[[plugins]]\npath = '{}'\n[[plugins]]\nurl = '{url}'\ncommit = '{first}'\n",
        local.display()
    );
    fs::write(root.join("pez.toml"), &specs).unwrap();
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    let all = run(&["diff", "--install", "--conf-d"]);
    assert_success(&all, "review initial install");
    let text = String::from_utf8(all.stdout).unwrap();
    for expected in [&first[..], "+touch", "+echo remote", "conf.d/remote.fish"] {
        assert!(text.contains(expected), "{text}");
    }
    assert!(!text.contains("functions/"));
    let one = run(&["diff", "--stat", "--install", "owner/remote"]);
    assert_success(&one, "review a single plugin");
    let text = String::from_utf8(one.stdout).unwrap();
    assert!(text.contains("functions/remote.fish") && text.contains("+1 -0"));
    assert!(!text.contains("touch") && !text.contains("echo") && !text.contains("local/local"));
    assert!(
        !run(&["diff", "--install", "unknown/plugin"])
            .status
            .success()
    );
    assert!(!fish.exists() && !data.exists() && !marker.exists());
    assert!(!root.join("pez-lock.toml").exists());
    assert_eq!(fs::read_to_string(root.join("pez.toml")).unwrap(), specs);
    fs::create_dir_all(fish.join("conf.d")).unwrap();
    let personal = fish.join("conf.d/local.fish");
    fs::write(&personal, "personal").unwrap();
    let blocked = run(&["diff", "--install", "local/local"]);
    assert!(!blocked.status.success());
    assert!(!output_text(&blocked).contains("personal"));
    assert_eq!(fs::read_to_string(personal).unwrap(), "personal");
}

#[test]
fn cli_diff_reports_public_functions_without_loading_code() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let fish = root.join("fish");
    let source = make_local_plugin(root, "plugin");
    let startup = source.join("conf.d/plugin.fish");
    let functions = source.join("functions");
    fs::create_dir(&functions).unwrap();
    fs::write(&startup, "function moved\nend\n").unwrap();
    let file = functions.join("before.fish");
    fs::write(&file, "function before\nend\nfunction _helper\nend\n").unwrap();
    fs::write(
        root.join("pez.toml"),
        format!("[[plugins]]\npath = '{}'\n", source.display()),
    )
    .unwrap();
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), &fish);
    let preview = run(&["diff", "--install", "--functions"]);
    assert_success(&preview, "list additions");
    let text = String::from_utf8(preview.stdout).unwrap();
    assert!(text.ends_with("+ before\n+ moved\n"), "{text}");
    assert!(!fish.exists());
    assert_success(&run(&["install"]), "install plugin");
    let lock = root.join("pez-lock.toml");
    let before = fs::read(&lock).unwrap();
    fs::remove_file(&file).unwrap();
    fs::write(&startup, "function new_hook\nend\n").unwrap();
    let marker = root.join("called");
    fs::write(functions.join("after.fish"), format!(
        "touch '{}'\nfunction after\nend\nfunction moved\nend\nfunction _private\nend\neval $generated\n",
        marker.display()
    )).unwrap();
    let diff = ["diff", "--functions", "--include-local"];
    let out = run(&diff);
    assert_success(&out, "compare public functions");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("- before\n+ after\n+ new_hook\n"), "{text}");
    assert!(text.contains("incomplete"));
    for hidden in ["moved", "_private", "_helper", "generated", "touch"] {
        assert!(!text.contains(hidden), "{text}");
    }
    let startup = run(&["diff", "--functions", "--include-local", "--conf-d"]);
    assert_success(&startup, "only startup declarations");
    assert!(
        String::from_utf8(startup.stdout)
            .unwrap()
            .ends_with("- moved\n+ new_hook\n")
    );
    assert!(!marker.exists());
    assert_eq!(fs::read(&lock).unwrap(), before);
    assert!(!run(&["diff", "--functions", "--stat"]).status.success());
    fs::write(functions.join("after.fish"), [0xff, 0x00]).unwrap();
    assert!(!run(&diff).status.success());
    fs::write(functions.join("after.fish"), "function after\nend\n").unwrap();
    fs::write(fish.join("functions/before.fish"), "mine").unwrap();
    assert!(!run(&diff).status.success());
}

#[test]
fn cli_diff_reviews_only_managed_assets_without_running_them() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let origin = root.join("owner/plugin");
    let data = root.join("data");
    let fish = root.join("fish");
    fs::create_dir_all(origin.join("conf.d")).unwrap();
    let repo = git2::Repository::init(&origin).unwrap();
    let old = Path::new("conf.d/old.fish");
    let new = Path::new("conf.d/new.fish");
    let marker = root.join("executed");
    fs::write(origin.join(old), "echo old\n").unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(old).unwrap();
    index.write().unwrap();
    let first = commit_plugin(&origin, "echo initial\n");
    let url = url::Url::from_file_path(&origin).unwrap();
    fs::write(
        root.join("pez.toml"),
        format!("[[plugins]]\nurl = '{url}'\n"),
    )
    .unwrap();
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    assert_success(&run(&["install"]), "initial install");
    let lock = root.join("pez-lock.toml");
    let before = fs::read(&lock).unwrap();
    let cached = git2::Repository::open(data.join("owner/plugin")).unwrap();
    fs::remove_file(origin.join(old)).unwrap();
    fs::write(
        origin.join(new),
        format!("touch '{}'\necho \x1b[2J\n", marker.display()),
    )
    .unwrap();
    fs::write(origin.join("README.md"), "unmanaged text").unwrap();
    let binary = Path::new("functions/binary.fish");
    fs::write(origin.join(binary), b"\0binary secret").unwrap();
    index.add_path(binary).unwrap();
    index.remove_path(old).unwrap();
    index.add_path(new).unwrap();
    index.add_path(Path::new("README.md")).unwrap();
    index.write().unwrap();
    let second = commit_plugin(&origin, "echo updated\n");
    let diff = |args: &[&str]| {
        let out = run(args);
        assert_success(&out, "diff");
        String::from_utf8(out.stdout).unwrap()
    };
    let all = diff(&["diff", "owner/plugin"]);
    for part in [
        &first[..],
        &second,
        "-echo initial",
        "+echo updated",
        "-echo old",
        "+touch",
        "conf.d/new.fish",
    ] {
        assert!(all.contains(part), "{part} missing from {all}");
    }
    assert!(!all.contains("unmanaged text") && !all.contains('\x1b'));
    assert!(
        all.contains("functions/binary.fish  binary") && !all.contains("binary secret"),
        "{all}"
    );
    let startup = diff(&["diff", "--conf-d"]);
    assert!(
        startup.contains("new.fish")
            && startup.contains("old.fish")
            && !startup.contains("functions/")
    );
    let stat = diff(&["diff", "owner/plugin", "--stat"]);
    assert!(
        stat.contains("+1 -1") && stat.contains("functions/plugin.fish") && !stat.contains("echo"),
        "{stat}"
    );
    let short = diff(&["diff", "--stat", "--conf-d"]);
    assert!(short.contains("conf.d/new.fish") && !short.contains("functions/"));
    assert!(!marker.exists() && !fish.join(new).exists());
    assert_eq!(fs::read_to_string(fish.join(old)).unwrap(), "echo old\n");
    assert_eq!(fs::read(&lock).unwrap(), before);
    assert_eq!(cached.head().unwrap().target().unwrap().to_string(), first);
    assert!(
        cached
            .find_commit(git2::Oid::from_str(&second).unwrap())
            .is_err()
    );
    fs::write(fish.join(old), "PRIVATE_LOCAL_EDIT").unwrap();
    let blocked = run(&["diff", "owner/plugin"]);
    assert!(!blocked.status.success());
    assert!(!output_text(&blocked).contains("PRIVATE_LOCAL_EDIT"));
}

#[test]
fn cli_sync_previews_before_applying_configured_changes() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let (config, data, fish) = install_batch(root);
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let lock = config.join("pez-lock.toml");
    let before = fs::read(&lock).unwrap();
    let source = root.join("owner/a");
    let next = commit_plugin(&source, "new");
    let new = make_local_plugin(root, "added");
    let specs = format!(
        "[[plugins]]\nurl = '{}'\n[[plugins]]\npath = '{}'\n",
        url::Url::from_file_path(&source).unwrap(),
        new.display()
    );
    fs::write(config.join("pez.toml"), &specs).unwrap();
    let file = fish.join("conf.d/added.fish");
    let upgraded = fish.join("functions/a.fish");
    assert_success(&run(&["sync"]), "preview sync");
    let preview = run(&["sync", "--json"]);
    assert_success(&preview, "preview sync as JSON");
    assert_eq!(
        preview.stdout,
        run(&["sync", "--dry-run", "--format", "json"]).stdout
    );
    let report = parse_json_stdout(&preview);
    assert_eq!(report["operation"], "sync");
    assert_eq!(report["changes"].as_array().unwrap().len(), 2);
    assert_eq!(report["changes"][0]["to"], next);
    assert!(!file.exists());
    assert_eq!(fs::read(&lock).unwrap(), before);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "mine").unwrap();
    assert!(!run(&["sync", "--apply"]).status.success());
    assert_eq!(fs::read_to_string(&file).unwrap(), "mine");
    assert_eq!(fs::read_to_string(&upgraded).unwrap(), "original");
    assert_eq!(fs::read(&lock).unwrap(), before);
    fs::remove_file(&file).unwrap();
    assert_success(&run(&["sync", "--apply"]), "apply sync");
    assert_eq!(fs::read_to_string(&upgraded).unwrap(), "new");
    assert_eq!(fs::read_to_string(&file).unwrap(), "echo installed\n");
    assert!(fish.join("functions/b.fish").is_file());
    let saved = fs::read(&lock).unwrap();
    assert_success(&run(&["sync", "--apply"]), "repeat sync");
    assert_eq!(fs::read(&lock).unwrap(), saved);
    fs::write(new.join("conf.d/added.fish"), "updated\n").unwrap();
    assert_success(&run(&["sync", "--apply"]), "refresh local plugin");
    assert_eq!(fs::read_to_string(&file).unwrap(), "updated\n");
}

#[test]
fn cli_sync_only_removes_reviewed_plugins_when_requested() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let (config, data, fish) = install_batch(root);
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let toml = config.join("pez.toml");
    let url = url::Url::from_file_path(root.join("owner/a")).unwrap();
    fs::write(&toml, format!("[[plugins]]\nurl = '{url}'\n")).unwrap();
    let a = fish.join("functions/a.fish");
    let b = fish.join("functions/b.fish");
    let c = fish.join("functions/c.fish");
    commit_plugin(&root.join("owner/a"), "next");
    fs::rename(data.join("owner/c"), root.join("saved")).unwrap();
    let preview = run(&["sync", "--prune", "--json"]);
    assert_success(&preview, "preview optional removals");
    let changes = parse_json_stdout(&preview);
    assert_eq!(changes["changes"][1]["action"], "remove");
    assert_eq!(changes["changes"][2]["action"], "skip");
    for flag in ["--locked", "--offline"] {
        assert!(!run(&["sync", "--prune", "--apply", flag]).status.success());
    }
    let apply = ["sync", "--apply", "--prune"];
    fs::write(&b, "user edit").unwrap();
    assert!(!run(&apply).status.success());
    assert_eq!(fs::read_to_string(&a).unwrap(), "original");
    assert_eq!(fs::read_to_string(&b).unwrap(), "user edit");
    fs::write(&b, "original").unwrap();
    assert_success(&run(&apply), "upgrade then prune");
    assert_eq!(fs::read_to_string(&a).unwrap(), "next");
    assert!(!b.exists());
    assert!(c.is_file());
    let lock = config.join("pez-lock.toml");
    let before = fs::read(&lock).unwrap();
    fs::write(&toml, "plugins = []\n").unwrap();
    assert!(!run(&apply).status.success());
    assert!(a.is_file() && c.is_file());
    assert_eq!(fs::read(&lock).unwrap(), before);
}

#[test]
fn cli_sync_installs_new_repositories_and_checks_missing_caches() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let source = root.join("owner/plugin");
    let commit = commit_plugin(&source, "original");
    let config = root.join("pez.toml");
    let url = url::Url::from_file_path(&source).unwrap();
    let spec = format!("[[plugins]]\nurl = '{url}'\n");
    fs::write(&config, &spec).unwrap();
    let data = root.join("data");
    let run = |args: &[&str]| run_pez(args, root, &data, &root.join("fish"));
    assert_success(&run(&["sync"]), "preview a clean install");
    assert!(!data.exists() && !root.join("pez-lock.toml").exists());
    assert_success(&run(&["sync", "--apply"]), "publish the planned checkout");
    let lock = root.join("pez-lock.toml");
    assert_eq!(
        read_plugins(&lock)[0]["commit_sha"].as_str(),
        Some(commit.as_str())
    );
    fs::rename(data.join("owner/plugin"), root.join("saved")).unwrap();
    fs::write(&config, format!("{spec}branch = 'main'\n")).unwrap();
    assert!(!run(&["sync", "--apply"]).status.success());
    assert!(!data.join("owner/plugin").exists());
    fs::write(&config, &spec).unwrap();
    commit_plugin(&source, "next");
    assert_success(
        &run(&["sync", "--apply"]),
        "restore missing pinned checkout",
    );
    assert_eq!(
        fs::read_to_string(root.join("fish/functions/plugin.fish")).unwrap(),
        "original"
    );
}

#[test]
fn cli_sync_locked_preserves_the_lock_and_requires_explicit_apply() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let (config, data, fish) = install_batch(root);
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let file = fish.join("functions/a.fish");
    let lock = config.join("pez-lock.toml");
    let before = fs::read(&lock).unwrap();
    fs::remove_file(&file).unwrap();
    fs::rename(root.join("owner"), root.join("unreachable")).unwrap();
    let preview = run(&["sync", "--locked", "--json"]);
    assert_success(&preview, "preview locked restore");
    assert_eq!(parse_json_stdout(&preview)["operation"], "sync");
    for flag in ["--dry-run", "--json"] {
        assert!(!run(&["sync", "--apply", flag]).status.success());
    }
    assert!(!file.exists());
    assert_success(
        &run(&["sync", "--offline", "--apply"]),
        "restore from cache",
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "original");
    fs::write(&file, "mine").unwrap();
    assert!(!run(&["sync", "--locked", "--apply"]).status.success());
    assert_eq!(fs::read_to_string(&file).unwrap(), "mine");
    assert_eq!(fs::read(&lock).unwrap(), before);
}

#[test]
fn cli_plan_combines_installs_upgrades_and_pruning() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let (config, data, fish) = install_batch(root);
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let proposed = commit_plugin(&root.join("owner/a"), "next");
    let new = make_local_plugin(root, "added");
    let toml = config.join("pez.toml");
    let lock = config.join("pez-lock.toml");
    let a = url::Url::from_file_path(root.join("owner/a")).unwrap();
    let b = url::Url::from_file_path(root.join("owner/b")).unwrap();
    let specs = format!(
        "[[plugins]]\nurl = '{a}'\n[[plugins]]\nurl = '{b}'\n[[plugins]]\npath = '{}'\n",
        new.display()
    );
    fs::write(&toml, &specs).unwrap();
    let before = fs::read(&lock).unwrap();
    let plan = run(&["plan", "--format", "json"]);
    assert_success(&plan, "plan");
    assert_eq!(plan.stdout, run(&["plan", "--json"]).stdout);
    let json = parse_json_stdout(&plan);
    assert_eq!(json["operation"], "plan");
    let changes = json["changes"].as_array().unwrap();
    assert_eq!(changes.len(), BATCH.len() + 1);
    assert_eq!(changes[0]["action"], "upgrade");
    assert_eq!(changes[0]["to"], proposed);
    assert_eq!(changes[1]["action"], "skip");
    assert_eq!(changes[2]["action"], "install");
    assert_eq!(changes[2]["files"][0]["startup"], true);
    assert!(changes[3..].iter().all(|c| c["action"] == "remove"));
    let plain = run(&["plan"]);
    assert_success(&plain, "plan text");
    let text = String::from_utf8(plain.stdout).unwrap();
    assert!(
        text.contains("upgrade owner/a")
            && text.contains("install local/added")
            && text.contains("remove owner/c"),
        "{text}"
    );
    let origin = root.join("owner/a");
    fs::create_dir(origin.join("conf.d")).unwrap();
    let conflict = Path::new("conf.d/added.fish");
    fs::write(origin.join(conflict), "upstream").unwrap();
    let remote = git2::Repository::open(&origin).unwrap();
    let mut index = remote.index().unwrap();
    index.add_path(conflict).unwrap();
    index.write().unwrap();
    commit_plugin(&origin, "both plugins would install the same file");
    let shared = run(&["plan", "--json"]);
    assert!(!shared.status.success());
    let report = parse_json_stdout(&shared);
    let blocked = &report["changes"][2];
    assert_eq!(blocked["reason"], "file_conflict");
    assert!(
        blocked["details"].as_str().unwrap().contains("owner/a"),
        "{blocked}"
    );
    assert!(!fish.join("conf.d").exists());
    fs::create_dir(fish.join("conf.d")).unwrap();
    fs::write(fish.join("conf.d/added.fish"), "mine").unwrap();
    let blocked = run(&["plan", "--json"]);
    assert!(!blocked.status.success());
    assert_eq!(
        parse_json_stdout(&blocked)["changes"][2]["reason"],
        "file_conflict"
    );
    assert_eq!(fs::read(&lock).unwrap(), before);
    assert_eq!(fs::read_to_string(&toml).unwrap(), specs);
    for id in BATCH {
        assert!(data.join(id).exists());
    }
    assert_eq!(
        fs::read_to_string(fish.join("functions/a.fish")).unwrap(),
        "original"
    );
    assert_eq!(
        fs::read_to_string(fish.join("conf.d/added.fish")).unwrap(),
        "mine"
    );
}

#[test]
fn cli_upgrade_preview_inspects_revisions_without_fetching_into_the_cache() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let (config, data, fish) = install_batch(root);
    let cache = git2::Repository::open(data.join("owner/a")).unwrap();
    let head = cache.head().unwrap().target().unwrap();
    let lock = config.join("pez-lock.toml");
    let toml = config.join("pez.toml");
    let before = (fs::read(&toml).unwrap(), fs::read(&lock).unwrap());
    let file = fish.join("functions/a.fish");
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let proposed = commit_plugin(&root.join("owner/a"), "updated");
    let preview = [
        "upgrade",
        "--dry-run",
        "--format",
        "json",
        "owner/a",
        "owner/b",
    ];
    let first = run(&preview);
    assert_success(&first, "upgrade preview");
    let report = parse_json_stdout(&first);
    let change = &report["changes"][0];
    assert_eq!(change["from"], head.to_string());
    assert_eq!(change["to"], proposed);
    assert_eq!(change["action"], "upgrade");
    assert_eq!(
        change["files"],
        serde_json::json!([{"path":file,"action":"replace","startup":false}])
    );
    assert_eq!(report["changes"][1]["action"], "skip");
    assert_eq!(fs::read_to_string(&file).unwrap(), "original");
    assert_eq!(cache.head().unwrap().target(), Some(head));
    assert!(cache.find_reference("refs/pez/heads/main").is_err());
    assert!(
        cache
            .find_commit(git2::Oid::from_str(&proposed).unwrap())
            .is_err()
    );
    assert_eq!((fs::read(&toml).unwrap(), fs::read(&lock).unwrap()), before);
    fs::write(&file, "edits").unwrap();
    let out = run(&preview);
    assert!(!out.status.success());
    assert_eq!(
        parse_json_stdout(&out)["changes"][0]["reason"],
        "file_conflict"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "edits");
    fs::write(&file, "original").unwrap();
    fs::write(&toml, "plugins = []").unwrap();
    let out = run(&[
        "upgrade",
        "--dry-run",
        "--format",
        "json",
        "owner/missing",
        "owner/a",
    ]);
    assert!(!out.status.success());
    let plan = parse_json_stdout(&out);
    assert_eq!(plan["changes"][0]["action"], "blocked");
    assert_eq!(plan["changes"][1]["config"], true);
    assert_eq!(fs::read_to_string(&toml).unwrap(), "plugins = []");
    fs::write(&toml, before.0).unwrap();
    assert_success(&run(&["upgrade", "owner/a"]), "upgrade");
    assert_eq!(fs::read_to_string(&file).unwrap(), "updated");
    assert_eq!(
        cache.head().unwrap().target().unwrap().to_string(),
        proposed
    );
}

#[test]
fn cli_update_checks_refuse_an_unexpected_cached_origin() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let fish = root.join("fish");
    let path = root.join("owner/plugin");
    let pin = commit_plugin(&path, "installed");
    let url = url::Url::from_file_path(&path).unwrap();
    fs::write(
        root.join("pez.toml"),
        format!("[[plugins]]\nurl = '{url}'\n"),
    )
    .unwrap();
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    assert_success(&run(&["install"]), "install");
    let lock = root.join("pez-lock.toml");
    let before = fs::read(&lock).unwrap();
    let repo = git2::Repository::open(data.join("owner/plugin")).unwrap();
    let other = root.join("other/plugin");
    let other_head = commit_plugin(&other, "unexpected");
    let other_url = url::Url::from_file_path(&other).unwrap();
    repo.remote_set_url("origin", other_url.as_str()).unwrap();
    let report = run(&["outdated", "--format", "json"]);
    assert!(!report.status.success());
    assert_eq!(parse_json_stdout(&report)[0]["reason"], "origin_mismatch");
    for args in [
        &["list", "--outdated", "--format", "json"][..],
        &["upgrade"],
    ] {
        let out = run(args);
        assert!(!out.status.success(), "{args:?}");
        assert!(
            output_text(&out).contains("origin mismatch"),
            "{}",
            output_text(&out)
        );
        assert!(
            repo.find_commit(git2::Oid::from_str(&other_head).unwrap())
                .is_err()
        );
    }
    assert_eq!(repo.head().unwrap().target().unwrap().to_string(), pin);
    assert_eq!(
        fs::read_to_string(fish.join("functions/plugin.fish")).unwrap(),
        "installed"
    );
    assert_eq!(fs::read(&lock).unwrap(), before);
    repo.remote_set_url("origin", url.as_str()).unwrap();
    let head = commit_plugin(&path, "newer");
    assert_success(&run(&["list", "--outdated"]), "outdated");
    repo.set_head_detached(git2::Oid::from_str(&head).unwrap())
        .unwrap();
    let out = run(&["upgrade"]);
    assert!(!out.status.success());
    assert!(output_text(&out).contains("revision mismatch"));
    assert_eq!(fs::read(&lock).unwrap(), before);
}

#[test]
fn cli_upgrade_preserves_edits_and_the_previous_revision() {
    let tmp = tempdir().unwrap();
    let (config, data, fish) = install_batch(tmp.path());
    let path = fish.join("functions/a.fish");
    fs::write(&path, "my edits").unwrap();
    commit_plugin(&tmp.path().join("owner/a"), "upstream");
    let lock = config.join("pez-lock.toml");
    let before = fs::read(&lock).unwrap();
    let output = run_pez(&["upgrade", "owner/a"], &config, &data, &fish);
    assert!(!output.status.success());
    assert!(
        output_text(&output).contains("modified"),
        "{}",
        output_text(&output)
    );
    assert_eq!(fs::read_to_string(path).unwrap(), "my edits");
    assert_eq!(fs::read(lock).unwrap(), before);
    assert_eq!(
        fs::read_to_string(data.join("owner/a/functions/a.fish")).unwrap(),
        "original"
    );
}

#[cfg(unix)]
#[test]
fn cli_removals_never_follow_a_replaced_parent_directory() {
    for args in [
        &["uninstall", "--force", "local/plugin"][..],
        &["prune", "--force", "--yes"][..],
        &["install", "--prune", "--force"][..],
    ] {
        let temp = tempdir().unwrap();
        let root = temp.path();
        install_local_plugin(root);
        if args[0] != "uninstall" {
            keep_another_plugin(root);
        }
        let dir = root.join("fish/conf.d");
        let outside = root.join("outside");
        fs::rename(&dir, &outside).unwrap();
        std::os::unix::fs::symlink(&outside, &dir).unwrap();
        let file = outside.join("plugin.fish");
        let lock = root.join("pez-lock.toml");
        let before = fs::read(&lock).unwrap();
        let output = run_pez(args, root, &root.join("data"), &root.join("fish"));
        assert!(!output.status.success(), "{args:?}");
        assert_eq!(fs::read_to_string(file).unwrap(), "echo installed\n");
        assert_eq!(fs::read(lock).unwrap(), before);
    }
}

#[test]
fn cli_local_removals_leave_source_directories_in_the_cache_tree_alone() {
    for args in [
        &["uninstall", "--force", "local/plugin"][..],
        &["prune", "--force", "--yes"],
        &["install", "--prune", "--force"],
    ] {
        let temp = tempdir().unwrap();
        let root = temp.path();
        let data = root.join("data");
        let source = make_local_plugin(&data.join("local"), "plugin");
        let note = source.join("notes.txt");
        fs::write(&note, "keep").unwrap();
        let fish = root.join("fish");
        let run = |args: &[&str]| run_pez(args, root, &data, &fish);
        assert_success(&run(&["install", source.to_str().unwrap()]), "install");
        if args[0] != "uninstall" {
            keep_another_plugin(root);
        }
        if args[0] == "uninstall" {
            assert!(!run(&["uninstall", "local/plugin"]).status.success());
            assert!(fish.join("conf.d/plugin.fish").exists());
        }
        let mut preview = args.to_vec();
        preview.extend(["--dry-run", "--json"]);
        let out = run(&preview);
        assert_success(&out, "preview");
        let report = parse_json_stdout(&out);
        let remove = report["changes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|change| change["repo"] == "local/plugin")
            .unwrap();
        assert!(remove["cache"].is_null(), "{args:?}");
        assert_success(&run(args), "remove local plugin");
        assert!(!fish.join("conf.d/plugin.fish").exists());
        assert!(source.join("conf.d/plugin.fish").exists());
        assert_eq!(fs::read_to_string(note).unwrap(), "keep");
        assert_success(&run(&["lock", "--check"]), "remaining plugins");
    }
}

#[test]
fn cli_reinstall_removes_obsolete_hooks_and_preserves_local_files() {
    for explicit in [false, true] {
        let temp = tempdir().unwrap();
        let root = temp.path();
        let plugin = install_local_plugin(root);
        let fish = root.join("fish");
        let run = |args: &[&str]| run_pez(args, root, &root.join("data"), &fish);
        let old = fish.join("conf.d/plugin.fish");
        let renamed = fish.join("conf.d/renamed.fish");
        let unrelated = fish.join("conf.d/personal.fish");
        fs::write(&unrelated, "keep").unwrap();
        fs::rename(
            plugin.join("conf.d/plugin.fish"),
            plugin.join("conf.d/renamed.fish"),
        )
        .unwrap();

        let mut args = vec!["install"];
        if explicit {
            args.extend(["--force", plugin.to_str().unwrap()]);
        }
        fs::write(&old, "my edits").unwrap();
        assert_install_rejected(root, &args);
        assert_eq!(fs::read_to_string(&old).unwrap(), "my edits");
        assert!(!renamed.exists());

        fs::write(&old, "echo installed\n").unwrap();
        assert_success(&run(&args), "reinstall renamed hook");
        assert!(!old.exists());
        assert_eq!(fs::read_to_string(&renamed).unwrap(), "echo installed\n");
        assert_success(&run(&["verify"]), "verify");
        assert_success(&run(&["uninstall", "--force", "local/plugin"]), "uninstall");
        assert!(!renamed.exists());
        assert_eq!(fs::read_to_string(unrelated).unwrap(), "keep");
    }
}

#[test]
fn cli_reinstall_restores_files_if_the_lock_cannot_be_saved() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let plugin = install_local_plugin(root);
    let lock = root.join("pez-lock.toml");
    let original = fs::metadata(&lock).unwrap().permissions();
    let mut permissions = original.clone();
    permissions.set_readonly(true);
    fs::set_permissions(&lock, permissions).unwrap();
    fs::write(plugin.join("conf.d/plugin.fish"), "changed").unwrap();
    fs::write(plugin.join("conf.d/new.fish"), "new").unwrap();
    assert_install_rejected(root, &["install", "--force"]);
    fs::remove_file(plugin.join("conf.d/plugin.fish")).unwrap();
    assert_install_rejected(root, &["install", "--force"]);
    fs::set_permissions(&lock, original).unwrap();
    assert_eq!(
        fs::read_to_string(root.join("fish/conf.d/plugin.fish")).unwrap(),
        "echo installed\n"
    );
    assert!(!root.join("fish/conf.d/new.fish").exists());
}

#[test]
fn cli_reinstall_accepts_equivalent_local_paths() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let plugin = install_local_plugin(root);
    fs::write(plugin.join("conf.d/plugin.fish"), "updated").unwrap();
    let other = root.join("./plugin");
    let out = run_pez(
        &["install", "--force", other.to_str().unwrap()],
        root,
        &root.join("data"),
        &root.join("fish"),
    );
    assert_success(&out, "equivalent source");
    assert_eq!(read_plugins(&root.join("pez-lock.toml")).len(), 1);
    assert_eq!(
        fs::read_to_string(root.join("fish/conf.d/plugin.fish")).unwrap(),
        "updated"
    );
    let unrelated = make_local_plugin(&root.join("other"), "plugin");
    assert_install_rejected(root, &["install", "--force", unrelated.to_str().unwrap()]);
}

#[test]
fn cli_reinstall_can_stage_long_filenames() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let plugin = make_local_plugin(root, "plugin");
    let name = format!("functions/{}.fish", "x".repeat(236));
    fs::create_dir_all(plugin.join("functions")).unwrap();
    for bytes in ["one", "two"] {
        fs::write(plugin.join(&name), bytes).unwrap();
        let out = run_pez(
            &["install", "--force", plugin.to_str().unwrap()],
            root,
            &root.join("data"),
            &root.join("fish"),
        );
        assert_success(&out, "long filename");
        assert_eq!(
            fs::read_to_string(root.join("fish").join(&name)).unwrap(),
            bytes
        );
    }
}

#[test]
fn cli_install_restores_the_exact_lock_if_config_save_fails() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let plugin = make_local_plugin(root, "plugin");
    let config = root.join("pez.toml");
    fs::write(&config, "plugins = []\n").unwrap();
    fs::write(root.join("pez-lock.toml"), "version = 1\nplugins = []\n").unwrap();
    let original = fs::metadata(&config).unwrap().permissions();
    let mut readonly = original.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&config, readonly).unwrap();
    assert_install_rejected(root, &["install", plugin.to_str().unwrap()]);
    fs::set_permissions(&config, original).unwrap();
    assert!(!root.join("fish/conf.d/plugin.fish").exists());
}

#[test]
fn cli_install_rejects_missing_local_sources() {
    let temp = tempdir().unwrap();
    let missing = temp.path().join("missing");
    assert_install_rejected(temp.path(), &["install", missing.to_str().unwrap()]);
}

#[test]
fn cli_quiet_keeps_reports_warnings_and_failures() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let config = root.join("config");
    let fish = root.join("fish");
    let data = root.join("data");
    let plugin = make_local_plugin(root, "quiet");
    let run = |args: &[&str]| {
        let mut cmd = pez_command();
        apply_test_env(&mut cmd, &config, &data, &fish);
        cmd.env("RUST_LOG", "debug").args(args).output().unwrap()
    };
    let install = run(&["--quiet", "install", plugin.to_str().unwrap()]);
    assert_success(&install, "quiet install");
    assert!(
        install.stdout.is_empty() && install.stderr.is_empty(),
        "{}",
        output_text(&install)
    );
    assert!(!run(&["-qv", "status"]).status.success());
    for args in [
        &["status", "--format", "json"][..],
        &["plan", "--json"],
        &["prune", "--dry-run", "--format", "json"],
        &["install", "--frozen", "--dry-run", "--format", "json"],
        &["upgrade", "--dry-run", "--format", "json"],
        &[
            "uninstall",
            "--dry-run",
            "--force",
            "--format",
            "json",
            "local/quiet",
        ],
        &["files", "--all", "--format", "json"],
        &["doctor", "--format", "json"],
        &["doctor", "--fix", "--format", "json"],
        &["verify", "--format", "json"],
        &["list", "--format", "json"],
        &["list", "--outdated", "--format", "json"],
        &["history", "--format", "json"],
        &["snapshot", "list", "--format", "json"],
    ] {
        let regular = run(args);
        assert_success(&regular, args[0]);
        let mut opts = args.to_vec();
        opts.push("-q");
        let quiet = run(&opts);
        assert_success(&quiet, args[0]);
        assert_eq!(
            parse_json_stdout(&quiet),
            parse_json_stdout(&regular),
            "{args:?}"
        );
        assert!(!String::from_utf8_lossy(&quiet.stderr).contains("DEBUG"));
    }
    let warn = run(&[
        "uninstall",
        "--dry-run",
        "--force",
        "--quiet",
        "local/quiet",
    ]);
    assert!(String::from_utf8_lossy(&warn.stderr).contains("source directory will be kept"));
    let failed = run(&["-q", "uninstall", "local/missing"]);
    assert!(!failed.status.success() && !failed.stderr.is_empty() && failed.stdout.is_empty());
    fs::write(config.join("pez.toml"), "plugins=[]\n").unwrap();
    let prune = run(&["prune", "--force", "-q", "--dry-run"]);
    assert!(String::from_utf8_lossy(&prune.stdout).contains("remove local/quiet"));
    assert!(!run(&["prune", "--force", "-q"]).status.success());
    assert!(fish.join("conf.d/quiet.fish").exists());
}

#[test]
fn cli_verbose_flags_keep_info_for_zero_and_one() {
    let temp = tempdir().unwrap();
    let config_dir = temp.path().join("config");
    let data_dir = temp.path().join("data");
    let target_dir = temp.path().join("fish");
    let plugin_dir = temp.path().join("plugin");
    let conf_dir = plugin_dir.join("conf.d");
    fs::create_dir_all(&conf_dir).unwrap();
    fs::write(conf_dir.join("plugin.fish"), "echo installed").unwrap();

    let mut seed = pez_command();
    apply_test_env(&mut seed, &config_dir, &data_dir, &target_dir);
    let seed_output = seed.arg("install").arg(&plugin_dir).output().unwrap();
    assert!(
        seed_output.status.success(),
        "seed install failed: {}",
        String::from_utf8_lossy(&seed_output.stderr)
    );

    let mut install = pez_command();
    apply_test_env(&mut install, &config_dir, &data_dir, &target_dir);
    let output = install.arg("install").output().unwrap();
    assert!(
        output.status.success(),
        "install all failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output_text(&output).contains("Install resolved commit"));

    let mut install_verbose = pez_command();
    apply_test_env(&mut install_verbose, &config_dir, &data_dir, &target_dir);
    let output = install_verbose.arg("-v").arg("install").output().unwrap();
    assert!(
        output.status.success(),
        "install all -v failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output_text(&output).contains("Install resolved commit"));

    let mut install_debug = pez_command();
    apply_test_env(&mut install_debug, &config_dir, &data_dir, &target_dir);
    let output = install_debug.arg("-vv").arg("install").output().unwrap();
    assert!(
        output.status.success(),
        "install all -vv failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output_text(&output).contains("Install resolved commit"));
}

#[test]
fn cli_rollback_applies_only_the_reviewed_change_and_records_a_reverse_backup() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("fish");
    let plugin = make_local_plugin(root, "backup");
    let run = |args: &[&str]| {
        let mut cmd = pez_command();
        apply_test_env(&mut cmd, &config, &data, &fish);
        cmd.env("PEZ_HISTORY", "1").args(args).output().unwrap()
    };
    let latest = || {
        parse_json_stdout(&run(&["history", "--format", "json"]))[0]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let hook = fish.join("conf.d/backup.fish");
    let lock = config.join("pez-lock.toml");
    let settings = config.join("pez.toml");
    assert_success(&run(&["install", plugin.to_str().unwrap()]), "install");
    let first = latest();
    let state = fs::read(&settings).unwrap();
    let old_lock = fs::read(&lock).unwrap();
    fs::write(plugin.join("conf.d/backup.fish"), "changed").unwrap();
    assert_success(
        &run(&["install", "--force", plugin.to_str().unwrap()]),
        "replace",
    );
    let second = latest();
    assert_ne!(first, second);
    assert!(!run(&["rollback", "--apply", &first]).status.success());
    assert_eq!(latest(), second);
    assert_eq!(fs::read_to_string(&hook).unwrap(), "changed");
    assert!(
        !run(&["rollback", "--apply", &second, "--dry-run"])
            .status
            .success()
    );
    assert_success(
        &run(&["rollback", "--apply", &second]),
        "restore earlier files",
    );
    assert_eq!(fs::read(&lock).unwrap(), old_lock);
    assert_eq!(fs::read(&settings).unwrap(), state);
    assert_eq!(fs::read_to_string(&hook).unwrap(), "echo installed\n");
    assert_success(&run(&["verify"]), "verify");
    assert!(!run(&["rollback", "--apply", &second]).status.success());
    let reverse = latest();
    assert_ne!(reverse, second);
    assert_success(&run(&["rollback", "--apply", &reverse]), "redo");
    assert_eq!(fs::read_to_string(&hook).unwrap(), "changed");
    let removed = run(&["uninstall", "--force", "local/backup", "local/nope"]);
    assert!(!removed.status.success() && !hook.exists());
    let partial = latest();
    fs::write(&hook, "new user file").unwrap();
    assert!(!run(&["rollback", "--apply", &partial]).status.success());
    assert_eq!(fs::read_to_string(&hook).unwrap(), "new user file");
    fs::remove_file(&hook).unwrap();
    assert_success(
        &run(&["rollback", "--apply", &partial]),
        "restore a partial operation",
    );
    assert_eq!(fs::read_to_string(&hook).unwrap(), "changed");
    assert_success(&run(&["verify"]), "verify partial");
}

#[test]
fn cli_doctor_fix_is_an_offline_preview_until_explicitly_applied() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("fish");
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let plugin = make_local_plugin(root, "recover");
    let preview = ["doctor", "--fix", "--format", "json"];
    let apply = ["doctor", "--fix", "--apply", "--format", "json"];
    assert!(!run(&preview).status.success());
    assert!(!config.exists() && !fish.exists() && !data.exists());
    assert_success(&run(&["install", plugin.to_str().unwrap()]), "install");
    let asset = fish.join("conf.d/recover.fish");
    let lock = fs::read(config.join("pez-lock.toml")).unwrap();
    fs::remove_file(&asset).unwrap();
    let plan = run(&preview);
    assert_success(&plan, "preview repair");
    let json = parse_json_stdout(&plan);
    assert_eq!(json["changes"][0]["files"][0]["action"], "add");
    assert_eq!(json["changes"][0]["files"][0]["startup"], true);
    assert!(!asset.exists());
    assert!(!run(&["doctor", "--apply"]).status.success());
    assert!(!run(&["doctor", "--fix", "--strict"]).status.success());
    let entries = || parse_json_stdout(&run(&["history", "--format", "json"]));
    assert_eq!(entries(), serde_json::json!([]));

    fs::write(&asset, "personal").unwrap();
    assert!(!run(&apply).status.success());
    assert_eq!(fs::read_to_string(&asset).unwrap(), "personal");
    fs::remove_file(&asset).unwrap();
    let repaired = run(&apply);
    assert_success(&repaired, "apply repair");
    assert!(
        parse_json_stdout(&repaired)
            .as_array()
            .unwrap()
            .iter()
            .any(|check| check["name"] == "file_integrity" && check["status"] == "ok")
    );
    assert_eq!(fs::read(config.join("pez-lock.toml")).unwrap(), lock);
    assert_eq!(fs::read_to_string(&asset).unwrap(), "echo installed\n");
    let log = entries();
    assert_eq!(log[0]["command"], "repair");
    let id = log[0]["id"].as_str().unwrap();
    assert_success(&run(&["rollback", "--apply", id]), "undo doctor repair");
    assert!(!asset.exists());
}

#[test]
fn cli_offline_repairs_can_be_reversed_even_when_files_were_missing() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("fish");
    let plugin = make_local_plugin(root, "recover");
    let run = |args: &[&str]| {
        let mut cmd = pez_command();
        apply_test_env(&mut cmd, &config, &data, &fish);
        cmd.env("PEZ_HISTORY", "1").args(args).output().unwrap()
    };
    assert_success(&run(&["install", plugin.to_str().unwrap()]), "install");
    let asset = fish.join("conf.d/recover.fish");
    let lock = fs::read(config.join("pez-lock.toml")).unwrap();
    let latest = || {
        parse_json_stdout(&run(&["history", "--format", "json"]))[0]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let first = latest();
    fs::remove_file(&asset).unwrap();
    assert_success(&run(&["install", "--frozen", "--dry-run"]), "preview");
    assert_eq!(latest(), first);
    assert!(!run(&["snapshot", "create", "incomplete"]).status.success());
    assert_success(&run(&["install", "--frozen"]), "repair");
    assert!(asset.exists());
    assert_ne!(first, latest());
    assert_success(&run(&["rollback", "--apply", &latest()]), "undo repair");
    assert!(!asset.exists());
    assert_eq!(fs::read(config.join("pez-lock.toml")).unwrap(), lock);
    assert_success(&run(&["rollback", "--apply", &latest()]), "redo repair");
    assert_success(&run(&["verify"]), "verify");
    fs::remove_file(&asset).unwrap();
    assert!(!run(&["rollback", "--apply", &latest()]).status.success());
    assert!(!asset.exists());
}

#[test]
fn cli_rollback_can_return_to_an_uninitialized_setup() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("fish");
    let plugin = make_local_plugin(root, "first");
    let mut install = pez_command();
    apply_test_env(&mut install, &config, &data, &fish);
    assert_success(
        &install
            .env("PEZ_HISTORY", "1")
            .arg("install")
            .arg(&plugin)
            .output()
            .unwrap(),
        "record",
    );
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    fs::write(fish.join("config.fish"), "personal").unwrap();
    let latest = || {
        parse_json_stdout(&run(&["history", "--format", "json"]))[0]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_success(
        &run(&["rollback", "--apply", &latest()]),
        "undo first install",
    );
    assert!(!config.join("pez.toml").exists() && !config.join("pez-lock.toml").exists());
    assert!(!fish.join("conf.d/first.fish").exists());
    assert_eq!(
        fs::read_to_string(fish.join("config.fish")).unwrap(),
        "personal"
    );
    assert_success(
        &run(&["rollback", "--apply", &latest()]),
        "redo first install",
    );
    assert_success(&run(&["verify"]), "verify");
}

#[test]
fn cli_rollback_preview_checks_current_state_and_saved_bytes() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("fish");
    let run = |args: &[&str]| {
        let mut cmd = pez_command();
        apply_test_env(&mut cmd, &config, &data, &fish);
        cmd.env("PEZ_HISTORY", "1").args(args).output().unwrap()
    };
    let before = run(&["rollback"]);
    assert!(!before.status.success());
    assert!(!config.exists() && !fish.exists() && !data.exists());
    let plugin = make_local_plugin(root, "preview");
    assert_success(&run(&["install", plugin.to_str().unwrap()]), "install");
    let first = run(&["rollback"]);
    assert_success(&first, "preview first rollback");
    assert!(
        output_text(&first).contains("remove")
            && output_text(&first).contains("conf.d/preview.fish")
    );
    let state = config.join("pez.toml");
    let original = fs::read(&state).unwrap();
    let hook = fish.join("conf.d/preview.fish");
    fs::write(&state, "# user edit").unwrap();
    assert!(!run(&["rollback", "--dry-run"]).status.success());
    fs::write(&state, original).unwrap();
    fs::write(&hook, "new contents").unwrap();
    assert!(!run(&["rollback"]).status.success());
    assert_eq!(fs::read_to_string(&hook).unwrap(), "new contents");
    fs::write(&hook, "echo installed\n").unwrap();
    let remove = run(&["uninstall", "--force", "local/missing", "local/preview"]);
    assert!(!remove.status.success() && !hook.exists());
    let history = || parse_json_stdout(&run(&["history", "--format", "json"]));
    let log = history();
    let id = log[0]["id"].as_str().unwrap();
    let preview = run(&["rollback", "--dry-run"]);
    assert_success(&preview, "preview partial uninstall");
    let text = output_text(&preview);
    assert!(text.contains(id) && text.contains("restore") && text.contains("replace"));
    assert_eq!(history(), log);
    assert!(!hook.exists());
    fs::write(&hook, "mine").unwrap();
    assert!(!run(&["rollback"]).status.success());
    assert_eq!(fs::read_to_string(&hook).unwrap(), "mine");
    fs::remove_file(&hook).unwrap();
    let dir = data.join(".pez+snapshots").join(id);
    fs::write(dir.join("0"), "tampered").unwrap();
    assert!(!run(&["rollback"]).status.success());
    fs::remove_file(dir.join("outcome.json")).unwrap();
    assert!(output_text(&run(&["rollback"])).contains("incomplete"));
    assert!(!hook.exists());
}

#[test]
fn cli_history_records_only_requested_writes_and_bounds_completed_backups() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("fish");
    let plugin = make_local_plugin(root, "saved");
    let run = |args: &[&str]| {
        let mut cmd = pez_command();
        apply_test_env(&mut cmd, &config, &data, &fish);
        cmd.env("PEZ_HISTORY", "1").args(args).output().unwrap()
    };
    let records = || {
        let out = run(&["history", "--format", "json"]);
        assert_success(&out, "history");
        assert!(!output_text(&out).contains(root.to_str().unwrap()));
        parse_json_stdout(&out)
    };
    assert_eq!(records(), serde_json::json!([]));
    let path = plugin.to_str().unwrap();
    assert_success(&run(&["install", "--dry-run", path]), "preview");
    assert!(!data.exists() && !config.exists() && !fish.exists());
    assert_success(
        &run_pez(&["install", path], &config, &data, &fish),
        "default",
    );
    assert_eq!(records(), serde_json::json!([]));
    assert_success(&run(&["snapshot", "create", "keep"]), "named snapshot");
    assert_success(&run(&["upgrade"]), "no changes");
    assert!(
        !run(&["uninstall", "--force", "local/missing"])
            .status
            .success()
    );
    assert!(
        !run(&["uninstall", "--force", "local/saved", "local/missing"])
            .status
            .success()
    );
    assert_success(&run(&["install", path]), "reinstall");
    let history = records();
    assert_eq!(history.as_array().unwrap().len(), 4);
    for (i, (action, outcome)) in [
        ("install", "success"),
        ("uninstall", "partial"),
        ("uninstall", "failed"),
        ("upgrade", "unchanged"),
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(history[i]["command"], *action);
        assert_eq!(history[i]["outcome"], *outcome);
    }
    let store = data.join(".pez+snapshots");
    let partial = store.join(history[1]["id"].as_str().unwrap());
    assert!(partial.join("manifest.json").is_file());
    let unfinished = store.join(history[2]["id"].as_str().unwrap());
    fs::remove_file(unfinished.join("outcome.json")).unwrap();
    let now = records();
    assert_eq!(now[2]["outcome"], "incomplete");
    for _ in 0..11 {
        assert_success(&run(&["upgrade"]), "upgrade");
    }
    assert!(store.join("keep").is_dir());
    assert!(unfinished.exists() && !partial.exists());
    assert_eq!(records().as_array().unwrap().len(), 11);
    assert_eq!(
        parse_json_stdout(&run(&["snapshot", "list", "--format", "json"]))[0]["name"],
        "keep"
    );
    let oldest = store.join(records()[0]["id"].as_str().unwrap());
    let manifest = oldest.join("manifest.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    data["created_at"] = serde_json::json!(1);
    fs::write(&manifest, serde_json::to_vec(&data).unwrap()).unwrap();
    assert_success(&run(&["upgrade"]), "expire old records");
    assert!(!oldest.exists());
    assert!(unfinished.exists() && store.join("keep").is_dir());
    let asset = fish.join("conf.d/saved.fish");
    fs::write(&asset, "my edits").unwrap();
    let refused = run(&["uninstall", "--force", "local/saved"]);
    assert!(!refused.status.success());
    assert_eq!(fs::read_to_string(asset).unwrap(), "my edits");
}

#[test]
fn cli_snapshot_opts_in_to_fisher_files_and_restores_without_shell_code() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let fish = root.join("fish");
    let config = root.join("config");
    let data = root.join("data");
    let run = |args: &[&str]| {
        let mut cmd = pez_command();
        apply_test_env(&mut cmd, &config, &data, &fish);
        cmd.env("HOME", root).args(args).output().unwrap()
    };
    fs::create_dir_all(fish.join("functions")).unwrap();
    let function = fish.join("functions/a b.fish");
    let startup = fish.join("config.fish");
    let records = fish.join("fisher_records");
    let list = fish.join("fish_plugins");
    let entry = "plugin=org/pkg commit=abc file=~/fish/functions/a%20b.fish\n";
    fs::write(&list, "org/pkg\n").unwrap();
    fs::write(&records, entry).unwrap();
    fs::write(&function, "local changes").unwrap();
    fs::write(&startup, "echo PRIVATE_CONFIG > $HOME/unexpected\n").unwrap();
    assert!(!run(&["snapshot", "create", "empty"]).status.success());
    let backup = run(&["snapshot", "create", "fisher", "--fisher"]);
    assert_success(&backup, "save fisher");
    assert!(!output_text(&backup).contains("PRIVATE_CONFIG"));
    let refused = run(&["snapshot", "restore", "fisher", "--replace-managed"]);
    assert!(!refused.status.success());
    assert!(output_text(&refused).contains("Fisher snapshots"));
    let restore = ["snapshot", "restore", "fisher"];
    fs::remove_file(&list).unwrap();
    fs::remove_file(&records).unwrap();
    fs::remove_file(&function).unwrap();
    fs::write(&startup, "new changes").unwrap();
    assert!(!run(&restore).status.success());
    assert!(!list.exists() && !function.exists());
    fs::remove_file(&startup).unwrap();
    assert_success(&run(&restore), "restore fisher");
    assert_eq!(fs::read_to_string(&records).unwrap(), entry);
    assert_eq!(fs::read_to_string(&function).unwrap(), "local changes");
    assert_eq!(fs::read_to_string(&list).unwrap(), "org/pkg\n");
    assert!(
        fs::read_to_string(&startup)
            .unwrap()
            .contains("PRIVATE_CONFIG")
    );
    assert!(!root.join("unexpected").exists());
    fs::write(&records, "plugin=x file=~/other/functions/no.fish\n").unwrap();
    assert!(
        !run(&["snapshot", "create", "outside", "--fisher"])
            .status
            .success()
    );
    fs::remove_file(&records).unwrap();
    assert!(
        !run(&["snapshot", "create", "unknown", "--fisher"])
            .status
            .success()
    );
}

#[test]
fn cli_snapshot_restores_only_missing_files_after_full_validation() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("fish");
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let plugin = make_local_plugin(root, "before");
    fs::create_dir(plugin.join("functions")).unwrap();
    fs::write(plugin.join("functions/a.fish"), "function a\nend\n").unwrap();
    assert_success(&run(&["install", plugin.to_str().unwrap()]), "install");
    let startup = fish.join("conf.d/before.fish");
    let function = fish.join("functions/a.fish");
    let config_path = config.join("pez.toml");
    let lock = config.join("pez-lock.toml");
    let state = fs::read(&config_path).unwrap();
    let locked = fs::read(&lock).unwrap();
    assert_success(&run(&["snapshot", "create", "last-good"]), "save");
    let restore = ["snapshot", "restore", "last-good"];
    let preview = ["snapshot", "restore", "last-good", "--dry-run"];
    assert!(
        !run(&["snapshot", "restore", "../last-good"])
            .status
            .success()
    );
    assert!(
        !run_pez(&preview, &config, &data, &root.join("other"))
            .status
            .success()
    );
    fs::remove_file(&function).unwrap();
    fs::write(&startup, "user edit").unwrap();
    for args in [&preview[..], &restore] {
        assert!(!run(args).status.success());
        assert!(!function.exists());
        assert_eq!(fs::read_to_string(&startup).unwrap(), "user edit");
    }
    fs::remove_file(&startup).unwrap();
    fs::write(&config_path, "# another edit").unwrap();
    assert!(!run(&restore).status.success());
    assert_eq!(fs::read_to_string(&config_path).unwrap(), "# another edit");
    fs::remove_file(&config_path).unwrap();
    fs::remove_file(&lock).unwrap();
    let blob = data.join(".pez+snapshots/last-good/3");
    let contents = fs::read(&blob).unwrap();
    fs::write(&blob, "corrupt").unwrap();
    assert!(!run(&restore).status.success());
    assert!(!function.exists() && !lock.exists() && !config_path.exists());
    fs::write(&blob, contents).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&blob, &startup).unwrap();
        assert!(!run(&restore).status.success());
        assert!(!function.exists() && !lock.exists() && !config_path.exists());
        fs::remove_file(&startup).unwrap();
    }
    fs::remove_dir_all(plugin).unwrap();
    let dry = run(&preview);
    assert_success(&dry, "preview");
    assert!(output_text(&dry).contains("conf.d/before.fish"));
    assert!(!startup.exists() && !function.exists() && !lock.exists() && !config_path.exists());
    assert_success(&run(&restore), "restore without a source");
    assert_eq!(fs::read(&config_path).unwrap(), state);
    assert_eq!(fs::read(&lock).unwrap(), locked);
    assert_success(&run(&["verify"]), "verify");
    let repeated = run(&restore);
    assert_success(&repeated, "unchanged");
    assert!(output_text(&repeated).contains("No files to restore"));
}

#[test]
fn cli_snapshot_keeps_private_verified_copies_and_lists_only_this_setup() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("fish");
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let list = ["snapshot", "list", "--format", "json"];
    let empty = run(&list);
    assert_success(&empty, "empty snapshots");
    assert_eq!(parse_json_stdout(&empty), serde_json::json!([]));
    assert!(!config.exists() && !data.exists() && !fish.exists());

    let plugin = make_local_plugin(root, "before");
    assert_success(&run(&["install", plugin.to_str().unwrap()]), "install");
    let asset = fish.join("conf.d/before.fish");
    let text = fs::read_to_string(config.join("pez.toml")).unwrap();
    fs::write(config.join("pez.toml"), format!("# PRIVATE_NOTE\n{text}")).unwrap();
    fs::write(fish.join("config.fish"), "echo PRIVATE_FISH").unwrap();
    let create = ["snapshot", "create", "before-update"];
    for name in ["../escape", "with/slash", ".", "bad\nname", "auto-fake"] {
        assert!(
            !run(&["snapshot", "create", name]).status.success(),
            "{name}"
        );
    }
    let saved = run(&create);
    assert_success(&saved, "create snapshot");
    assert!(!output_text(&saved).contains("PRIVATE"));
    assert!(!run(&create).status.success());
    let snapshots = run(&list);
    assert_success(&snapshots, "list");
    let json = parse_json_stdout(&snapshots);
    assert_eq!(json.as_array().unwrap().len(), 1);
    assert_eq!(json[0]["name"], "before-update");
    assert_eq!(json[0]["files"], 3);
    assert!(!output_text(&snapshots).contains("PRIVATE"));
    let dir = data.join(".pez+snapshots/before-update");
    let files = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect::<Vec<_>>();
    assert!(files.iter().any(|s| s.starts_with("# PRIVATE_NOTE")));
    assert!(files.iter().any(|s| s == "echo installed\n"));
    assert!(files.iter().all(|s| !s.contains("PRIVATE_FISH")));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o077, 0);
    }
    let other = run_pez(&list, &config, &data, &root.join("other"));
    assert_eq!(parse_json_stdout(&other), serde_json::json!([]));

    fs::write(&asset, "edited").unwrap();
    assert!(!run(&["snapshot", "create", "edited"]).status.success());
    fs::remove_file(&asset).unwrap();
    assert!(!run(&["snapshot", "create", "missing"]).status.success());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(fish.join("config.fish"), &asset).unwrap();
        assert!(!run(&["snapshot", "create", "indirect"]).status.success());
    }
    assert_eq!(parse_json_stdout(&run(&list)), json);
}

#[test]
fn cli_migrate_ssh_urls_is_explicit_and_preserves_nested_paths() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("pez.toml");
    let input = "git@code.example:team/sub/pkg.git\ngit@code.example:/org/other.git\nssh://git@host.example/org/plain.git\nowner/name@v1\n";
    fs::write(root.join("fish_plugins"), input).unwrap();
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), root);
    let normal = run(&["migrate", "--dry-run"]);
    assert_success(&normal, "default preview");
    assert!(output_text(&normal).contains("git@code.example:team/sub/pkg.git"));
    let input = format!(
        "{input}git@host.example:secret/../org/danger.git\ngit@host.example:org/leak.git@secret\ngit@host.example:org/repo?secret\ngit@host.example:~/team/private.git\n"
    );
    fs::write(root.join("fish_plugins"), &input).unwrap();
    let preview = run(&["migrate", "--ssh-urls", "--dry-run", "--install"]);
    assert!(!preview.status.success());
    assert!(output_text(&preview).contains("incomplete"));
    let preview = run(&["migrate", "--ssh-urls", "--dry-run"]);
    assert_success(&preview, "SSH preview");
    let plan = output_text(&preview);
    assert!(!plan.contains("pez migrate --ssh-urls --install"));
    assert!(plan.contains("Skipped 4 entries") && !plan.contains("secret"));
    assert!(!config.exists() && !root.join("data").exists());
    let applied = run(&["migrate", "--ssh-urls"]);
    assert_success(&applied, "SSH migration");
    let saved = fs::read_to_string(&config).unwrap();
    for url in [
        "ssh://git@code.example/team/sub/pkg.git",
        "ssh://git@code.example/org/other.git",
        "ssh://git@host.example/org/plain.git",
    ] {
        assert!(plan.contains(url) && saved.contains(url), "{plan}\n{saved}");
    }
    assert!(!saved.contains("secret") && saved.contains("v1"));
    assert_eq!(
        fs::read_to_string(root.join("fish_plugins")).unwrap(),
        input
    );
    assert_success(&run(&["migrate", "--ssh-urls"]), "repeat");
    assert_eq!(fs::read_to_string(&config).unwrap(), saved);
}

#[test]
fn cli_migrate_matches_github_identity_and_explains_unsupported_sources() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), root);
    let config = root.join("pez.toml");
    fs::write(
        &config,
        "[[plugins]]\nrepo='Owner/Existing'\nbranch='stable'\n",
    )
    .unwrap();
    let list = root.join("fish_plugins");
    let input = "JorgeBucaran/Fisher@5.0.0\ngithub.com/JORGEBUCARAN/fisher\ngitlab.com/jorgebucaran/fisher\nExample/Plugin@tag:old\nexample/plugin@tag:new\nowner/existing\nowner/SECRET//../fish@v2\ngit.sr.ht/~~SECRET/name\nforge.example/SECRET/team/repo\nhttps://github.com/SECRET/plugin//fish\nhttps://github.com/JorgeBucaran/FISHER.git\n./SECRET plugin\n";
    fs::write(&list, input).unwrap();
    for args in [&["migrate", "--dry-run"][..], &["migrate"]] {
        let out = run(args);
        assert_success(&out, "classify sources");
        let text = output_text(&out);
        for reason in [
            "line 1: fisher",
            "line 2: fisher",
            "line 4: superseded by line 5",
            "line 7: subdirectory",
            "line 8: SourceHut",
            "line 9: nested",
            "line 10: subdirectory",
            "line 11: fisher",
            "line 12: local directory",
        ] {
            assert!(text.contains(reason), "{text}");
        }
        assert!(!text.contains("SECRET"));
    }
    let saved = fs::read_to_string(config).unwrap();
    assert_eq!(saved.matches("[[plugins]]").count(), 3, "{saved}");
    for expected in [
        "Owner/Existing",
        "stable",
        "gitlab.com/jorgebucaran/fisher",
        "example/plugin",
        "new",
    ] {
        assert!(saved.contains(expected), "{saved}");
    }
    assert!(!saved.contains("old"));
    assert_eq!(fs::read_to_string(list).unwrap(), input);
}

#[test]
fn cli_migrate_keeps_sourcehut_owner_and_selector() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), root);
    fs::write(
        root.join("fish_plugins"),
        "git.sr.ht/~owner/demo@branch:main\ngit@git.sr.ht:~owner/other\n",
    )
    .unwrap();
    assert_success(&run(&["migrate"]), "import SourceHut plugins");
    let saved = fs::read_to_string(root.join("pez.toml")).unwrap();
    for item in [
        "git.sr.ht/~owner/demo",
        "main",
        "git@git.sr.ht:~owner/other",
    ] {
        assert!(saved.contains(item), "{saved}");
    }
    assert_success(&run(&["config", "validate"]), "check SourceHut IDs");
}

#[test]
fn cli_migrate_keeps_each_monorepo_directory_separate() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), root);
    fs::write(
        root.join("fish_plugins"),
        "owner/mono//plugins/one@branch:main\nowner/mono//two@tag:v2\nowner/mono\n",
    )
    .unwrap();
    assert_success(&run(&["migrate", "--dry-run"]), "preview");
    assert_success(&run(&["migrate"]), "migrate");
    let config = root.join("pez.toml");
    let saved = fs::read_to_string(&config).unwrap();
    for value in ["owner/mono//plugins/one", "owner/mono//two", "main", "v2"] {
        assert!(saved.contains(value), "{saved}");
    }
    assert_success(&run(&["config", "validate"]), "validate");
    assert_success(&run(&["migrate"]), "repeat migration");
    assert_eq!(fs::read_to_string(&config).unwrap(), saved);
    for path in [
        "",
        "/root",
        "a//b",
        "../other",
        "a/./b",
        ".git/hooks",
        "a\\b",
        "a+b",
    ] {
        fs::write(
            &config,
            format!("[[plugins]]\nrepo = 'owner/mono//{path}'\n"),
        )
        .unwrap();
        assert!(!run(&["config", "validate"]).status.success(), "{path}");
    }
}

#[test]
fn cli_migrate_preserves_explicit_gitlab_namespaces() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), root);
    let input = "gitlab.com/first/team/plugin@branch:stable\ngitlab.com/second/team/plugin\n";
    fs::write(root.join("fish_plugins"), input).unwrap();
    assert_success(&run(&["migrate", "--dry-run"]), "preview");
    let config = root.join("pez.toml");
    assert!(!config.exists());
    assert_success(&run(&["migrate"]), "migrate");
    let saved = fs::read_to_string(&config).unwrap();
    assert!(saved.contains("gitlab.com/first/team/plugin"), "{saved}");
    assert!(saved.contains("gitlab.com/second/team/plugin"), "{saved}");
    assert!(saved.contains("stable"), "{saved}");
    assert_success(&run(&["config", "validate"]), "validate");
    assert_success(&run(&["migrate"]), "repeat migration");
    assert_eq!(fs::read_to_string(config).unwrap(), saved);
}

#[test]
fn cli_migrate_refuses_ambiguous_local_names_before_writing() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let list = root.join("fish_plugins");
    let config = root.join("pez.toml");
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), root);
    fs::write(&list, "./first/shared\n./second/shared\n").unwrap();
    for args in [&["migrate", "--dry-run"][..], &["migrate"]] {
        let out = run(args);
        assert!(!out.status.success());
        assert!(output_text(&out).contains("lines 1 and 2"));
        assert!(output_text(&out).contains("local_id"));
        assert!(!config.exists());
    }
    fs::write(&list, "./first/shared\n").unwrap();
    assert_success(&run(&["migrate"]), "first import");
    let initial = fs::read(&config).unwrap();
    assert_success(&run(&["migrate"]), "repeat import");
    fs::write(&list, "./second/shared\n").unwrap();
    let conflict = run(&["migrate"]);
    assert!(!conflict.status.success());
    assert!(output_text(&conflict).contains("line 1"));
    assert_eq!(fs::read(config).unwrap(), initial);
}

#[test]
fn cli_migrate_preserves_commit_pins_and_flags_ambiguous_revisions() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let path = root.join("owner/plugin");
    let original = commit_plugin(&path, "original");
    let updated = commit_plugin(&path, "updated");
    let origin = git2::Repository::open(&path).unwrap();
    for (tag, sha) in [("v6", &original), ("v6.1.0", &updated)] {
        let target = origin
            .find_object(git2::Oid::from_str(sha).unwrap(), None)
            .unwrap();
        origin.tag_lightweight(tag, &target, false).unwrap();
    }
    let list = root.join("fish_plugins");
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), root);
    let config = root.join("pez.toml");
    fs::write(&list, "owner/short@abc1234\nowner/prefix@v6\nowner/head@latest\nowner/custom@stable\nowner/tag@tag:v6\nowner/branch@branch:stable\nowner/range@version:v6\n").unwrap();
    let out = run(&["migrate", "--dry-run"]);
    assert_success(&out, "review selectors");
    let text = output_text(&out);
    for fragment in [
        "line 1: abbreviated",
        "line 2: version",
        "line 3: latest",
        "line 4: version",
        "owner/prefix@version:v6",
    ] {
        assert!(text.contains(fragment), "{text}");
    }
    for line in 5..=7 {
        assert!(!text.contains(&format!("line {line}:")), "{text}");
    }
    assert!(!config.exists());

    for (index, (selector, field, expected)) in [
        (original.as_str(), "commit", "original"),
        ("tag:v6", "tag", "original"),
        ("v6", "version", "updated"),
    ]
    .into_iter()
    .enumerate()
    {
        let work = root.join(index.to_string());
        fs::create_dir(&work).unwrap();
        fs::write(
            work.join("fish_plugins"),
            format!("owner/plugin@{selector}\n"),
        )
        .unwrap();
        let run = |args: &[&str]| run_pez(args, &work, &work.join("data"), &work);
        let preview = run(&["migrate", "--dry-run"]);
        assert_success(&preview, "preview pin");
        let value = selector.strip_prefix("tag:").unwrap_or(selector);
        assert!(output_text(&preview).contains(&format!("owner/plugin@{field}:{value}")));
        assert_success(&run(&["migrate"]), "import pin");
        let config = work.join("pez.toml");
        let mut saved: toml::Value = toml::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
        let spec = saved["plugins"][0].as_table_mut().unwrap();
        assert_eq!(spec[field].as_str(), Some(value));
        assert_eq!(spec.remove("repo").unwrap().as_str(), Some("owner/plugin"));
        spec.insert(
            "url".into(),
            url::Url::from_file_path(&path).unwrap().to_string().into(),
        );
        fs::write(&config, toml::to_string(&saved).unwrap()).unwrap();
        assert_success(&run(&["install"]), "install from local Git");
        assert_eq!(
            fs::read_to_string(work.join("functions/plugin.fish")).unwrap(),
            expected
        );
    }
}

#[test]
fn cli_migrate_stops_incomplete_replacements_and_installs_before_writes() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let fish = root.join("fish");
    fs::create_dir(&fish).unwrap();
    let config = root.join("config");
    let data = root.join("data");
    let plugin = make_local_plugin(root, "valid");
    let list = fish.join("fish_plugins");
    let run = |args: &[&str]| {
        let mut cmd = pez_command();
        apply_test_env(&mut cmd, &config, &data, &fish);
        cmd.env("PEZ_HISTORY", "1")
            .arg("migrate")
            .args(args)
            .output()
            .unwrap()
    };
    for unsupported in [
        "org/secret//../fish",
        "org/secret@",
        "git.sr.ht/~~secret/name",
    ] {
        fs::write(&list, format!("{}\n{unsupported}\n", plugin.display())).unwrap();
        for args in [
            &["--install"][..],
            &["--force"],
            &["--dry-run", "--install"],
            &["--force", "--install"],
        ] {
            let out = run(args);
            assert!(!out.status.success(), "{args:?}");
            let text = output_text(&out);
            assert!(
                text.contains("line 2:") && text.contains("incomplete"),
                "{text}"
            );
            assert!(!text.contains("secret") && !text.contains("Next steps"));
            assert!(!config.exists() && !data.exists() && !fish.join("conf.d").exists());
        }
        let preview = run(&["--dry-run"]);
        assert_success(&preview, "inspect subset");
        assert!(!output_text(&preview).contains("Install migrated plugins"));
        fs::write(&list, unsupported).unwrap();
        for args in [&["--dry-run"][..], &[]] {
            assert!(!run(args).status.success());
            assert!(!config.exists() && !data.exists());
        }
    }
    fs::create_dir(&config).unwrap();
    let original = "# preserve\n[[plugins]]\nrepo='owner/stable'\n";
    let file = config.join("pez.toml");
    fs::write(&file, original).unwrap();
    for entry in [
        "org/other@v6",
        "org/other@latest",
        "org/other@abc1234",
        "org/other//.git/hooks",
    ] {
        fs::write(&list, format!("{}\n{entry}\n", plugin.display())).unwrap();
        let out = run(&["--force"]);
        assert!(!out.status.success());
        assert_eq!(fs::read_to_string(&file).unwrap(), original);
        assert!(!data.exists());
    }
    fs::write(
        &list,
        format!("jorgebucaran/fisher\n{}\n", plugin.display()),
    )
    .unwrap();
    let out = run_pez(&["migrate", "--install"], &config, &data, &fish);
    assert_success(&out, "expected self-skip");
    assert!(fish.join("conf.d/valid.fish").is_file());
}

#[test]
fn cli_migrate_checks_ownership_without_writes_and_blocks_stale_installs() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let plugin = make_local_plugin(root, "example");
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("fish");
    fs::create_dir(&fish).unwrap();
    let runtime = root.join("runtime");
    fs::create_dir(&runtime).unwrap();
    let list = fish.join("fish_plugins");
    let records = fish.join("fisher_records");
    let asset = fish.join("conf.d/example.fish");
    let claim = format!("plugin=example file={}\n", asset.display());
    let run = |args: &[&str], runtime: &Path| {
        let mut cmd = pez_command();
        apply_test_env(&mut cmd, &config, &data, &fish);
        cmd.env("PEZ_HISTORY", "1")
            .env("__fish_config_dir", runtime)
            .arg("migrate")
            .args(args)
            .output()
            .unwrap()
    };
    fs::write(&list, "# ignored\nJorgeBucaran/Fisher\n").unwrap();
    assert_success(&run(&["--check"], &fish), "no plugins");
    fs::write(&list, format!("{}\n", plugin.display())).unwrap();
    let check = || run(&["--check"], &fish);
    let unknown = check();
    assert!(!unknown.status.success());
    assert!(output_text(&unknown).contains("fisher_records"));
    for contents in ["", "plugin=SECRET", &claim] {
        fs::write(&records, contents).unwrap();
        for args in [
            &["--check"][..],
            &["--install"],
            &["--dry-run", "--install"],
        ] {
            let out = run(args, &fish);
            assert!(!out.status.success(), "{args:?}");
            let text = output_text(&out);
            assert!(
                text.contains("fisher_records") && !text.contains("SECRET"),
                "{text}"
            );
            assert!(!config.exists() && !data.exists() && !asset.exists());
            assert_eq!(fs::read_to_string(&records).unwrap(), contents);
        }
    }
    fs::rename(&records, runtime.join("fisher_records")).unwrap();
    assert!(!run(&["--install"], &runtime).status.success());
    assert!(!config.exists() && !data.exists());
    fs::rename(runtime.join("fisher_records"), &records).unwrap();
    fs::create_dir(fish.join("conf.d")).unwrap();
    fs::write(&asset, "original").unwrap();
    let healthy = check();
    assert_success(&healthy, "read-only inventory");
    let preview = run(&["--dry-run"], &fish);
    assert_success(&preview, "preview before handover");
    let guidance = output_text(&preview);
    assert!(guidance.contains("fisher_records") && !guidance.contains("Install migrated plugins"));
    assert!(!output_text(&healthy).contains("Next steps"));
    assert!(!run(&["--install"], &fish).status.success());
    assert_eq!(fs::read_to_string(&asset).unwrap(), "original");
    fs::write(&list, "owner/name@v6\n").unwrap();
    assert!(!check().status.success());
    fs::write(&list, "owner/name\norg/repo//../subdir\n").unwrap();
    assert!(!check().status.success());
    assert!(!config.exists() && !data.exists());

    fs::write(&list, format!("{}\n", plugin.display())).unwrap();
    fs::remove_file(&asset).unwrap();
    fs::remove_file(&records).unwrap();
    assert_success(
        &run_pez(
            &["install", plugin.to_str().unwrap()],
            &config,
            &data,
            &fish,
        ),
        "simulate a shared file",
    );
    fs::write(&records, &claim).unwrap();
    let shared = check();
    assert!(!shared.status.success());
    assert!(
        output_text(&shared).contains("both managers"),
        "{}",
        output_text(&shared)
    );
}

#[test]
fn cli_migrate_preserves_supported_hosts_and_refuses_colliding_namespaces() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let fish = root.join("target");
    let runtime = root.join("runtime");
    for dir in [&fish, &runtime] {
        fs::create_dir(dir).unwrap();
    }
    let list = fish.join("fish_plugins");
    fs::write(runtime.join("fish_plugins"), "owner/unrelated\n").unwrap();
    let run = |args: &[&str]| {
        let mut cmd = pez_command();
        apply_test_env(&mut cmd, root, &root.join("data"), &fish);
        cmd.env("__fish_config_dir", &runtime)
            .env("HOME", root)
            .arg("migrate")
            .args(args)
            .output()
            .unwrap()
    };
    let file = root.join("pez.toml");
    let first = "https://gitlab.com/first/team/plugin.git";
    let second = "git@gitlab.com:second/team/plugin.git";
    fs::write(&list, format!("{first}\n{second}\n")).unwrap();
    for args in [&["--dry-run"][..], &["--force"], &["--ssh-urls"]] {
        let out = run(args);
        let text = output_text(&out);
        assert!(!out.status.success(), "{text}");
        assert!(
            text.contains("lines 1 and 2") && text.contains("namespace"),
            "{text}"
        );
        assert!(!text.contains("first/team") && !text.contains("second/team"));
        assert!(!file.exists());
    }

    let sources = [
        first,
        "codeberg.org/owner/plugin",
        "forge.example/owner/plugin",
        "github.com/owner/plugin",
        "~/local",
    ];
    fs::write(&list, sources.join("\n")).unwrap();
    assert_success(&run(&[]), "unambiguous names");
    let saved = fs::read_to_string(&file).unwrap();
    for source in &sources[..4] {
        assert!(saved.contains(source), "{saved}");
    }
    assert!(saved.contains(root.join("local").to_str().unwrap()));
    assert!(!saved.contains("unrelated"));
    for source in [second, "gitlab.com/team/plugin"] {
        fs::write(&list, source).unwrap();
        let out = run(&[]);
        assert!(!out.status.success());
        assert!(output_text(&out).contains("line 1"));
        assert_eq!(fs::read_to_string(&file).unwrap(), saved);
    }
    assert!(!root.join("data").exists());
}

#[test]
fn cli_migrate_lists_skipped_lines_without_leaking_inputs() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("pez.toml");
    let original = "[[plugins]]\nrepo='owner/keep'\nbranch='stable'\n";
    fs::write(&config, original).unwrap();
    let input = "# fisher\n\njorgebucaran/fisher\nowner/pkg@v1\nowner/bad@\nhttps://example.org/org/repo@v2\nhttps://USER_SECRET@github.com/owner/private\nowner/pkg@v2\nowner/keep\nowner/pkg@branch:a..b\n";
    fs::write(root.join("fish_plugins"), input).unwrap();
    for args in [&["migrate", "--dry-run"][..], &["migrate"]] {
        let output = run_pez(args, root, &root.join("data"), root);
        assert_success(&output, "migrate");
        let log = output_text(&output);
        assert!(!log.contains("USER_SECRET"));
        assert!(log.contains("Skipped 7 entries"), "{log}");
        let mut lines = log.lines();
        for fragment in [
            "line 3: fisher",
            "line 4: superseded by line 8",
            "line 5: empty ref",
            "line 6: URL with a ref",
            "line 7: invalid",
            "line 9: keeping",
            "line 10: invalid",
        ] {
            assert!(lines.any(|line| line.contains(fragment)), "{log}");
        }
        if args.len() == 2 {
            assert_eq!(fs::read_to_string(&config).unwrap(), original);
        }
    }
    let saved = fs::read_to_string(&config).unwrap();
    assert!(saved.contains("v2") && saved.contains("stable"));
    assert!(!saved.contains("USER_SECRET"));
    fs::write(root.join("fish_plugins"), "jorgebucaran/fisher\nbad@\n").unwrap();
    let output = run_pez(&["migrate", "--force"], root, &root.join("data"), root);
    assert!(!output.status.success());
    assert!(output_text(&output).contains("Skipped 2 entries"));
    assert_eq!(fs::read_to_string(config).unwrap(), saved);
}

#[test]
fn cli_migrate_install_list_doctor_flow() {
    let temp = tempdir().unwrap();
    let config_dir = temp.path().join("config");
    let data_dir = temp.path().join("data");
    let target_dir = temp.path().join("fish");
    fs::create_dir_all(&target_dir).unwrap();

    let plugin_name = "plugin-migrate-flow";
    let plugin_dir = make_local_plugin(temp.path(), plugin_name);
    fs::write(
        target_dir.join("fish_plugins"),
        format!("{}\n", plugin_dir.display()),
    )
    .unwrap();

    let migrate = run_pez(&["migrate"], &config_dir, &data_dir, &target_dir);
    assert_success(&migrate, "migrate");

    let install = run_pez(&["install"], &config_dir, &data_dir, &target_dir);
    assert_success(&install, "install");

    let list = run_pez(
        &["list", "--format", "plain"],
        &config_dir,
        &data_dir,
        &target_dir,
    );
    assert_success(&list, "list");
    let list_text = String::from_utf8_lossy(&list.stdout);
    assert!(list_text.contains(&format!("local/{plugin_name}")));

    let doctor = run_pez(
        &["doctor", "--format", "json"],
        &config_dir,
        &data_dir,
        &target_dir,
    );
    assert_success(&doctor, "doctor");
    let checks = parse_json_stdout(&doctor);
    let has_error = checks.as_array().is_some_and(|arr| {
        arr.iter()
            .any(|check| check.get("status").and_then(|v| v.as_str()) == Some("error"))
    });
    assert!(!has_error, "doctor reported error: {}", checks);

    assert!(
        target_dir
            .join("conf.d")
            .join(format!("{plugin_name}.fish"))
            .exists()
    );
    assert!(config_dir.join("pez-lock.toml").exists());
}

#[test]
fn cli_migrate_with_install_flag_completes_flow() {
    let temp = tempdir().unwrap();
    let config_dir = temp.path().join("config");
    let data_dir = temp.path().join("data");
    let target_dir = temp.path().join("fish");
    fs::create_dir_all(&target_dir).unwrap();

    let plugin_name = "plugin-migrate-install-flag";
    let plugin_dir = make_local_plugin(temp.path(), plugin_name);
    fs::write(
        target_dir.join("fish_plugins"),
        format!("{}\n", plugin_dir.display()),
    )
    .unwrap();

    let migrate_install = run_pez(
        &["migrate", "--install"],
        &config_dir,
        &data_dir,
        &target_dir,
    );
    assert_success(&migrate_install, "migrate --install");

    let list = run_pez(
        &["list", "--format", "plain"],
        &config_dir,
        &data_dir,
        &target_dir,
    );
    assert_success(&list, "list");
    let list_text = String::from_utf8_lossy(&list.stdout);
    assert!(list_text.contains(&format!("local/{plugin_name}")));

    let doctor = run_pez(
        &["doctor", "--format", "json"],
        &config_dir,
        &data_dir,
        &target_dir,
    );
    assert_success(&doctor, "doctor");
    let checks = parse_json_stdout(&doctor);
    let has_error = checks.as_array().is_some_and(|arr| {
        arr.iter()
            .any(|check| check.get("status").and_then(|v| v.as_str()) == Some("error"))
    });
    assert!(!has_error, "doctor reported error: {}", checks);

    assert!(config_dir.join("pez-lock.toml").exists());
    assert!(
        target_dir
            .join("conf.d")
            .join(format!("{plugin_name}.fish"))
            .exists()
    );
}

#[test]
fn cli_migrate_dry_run_matches_saved_plugins() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let file = root.join("pez.toml");
    let original = "[[plugins]]\nrepo='owner/pkg'\nname='custom'\nbranch='old'\n[[plugins]]\nrepo='owner/keep'\n";
    fs::write(&file, original).unwrap();
    fs::write(
        root.join("fish_plugins"),
        "owner/pkg@branch:new\nowner/add\n",
    )
    .unwrap();
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), root);
    let merge = run(&["migrate", "--dry-run"]);
    assert_success(&merge, "preview merge");
    let text = String::from_utf8(merge.stdout).unwrap();
    assert!(text.contains("Plugins: 2 -> 3"), "{text}");
    assert!(
        text.contains(
            "~ owner/pkg@branch:old (name: custom) -> owner/pkg@branch:new (name: custom)"
        )
    );
    assert!(text.contains("= owner/keep") && text.contains("+ owner/add"));
    assert_eq!(fs::read_to_string(&file).unwrap(), original);

    let replace = run(&["migrate", "--dry-run", "--force"]);
    assert_success(&replace, "preview replace");
    let text = String::from_utf8(replace.stdout).unwrap();
    assert!(text.contains("Plugins: 2 -> 2"));
    assert!(text.contains("~ owner/pkg@branch:old (name: custom) -> owner/pkg@branch:new\n"));
    assert!(text.contains("- owner/keep") && text.contains("+ owner/add"));
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
    assert_success(&run(&["migrate", "--force"]), "replace");
    let saved = fs::read_to_string(&file).unwrap();
    assert!(saved.contains("owner/add") && saved.contains("new"));
    assert!(!saved.contains("custom") && !saved.contains("owner/keep"));
    assert!(!root.join("pez-lock.toml").exists());

    fs::write(&file, original.replace("custom", "add")).unwrap();
    let conflict = run(&["migrate", "--dry-run"]);
    assert!(!conflict.status.success() && conflict.stdout.is_empty());
    assert!(output_text(&conflict).contains("Duplicate name"));
}

#[test]
fn cli_migrate_dry_run_install_does_not_mutate() {
    let temp = tempdir().unwrap();
    let config_dir = temp.path().join("config");
    let data_dir = temp.path().join("data");
    let target_dir = temp.path().join("fish");
    fs::create_dir_all(&target_dir).unwrap();

    let plugin_name = "plugin-migrate-dry-run";
    let plugin_dir = make_local_plugin(temp.path(), plugin_name);
    fs::write(
        target_dir.join("fish_plugins"),
        format!("{}\n", plugin_dir.display()),
    )
    .unwrap();

    let dry_run = run_pez(
        &["migrate", "--dry-run", "--install"],
        &config_dir,
        &data_dir,
        &target_dir,
    );
    assert_success(&dry_run, "migrate --dry-run --install");
    assert!(!config_dir.exists() && !data_dir.exists());
    let output = output_text(&dry_run);
    assert!(output.contains("Next steps"));

    assert!(!config_dir.join("pez-lock.toml").exists());
    assert!(
        !target_dir
            .join("conf.d")
            .join(format!("{plugin_name}.fish"))
            .exists()
    );
}

const BATCH: [&str; 8] = [
    "owner/a", "owner/b", "owner/c", "owner/d", "owner/e", "owner/f", "owner/g", "owner/h",
];

fn commit_plugin(path: &Path, contents: &str) -> String {
    let repo = git2::Repository::init(path).unwrap();
    repo.set_head("refs/heads/main").unwrap();
    let file = format!(
        "functions/{}.fish",
        path.file_name().unwrap().to_str().unwrap()
    );
    fs::create_dir_all(path.join("functions")).unwrap();
    fs::write(path.join(&file), contents).unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new(&file)).unwrap();
    let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
    let author = git2::Signature::now("tester", "tester@example.com").unwrap();
    let parent = repo.head().ok().map(|head| head.peel_to_commit().unwrap());
    repo.commit(
        Some("HEAD"),
        &author,
        &author,
        contents,
        &tree,
        &parent.iter().collect::<Vec<_>>(),
    )
    .unwrap()
    .to_string()
}

#[test]
fn cli_lists_remote_plugins_without_a_matching_full_pin_offline() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let run = |args: &[&str]| run_pez(args, root, &data, &root.join("fish"));
    let sha = "a".repeat(40);
    let mut lock = String::from("version = 2\n");
    for name in ["pin", "short", "branch", "drift", "missing"] {
        lock.push_str(&format!(
            "[[plugins]]\nrepo='owner/{name}'\nname='{name}'\nsource='https://github.com/owner/{name}'\ncommit_sha='{sha}'\nfiles=[]\n"
        ));
    }
    lock.push_str("[[plugins]]\nrepo='local/demo'\nname='demo'\nsource='/demo'\ncommit_sha='local'\nfiles=[]\n");
    fs::write(root.join("pez-lock.toml"), &lock).unwrap();
    let path = root.join("pez.toml");
    fs::write(&path, format!(
        "[[plugins]]\nrepo='owner/pin'\ncommit='{sha}'\n[[plugins]]\nrepo='owner/short'\ncommit='aaaaaaa'\n[[plugins]]\nrepo='owner/branch'\nbranch='main'\n[[plugins]]\nrepo='owner/drift'\ncommit='{}'\n", "b".repeat(40)
    )).unwrap();
    let args = ["list", "--filter", "unpinned"];
    let out = run(&args);
    assert_success(&out, "unpinned");
    assert_eq!(
        out.stdout,
        b"owner/short\nowner/branch\nowner/drift\nowner/missing\n"
    );
    let json = run(&["list", "--filter", "unpinned", "--format", "json"]);
    assert_eq!(parse_json_stdout(&json).as_array().unwrap().len(), 4);
    fs::rename(&path, root.join("saved")).unwrap();
    assert_eq!(
        String::from_utf8(run(&args).stdout)
            .unwrap()
            .lines()
            .count(),
        5
    );
    fs::write(&path, "plugins = invalid").unwrap();
    let bad = run(&args);
    assert!(!bad.status.success() && bad.stdout.is_empty());
    assert_success(&run(&["list"]), "regular list still works");
    assert!(!data.exists());
    assert_eq!(
        fs::read_to_string(root.join("pez-lock.toml")).unwrap(),
        lock
    );
}

#[test]
fn cli_pin_records_the_reviewed_revision_and_preserves_installed_bytes() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let fish = root.join("fish");
    let origin = root.join("owner/plugin");
    let commit = commit_plugin(&origin, "installed");
    let config = root.join("pez.toml");
    let lock = root.join("pez-lock.toml");
    let url = url::Url::from_file_path(&origin).unwrap();
    let spec = format!(
        "# keep\n[[plugins]]\nname = 'demo'\nurl = '{url}'\nbranch = 'main' # track this\n"
    );
    fs::write(&config, &spec).unwrap();
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    assert_success(&run(&["install"]), "install");
    let file = fish.join("functions/plugin.fish");
    let before = fs::read(&lock).unwrap();
    let pin = || run(&["pin", "owner/plugin"]);
    fs::rename(&origin, root.join("offline")).unwrap();
    let plan = run(&["pin", "--dry-run", "owner/plugin"]);
    assert_success(&plan, "preview");
    assert!(output_text(&plan).contains(&commit));
    assert_eq!(fs::read(&lock).unwrap(), before);
    assert_eq!(fs::read_to_string(&config).unwrap(), spec);
    fs::write(&file, "edited").unwrap();
    assert!(!pin().status.success());
    fs::write(&file, "installed").unwrap();
    let original = fs::metadata(&lock).unwrap().permissions();
    let mut readonly = original.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&lock, readonly).unwrap();
    let failed = pin();
    fs::set_permissions(&lock, original).unwrap();
    assert!(!failed.status.success());
    assert_eq!(fs::read_to_string(&config).unwrap(), spec);
    assert_eq!(fs::read(&lock).unwrap(), before);
    assert_success(&pin(), "pin");
    let pinned = fs::read_to_string(&config).unwrap();
    assert!(
        pinned.contains(&commit)
            && pinned.contains("# track this")
            && pinned.contains("name = 'demo'"),
        "{pinned}"
    );
    let saved = fs::read(&lock).unwrap();
    let entry = &read_plugins(&lock)[0];
    assert_eq!(entry["selector"]["commit"].as_str(), Some(commit.as_str()));
    assert_eq!(entry["pinned_from"]["branch"].as_str(), Some("main"));
    assert_success(&pin(), "repeat pin");
    assert_success(&run(&["lock", "--check"]), "lock");
    assert_success(&run(&["upgrade"]), "offline upgrade");
    assert_eq!(fs::read(&lock).unwrap(), saved);
    assert_eq!(fs::read_to_string(&file).unwrap(), "installed");
    assert!(run(&["list", "--filter", "unpinned"]).stdout.is_empty());
    fs::write(&config, &spec).unwrap();
    assert!(!pin().status.success());
    assert_eq!(fs::read(&lock).unwrap(), saved);
    assert_eq!(fs::read_to_string(&config).unwrap(), spec);
}

#[test]
fn cli_unpin_restores_tracking_offline_and_requires_a_known_policy() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let fish = root.join("fish");
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), &fish);
    let origin = root.join("owner/plugin");
    let sha = commit_plugin(&origin, "original");
    let repo = git2::Repository::open(&origin).unwrap();
    let object = repo
        .find_object(git2::Oid::from_str(&sha).unwrap(), None)
        .unwrap();
    repo.tag_lightweight("v1.0.0", &object, false).unwrap();
    drop(object);
    drop(repo);
    let url = url::Url::from_file_path(&origin).unwrap();
    let config = root.join("pez.toml");
    let lock = root.join("pez-lock.toml");
    for tracking in [
        "",
        "branch = 'main'",
        "tag = 'v1.0.0'",
        "version = 'v1'",
        "version = 'latest'",
    ] {
        fs::write(&config, format!("[[plugins]]\nurl='{url}'\n{tracking}\n")).unwrap();
        assert_success(&run(&["install", "--force"]), "install");
        let original = read_plugins(&lock);
        assert_success(&run(&["pin", "owner/plugin"]), "pin");
        assert_success(&run(&["install", "--force"]), "reinstall pinned revision");
        let state = || [fs::read(&config).unwrap(), fs::read(&lock).unwrap()];
        let before = state();
        fs::rename(&origin, root.join("offline")).unwrap();
        assert_success(
            &run(&["unpin", "owner/plugin", "--dry-run"]),
            "preview unpin",
        );
        assert_eq!(state(), before);
        assert_success(&run(&["unpin", "owner/plugin"]), "unpin");
        assert_eq!(read_plugins(&lock), original);
        assert_success(&run(&["lock", "--check"]), "tracking restored");
        assert_eq!(
            fs::read_to_string(fish.join("functions/plugin.fish")).unwrap(),
            "original"
        );
        fs::rename(root.join("offline"), &origin).unwrap();
    }
    fs::write(
        &config,
        format!("plugins=[{{url='{url}', commit='{sha}'}}]\n"),
    )
    .unwrap();
    assert_success(&run(&["install", "--force"]), "manual pin");
    let before = fs::read(&config).unwrap();
    let result = run(&["unpin", "owner/plugin"]);
    assert!(!result.status.success());
    assert!(output_text(&result).contains("--default-branch"));
    assert_eq!(fs::read(&config).unwrap(), before);
    assert_success(
        &run(&["unpin", "--default-branch", "owner/plugin"]),
        "explicit tracking",
    );
    assert_eq!(read_plugins(&lock)[0]["selector"].as_str(), Some("none"));
    assert_success(&run(&["lock", "--check"]), "default branch");
}

#[test]
fn cli_lock_migrate_changes_only_the_version_without_trusting_files() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let lock = root.join("pez-lock.toml");
    let fish = root.join("fish");
    let data = root.join("data");
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    let legacy = "# version = 1\r\nversion = 0x1 # old\r\nextra = 'keep'\r\n[[plugins]]\r\nrepo = 'owner/pkg'\r\nname = 'pkg'\r\nsource = 'https://example.org/owner/pkg'\r\ncommit_sha = 'abc1234'\r\n[[plugins.files]]\r\ndir = 'functions'\r\nname = 'pkg.fish'\r\n";
    fs::write(&lock, legacy).unwrap();
    let preview = run(&["lock", "migrate"]);
    assert_success(&preview, "preview migration");
    let text = output_text(&preview);
    assert!(
        text.contains("1 unverified") && text.contains("1 missing selector"),
        "{text}"
    );
    assert_eq!(fs::read_to_string(&lock).unwrap(), legacy);
    for args in [
        &["lock"][..],
        &["lock", "--check", "migrate", "--apply"],
        &["lock", "migrate", "--apply", "--check"],
    ] {
        assert!(!run(args).status.success(), "{args:?}");
        assert_eq!(fs::read_to_string(&lock).unwrap(), legacy);
    }
    let apply = || run(&["lock", "migrate", "--apply"]);
    for _ in 0..2 {
        assert_success(&apply(), "migrate");
        assert_eq!(
            fs::read_to_string(&lock).unwrap(),
            legacy.replace("0x1", "2")
        );
    }
    assert!(!fish.exists() && !data.exists() && !root.join("pez.toml").exists());
    for input in [
        legacy.replace("0x1", "3"),
        legacy.replace("0x1", "PRIVATE"),
        format!("{legacy}sha256 = 'bad'\n"),
    ] {
        fs::write(&lock, &input).unwrap();
        let result = apply();
        assert!(!result.status.success());
        assert!(!output_text(&result).contains("PRIVATE"));
        assert_eq!(fs::read_to_string(&lock).unwrap(), input);
    }
}

#[test]
fn cli_local_digest_covers_installable_paths_and_contents_only() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let fish = root.join("fish");
    let source = install_local_plugin(root);
    let lock = root.join("pez-lock.toml");
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), &fish);
    let digest = || {
        read_plugins(&lock)[0]["source_sha256"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let first = digest();
    assert_eq!(first.len(), 64);
    fs::write(source.join("README.md"), "ignored").unwrap();
    fs::write(source.join("conf.d/notes.txt"), "ignored").unwrap();
    let install = || assert_success(&run(&["install", "--force"]), "reinstall");
    install();
    assert_eq!(first, digest());
    let asset = source.join("conf.d/plugin.fish");
    fs::write(&asset, "updated").unwrap();
    let preview = run(&["install", "--offline", "--dry-run"]);
    assert!(!preview.status.success());
    assert_eq!(first, digest());
    install();
    let edited = digest();
    assert_ne!(first, edited);
    fs::rename(&asset, source.join("conf.d/renamed.fish")).unwrap();
    install();
    let renamed = digest();
    assert_ne!(edited, renamed);
    let nested = source.join("functions/nested");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("extra.fish"), "extra").unwrap();
    install();
    assert_ne!(renamed, digest());
    let mut state: toml::Table = fs::read_to_string(&lock).unwrap().parse().unwrap();
    let files = state["plugins"][0]["files"].as_array_mut().unwrap();
    assert_eq!(files.len(), 2);
    files.reverse();
    fs::write(&lock, toml::to_string(&state).unwrap()).unwrap();
    assert_success(&run(&["lock", "--check"]), "reordered files");
    state["plugins"][0]["source_sha256"] = "bad".into();
    fs::write(&lock, toml::to_string(&state).unwrap()).unwrap();
    assert!(!run(&["lock", "--check"]).status.success());
    state["plugins"][0]["source_sha256"] = "0".repeat(64).into();
    fs::write(&lock, toml::to_string(&state).unwrap()).unwrap();
    assert!(!run(&["lock", "--check"]).status.success());
    assert!(!run(&["install", "--offline"]).status.success());
    state["plugins"][0]
        .as_table_mut()
        .unwrap()
        .remove("source_sha256");
    let legacy = toml::to_string(&state).unwrap();
    fs::write(&lock, &legacy).unwrap();
    assert_success(&run(&["install", "--offline"]), "old per-file lock");
    assert_eq!(fs::read_to_string(&lock).unwrap(), legacy);
}

#[test]
fn cli_version_prefix_requires_opt_in_for_prereleases() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), &root.join("fish"));
    let origin = root.join("owner/plugin");
    let stable = commit_plugin(&origin, "stable");
    let candidate = commit_plugin(&origin, "candidate");
    let repo = git2::Repository::open(&origin).unwrap();
    let tag = |name, id: &str| {
        let obj = repo
            .find_object(git2::Oid::from_str(id).unwrap(), None)
            .unwrap();
        repo.tag_lightweight(name, &obj, false).unwrap();
    };
    tag("v1.2.4-rc.1", &candidate);
    let url = url::Url::from_file_path(&origin).unwrap();
    let config = root.join("pez.toml");
    let lock = root.join("pez-lock.toml");
    let configure = |selector: &str| {
        fs::write(&config, format!("[[plugins]]\nurl='{url}'\n{selector}\n")).unwrap()
    };
    configure("version = 'v1.2'");
    let missing = run(&["install"]);
    assert!(!missing.status.success(), "{}", output_text(&missing));
    assert!(!lock.exists() || read_plugins(&lock).is_empty());
    tag("v1.2.3", &stable);
    assert_success(&run(&["install"]), "stable release");
    assert_eq!(
        read_plugins(&lock)[0]["commit_sha"].as_str(),
        Some(stable.as_str())
    );
    configure("version = 'v1.2'\ninclude_prereleases = true");
    assert!(!run(&["lock", "--check"]).status.success());
    let outdated = run(&["outdated", "--format", "json"]);
    assert_success(&outdated, "outdated");
    assert_eq!(parse_json_stdout(&outdated)[0]["latest"], candidate);
    assert_success(&run(&["upgrade"]), "upgrade");
    assert_eq!(
        read_plugins(&lock)[0]["commit_sha"].as_str(),
        Some(candidate.as_str())
    );
    assert_success(&run(&["lock", "--check"]), "updated lock");
    let listed = run(&["list", "--format", "json"]);
    assert_eq!(
        parse_json_stdout(&listed)[0]["selector"],
        "version:v1.2 (including prereleases)"
    );
    let original = read_plugins(&lock);
    assert_success(&run(&["pin", "owner/plugin"]), "pin");
    assert_success(&run(&["unpin", "owner/plugin"]), "unpin");
    assert_eq!(read_plugins(&lock), original);
    assert!(
        fs::read_to_string(&config)
            .unwrap()
            .contains("include_prereleases = true")
    );
    assert_success(&run(&["install", "--offline"]), "offline install");
    for selector in ["branch = 'main'", "version = 'latest'", "version = '1.2.3'"] {
        configure(&format!("{selector}\ninclude_prereleases = true"));
        assert!(!run(&["config", "validate"]).status.success());
    }
}

#[test]
fn cli_lock_order_survives_parallel_installs_and_partial_upgrades() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let mut specs = String::new();
    for name in ["owner/z", "owner/a", "owner/k"] {
        let origin = root.join(name);
        commit_plugin(&origin, "original");
        let url = url::Url::from_file_path(&origin).unwrap();
        specs.push_str(&format!("[[plugins]]\nurl = '{url}'\n"));
    }
    let local = root.join("local");
    fs::create_dir_all(local.join("functions/nested")).unwrap();
    fs::create_dir_all(local.join("conf.d")).unwrap();
    for file in [
        "functions/zz.fish",
        "functions/nested/x.fish",
        "functions/b.fish",
        "conf.d/99-late.fish",
        "conf.d/01-early.fish",
    ] {
        fs::write(local.join(file), "true\n").unwrap();
    }
    specs.push_str(&format!("[[plugins]]\npath = '{}'\n", local.display()));
    let run = |jobs: &str, args: &[&str]| {
        let base = root.join(jobs);
        let mut command = args.to_vec();
        command.extend(["--jobs", jobs]);
        assert_success(
            &run_pez(&command, &base, &base.join("data"), &base.join("fish")),
            &format!("{command:?}"),
        );
        fs::read_to_string(base.join("pez-lock.toml")).unwrap()
    };
    for jobs in ["1", "8"] {
        let base = root.join(jobs);
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("pez.toml"), &specs).unwrap();
    }
    let first = run("1", &["install"]);
    assert_eq!(first, run("8", &["install"]));
    assert_eq!(first, run("8", &["install", "--force"]));
    let before = read_plugins(&root.join("1/pez-lock.toml"));
    let repos = |plugins: &[toml::Value]| {
        plugins
            .iter()
            .map(|p| p["repo"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        repos(&before),
        ["owner/z", "owner/a", "owner/k", "local/local"]
    );
    commit_plugin(&root.join("owner/z"), "new z");
    commit_plugin(&root.join("owner/a"), "new a");
    let updated = run("1", &["upgrade", "owner/a", "owner/z"]);
    assert_ne!(first, updated);
    assert_eq!(updated, run("8", &["upgrade", "owner/z", "owner/a"]));
    let after = read_plugins(&root.join("8/pez-lock.toml"));
    assert_eq!(repos(&after), repos(&before));
    let names: Vec<_> = after[3]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "b.fish",
            "nested/x.fish",
            "zz.fish",
            "01-early.fish",
            "99-late.fish"
        ]
    );
}

#[test]
fn cli_lock_diff_compares_revisions_sources_and_files_without_writes() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let old = root.join("before.toml");
    let new = root.join("after.toml");
    let a = "a".repeat(40);
    let b = "b".repeat(40);
    let hash = "c".repeat(64);
    let other = "d".repeat(64);
    let plugin = |name: &str| {
        format!(
            "[[plugins]]\nrepo='owner/{name}'\nname='{name}'\nsource='https://example.org/owner/{name}'\ncommit_sha='{a}'\nfiles=[]\n"
        )
    };
    let before = format!(
        r#"version = 1
[[plugins]]
repo = "owner/keep"
name = "keep"
source = "https://secret@example.org/owner/keep"
commit_sha = "{a}"
selector = {{ branch = "main" }}
files = [
    {{ dir = "conf.d", name = "old.fish", sha256 = "{hash}" }},
    {{ dir = "functions", name = "same.fish" }},
    {{ dir = "themes", name = "gone.theme" }},
]
{}"#,
        plugin("removed")
    );
    let after = format!(
        r#"version = 2
{}[[plugins]]
repo = "owner/keep"
name = "keep"
source = "https://example.org/owner/keep"
commit_sha = "{b}"
selector = {{ commit = "{b}" }}
pinned_from = {{ branch = "main" }}
files = [
    {{ dir = "functions", name = "same.fish", sha256 = "{other}" }},
    {{ dir = "functions", name = "new.fish", sha256 = "{hash}" }},
    {{ dir = "conf.d", name = "extra.fish" }},
]
"#,
        plugin("added")
    );
    fs::write(&old, &before).unwrap();
    fs::write(&new, &after).unwrap();
    let run = |output: &[&str]| {
        let mut args = vec!["lock", "diff", old.to_str().unwrap(), new.to_str().unwrap()];
        args.extend_from_slice(output);
        run_pez(
            &args,
            &root.join("config"),
            &root.join("data"),
            &root.join("fish"),
        )
    };
    let plain = run(&[]);
    assert_success(&plain, "compare");
    let text = output_text(&plain);
    assert!(text.contains("conf.d/old.fish -> functions/new.fish"));
    assert!(text.contains(&format!("unverified -> {other}")));
    assert!(text.contains(&format!("{a} -> {b}")));
    assert!(!text.contains("secret"));
    let json = || run(&["--format", "json"]);
    let out = json();
    assert_success(&out, "compare JSON");
    assert!(!output_text(&out).contains("secret"));
    let diff = parse_json_stdout(&out);
    assert_eq!(diff["from_version"], 1);
    assert_eq!(diff["to_version"], 2);
    let rows = diff["plugins"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["action"], "added");
    assert_eq!(rows[1]["repo"], "owner/keep");
    assert_eq!(rows[1]["action"], "moved");
    assert_eq!(rows[1]["from"], a);
    assert_eq!(rows[1]["to"], b);
    assert_eq!(
        rows[1]["fields"],
        serde_json::json!(["source", "commit_sha", "selector", "pinned_from"])
    );
    let files = rows[1]["files"].as_array().unwrap();
    assert_eq!(files.len(), 4);
    assert_eq!(files[0]["action"], "added");
    assert_eq!(files[1]["action"], "moved");
    assert_eq!(files[1]["previous_path"], "conf.d/old.fish");
    assert_eq!(files[1]["path"], "functions/new.fish");
    assert_eq!(files[2]["action"], "changed");
    assert!(files[2]["from"].is_null());
    assert_eq!(files[2]["to"], other);
    assert_eq!(files[3]["action"], "removed");
    assert_eq!(rows[2]["action"], "removed");
    assert_eq!(fs::read_to_string(&old).unwrap(), before);
    assert_eq!(fs::read_to_string(&new).unwrap(), after);
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
    let mut reordered: toml::Table = before.parse().unwrap();
    reordered["plugins"][0]["files"]
        .as_array_mut()
        .unwrap()
        .reverse();
    reordered["plugins"].as_array_mut().unwrap().reverse();
    fs::write(&new, toml::to_string(&reordered).unwrap()).unwrap();
    assert_eq!(parse_json_stdout(&json())["plugins"], serde_json::json!([]));
    for bad in [
        format!("{}{}", before, plugin("removed")),
        "version=3\nplugins=[]".into(),
        "secret = ".into(),
    ] {
        fs::write(&new, bad).unwrap();
        let err = json();
        assert!(!err.status.success() && err.stdout.is_empty());
        assert!(!output_text(&err).contains("secret"));
    }
}

#[test]
fn cli_lock_diff_does_not_guess_moves_for_repeated_hashes() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let old = root.join("old.toml");
    let new = root.join("new.toml");
    let hash = "a".repeat(64);
    let state = |name: &str, digest: &str| {
        format!(
            r#"version=2
[[plugins]]
name="sample"
repo="local/sample"
source="/local/sample"
commit_sha="local"
source_sha256="{digest}"
files=[
    {{dir="functions", name="unchanged.fish", sha256="{hash}"}},
    {{dir="functions", name="{name}", sha256="{hash}"}},
]
"#
        )
    };
    fs::write(&old, state("old.fish", &"b".repeat(64))).unwrap();
    fs::write(&new, state("new\\nname.fish", &"c".repeat(64))).unwrap();
    let args = ["lock", "diff", old.to_str().unwrap(), new.to_str().unwrap()];
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), &root.join("fish"));
    let text = run(&args);
    assert_success(&text, "compare repeated hashes");
    assert!(output_text(&text).contains("functions/new\\nname.fish"));
    let diff = parse_json_stdout(&run(&[args.as_slice(), &["--format", "json"]].concat()));
    let entry = &diff["plugins"][0];
    assert_eq!(entry["action"], "changed");
    assert_eq!(entry["fields"], serde_json::json!(["source_sha256"]));
    assert_eq!(entry["files"][0]["action"], "added");
    assert_eq!(entry["files"][1]["action"], "removed");
}

#[cfg(unix)]
#[test]
fn cli_system_git_is_scoped_to_an_opted_in_host() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let origin = root.join("owner/plugin");
    commit_plugin(&origin, "old");
    let stub = root.join("git");
    fs::write(&stub, r#"#!/bin/sh
set -eu
test "$GIT_TERMINAL_PROMPT" = 0
test "$GIT_ALLOW_PROTOCOL" = "$EXPECT"
test "$PWD" != "$HOME"
printf '%s\n' "$@" >> "$HOME/args"
echo 'PRIVATE HELP MESSAGE' >&2
if test -e "$HOME/fail"; then exit 1; fi
if test "$EXPECT" = ssh; then PATH="$HOME/bin:$ORIGINAL_PATH" exec git "$@"; fi
PATH="$ORIGINAL_PATH" GIT_ALLOW_PROTOCOL=file exec git clone --quiet --bare --no-local -- "$HOME/owner/plugin" incoming.git
"#).unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    fs::create_dir(root.join("bin")).unwrap();
    let ssh = root.join("bin/ssh");
    fs::write(
        &ssh,
        r#"#!/bin/sh
set -eu
case "$*" in
    *-oBatchMode=yes*-oStrictHostKeyChecking=yes*git@forge.invalid*git-upload-pack*) ;;
    *) exit 1 ;;
esac
exec git upload-pack "$HOME/owner/plugin"
"#,
    )
    .unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();
    let run = |args: &[&str], protocol: &str| {
        let mut cmd = pez_command();
        let path = std::env::var("PATH").unwrap();
        cmd.env_clear()
            .env("HOME", root)
            .env("PATH", format!("{}:{path}", root.display()))
            .env("ORIGINAL_PATH", path)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PEZ_GIT_AUTH_HOST", "forge.invalid")
            .env("EXPECT", protocol);
        if protocol == "ssh" {
            cmd.env("PEZ_GIT_DEADLINE_SECONDS", "15");
        }
        apply_test_env(&mut cmd, root, &root.join("data"), &root.join("fish"));
        cmd.args(args).output().unwrap()
    };
    for (url, protocol) in [
        ("https://forge.invalid/owner/plugin", "https"),
        ("git@forge.invalid:owner/plugin.git", "ssh"),
    ] {
        let id = "forge.invalid/owner/plugin";
        let install = run(&["install", url], protocol);
        assert_success(&install, "install");
        assert!(!output_text(&install).contains("PRIVATE HELP"));
        assert!(fs::read_to_string(root.join("args")).unwrap().contains(url));
        let body = format!("new {protocol}");
        commit_plugin(&origin, &body);
        let file = root.join("fish/functions/plugin.fish");
        fs::write(root.join("fail"), "").unwrap();
        let failed = run(&["upgrade", id], protocol);
        assert!(!failed.status.success());
        assert!(!output_text(&failed).contains("PRIVATE HELP"));
        assert_ne!(fs::read_to_string(&file).unwrap(), body);
        fs::remove_file(root.join("fail")).unwrap();
        assert_success(&run(&["upgrade", id], protocol), "upgrade");
        assert_eq!(fs::read_to_string(&file).unwrap(), body);
        assert_success(&run(&["uninstall", "--force", id], protocol), "uninstall");
    }
}

#[test]
fn cli_git_deadline_keeps_origin_refs_and_offline_pins() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let source = root.join("owner/plugin");
    let data = root.join("data");
    let config = root.join("config");
    let run = |args: &[&str], seconds: &str| {
        let mut cmd = pez_command();
        apply_test_env(&mut cmd, &config, &data, &root.join("fish"));
        cmd.env("PEZ_GIT_DEADLINE_SECONDS", seconds)
            .args(args)
            .output()
            .unwrap()
    };
    for value in ["0", "-1", "bad", "4294967296"] {
        let out = run(&["init"], value);
        assert!(!out.status.success());
        assert!(output_text(&out).contains("PEZ_GIT_DEADLINE_SECONDS"));
    }
    assert!(!config.exists());
    let first = commit_plugin(&source, "first");
    let url = url::Url::from_file_path(&source).unwrap();
    fs::create_dir(&config).unwrap();
    let write = |extra: &str| {
        fs::write(
            config.join("pez.toml"),
            format!("[[plugins]]\nurl='{url}'\n{extra}\n"),
        )
        .unwrap()
    };
    write("");
    let origin = git2::Repository::open(&source).unwrap();
    let tag = |name: &str| {
        origin
            .tag_lightweight(
                name,
                &origin
                    .head()
                    .unwrap()
                    .peel_to_commit()
                    .unwrap()
                    .into_object(),
                false,
            )
            .unwrap();
    };
    tag("v1");
    assert_success(&run(&["install"], "20"), "install");
    let cache = git2::Repository::open(data.join("owner/plugin")).unwrap();
    assert_eq!(
        cache.find_remote("origin").unwrap().url().unwrap(),
        url.as_str()
    );
    assert_eq!(cache.head().unwrap().target().unwrap().to_string(), first);
    let second = commit_plugin(&source, "second");
    tag("v2");
    assert_success(&run(&["upgrade", "--dry-run"], "20"), "preview");
    assert!(cache.find_reference("refs/pez/heads/main").is_err());
    assert_success(&run(&["upgrade"], "20"), "new default head");
    assert_eq!(cache.head().unwrap().target().unwrap().to_string(), second);
    assert!(cache.find_reference("refs/pez/tags/v2").is_ok());
    origin.tag_delete("v2").unwrap();
    write("tag='v2'");
    let gone = run(&["outdated", "--format", "json"], "20");
    assert!(!gone.status.success());
    assert_eq!(parse_json_stdout(&gone)[0]["reason"], "missing_ref");
    write(&format!("commit='{second}'"));
    fs::rename(&source, root.join("disconnected")).unwrap();
    assert_success(&run(&["upgrade"], "20"), "cached pin");
}

#[test]
fn cli_snapshot_replaces_reviewed_managed_state_and_can_undo_it() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let fish = root.join("fish");
    let data = root.join("data");
    let config = root.join("config");
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let source = make_local_plugin(root, "demo");
    let old = source.join("conf.d/demo.fish");
    let extra = make_local_plugin(root, "later");
    let hook = fish.join("conf.d/demo.fish");
    let later = fish.join("conf.d/later.fish");
    let untracked = fish.join("conf.d/my.fish");
    let settings = config.join("pez.toml");
    let lock = config.join("pez-lock.toml");
    let state = || {
        [
            fs::read(&settings).unwrap(),
            fs::read(&lock).unwrap(),
            fs::read(&hook).unwrap(),
        ]
    };
    assert_success(&run(&["install", source.to_str().unwrap()]), "install");
    let original = state();
    assert_success(&run(&["snapshot", "create", "before"]), "snapshot");
    fs::write(&old, "echo updated\n").unwrap();
    assert_success(&run(&["install", "--force"]), "update");
    assert_success(&run(&["install", extra.to_str().unwrap()]), "extra plugin");
    fs::write(&untracked, "echo untouched").unwrap();
    let updated = state();
    let preview = ["snapshot", "restore", "before", "--replace-managed"];
    let show = || run(&preview);
    let apply = |id: &str| run(&[&preview[..], &["--apply", id]].concat());
    let history = || parse_json_stdout(&run(&["history", "--format", "json"]));
    assert!(!run(&preview[..3]).status.success());
    let out = show();
    assert_success(&out, "review managed changes");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("replace ") && text.contains("remove ") && text.contains("later.fish"));
    let id = text.trim_end().split_once("--apply ").unwrap().1;
    assert_eq!(state(), updated);
    assert_eq!(history(), serde_json::json!([]));
    assert!(
        !run(&["snapshot", "restore", "before", "--apply", id])
            .status
            .success()
    );
    assert!(!apply("incorrect").status.success());
    assert!(
        !run(&[&preview[..], &["--dry-run", "--apply", id]].concat())
            .status
            .success()
    );
    fs::write(&settings, [updated[0].as_slice(), b"\n# edit\n"].concat()).unwrap();
    assert!(!apply(id).status.success());
    assert!(fs::read_to_string(&settings).unwrap().contains("# edit"));
    fs::write(&settings, &updated[0]).unwrap();
    fs::write(&later, "my change").unwrap();
    assert!(!show().status.success());
    assert!(!apply(id).status.success());
    assert_eq!(fs::read_to_string(&later).unwrap(), "my change");
    fs::write(&later, fs::read(extra.join("conf.d/later.fish")).unwrap()).unwrap();
    assert_eq!(history(), serde_json::json!([]));
    fs::remove_dir_all(source).unwrap();
    fs::remove_dir_all(extra).unwrap();
    assert_success(&apply(id), "restore");
    assert_eq!(state(), original);
    assert!(!later.exists());
    assert_eq!(fs::read_to_string(&untracked).unwrap(), "echo untouched");
    assert_success(&run(&["verify"]), "verify restored files");
    assert!(!apply(id).status.success());
    let row = &history()[0];
    assert_eq!(row["command"], "restore");
    assert_success(
        &run(&["rollback", "--apply", row["id"].as_str().unwrap()]),
        "undo restore",
    );
    assert_eq!(state(), updated);
    assert!(later.is_file() && untracked.is_file());
}

#[test]
fn cli_snapshot_replacement_refuses_untracked_files_and_changed_saved_state() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let fish = root.join("fish");
    let data = root.join("data");
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    let source = install_local_plugin(root);
    let startup = fish.join("conf.d/plugin.fish");
    assert_success(&run(&["snapshot", "create", "v1"]), "save");
    fs::rename(
        source.join("conf.d/plugin.fish"),
        source.join("conf.d/later.fish"),
    )
    .unwrap();
    assert_success(&run(&["install", "--force"]), "change paths");
    let preview = ["snapshot", "restore", "v1", "--replace-managed"];
    let out = run(&preview);
    assert_success(&out, "preview");
    let text = String::from_utf8(out.stdout).unwrap();
    let id = text.trim_end().split_once("--apply ").unwrap().1;
    let apply = || run(&[&preview[..], &["--apply", id]].concat());
    fs::write(&startup, "untracked").unwrap();
    assert!(!apply().status.success());
    assert_eq!(fs::read_to_string(&startup).unwrap(), "untracked");
    fs::remove_file(&startup).unwrap();
    let snapshot = data.join(".pez+snapshots/v1");
    let manifest = snapshot.join("manifest.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    meta["created_at"] = 1.into();
    fs::write(&manifest, serde_json::to_vec(&meta).unwrap()).unwrap();
    assert!(!apply().status.success());
    fs::write(snapshot.join("0"), "damaged").unwrap();
    assert!(!run(&preview).status.success());
    assert!(!startup.exists() && fish.join("conf.d/later.fish").is_file());
    assert_eq!(
        parse_json_stdout(&run(&["history", "--format", "json"])),
        serde_json::json!([])
    );
}

#[test]
fn cli_history_respects_count_and_age_without_expiring_other_setups() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let store = data.join(".pez+snapshots");
    let plugin = make_local_plugin(root, "shared");
    let run = |setup: &str, args: &[&str], count: &str, days: &str| {
        let mut cmd = pez_command();
        let home = root.join(setup);
        apply_test_env(&mut cmd, &home, &data, &home.join("fish"));
        cmd.env("PEZ_HISTORY", "1")
            .env("PEZ_HISTORY_GENERATIONS", count)
            .env("PEZ_HISTORY_DAYS", days)
            .args(args)
            .output()
            .unwrap()
    };
    let history = |setup: &str| {
        let out = run(
            setup,
            &["history", "--format", "json"],
            "invalid",
            "invalid",
        );
        assert_success(&out, "inspect history");
        parse_json_stdout(&out).as_array().unwrap().clone()
    };
    let install = ["install", plugin.to_str().unwrap()];
    for (count, days) in [
        ("0", "1"),
        ("", "1"),
        ("1", "0"),
        ("2", "-1"),
        ("1", "4294967296"),
    ] {
        let out = run("first", &install, count, days);
        assert!(!out.status.success(), "{count} {days}");
        assert!(output_text(&out).contains("PEZ_HISTORY_"));
    }
    assert!(!store.exists() && !root.join("first/pez.toml").exists());
    for name in ["other", "first"] {
        assert_success(&run(name, &install, "2", "3"), "install");
    }
    let other = history("other");
    let first = history("first");
    let incomplete = store.join(first[0]["id"].as_str().unwrap());
    fs::remove_file(incomplete.join("outcome.json")).unwrap();
    assert_success(
        &run("first", &["snapshot", "create", "keep"], "2", "3"),
        "named",
    );
    let upgrade = |n, d| assert_success(&run("first", &["upgrade"], n, d), "upgrade");
    upgrade("2", "3");
    let latest = history("first");
    let entry = store.join(latest[0]["id"].as_str().unwrap());
    let path = entry.join("manifest.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    meta["created_at"] = (meta["created_at"].as_u64().unwrap() - 2 * 86400).into();
    fs::write(&path, serde_json::to_vec(&meta).unwrap()).unwrap();
    upgrade("4", "3");
    assert!(entry.is_dir());
    upgrade("4", "1");
    assert!(!entry.exists());
    upgrade("2", "1");
    assert_eq!(history("first").len(), 3);
    upgrade("1", "1");
    assert_eq!(history("first").len(), 2);
    assert!(store.join("keep").exists() && incomplete.is_dir());
    assert_eq!(history("other"), other);
}

#[test]
fn cli_snapshot_diff_compares_saved_files_and_commits_offline() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let config = root.join("config");
    let fish = root.join("fish");
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let origin = root.join("owner/repo");
    let first = commit_plugin(&origin, "original");
    let local = make_local_plugin(root, "local");
    let url = url::Url::from_file_path(&origin).unwrap();
    fs::create_dir_all(&config).unwrap();
    let settings = config.join("pez.toml");
    fs::write(
        &settings,
        format!(
            "# PRIVATE_DATA\n[[plugins]]\nurl='{url}'\n[[plugins]]\npath='{}'\n",
            local.display()
        ),
    )
    .unwrap();
    assert_success(&run(&["snapshot", "create", "config"]), "save config only");
    assert_success(&run(&["install"]), "install");
    assert_success(&run(&["snapshot", "create", "before"]), "save original");
    let second = commit_plugin(&origin, "updated");
    assert_success(&run(&["upgrade"]), "upgrade");
    fs::rename(
        local.join("conf.d/local.fish"),
        local.join("conf.d/renamed.fish"),
    )
    .unwrap();
    assert_success(&run(&["install", "--force"]), "reinstall");
    assert_success(&run(&["snapshot", "create", "after"]), "save updated");
    fs::write(&settings, "invalid live configuration").unwrap();
    fs::remove_dir_all(origin).unwrap();
    fs::remove_dir_all(local).unwrap();
    fs::remove_file(fish.join("conf.d/renamed.fish")).unwrap();
    let diff = |old: &str, new: &str| run(&["snapshot", "diff", old, new, "--format", "json"]);
    let out = diff("before", "after");
    assert_success(&out, "snapshot diff");
    let json = parse_json_stdout(&out);
    let changes = json["files"].as_array().unwrap();
    let change = |path: &str| changes.iter().find(|c| c["path"] == path).unwrap();
    assert_eq!(change("conf.d/local.fish")["action"], "removed");
    assert_eq!(change("conf.d/renamed.fish")["action"], "added");
    assert_eq!(change("functions/repo.fish")["action"], "changed");
    assert_eq!(change("pez-lock.toml")["action"], "changed");
    let plugin = &json["plugins"][1];
    assert_eq!(plugin["repo"], "owner/repo");
    assert_eq!(plugin["from"], first);
    assert_eq!(plugin["to"], second);
    let text = run(&["snapshot", "diff", "before", "after"]);
    assert_success(&text, "plain diff");
    assert!(output_text(&text).contains(&format!("{first} -> {second}")));
    for result in [&out, &text] {
        let content = output_text(result);
        assert!(!content.contains("PRIVATE_DATA") && !content.contains(root.to_str().unwrap()));
    }
    let same = parse_json_stdout(&diff("after", "after"));
    assert_eq!(same["files"], serde_json::json!([]));
    assert_eq!(same["plugins"], serde_json::json!([]));
    let removed = parse_json_stdout(&diff("before", "config"));
    assert_eq!(removed["plugins"][1]["action"], "removed");
    assert_eq!(removed["files"].as_array().unwrap().len(), 3);
    for bad in ["missing", "../before", "auto-record"] {
        let result = diff(bad, "after");
        assert!(!result.status.success() && result.stdout.is_empty());
    }
    assert!(
        !run_pez(
            &["snapshot", "diff", "before", "after"],
            &config,
            &data,
            &root.join("elsewhere")
        )
        .status
        .success()
    );
    fs::write(data.join(".pez+snapshots/after/0"), "damaged").unwrap();
    let failed = diff("before", "after");
    assert!(!failed.status.success() && failed.stdout.is_empty());
    assert!(!fish.join("conf.d/renamed.fish").exists());
    assert_eq!(
        fs::read_to_string(&settings).unwrap(),
        "invalid live configuration"
    );
}

#[cfg(unix)]
#[test]
fn cli_snapshot_diff_reports_fisher_modes_without_running_code() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let fish = root.join("fish");
    let data = root.join("data");
    let run = |args: &[&str]| {
        let mut cmd = pez_command();
        apply_test_env(&mut cmd, &root.join("config"), &data, &fish);
        cmd.env("HOME", root)
            .env("PEZ_HISTORY", "1")
            .args(args)
            .output()
            .unwrap()
    };
    fs::create_dir_all(fish.join("conf.d")).unwrap();
    let script = fish.join("conf.d/demo.fish");
    fs::write(&script, "echo SECRET_CODE > $HOME/unexpected").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(fish.join("fish_plugins"), "owner/demo\n").unwrap();
    fs::write(
        fish.join("fisher_records"),
        "plugin=owner/demo commit=abc file=~/fish/conf.d/demo.fish\n",
    )
    .unwrap();
    assert_success(&run(&["snapshot", "create", "one", "--fisher"]), "first");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        fish.join("config.fish"),
        "echo SECRET_CONFIG > $HOME/unexpected",
    )
    .unwrap();
    assert_success(&run(&["snapshot", "create", "two", "--fisher"]), "second");
    let out = run(&["snapshot", "diff", "one", "two", "--format", "json"]);
    assert_success(&out, "compare Fisher files");
    let rows = parse_json_stdout(&out);
    let file = &rows["files"][0];
    assert_eq!(file["path"], "conf.d/demo.fish");
    assert_eq!(file["mode_changed"], true);
    assert_eq!(file["content_changed"], false);
    assert_eq!(rows["files"][1]["path"], "config.fish");
    assert_eq!(rows["plugins"], serde_json::json!([]));
    assert!(!output_text(&out).contains("SECRET"));
    assert!(!root.join("unexpected").exists());
    assert_eq!(
        parse_json_stdout(&run(&["history", "--format", "json"])),
        serde_json::json!([])
    );
}

#[test]
fn cli_snapshot_rejects_inconsistent_local_source_digests() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let run = |args: &[&str]| run_pez(args, root, &data, &root.join("fish"));
    install_local_plugin(root);
    let lock = root.join("pez-lock.toml");
    let mut state: toml::Table = fs::read_to_string(&lock).unwrap().parse().unwrap();
    state["plugins"][0]["source_sha256"] = "0".repeat(64).into();
    fs::write(&lock, toml::to_string(&state).unwrap()).unwrap();
    let out = run(&["snapshot", "create", "bad"]);
    assert!(!out.status.success());
    assert!(output_text(&out).contains("Source digest mismatch"));
    assert!(!data.join(".pez+snapshots/bad").exists());
    state["plugins"][0]
        .as_table_mut()
        .unwrap()
        .remove("source_sha256");
    fs::write(&lock, toml::to_string(&state).unwrap()).unwrap();
    assert_success(&run(&["snapshot", "create", "legacy"]), "per-file lock");
    assert_success(
        &run(&["snapshot", "diff", "legacy", "legacy"]),
        "legacy comparison",
    );
}

#[test]
fn cli_status_compares_config_lock_and_installed_files_without_writing() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("fish");
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let status = || {
        let out = run(&["status"]);
        assert_success(&out, "status");
        String::from_utf8(out.stdout).unwrap()
    };
    let initial = status();
    assert!(initial.contains("pez.toml missing") && initial.contains("pez-lock.toml missing"));
    assert!(!config.exists() && !data.exists() && !fish.exists());

    let path = make_local_plugin(root, "example");
    assert_success(&run(&["install", path.to_str().unwrap()]), "install");
    let lock = config.join("pez-lock.toml");
    let before = fs::read(&lock).unwrap();
    let toml = config.join("pez.toml");
    let file = fish.join("conf.d/example.fish");
    let healthy = status();
    assert!(
        healthy.contains("local/example")
            && healthy.contains("matched")
            && healthy.contains("verified"),
        "{healthy}"
    );

    fs::write(&toml, "plugins = [{repo = 'owner/new'}]\n").unwrap();
    fs::write(&file, "local edits").unwrap();
    let report = status();
    assert!(
        report
            .lines()
            .any(|s| s.contains("owner/new") && s.contains("missing")),
        "{report}"
    );
    assert!(
        report
            .lines()
            .any(|s| s.contains("local/example") && s.contains("extra") && s.contains("modified")),
        "{report}"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "local edits");

    fs::write(
        &toml,
        format!(
            "plugins = [{{name = 'renamed', path = '{}'}}]\n",
            path.display()
        ),
    )
    .unwrap();
    fs::remove_file(&file).unwrap();
    let report = status();
    assert!(
        report
            .lines()
            .any(|s| s.contains("local/example") && s.contains("drift") && s.contains("missing")),
        "{report}"
    );
    assert_eq!(fs::read(&lock).unwrap(), before);
    assert!(!file.exists());
}

#[test]
fn cli_status_json_keeps_strict_failures_machine_readable() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let fish = root.join("fish");
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    let status = |ok| {
        let output = run(&["status", "--format", "json"]);
        assert_success(&output, "status");
        let strict = run(&["status", "--strict", "--format", "json"]);
        assert_eq!(strict.status.success(), ok, "{}", output_text(&strict));
        assert_eq!(strict.stdout, output.stdout);
        parse_json_stdout(&strict)
    };
    assert_eq!(
        status(false),
        serde_json::json!({
            "config_present": false, "lockfile_present": false, "recovery_clear": true, "plugins": []
        })
    );
    fs::write(root.join("pez.toml"), "plugins = []").unwrap();
    fs::write(root.join("pez-lock.toml"), "version = 2\nplugins = []").unwrap();
    assert_eq!(status(true)["plugins"], serde_json::json!([]));
    let path = make_local_plugin(root, "example");
    assert_success(&run(&["install", path.to_str().unwrap()]), "install");
    assert_eq!(
        status(true)["plugins"],
        serde_json::json!([
            {"repo":"local/example", "lock":"matched", "cache":"local", "files":{"verified":1}}
        ])
    );
    let lock = root.join("pez-lock.toml");
    let original = fs::read_to_string(&lock).unwrap();
    let mut empty: toml::Value = toml::from_str(&original).unwrap();
    empty["plugins"][0]["files"] = toml::Value::Array(vec![]);
    fs::write(&lock, toml::to_string(&empty).unwrap()).unwrap();
    assert_eq!(status(false)["plugins"][0]["files"], serde_json::json!({}));
    fs::write(&lock, original).unwrap();
    let marker = root.join(".pez-recovery-test");
    fs::create_dir(&marker).unwrap();
    assert_eq!(status(false)["recovery_clear"], false);
    fs::remove_dir(marker).unwrap();

    fs::write(fish.join("conf.d/example.fish"), "local edits").unwrap();
    assert_eq!(
        status(false)["plugins"][0]["files"],
        serde_json::json!({"modified":1})
    );
    fs::write(root.join("pez.toml"), "plugins = [{repo = 'a/new'}]").unwrap();
    assert_eq!(
        status(false)["plugins"],
        serde_json::json!([
            {"repo":"a/new","lock":"missing","cache":null,"files":null},
            {"repo":"local/example","lock":"extra","cache":"local","files":{"modified":1}}
        ])
    );
    fs::write(root.join("pez-lock.toml"), "invalid!").unwrap();
    let invalid = run(&["status", "--format", "json"]);
    assert!(!invalid.status.success() && invalid.stdout.is_empty());
}

#[test]
fn cli_reports_cached_origin_and_head_without_fetching() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let fish = root.join("fish");
    let path = root.join("owner/plugin");
    let first = commit_plugin(&path, "original");
    let latest = commit_plugin(&path, "latest");
    let url = url::Url::from_file_path(&path).unwrap();
    fs::write(
        root.join("pez.toml"),
        format!("[[plugins]]\nurl = '{url}'\ncommit = '{first}'\n"),
    )
    .unwrap();
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    assert_success(&run(&["install"]), "install");
    fs::rename(&path, root.join("offline")).unwrap();
    let check = |status: &str, detail: &str, cache: &str| {
        let report = run(&["status", "--format", "json", "--strict"]);
        assert_eq!(
            report.status.success(),
            status == "ok",
            "{}",
            output_text(&report)
        );
        assert!(!output_text(&report).contains("private-marker"));
        assert_eq!(parse_json_stdout(&report)["plugins"][0]["cache"], cache);
        let output = run(&["doctor", "--format", "json"]);
        assert_success(&output, "doctor");
        assert!(!output_text(&output).contains("private-marker"));
        let checks = parse_json_stdout(&output);
        let repos = checks
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "repos")
            .unwrap();
        assert_eq!(repos["status"], status, "{repos}");
        assert!(
            repos["details"].as_str().unwrap().contains(detail),
            "{repos}"
        );
    };
    check("ok", "all cloned", "ready");
    let cache = data.join("owner/plugin");
    let repo = git2::Repository::open(&cache).unwrap();
    repo.set_head_detached(git2::Oid::from_str(&latest).unwrap())
        .unwrap();
    check("warn", "revision", "revision_mismatch");
    repo.remote_set_url("origin", "https://private-marker@example.org/owner/plugin")
        .unwrap();
    check("warn", "origin", "origin_mismatch");
    drop(repo);
    fs::rename(&cache, root.join("saved")).unwrap();
    fs::create_dir(&cache).unwrap();
    check("error", "invalid", "invalid");
    fs::remove_dir(&cache).unwrap();
    check("warn", "missing", "missing");
}

#[test]
fn cli_git_subdirectories_keep_pins_caches_and_assets_independent() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let fish = root.join("fish");
    let source = root.join("owner/mono");
    let url = url::Url::from_file_path(&source).unwrap();
    let commit = |body: &str| {
        let repo = git2::Repository::init(&source).unwrap();
        let mut index = repo.index().unwrap();
        for (dir, name) in [("fish/a", "first"), ("b", "second")] {
            let file = Path::new(dir).join(format!("functions/{name}.fish"));
            fs::create_dir_all(source.join(file.parent().unwrap())).unwrap();
            fs::write(source.join(&file), body).unwrap();
            index.add_path(&file).unwrap();
        }
        index.write().unwrap();
        commit_plugin(&source, "root")
    };
    let old = commit("old");
    let config = root.join("pez.toml");
    for path in ["../a", "unknown", ".git", "/fish"] {
        fs::write(
            &config,
            format!("[[plugins]]\nurl = '{url}'\nsubdir = '{path}'\n"),
        )
        .unwrap();
        assert_install_rejected(root, &["install"]);
        assert!(!fish.join("functions/mono.fish").exists());
    }
    fs::write(&config, format!(
        "[[plugins]]\nurl = '{url}'\nsubdir = 'fish/a'\nbranch = 'main'\n[[plugins]]\nurl = '{url}'\nsubdir = 'b'\ncommit = '{old}'\n"
    )).unwrap();
    let a = "owner/mono//fish/a";
    let b = "owner/mono//b";
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    let first = fish.join("functions/first.fish");
    let second = fish.join("functions/second.fish");
    assert_success(&run(&["diff", "--install"]), "install diff");
    assert!(!first.exists());
    assert_success(&run(&["install"]), "install");
    assert!(!fish.join("functions/mono.fish").exists());
    assert_success(&run(&["pin", a]), "pin");
    commit("new");
    assert_success(&run(&["unpin", a]), "unpin");
    assert_success(&run(&["diff", a]), "upgrade diff");
    assert_eq!(fs::read_to_string(&first).unwrap(), "old");
    assert_success(&run(&["upgrade", a]), "upgrade one");
    assert_eq!(fs::read_to_string(&first).unwrap(), "new");
    assert_eq!(fs::read_to_string(&second).unwrap(), "old");
    fs::remove_file(&first).unwrap();
    assert_success(&run(&["install", "--offline"]), "offline restore");
    assert_eq!(fs::read_to_string(&first).unwrap(), "new");
    let both = fs::read_to_string(&config).unwrap();
    assert_success(&run(&["uninstall", "--force", a]), "remove one");
    assert!(!first.exists() && second.is_file());
    assert_success(&run(&["lock", "--check"]), "check remaining");
    let keep_b = fs::read_to_string(&config).unwrap();
    fs::write(&config, both).unwrap();
    assert_success(&run(&["install"]), "restore first subdirectory");
    fs::write(&config, keep_b).unwrap();
    assert_success(&run(&["prune"]), "prune only first subdirectory");
    assert!(!first.exists() && second.is_file());
    assert_success(&run(&["lock", "--check"]), "retain sibling lock entry");
    assert_success(&run(&["uninstall", "--force", b]), "remove second");
    assert!(!second.exists());
}

#[test]
fn cli_nested_gitlab_ids_use_the_full_cache_path_offline() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let source = root.join("team/plugin");
    let sha = commit_plugin(&source, "test");
    let url = url::Url::from_file_path(&source).unwrap();
    let config = root.join("pez.toml");
    let lock = root.join("pez-lock.toml");
    let data = root.join("data");
    let fish = root.join("fish");
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    fs::write(
        &config,
        format!("[[plugins]]\nurl = '{url}'\ncommit = '{sha}'\n"),
    )
    .unwrap();
    assert_success(&run(&["install"]), "seed checkout");

    let id = "gitlab.com/first/team/plugin";
    let remote = format!("https://{id}");
    fs::write(
        &config,
        format!("[[plugins]]\nrepo = '{id}'\ncommit = '{sha}'\n"),
    )
    .unwrap();
    let mut saved: toml::Value = toml::from_str(&fs::read_to_string(&lock).unwrap()).unwrap();
    saved["plugins"][0]["repo"] = id.into();
    saved["plugins"][0]["source"] = remote.clone().into();
    fs::write(&lock, toml::to_string(&saved).unwrap()).unwrap();
    let cache = data.join(id);
    fs::create_dir_all(cache.parent().unwrap()).unwrap();
    fs::rename(data.join("team/plugin"), &cache).unwrap();
    git2::Repository::open(&cache)
        .unwrap()
        .remote_set_url("origin", &remote)
        .unwrap();
    let file = fish.join("functions/plugin.fish");
    fs::remove_file(&file).unwrap();
    assert_success(&run(&["install", "--offline"]), "restore");
    assert!(file.is_file());
    assert_success(&run(&["uninstall", "--force", id]), "remove");
    assert!(!file.exists() && !cache.exists());
}

#[test]
fn cli_offline_restores_use_only_the_existing_checkout() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let path = root.join("owner/plugin");
    let sha = commit_plugin(&path, "original");
    let config = root.join("pez.toml");
    let lock = root.join("pez-lock.toml");
    let data = root.join("cache");
    let fish = root.join("fish");
    let file = fish.join("functions/plugin.fish");
    let url = url::Url::from_file_path(&path).unwrap();
    let spec = format!("[[plugins]]\nurl = '{url}'\ncommit = '{sha}'\n");
    fs::write(&config, &spec).unwrap();
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    assert_success(&run(&["install"]), "seed cache");
    let pinned = fs::read(&lock).unwrap();
    let checkout = data.join("owner/plugin");
    let saved = root.join("saved");
    for args in [
        &["install", "--offline"][..],
        &["install", "--locked", "--offline"],
        &["install", "--frozen"],
    ] {
        fs::remove_file(&file).unwrap();
        fs::rename(&checkout, &saved).unwrap();
        let out = run(args);
        assert!(!out.status.success());
        assert!(
            output_text(&out).contains("owner/plugin"),
            "{}",
            output_text(&out)
        );
        assert!(!checkout.exists() && !file.exists());
        fs::rename(&saved, &checkout).unwrap();
        let hidden = root.join("unavailable");
        fs::rename(&path, &hidden).unwrap();
        assert_success(&run(args), "offline restore");
        assert_eq!(fs::read_to_string(&file).unwrap(), "original");
        assert_eq!(fs::read(&lock).unwrap(), pinned);
        assert_eq!(fs::read_to_string(&config).unwrap(), spec);
        fs::rename(&hidden, &path).unwrap();
    }
    for arg in ["--force", "--prune", "owner/plugin"] {
        assert_eq!(run(&["install", "--offline", arg]).status.code(), Some(2));
    }
}

#[test]
fn cli_locked_install_restores_the_exact_pin_without_changing_state() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let path = root.join("owner/plugin");
    let original = commit_plugin(&path, "first");
    let config = root.join("pez.toml");
    let lock = root.join("pez-lock.toml");
    let data = root.join("cache");
    let fish = root.join("fish");
    let file = fish.join("functions/plugin.fish");
    let url = url::Url::from_file_path(&path).unwrap();
    fs::write(
        &config,
        format!("[[plugins]]\nurl = '{url}'\nbranch = 'main'\n"),
    )
    .unwrap();
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    let restore = || run(&["install", "--locked"]);
    assert!(!restore().status.success());
    assert!(!lock.exists());
    assert_success(&run(&["install"]), "install");
    let before = fs::read(&config).unwrap();
    let pinned = format!("# Keep this header\n{}", fs::read_to_string(&lock).unwrap());
    fs::write(&lock, &pinned).unwrap();
    let upstream = commit_plugin(&path, "upstream");
    fs::rename(&data, root.join("original-cache")).unwrap();
    fs::remove_file(&file).unwrap();
    assert_success(&restore(), "restore from origin");
    let cache = data.join("owner/plugin");
    let repo = git2::Repository::open(&cache).unwrap();
    assert_eq!(repo.head().unwrap().target().unwrap().to_string(), original);
    assert_eq!(fs::read_to_string(&file).unwrap(), "first");
    fs::rename(&path, root.join("unavailable")).unwrap();
    fs::remove_file(&file).unwrap();
    repo.remote_set_url("origin", "file:///other/source")
        .unwrap();
    assert!(!restore().status.success());
    assert!(!file.exists());
    repo.remote_set_url("origin", url.as_str()).unwrap();
    repo.set_head_detached(git2::Oid::from_str(&upstream).unwrap())
        .unwrap();
    assert!(!restore().status.success());
    assert!(!file.exists());
    repo.set_head_detached(git2::Oid::from_str(&original).unwrap())
        .unwrap();
    assert_success(&restore(), "restore from cache");
    assert_eq!(fs::read_to_string(&file).unwrap(), "first");
    let previous = root.join("same-file");
    fs::hard_link(&file, &previous).unwrap();
    assert_success(&restore(), "already verified");
    fs::write(&previous, "edit").unwrap();
    assert!(!restore().status.success());
    assert_eq!(fs::read_to_string(&file).unwrap(), "edit");
    fs::remove_file(&file).unwrap();
    fs::write(cache.join("functions/plugin.fish"), "unexpected").unwrap();
    assert!(!restore().status.success());
    assert!(!file.exists());
    assert_eq!(fs::read(&config).unwrap(), before);
    assert_eq!(fs::read_to_string(&lock).unwrap(), pinned);
}

#[test]
fn cli_locked_install_checks_all_sources_before_restoring_missing_files() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("cache");
    let fish = root.join("fish");
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    let one = make_local_plugin(root, "one");
    let two = make_local_plugin(root, "two");
    assert_success(
        &run(&["install", one.to_str().unwrap(), two.to_str().unwrap()]),
        "install",
    );
    let lock = root.join("pez-lock.toml");
    let before = fs::read_to_string(&lock).unwrap();
    let file = fish.join("conf.d/one.fish");
    fs::remove_file(&file).unwrap();
    let extra = two.join("conf.d/new.fish");
    fs::write(&extra, "extra").unwrap();
    let restore = || run(&["install", "--locked"]);
    assert!(!restore().status.success());
    assert!(!file.exists());
    fs::remove_file(&extra).unwrap();
    fs::write(two.join("conf.d/two.fish"), "changed").unwrap();
    assert!(!restore().status.success());
    assert!(!file.exists());
    fs::write(two.join("conf.d/two.fish"), "echo installed\n").unwrap();
    for arg in ["--prune", "--force", "owner/plugin"] {
        assert_eq!(run(&["install", "--locked", arg]).status.code(), Some(2));
    }
    assert_eq!(fs::read_to_string(&lock).unwrap(), before);
    let legacy = before
        .lines()
        .filter(|s| !s.trim_start().starts_with("sha256"))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&lock, &legacy).unwrap();
    assert!(!restore().status.success());
    assert_eq!(fs::read_to_string(&lock).unwrap(), legacy);
    assert!(!file.exists());
    fs::write(&lock, &before).unwrap();
    assert_success(&restore(), "restore reviewed local files");
    assert_eq!(fs::read_to_string(&file).unwrap(), "echo installed\n");
    assert_eq!(fs::read_to_string(&lock).unwrap(), before);
}

#[test]
fn cli_lock_check_is_read_only_and_checks_both_directions() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("absent-cache");
    let fish = root.join("absent-fish");
    let check = || run_pez(&["lock", "--check"], root, &data, &fish);
    let config = root.join("pez.toml");
    let lock = root.join("pez-lock.toml");
    let spec = "[[plugins]]\nrepo = 'owner/plugin'\n";
    let legacy = "version = 1\n[[plugins]]\nname = 'plugin'\nrepo = 'owner/plugin'\nsource = 'https://github.com/owner/plugin'\ncommit_sha = 'abcdef0123456789abcdef0123456789abcdef01'\nfiles = []\n";
    assert!(!check().status.success());
    fs::write(&config, spec).unwrap();
    assert!(!check().status.success());
    assert!(!lock.exists());
    fs::write(&lock, legacy).unwrap();
    assert_success(&check(), "legacy default");
    fs::write(&config, format!("{spec}commit = 'ABCDEF0'\n")).unwrap();
    assert_success(&check(), "matching commit");
    for change in [
        "plugins = []\n".to_string(),
        format!("{spec}[[plugins]]\nrepo = 'owner/missing'\n"),
        format!("{spec}branch = 'main'\n"),
        format!("{spec}commit = '0123456'\n"),
        format!("{spec}name = 'different'\n"),
    ] {
        fs::write(&config, &change).unwrap();
        assert!(!check().status.success(), "{change}");
        assert_eq!(fs::read_to_string(&lock).unwrap(), legacy);
        assert_eq!(fs::read_to_string(&config).unwrap(), change);
    }
    fs::write(&config, spec).unwrap();
    for invalid in [
        legacy.replace("version = 1", "version = 99"),
        legacy.replace("abcdef0123456789abcdef0123456789abcdef01", "abcdef0"),
        legacy.replace("https://", "https://private-marker@"),
        format!("{legacy}{}", &legacy[legacy.find("[[plugins]]").unwrap()..]),
    ] {
        fs::write(&lock, &invalid).unwrap();
        let out = check();
        assert!(!out.status.success());
        assert!(!output_text(&out).contains("private-marker"));
        assert_eq!(fs::read_to_string(&lock).unwrap(), invalid);
    }
    assert!(!data.exists() && !fish.exists());
}

#[test]
fn cli_lock_check_tracks_the_resolved_selector_across_reinstalls_and_upgrades() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let path = root.join("owner/plugin");
    let data = root.join("cache");
    let fish = root.join("fish");
    let config = root.join("pez.toml");
    let original = commit_plugin(&path, "first");
    let url = url::Url::from_file_path(&path).unwrap();
    let spec = format!("[[plugins]]\nurl = '{url}'\nbranch = 'main'\n");
    fs::write(&config, &spec).unwrap();
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    let check = || run(&["lock", "--check"]);
    assert_success(&run(&["install"]), "install a branch");
    assert_success(&check(), "matching branch");
    let changed = spec.replace("branch = 'main'", "version = 'latest'");
    fs::write(&config, changed).unwrap();
    assert!(!check().status.success());
    let installed = fish.join("functions/plugin.fish");
    fs::write(&installed, "local edit").unwrap();
    assert_success(&run(&["upgrade"]), "refresh selector at the same commit");
    assert_success(&check(), "recorded a new selector");
    assert_eq!(fs::read_to_string(&installed).unwrap(), "local edit");
    fs::write(&installed, "first").unwrap();
    for selector in ["tag = 'main'", "version = 'main'", "branch = 'other'", ""] {
        fs::write(&config, spec.replace("branch = 'main'", selector)).unwrap();
        assert!(!check().status.success());
    }
    let next = commit_plugin(&path, "second");
    fs::write(
        &config,
        spec.replace("branch = 'main'", &format!("commit = '{next}'")),
    )
    .unwrap();
    fs::rename(&data, root.join("old-cache")).unwrap();
    assert_success(&run(&["install"]), "restore pinned revision");
    assert!(!check().status.success());
    assert_eq!(
        read_plugins(&root.join("pez-lock.toml"))[0]["commit_sha"].as_str(),
        Some(original.as_str())
    );
    assert_success(&run(&["upgrade"]), "upgrade to the configured commit");
    fs::rename(&path, root.join("unavailable")).unwrap();
    assert_success(&check(), "matching selector with unreachable remote");
    let lock = root.join("pez-lock.toml");
    let edited = fs::read_to_string(&lock).unwrap().replace(
        &format!("commit_sha = \"{next}\""),
        &format!("commit_sha = \"{original}\""),
    );
    fs::write(&lock, edited).unwrap();
    assert!(!check().status.success());
}

#[test]
fn cli_ambiguous_version_warns_and_keeps_branch_precedence() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let path = root.join("owner/plugin");
    let tag = commit_plugin(&path, "tag");
    let branch = commit_plugin(&path, "branch");
    let repo = git2::Repository::open(&path).unwrap();
    let target = repo
        .find_object(git2::Oid::from_str(&tag).unwrap(), None)
        .unwrap();
    repo.tag_lightweight("main", &target, false).unwrap();
    let url = url::Url::from_file_path(&path).unwrap();
    let config = root.join("pez.toml");
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), &root.join("fish"));
    let set = |kind: &str| {
        fs::write(
            &config,
            format!("[[plugins]]\nurl = '{url}'\n{kind} = 'main'\n"),
        )
        .unwrap()
    };
    for (kind, expected) in [("branch", &branch), ("tag", &tag), ("version", &branch)] {
        set(kind);
        let out = run(&["--quiet", "install", "--dry-run", "--format", "json"]);
        assert_success(&out, kind);
        assert_eq!(
            parse_json_stdout(&out)["changes"][0]["to"].as_str(),
            Some(expected.as_str())
        );
        let warning = String::from_utf8(out.stderr).unwrap();
        assert_eq!(
            warning.contains("both a branch and a tag"),
            kind == "version"
        );
        assert!(!warning.contains(url.as_str()));
    }
    assert_success(&run(&["install"]), "install by version");
    let compare = || run(&["list", "--outdated", "--format", "json"]);
    let cached = compare();
    assert_success(&cached, "compare with both refs");
    assert!(String::from_utf8_lossy(&cached.stderr).contains("using the branch"));
    repo.tag_delete("main").unwrap();
    let deleted = compare();
    assert_success(&deleted, "compare without a remote tag");
    assert!(!output_text(&deleted).contains("both a branch and a tag"));
}

#[test]
fn cli_upgrade_can_switch_between_explicit_tags() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let path = root.join("owner/plugin");
    let old = commit_plugin(&path, "old");
    let new = commit_plugin(&path, "new");
    let origin = git2::Repository::open(&path).unwrap();
    for (name, sha) in [("v1", &old), ("v2", &new)] {
        let target = origin
            .find_object(git2::Oid::from_str(sha).unwrap(), None)
            .unwrap();
        origin.tag_lightweight(name, &target, false).unwrap();
    }
    let url = url::Url::from_file_path(&path).unwrap();
    let configure = |tag: &str| {
        fs::write(
            root.join("pez.toml"),
            format!("[[plugins]]\nurl = '{url}'\ntag = '{tag}'\n"),
        )
        .unwrap()
    };
    let fish = root.join("fish");
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), &fish);
    let lock = root.join("pez-lock.toml");
    configure("v1");
    assert_success(&run(&["install"]), "install first tag");
    let before = fs::read_to_string(&lock).unwrap();
    configure("v2");
    let report = run(&["outdated", "--format", "json"]);
    assert_success(&report, "compare a different tag");
    assert_eq!(parse_json_stdout(&report)[0]["status"], "available");
    for args in [&["diff"][..], &["upgrade", "--dry-run"]] {
        assert_success(&run(args), "preview the requested switch");
    }
    assert_eq!(fs::read_to_string(&lock).unwrap(), before);
    let mut legacy: toml::Value = toml::from_str(&before).unwrap();
    legacy["plugins"][0]
        .as_table_mut()
        .unwrap()
        .remove("selector")
        .unwrap();
    let legacy = toml::to_string(&legacy).unwrap();
    fs::write(&lock, &legacy).unwrap();
    assert!(!run(&["upgrade"]).status.success());
    assert_eq!(fs::read_to_string(&lock).unwrap(), legacy);
    fs::write(&lock, before).unwrap();
    for (tag, sha, content) in [("v2", &new, "new"), ("v1", &old, "old")] {
        configure(tag);
        assert_success(&run(&["upgrade"]), "switch to configured tag");
        assert_success(&run(&["lock", "--check"]), "check selector and commit");
        assert_eq!(
            read_plugins(&lock)[0]["commit_sha"].as_str(),
            Some(sha.as_str())
        );
        assert_eq!(
            fs::read_to_string(fish.join("functions/plugin.fish")).unwrap(),
            content
        );
    }
}

#[test]
fn cli_upgrade_keeps_a_pin_when_a_tag_moves() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let fish = root.join("fish");
    let path = root.join("owner/plugin");
    let original = commit_plugin(&path, "original");
    let origin = git2::Repository::open(&path).unwrap();
    let set_tag = |sha: &str| {
        let target = origin
            .find_object(git2::Oid::from_str(sha).unwrap(), None)
            .unwrap();
        origin.tag_lightweight("release", &target, true).unwrap();
    };
    set_tag(&original);
    let url = url::Url::from_file_path(&path).unwrap();
    let spec = format!("[[plugins]]\nurl = \"{url}\"\ntag = \"release\"\n");
    fs::write(root.join("pez.toml"), &spec).unwrap();
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    assert_success(&run(&["install"]), "install by tag");
    let lock = root.join("pez-lock.toml");
    let before = fs::read(&lock).unwrap();
    let updated = commit_plugin(&path, "updated");
    fs::rename(root.join("pez.toml"), root.join("saved")).unwrap();
    let check = || run(&["outdated", "--format", "json"]);
    let pinned = check();
    assert_success(&pinned, "check recorded tag");
    assert_eq!(parse_json_stdout(&pinned)[0]["status"], "current");
    assert_eq!(
        parse_json_stdout(&run(&["list", "--outdated", "--format", "json"])),
        serde_json::json!([])
    );
    fs::rename(root.join("saved"), root.join("pez.toml")).unwrap();
    set_tag(&updated);
    let moved = check();
    assert!(!moved.status.success());
    let moved = parse_json_stdout(&moved);
    assert_eq!(moved[0]["reason"], "tag_changed");
    assert_eq!(moved[0]["current"], original);
    assert_eq!(moved[0]["latest"], updated);
    let report = run(&["list", "--outdated", "--format", "json"]);
    assert_success(&report, "compare moved tag");
    assert_eq!(parse_json_stdout(&report)[0]["latest"], updated);
    for _ in 0..2 {
        let output = run(&["upgrade"]);
        assert!(!output.status.success());
        let message = output_text(&output);
        assert!(
            message.contains("release") && message.contains(&updated),
            "{message}"
        );
        assert_eq!(fs::read(&lock).unwrap(), before);
        assert_eq!(
            fs::read_to_string(fish.join("functions/plugin.fish")).unwrap(),
            "original"
        );
    }
    let pinned = spec.replace("tag = \"release\"", &format!("commit = \"{updated}\""));
    fs::write(root.join("pez.toml"), pinned).unwrap();
    assert_success(&run(&["upgrade"]), "approve the reviewed commit");
    assert_eq!(
        read_plugins(&lock)[0]["commit_sha"].as_str(),
        Some(updated.as_str())
    );
}

fn install_batch(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("fish");
    fs::create_dir(&config).unwrap();
    let mut specs = String::new();
    for repo in BATCH {
        let path = root.join(repo);
        commit_plugin(&path, "original");
        let url = url::Url::from_file_path(path).unwrap();
        specs.push_str(&format!("[[plugins]]\nurl = \"{url}\"\n"));
    }
    fs::write(config.join("pez.toml"), specs).unwrap();
    assert_success(&run_pez(&["install"], &config, &data, &fish), "install");
    (config, data, fish)
}

fn read_plugins(path: &Path) -> Vec<toml::Value> {
    let state: toml::Table = fs::read_to_string(path).unwrap().parse().unwrap();
    state["plugins"].as_array().unwrap().clone()
}

fn verify_upgrade(named: bool) {
    for jobs in ["1", "8"] {
        let tmp = tempdir().unwrap();
        let (config, data, fish) = install_batch(tmp.path());
        let mut args = vec!["upgrade", "--jobs", jobs];
        if named {
            fs::write(config.join("pez.toml"), "").unwrap();
            args.extend(BATCH);
        }
        let commits = BATCH.map(|repo| commit_plugin(&tmp.path().join(repo), "updated"));
        assert_success(&run_pez(&args, &config, &data, &fish), "upgrade");
        let configured = read_plugins(&config.join("pez.toml"));
        let locked = read_plugins(&config.join("pez-lock.toml"));
        assert_eq!(configured.len(), BATCH.len(), "{args:?}");
        assert_eq!(locked.len(), BATCH.len(), "{args:?}");
        assert_success(
            &run_pez(&["lock", "--check"], &config, &data, &fish),
            "upgraded lock",
        );
        for (repo, commit) in BATCH.iter().zip(commits) {
            let url = url::Url::from_file_path(tmp.path().join(repo)).unwrap();
            assert!(
                configured
                    .iter()
                    .any(|p| p["url"].as_str() == Some(url.as_str()))
            );
            let plugin = locked
                .iter()
                .find(|p| p["repo"].as_str() == Some(repo))
                .unwrap();
            assert_eq!(
                plugin["commit_sha"].as_str(),
                Some(commit.as_str()),
                "{args:?} {repo}"
            );
            let path = fish
                .join("functions")
                .join(plugin["files"][0]["name"].as_str().unwrap());
            assert_eq!(fs::read_to_string(path).unwrap(), "updated");
            assert_eq!(
                plugin["files"][0]["sha256"].as_str(),
                Some("27eb5e51506c911f6fc4bb345c0d9db6f60415fceab7c18e1e9b862637415777")
            );
        }
    }
}

#[test]
fn cli_repeated_targets_publish_one_checkout() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let source = root.join("owner/first");
    let commit = commit_plugin(&source, "one");
    let url = url::Url::from_file_path(source).unwrap();
    let out = run_pez(
        &["install", url.as_str(), url.as_str()],
        root,
        &root.join("data"),
        &root.join("fish"),
    );
    assert_success(&out, "repeated install");
    assert_eq!(read_plugins(&root.join("pez.toml")).len(), 1);
    let lock = read_plugins(&root.join("pez-lock.toml"));
    assert_eq!(lock.len(), 1);
    assert_eq!(lock[0]["repo"].as_str(), Some("owner/first"));
    assert_eq!(lock[0]["commit_sha"].as_str(), Some(commit.as_str()));
    assert_eq!(
        fs::read_to_string(root.join("fish/functions/first.fish")).unwrap(),
        "one"
    );
}

#[test]
fn cli_force_refuses_a_non_directory_cache_before_copying() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let source = root.join("owner/first");
    let url = url::Url::from_file_path(&source).unwrap();
    commit_plugin(&source, "one");
    let data = root.join("data");
    let fish = root.join("fish");
    let lock = root.join("pez-lock.toml");
    assert_success(
        &run_pez(&["install", url.as_str()], root, &data, &fish),
        "first install",
    );
    let installed = fs::read(&lock).unwrap();
    let cache = data.join(read_plugins(&lock)[0]["repo"].as_str().unwrap());
    fs::rename(&cache, root.join("previous")).unwrap();
    fs::write(&cache, "unrelated").unwrap();
    commit_plugin(&source, "two");
    let out = run_pez(&["install", "--force", url.as_str()], root, &data, &fish);
    assert!(!out.status.success());
    assert_eq!(
        fs::read_to_string(fish.join("functions/first.fish")).unwrap(),
        "one"
    );
    assert_eq!(fs::read_to_string(cache).unwrap(), "unrelated");
    assert_eq!(fs::read(lock).unwrap(), installed);
}

#[test]
fn cli_batch_upgrade_named() {
    verify_upgrade(true);
}

#[test]
fn cli_batch_upgrade_all() {
    verify_upgrade(false);
}

#[test]
fn cli_install_preview_checks_ownership_and_obsolete_paths_without_writes() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("fish");
    let plugin = make_local_plugin(root, "demo");
    let spec = plugin.to_str().unwrap();
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let preview = ["install", "--dry-run", "--format", "json", spec, spec];
    let initial = run(&preview);
    assert_success(&initial, "preview new install");
    let json = parse_json_stdout(&initial);
    let file = fish.join("conf.d/demo.fish");
    assert_eq!(json["changes"].as_array().unwrap().len(), 1);
    let change = &json["changes"][0];
    assert_eq!(change["repo"], "local/demo");
    assert_eq!(change["action"], "install");
    assert_eq!(change["config"], true);
    assert_eq!(
        change["files"],
        serde_json::json!([{"action":"add","path":file,"startup":true}])
    );
    assert!(!config.exists() && !data.exists() && !fish.exists());
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "mine").unwrap();
    let conflict = run(&preview);
    assert!(!conflict.status.success());
    assert_eq!(
        parse_json_stdout(&conflict)["changes"][0]["reason"],
        "file_conflict"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "mine");
    fs::remove_file(&file).unwrap();
    assert_success(&run(&["install", spec]), "install");
    let lock = config.join("pez-lock.toml");
    let before = fs::read(&lock).unwrap();
    fs::rename(
        plugin.join("conf.d/demo.fish"),
        plugin.join("conf.d/new.fish"),
    )
    .unwrap();
    let planned = run(&["install", "--dry-run", "--format", "json"]);
    assert_success(&planned, "preview reinstall");
    let report = parse_json_stdout(&planned);
    let files = &report["changes"][0]["files"];
    assert_eq!(files[0]["action"], "remove");
    assert_eq!(files[1]["action"], "add");
    assert_eq!(fs::read(&lock).unwrap(), before);
    assert!(file.exists() && !fish.join("conf.d/new.fish").exists());
    assert_success(&run(&["install"]), "reinstall");
    assert!(!file.exists() && fish.join("conf.d/new.fish").exists());
}

#[test]
fn cli_install_preview_checks_locked_restores_and_pruning() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("cache");
    let fish = root.join("fish");
    let origin = root.join("owner/plugin");
    let first = commit_plugin(&origin, "first");
    let url = url::Url::from_file_path(&origin).unwrap();
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    let toml = root.join("pez.toml");
    fs::write(&toml, format!("[[plugins]]\nurl = '{url}'\n")).unwrap();
    assert_success(&run(&["install"]), "install");
    let lock = root.join("pez-lock.toml");
    let before = fs::read(&lock).unwrap();
    let asset = fish.join("functions/plugin.fish");
    let preview = |flag| run(&["install", "--dry-run", "--format", "json", flag]);
    let clean = preview("--offline");
    assert_success(&clean, "offline check");
    assert_eq!(parse_json_stdout(&clean)["changes"][0]["action"], "skip");
    fs::remove_file(&asset).unwrap();
    let frozen = preview("--frozen");
    assert_success(&frozen, "frozen preview");
    let report = parse_json_stdout(&frozen);
    let restore = &report["changes"][0];
    assert_eq!(restore["action"], "restore");
    assert_eq!(restore["files"][0]["path"], asset.to_str().unwrap());
    assert_eq!(restore["to"], first);
    assert_eq!(restore["lockfile"], false);
    assert!(!asset.exists());
    let backup = root.join("saved");
    fs::rename(&data, &backup).unwrap();
    let missing = preview("--offline");
    assert!(!missing.status.success());
    assert_eq!(
        parse_json_stdout(&missing)["changes"][0]["action"],
        "blocked"
    );
    commit_plugin(&origin, "next");
    let locked = preview("--locked");
    assert_success(&locked, "locked preview");
    let proposed = &parse_json_stdout(&locked)["changes"][0];
    assert_eq!(proposed["to"], first);
    assert_eq!(
        proposed["cache"],
        data.join("owner/plugin").to_str().unwrap()
    );
    assert!(!asset.exists() && !data.exists());
    fs::rename(backup, &data).unwrap();
    assert_success(&run(&["install", "--offline"]), "restore");
    assert_eq!(fs::read_to_string(&asset).unwrap(), "first");

    fs::write(&toml, "plugins = []").unwrap();
    let prune = preview("--prune");
    assert_success(&prune, "prune preview without confirmation");
    let plan = parse_json_stdout(&prune);
    assert_eq!(plan["requires_confirmation"], true);
    assert_eq!(plan["changes"][0]["action"], "remove");
    assert_eq!(
        plan["changes"][0]["files"][0]["path"],
        asset.to_str().unwrap()
    );
    assert!(asset.exists() && data.join("owner/plugin").exists());
    assert_eq!(fs::read(lock).unwrap(), before);
}

#[test]
fn cli_install_preview_uses_temporary_git_checkouts() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("cache");
    let fish = root.join("fish");
    let origin = root.join("owner/plugin");
    let first = commit_plugin(&origin, "first");
    let url = url::Url::from_file_path(&origin).unwrap();
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    fs::write(
        root.join("pez.toml"),
        format!("[[plugins]]\nurl = '{url}'\n"),
    )
    .unwrap();
    let preview = ["install", "--dry-run", "--format", "json"];
    let first_plan = run(&preview);
    assert_success(&first_plan, "preview Git install");
    let cache = data.join("owner/plugin");
    let change = &parse_json_stdout(&first_plan)["changes"][0];
    assert_eq!(change["to"], first);
    assert_eq!(change["cache"], cache.to_str().unwrap());
    let lock = root.join("pez-lock.toml");
    assert!(!data.exists() && !fish.exists() && !lock.exists());
    assert_success(&run(&["install"]), "install");
    let before = fs::read(&lock).unwrap();
    let second = commit_plugin(&origin, "next");
    let skip = run(&preview);
    assert_eq!(parse_json_stdout(&skip)["changes"][0]["action"], "skip");
    let forced = run(&["install", "--dry-run", "--force", "--format", "json"]);
    assert_success(&forced, "preview forced install");
    let report = parse_json_stdout(&forced);
    let update = &report["changes"][0];
    assert_eq!(update["from"], first);
    assert_eq!(update["to"], second);
    assert_eq!(update["files"][0]["action"], "replace");
    assert_eq!(fs::read(&lock).unwrap(), before);
    assert_eq!(
        fs::read_to_string(fish.join("functions/plugin.fish")).unwrap(),
        "first"
    );
    let cached = git2::Repository::open(cache).unwrap();
    assert_eq!(cached.head().unwrap().target().unwrap().to_string(), first);
    assert!(
        cached
            .find_commit(git2::Oid::from_str(&second).unwrap())
            .is_err()
    );
}

#[test]
fn cli_uninstall_preview_reports_blockers_without_touching_state() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("cache");
    let fish = root.join("fish");
    let config = root.join("config");
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let preview = [
        "uninstall",
        "--dry-run",
        "--format",
        "json",
        "local/example",
    ];
    let empty = run(&preview);
    assert!(!empty.status.success());
    assert_eq!(
        parse_json_stdout(&empty)["changes"][0]["reason"],
        "not_installed"
    );
    assert!(!data.exists() && !config.exists() && !fish.exists());
    let plugin = make_local_plugin(root, "example");
    assert_success(&run(&["install", plugin.to_str().unwrap()]), "install");
    let lock = config.join("pez-lock.toml");
    let toml = config.join("pez.toml");
    let before = (fs::read(&lock).unwrap(), fs::read(&toml).unwrap());
    let file = fish.join("conf.d/example.fish");
    let missing = run(&preview);
    assert!(!missing.status.success());
    assert_eq!(
        parse_json_stdout(&missing)["changes"][0]["reason"],
        "missing_cache"
    );
    let mut forced = preview.to_vec();
    forced.extend(["--force", "local/example"]);
    let output = run(&forced);
    assert_success(&output, "preview");
    let report = parse_json_stdout(&output);
    assert_eq!(report["operation"], "uninstall");
    assert_eq!(report["changes"].as_array().unwrap().len(), 1);
    let change = &report["changes"][0];
    assert_eq!(change["action"], "remove");
    assert_eq!(change["repo"], "local/example");
    assert_eq!(change["config"], true);
    assert_eq!(change["lockfile"], true);
    assert!(change["cache"].is_null());
    assert_eq!(
        change["files"],
        serde_json::json!([{"path":file,"action":"remove","startup":true}])
    );
    assert!(file.exists());
    fs::write(&file, "my edits").unwrap();
    let blocked = run(&forced);
    assert!(!blocked.status.success());
    assert_eq!(
        parse_json_stdout(&blocked)["changes"][0]["reason"],
        "file_conflict"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "my edits");
    assert_eq!(before, (fs::read(lock).unwrap(), fs::read(toml).unwrap()));
    assert!(
        !run(&["uninstall", "--format", "json", "--force", "local/example"])
            .status
            .success()
    );
}

#[test]
fn cli_uninstall_preview_matches_a_real_batch_removal() {
    let tmp = tempdir().unwrap();
    let (config, data, fish) = install_batch(tmp.path());
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let preview = run(&["uninstall", "--dry-run", "owner/a", "owner/missing"]);
    assert!(!preview.status.success());
    let text = String::from_utf8(preview.stdout).unwrap();
    let file = fish.join("functions/a.fish");
    let cache = data.join("owner/a");
    assert!(
        text.contains("remove owner/a")
            && text.contains("owner/missing")
            && text.contains("not_installed"),
        "{text}"
    );
    assert!(text.contains(file.to_str().unwrap()) && text.contains(cache.to_str().unwrap()));
    assert!(file.exists() && cache.exists());
    assert!(
        !run(&["uninstall", "owner/a", "owner/missing"])
            .status
            .success()
    );
    assert!(!file.exists() && !cache.exists());
    assert_success(&run(&["lock", "--check"]), "remaining plugins");
}

#[test]
fn cli_upgrade_only_restores_config_for_installed_plugins() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let config = root.join("config");
    let data = root.join("data");
    let fish = root.join("fish");
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let path = config.join("pez.toml");
    let first = run(&["upgrade", "owner/missing"]);
    assert!(!first.status.success());
    assert!(!path.exists() && !config.join("pez-lock.toml").exists());

    let origin = root.join("owner/remote");
    let pin = commit_plugin(&origin, "pinned");
    let url = url::Url::from_file_path(&origin).unwrap();
    let local = make_local_plugin(root, "example");
    fs::write(
        &path,
        format!(
            "[[plugins]]\nurl = '{url}'\ncommit = '{pin}'\n\n[[plugins]]\npath = '{}'\n",
            local.display()
        ),
    )
    .unwrap();
    assert_success(&run(&["install"]), "install");
    let before = fs::read(&path).unwrap();
    let lock = config.join("pez-lock.toml");
    let locked = fs::read(&lock).unwrap();
    let failed = run(&["upgrade", "owner/missing"]);
    assert!(!failed.status.success());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read(&lock).unwrap(), locked);

    commit_plugin(&origin, "newer");
    fs::write(&path, "# keep this\nplugins = []\n").unwrap();
    let batch = run(&["upgrade", "owner/missing", "owner/remote", "local/example"]);
    assert!(!batch.status.success());
    let text = output_text(&batch);
    for expected in [
        "configure  local/example  applied",
        "configure  owner/remote  applied",
        "upgrade  owner/missing  blocked  not_installed",
        "upgrade  owner/remote  unchanged  up_to_date",
        "upgrade  local/example  skipped  local_source",
        "2 applied, 1 unchanged, 1 skipped, 1 blocked, 0 failed",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    assert!(!text.contains("Successfully upgraded"));
    let restored = fs::read_to_string(&path).unwrap();
    assert!(
        restored.contains("# keep this") && !restored.contains("missing"),
        "{restored}"
    );
    assert_success(&run(&["lock", "--check"]), "restored selectors");
    assert_eq!(
        fs::read_to_string(fish.join("functions/remote.fish")).unwrap(),
        "pinned"
    );
    assert_eq!(fs::read(lock).unwrap(), locked);
    fs::rename(data.join("owner/remote"), root.join("away")).unwrap();
    let skipped = run(&["upgrade", "owner/remote"]);
    assert_success(&skipped, "skip missing cache");
    assert!(output_text(&skipped).contains("upgrade  owner/remote  skipped  missing_cache"));
}

#[test]
fn cli_batch_config_errors_do_not_block_existing_upgrades() {
    for named in [true, false] {
        let tmp = tempdir().unwrap();
        let (config, data, fish) = install_batch(tmp.path());
        let file = config.join("pez.toml");
        let original = fs::metadata(&file).unwrap().permissions();
        let mut args = vec!["upgrade"];
        if named {
            let mut readonly = original.clone();
            readonly.set_readonly(true);
            fs::set_permissions(&file, readonly).unwrap();
            args.extend(["--jobs", "1", "owner/a", "owner/new"]);
        } else {
            let mut specs = fs::read_to_string(&file).unwrap();
            specs.push_str("\n[[plugins]]\npath = '/'\n");
            fs::write(&file, specs).unwrap();
        }
        let before = fs::read(&file).unwrap();
        let commit = commit_plugin(&tmp.path().join("owner/a"), "updated");
        let out = run_pez(&args, &config, &data, &fish);
        fs::set_permissions(&file, original).unwrap();
        assert!(!out.status.success(), "{args:?}");
        assert_eq!(fs::read(&file).unwrap(), before);
        assert_eq!(
            fs::read_to_string(fish.join("functions/a.fish")).unwrap(),
            "updated",
            "{}",
            output_text(&out)
        );
        let lock = read_plugins(&config.join("pez-lock.toml"));
        let entry = lock
            .iter()
            .find(|p| p["repo"].as_str() == Some("owner/a"))
            .unwrap();
        assert_eq!(entry["commit_sha"].as_str(), Some(commit.as_str()));
    }
}

#[test]
fn cli_batch_failed_checkout_keeps_original_and_upgrades_other_plugins() {
    let tmp = tempdir().unwrap();
    let (config, data, fish) = install_batch(tmp.path());
    let repo = git2::Repository::open(data.join("owner/a")).unwrap();
    let original = repo.head().unwrap().target().unwrap();
    fs::write(repo.path().join("index.lock"), "").unwrap();
    for name in BATCH {
        commit_plugin(&tmp.path().join(name), "updated");
    }
    let output = run_pez(&["upgrade", "--jobs", "8"], &config, &data, &fish);
    assert!(!output.status.success(), "{}", output_text(&output));
    let text = output_text(&output);
    assert!(
        text.contains("upgrade  owner/a  failed  apply_failed"),
        "{text}"
    );
    assert!(
        text.contains("7 applied, 0 unchanged, 0 skipped, 0 blocked, 1 failed"),
        "{text}"
    );
    assert_eq!(repo.head().unwrap().target(), Some(original));
    assert_eq!(
        fs::read_to_string(data.join("owner/a/functions/a.fish")).unwrap(),
        "original"
    );
    assert_eq!(
        fs::read_to_string(fish.join("functions/a.fish")).unwrap(),
        "original"
    );
    let locked = read_plugins(&config.join("pez-lock.toml"));
    assert_eq!(locked.len(), BATCH.len());
    for plugin in locked {
        let name = plugin["repo"].as_str().unwrap();
        let checkout = git2::Repository::open(data.join(name)).unwrap();
        let sha = checkout.head().unwrap().target().unwrap();
        assert_eq!(
            plugin["commit_sha"].as_str(),
            Some(sha.to_string().as_str())
        );
        if name != "owner/a" {
            let origin = git2::Repository::open(tmp.path().join(name)).unwrap();
            assert_eq!(origin.head().unwrap().target(), Some(sha));
        }
    }
}

#[test]
fn cli_checks_cache_spelling_before_install_or_removal() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let fish = root.join("fish");
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    let mut config = String::new();
    let mut lock = String::from("version = 2\n");
    for (label, repo) in [("one", "owner/demo"), ("two", "OWNER/Demo")] {
        let origin = root.join(label).join(repo);
        let sha = commit_plugin(&origin, label);
        let url = url::Url::from_file_path(&origin).unwrap();
        config.push_str(&format!("[[plugins]]\nname = '{label}'\nurl = '{url}'\n"));
        lock.push_str(&format!(
            "[[plugins]]\nname = '{label}'\nrepo = '{repo}'\nsource = '{url}'\ncommit_sha = '{sha}'\nfiles = []\n"
        ));
    }
    let insensitive = root.join("ONE").exists();
    fs::write(root.join("pez.toml"), config).unwrap();
    let preview = run(&["install", "--force", "--dry-run"]);
    assert_eq!(
        preview.status.success(),
        !insensitive,
        "{}",
        output_text(&preview)
    );
    if insensitive {
        assert!(output_text(&preview).contains("overlapping cache paths"));
        let install = run(&["install", "--force"]);
        assert!(
            !install.status.success() && output_text(&install).contains("overlapping cache paths")
        );
    }
    assert!(!data.join("owner").exists());
    fs::create_dir_all(data.join("owner/demo")).unwrap();
    let marker = data.join("owner/demo/keep");
    fs::write(&marker, "preserved").unwrap();
    fs::write(root.join("pez-lock.toml"), &lock).unwrap();
    let removal = run(&["uninstall", "--dry-run", "--force", "owner/demo"]);
    assert_eq!(
        removal.status.success(),
        !insensitive,
        "{}",
        output_text(&removal)
    );
    if insensitive {
        assert!(
            !run(&["uninstall", "--force", "owner/demo"])
                .status
                .success()
        );
    }
    assert_eq!(fs::read_to_string(&marker).unwrap(), "preserved");
    assert_eq!(
        fs::read_to_string(root.join("pez-lock.toml")).unwrap(),
        lock
    );
}

#[test]
fn cli_install_rejects_overlapping_caches_before_cloning() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let fish = root.join("fish");
    fs::write(
        root.join("pez.toml"),
        "[[plugins]]\nrepo = 'forge/team'\n[[plugins]]\nrepo = 'forge/team/child'\n",
    )
    .unwrap();
    for args in [
        &["install", "--force"][..],
        &["install", "forge/team/child", "forge/team"],
    ] {
        let out = run_pez(args, root, &data, &fish);
        assert!(!out.status.success());
        assert!(
            output_text(&out).contains("overlapping cache paths"),
            "{}",
            output_text(&out)
        );
        assert!(!data.join("forge").exists());
        assert!(!root.join("pez-lock.toml").exists());
    }
}

#[test]
fn cli_install_checks_local_identifiers_against_cache_paths_on_the_first_run() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let source = make_local_plugin(root, "team");
    let cache = root.join("data/local/team/child");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("marker"), "keep").unwrap();
    let lock = r#"version = 1
[[plugins]]
name = "child"
repo = "local/team/child"
source = "https://local/team/child"
commit_sha = "abc123"
files = []
"#;
    fs::write(root.join("pez-lock.toml"), lock).unwrap();
    fs::write(
        root.join("pez.toml"),
        format!(
            "[[plugins]]\nrepo='local/team/child'\n[[plugins]]\npath='{}'\n",
            source.display()
        ),
    )
    .unwrap();
    for _ in 0..2 {
        assert_install_rejected(root, &["install"]);
        assert_eq!(fs::read_to_string(cache.join("marker")).unwrap(), "keep");
        assert!(!root.join("fish/conf.d/team.fish").exists());
    }
}

#[test]
fn cli_install_reserves_ancestors_of_missing_files() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let first = make_local_plugin(root, "first");
    let nested = first.join("functions/shared.fish");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("nested.fish"), "original").unwrap();
    let fish = root.join("fish");
    let data = root.join("data");
    assert_success(
        &run_pez(&["install", first.to_str().unwrap()], root, &data, &fish),
        "install",
    );
    let reserved = fish.join("functions/shared.fish");
    fs::rename(&reserved, root.join("backup")).unwrap();
    let other = make_local_plugin(root, "other");
    fs::create_dir_all(other.join("functions")).unwrap();
    fs::write(other.join("functions/shared.fish"), "other").unwrap();
    assert_install_rejected(root, &["install", other.to_str().unwrap()]);
    assert!(!reserved.exists());
}

#[test]
fn cli_batch_uninstall_preserves_overlapping_caches() {
    for targets in [
        &["forge/team/child", "forge/team"][..],
        &["forge/team", "forge/team/child"],
        &["forge/team"],
    ] {
        let temp = tempdir().unwrap();
        let root = temp.path();
        let data = root.join("data");
        let mut lock = String::from("version = 1\n");
        for (i, repo) in ["forge/team", "forge/team/child"].iter().enumerate() {
            fs::create_dir_all(data.join(repo)).unwrap();
            fs::write(data.join(repo).join("marker"), repo).unwrap();
            lock.push_str(&format!(
                r#"
[[plugins]]
name = "example{i}"
repo = "{repo}"
source = "https://example.com/{repo}"
commit_sha = "abc123"
files = []
"#
            ));
        }
        fs::write(root.join("pez.toml"), "plugins = []\n").unwrap();
        fs::write(root.join("pez-lock.toml"), &lock).unwrap();
        let doctor = run_pez(
            &["doctor", "--plugin", targets[0]],
            root,
            &data,
            &root.join("fish"),
        );
        assert!(output_text(&doctor).contains("overlapping cache paths"));
        let mut args = vec!["uninstall", "--force"];
        args.extend_from_slice(targets);
        let out = run_pez(&args, root, &data, &root.join("fish"));
        assert!(!out.status.success(), "{args:?}");
        assert!(
            output_text(&out).contains("overlapping"),
            "{}",
            output_text(&out)
        );
        assert_eq!(
            fs::read_to_string(root.join("pez-lock.toml")).unwrap(),
            lock
        );
        for repo in ["forge/team", "forge/team/child"] {
            assert_eq!(
                fs::read_to_string(data.join(repo).join("marker")).unwrap(),
                repo
            );
        }
    }
}

#[test]
fn cli_removal_summaries_report_only_committed_changes() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let (config, data, fish) = install_batch(root);
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    fs::rename(data.join("owner/a"), root.join("away")).unwrap();
    let out = run(&["uninstall", "owner/b", "owner/a", "owner/b"]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    let text = output_text(&out);
    assert!(
        text.contains("uninstall  owner/a  blocked  missing_cache"),
        "{text}"
    );
    assert!(
        text.contains("1 applied, 0 unchanged, 0 skipped, 1 blocked, 0 failed"),
        "{text}"
    );
    assert!(!fish.join("functions/b.fish").exists());
    assert!(fish.join("functions/a.fish").exists());
    fs::write(config.join("pez.toml"), "plugins = []\n").unwrap();
    let preview = run(&["prune", "--dry-run", "--format", "json"]);
    assert!(!output_text(&preview).contains("applied,"));
    let out = run(&["prune", "--yes"]);
    assert_success(&out, "prune");
    let text = output_text(&out);
    assert!(
        text.contains("prune  owner/a  skipped  missing_cache"),
        "{text}"
    );
    assert!(
        text.contains("6 applied, 0 unchanged, 1 skipped, 0 blocked, 0 failed"),
        "{text}"
    );
    assert!(!text.contains("pruned successfully"));
    assert_eq!(read_plugins(&config.join("pez-lock.toml")).len(), 1);
    let out = run(&["prune", "--force", "--yes", "-q"]);
    assert_success(&out, "quiet prune");
    assert!(!output_text(&out).contains("applied,"));
}

#[test]
fn cli_install_summary_distinguishes_preparation_from_committed_work() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let fish = root.join("fish");
    let data = root.join("data");
    let one = make_local_plugin(root, "one");
    let two = make_local_plugin(root, "two");
    let run = |args: &[&str]| run_pez(args, root, &data, &fish);
    let args = ["install", one.to_str().unwrap(), two.to_str().unwrap()];
    fs::write(two.join("conf.d/one.fish"), "duplicate").unwrap();
    let blocked = run(&args);
    assert!(!blocked.status.success());
    let text = output_text(&blocked);
    assert!(
        text.contains("install  local/one  blocked  batch_aborted"),
        "{text}"
    );
    assert!(
        text.contains("install  local/two  blocked  file_conflict"),
        "{text}"
    );
    assert!(!fish.join("conf.d/one.fish").exists());
    fs::remove_file(two.join("conf.d/one.fish")).unwrap();
    let installed = run(&args);
    assert_success(&installed, "install");
    assert!(output_text(&installed).contains("install  local/two  applied"));
    fs::remove_file(fish.join("conf.d/one.fish")).unwrap();
    let restore = run(&["install", "--offline"]);
    assert_success(&restore, "restore");
    let text = output_text(&restore);
    assert!(text.contains("restore  local/one  applied"), "{text}");
    assert!(
        text.contains("restore  local/two  unchanged  verified"),
        "{text}"
    );
    assert!(output_text(&run(&["install", "--locked"])).contains("0 applied, 2 unchanged"));
    fs::write(
        root.join("pez.toml"),
        format!("plugins=[{{path='{}'}}]", one.display()),
    )
    .unwrap();
    let prune = run(&["install", "--prune"]);
    assert_success(&prune, "skip prune without cache");
    let text = output_text(&prune);
    assert!(
        text.contains("prune  local/two  skipped  missing_cache"),
        "{text}"
    );
    assert_success(&run(&["install", "--force", "--prune"]), "force prune");
    assert!(!fish.join("conf.d/two.fish").exists());
}

#[test]
fn cli_json_outcomes_preserve_failure_status_and_preview_safety() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let plugin = make_local_plugin(root, "demo");
    let source = plugin.to_str().unwrap();
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), &root.join("target"));
    let invalid = run(&["install", "--format", "json", source]);
    assert!(!invalid.status.success());
    let preview = run(&["install", "--dry-run", "--json", source]);
    assert_success(&preview, "preview");
    assert_eq!(
        parse_json_stdout(&preview),
        parse_json_stdout(&run(&["install", "--dry-run", "--format", "json", source]))
    );
    assert!(!root.join("pez.toml").exists());
    let mut stale = pez_command();
    apply_test_env(&mut stale, root, &root.join("data"), &root.join("target"));
    let failure = stale
        .env("PEZ_SUPPRESS_EMIT", "fish-v1")
        .args(["install", "--json", source])
        .output()
        .unwrap();
    assert!(!failure.status.success());
    assert_eq!(parse_json_stdout(&failure)["success"], false);
    assert!(output_text(&failure).contains("pez activate fish"));
    assert!(!root.join("pez.toml").exists());
    let out = run(&["install", "--json", source]);
    assert_success(&out, "actual install");
    assert!(!String::from_utf8_lossy(&out.stdout).contains(source));
    let report = parse_json_stdout(&out);
    assert_eq!(report["operation"], "install");
    assert_eq!(report["success"], true);
    assert_eq!(report["summary"]["applied"], 2);
    assert_eq!(report["results"][0]["action"], "configure");
    assert_eq!(report["results"][1]["action"], "install");
    assert_eq!(report["results"][1]["repo"], "local/demo");
    let upgrade = run(&["upgrade", "--json", "--quiet"]);
    assert_success(&upgrade, "local skip");
    assert_eq!(
        parse_json_stdout(&upgrade)["results"][0]["reason"],
        "local_source"
    );
    let fail = run(&[
        "uninstall",
        "--force",
        "--json",
        "local/demo",
        "local/missing",
    ]);
    assert!(!fail.status.success());
    let report = parse_json_stdout(&fail);
    assert_eq!(report["success"], false);
    assert_eq!(report["summary"]["applied"], 1);
    assert_eq!(report["summary"]["blocked"], 1);
    assert_eq!(report["results"][0]["status"], "applied");
    assert_eq!(report["results"][1]["reason"], "not_installed");
    assert!(!root.join("target/conf.d/demo.fish").exists());
    let prune = run(&["prune", "--yes", "--json"]);
    assert_success(&prune, "empty prune");
    assert_eq!(parse_json_stdout(&prune)["results"], serde_json::json!([]));
    fs::write(root.join("pez.toml"), "secret = 'PRIVATE'").unwrap();
    let bad = run(&["install", "--json"]);
    assert!(!bad.status.success());
    assert_eq!(parse_json_stdout(&bad)["success"], false);
    assert_eq!(parse_json_stdout(&bad)["results"], serde_json::json!([]));
    assert!(!output_text(&bad).contains("PRIVATE"));
}

#[test]
fn cli_outdated_keeps_results_after_incomplete_checks() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let (config, data, fish) = install_batch(root);
    let lock = config.join("pez-lock.toml");
    let before = fs::read(&lock).unwrap();
    let path = config.join("pez.toml");
    let mut state: toml::Table = fs::read_to_string(&path).unwrap().parse().unwrap();
    let plugins = state["plugins"].as_array_mut().unwrap();
    for (index, key) in ["branch", "tag", "version"].iter().enumerate() {
        plugins[index]
            .as_table_mut()
            .unwrap()
            .insert((*key).into(), "missing".into());
    }
    for (index, key, value) in [
        (5, "commit", "0123456789012345678901234567890123456789"),
        (7, "branch", "main"),
    ] {
        plugins[index]
            .as_table_mut()
            .unwrap()
            .insert(key.into(), value.into());
    }
    fs::write(&path, toml::to_string(&state).unwrap()).unwrap();
    fs::rename(data.join("owner/d"), root.join("missing")).unwrap();
    let latest = commit_plugin(&root.join("owner/e"), "next");
    fs::rename(root.join("owner/g"), root.join("offline")).unwrap();
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let output = run(&["outdated", "--format", "json"]);
    assert!(!output.status.success());
    let rows = parse_json_stdout(&output);
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), BATCH.len());
    let row = |repo: &str| rows.iter().find(|row| row["repo"] == repo).unwrap();
    for repo in &BATCH[..3] {
        assert_eq!(row(repo)["reason"], "missing_ref");
        assert!(row(repo)["latest"].is_null());
    }
    assert_eq!(row("owner/d")["status"], "skipped");
    assert_eq!(row("owner/d")["reason"], "missing_cache");
    assert_eq!(row("owner/e")["status"], "available");
    assert_eq!(row("owner/e")["latest"], latest);
    assert_eq!(row("owner/g")["reason"], "resolution_failed");
    assert_eq!(row("owner/f")["reason"], "missing_ref");
    assert_eq!(row("owner/h")["status"], "available");
    assert_eq!(row("owner/h")["reason"], "selector_changed");
    assert!(!output_text(&output).contains(root.to_str().unwrap()));
    let plain = run(&["outdated"]);
    assert!(!plain.status.success());
    let text = String::from_utf8(plain.stdout).unwrap();
    assert!(
        text.contains("branch:missing") && text.contains("owner/e"),
        "{text}"
    );
    let compact = run(&["list", "--outdated", "--format", "json"]);
    assert!(!compact.status.success());
    assert!(compact.stdout.is_empty());
    assert_eq!(fs::read(&lock).unwrap(), before);
    assert_eq!(
        fs::read_to_string(fish.join("functions/e.fish")).unwrap(),
        "original"
    );
}

#[test]
fn cli_outdated_accepts_an_empty_setup_and_skips_local_sources() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let check = || {
        let output = run_pez(
            &["outdated", "--format", "json"],
            root,
            &root.join("data"),
            &root.join("fish"),
        );
        assert_success(&output, "outdated");
        parse_json_stdout(&output)
    };
    assert_eq!(check(), serde_json::json!([]));
    install_local_plugin(root);
    let report = check();
    assert_eq!(report[0]["reason"], "local_source");
    assert_eq!(report[0]["status"], "skipped");
}

#[test]
fn cli_toml_errors_locate_the_problem_without_quoting_private_input() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), &root.join("fish"));
    for (file, input, args, location, hint) in [
        (
            "pez.toml",
            "# heading\r\nplugins = [\"魚\", PRIVATE]\r\n",
            &["config", "validate"][..],
            "line 2, column 17",
            "repo = \"owner/plugin\"",
        ),
        (
            "pez-lock.toml",
            "# heading\nversion = 'PRIVATE'\nplugins = []\n",
            &["lock", "--check"][..],
            "line 2, column 11",
            "backup",
        ),
    ] {
        fs::write(root.join("pez.toml"), "plugins = []\n").unwrap();
        let path = root.join(file);
        fs::write(&path, input).unwrap();
        let failure = run(args);
        assert!(!failure.status.success());
        assert!(failure.stdout.is_empty());
        let message = output_text(&failure);
        for needle in [file, location, hint] {
            assert!(message.contains(needle), "{message}");
        }
        let doctor = run(&["doctor", "--format", "json"]);
        assert_success(&doctor, "doctor");
        let checks = parse_json_stdout(&doctor);
        let check = checks
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["status"] == "error" && row["details"].as_str().unwrap().contains(file))
            .unwrap();
        assert!(
            message.contains(check["details"].as_str().unwrap()),
            "{message}"
        );
        let report = run(&["doctor", "--report"]);
        assert_success(&report, "report");
        assert!(!output_text(&report).contains(location));
        for output in [&failure, &doctor, &report] {
            assert!(!output_text(output).contains("PRIVATE"));
        }
        assert_eq!(fs::read_to_string(path).unwrap(), input);
    }
}

#[test]
fn cli_doctor_plugin_scopes_drift_caches_and_files_but_keeps_shared_checks() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let (config, data, fish) = install_batch(root);
    fs::write(fish.join("config.fish"), "pez activate fish | source\n").unwrap();
    let run = |args: &[&str]| run_pez(args, &config, &data, &fish);
    let check = |repo: &str| run(&["doctor", "--plugin", repo, "--format", "json", "--strict"]);
    fs::write(fish.join("functions/b.fish"), "edited").unwrap();
    fs::rename(data.join("owner/b"), root.join("away")).unwrap();
    let file = config.join("pez.toml");
    let mut cfg: toml::Table = fs::read_to_string(&file).unwrap().parse().unwrap();
    cfg["plugins"].as_array_mut().unwrap().remove(1);
    fs::write(&file, toml::to_string(&cfg).unwrap()).unwrap();
    let inventory = fish.join("fisher_records");
    let record = |name: &str| {
        let path = fish.join(format!("functions/{name}.fish"));
        format!(
            "plugin=x file={}\n",
            path.display().to_string().replace(' ', "%20")
        )
    };
    fs::write(&inventory, record("b") + &record("missing")).unwrap();
    let healthy = check("owner/a");
    assert_success(&healthy, "unrelated failures");
    let text = output_text(&healthy);
    assert!(
        text.contains("owner/a") && !text.contains("owner/b"),
        "{text}"
    );
    assert!(!run(&["doctor", "--strict"]).status.success());
    let broken = check("owner/b");
    assert!(!broken.status.success());
    let text = output_text(&broken);
    for detail in [
        "missing: owner/b",
        "modified:",
        "listed by both managers",
        "Unexpected lock entry",
    ] {
        assert!(text.contains(detail), "{text}");
    }

    let path = config.join("pez-lock.toml");
    let mut lock: toml::Table = fs::read_to_string(&path).unwrap().parse().unwrap();
    let plugins = lock["plugins"].as_array_mut().unwrap();
    let shared = plugins
        .iter()
        .find(|p| p["repo"].as_str() == Some("owner/a"))
        .unwrap()["files"][0]
        .clone();
    plugins
        .iter_mut()
        .find(|p| p["repo"].as_str() == Some("owner/b"))
        .unwrap()["files"]
        .as_array_mut()
        .unwrap()
        .push(shared);
    fs::write(&path, toml::to_string(&lock).unwrap()).unwrap();
    fs::write(&inventory, record("a")).unwrap();
    let conflict = check("owner/a");
    assert!(!conflict.status.success());
    let text = output_text(&conflict);
    for detail in [
        "conflicting destinations",
        "a.fish",
        "listed by both managers",
    ] {
        assert!(text.contains(detail), "{text}");
    }
    assert_success(&check("owner/c"), "other owners are independent");
    fs::write(fish.join("config.fish"), "").unwrap();
    let global = check("owner/c");
    assert!(!global.status.success());
    assert!(
        parse_json_stdout(&global)
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "activate_configured" && c["status"] != "ok")
    );
}

#[test]
fn cli_doctor_plugin_handles_missing_entries_reports_and_repairs() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let fish = root.join("fish");
    install_local_plugin(root);
    fs::write(fish.join("config.fish"), "pez activate fish | source\n").unwrap();
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), &fish);
    let config = root.join("pez.toml");
    let original = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!("{original}\n[[plugins]]\nrepo = \"owner/pending\"\n"),
    )
    .unwrap();
    assert_success(
        &run(&["doctor", "--plugin", "local/plugin", "--strict"]),
        "local only",
    );
    let pending = run(&["doctor", "--plugin", "owner/pending", "--strict"]);
    assert!(!pending.status.success());
    assert!(output_text(&pending).contains("Missing lock entry"));
    let unknown = run(&["doctor", "--plugin", "owner/unknown", "--report"]);
    assert!(!unknown.status.success());
    assert!(!output_text(&unknown).contains("owner/unknown"));
    assert!(
        parse_json_stdout(&unknown)["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "plugin" && c["status"] == "error")
    );
    let file = fish.join("conf.d/plugin.fish");
    fs::rename(&file, root.join("missing")).unwrap();
    let report = run(&["doctor", "--report", "--plugin", "local/plugin", "--strict"]);
    assert!(!report.status.success());
    let text = output_text(&report);
    assert!(
        text.contains("target_files")
            && !text.contains("local/plugin")
            && !text.contains("plugin.fish"),
        "{text}"
    );
    assert_eq!(
        run(&["doctor", "--plugin", "local/plugin", "--fix", "--apply"])
            .status
            .code(),
        Some(2)
    );
    assert!(!file.exists());
}

#[test]
fn cli_batch_uninstall_removes_every_entry() {
    for jobs in ["1", "8"] {
        let tmp = tempdir().unwrap();
        let (config, data, fish) = install_batch(tmp.path());
        let mut args = vec!["uninstall", "--jobs", jobs];
        args.extend(BATCH);
        assert_success(&run_pez(&args, &config, &data, &fish), "uninstall");
        for file in ["pez.toml", "pez-lock.toml"] {
            assert!(
                read_plugins(&config.join(file)).is_empty(),
                "{file} --jobs {jobs}"
            );
        }
        assert!(fish.join("functions").read_dir().unwrap().next().is_none());
        assert!(data.join("owner").read_dir().unwrap().next().is_none());
    }
}

#[test]
fn cli_batch_uninstall_keeps_failed_plugin() {
    let tmp = tempdir().unwrap();
    let (config, data, fish) = install_batch(tmp.path());
    fs::rename(data.join("owner/a"), tmp.path().join("away")).unwrap();
    let mut args = vec!["uninstall", "--jobs", "8"];
    args.extend(BATCH);
    let output = run_pez(&args, &config, &data, &fish);
    assert!(!output.status.success(), "{}", output_text(&output));
    let configured = read_plugins(&config.join("pez.toml"));
    let locked = read_plugins(&config.join("pez-lock.toml"));
    assert_eq!(configured.len(), 1);
    assert!(configured[0]["url"].as_str().unwrap().ends_with("/owner/a"));
    assert_eq!(locked.len(), 1);
    assert_eq!(locked[0]["repo"].as_str(), Some("owner/a"));
    assert_eq!(
        fs::read_to_string(fish.join("functions/a.fish")).unwrap(),
        "original"
    );
}
#[test]
fn interrupted_operation_preserves_state_until_reviewed() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let plugin = install_local_plugin(root);
    let record = root.join(".pez-recovery-fixture");
    fs::create_dir(&record).unwrap();
    fs::write(record.join("operations.jsonl"), "incomplete").unwrap();
    let run = |args: &[&str]| run_pez(args, root, &root.join("data"), &root.join("fish"));
    let installed = root.join("fish/conf.d/plugin.fish");
    fs::write(&installed, "user edits").unwrap();
    let lock = fs::read(root.join("pez-lock.toml")).unwrap();
    let doctor = run(&["doctor", "--strict", "--format", "json"]);
    assert!(!doctor.status.success());
    assert!(
        parse_json_stdout(&doctor)
            .as_array()
            .unwrap()
            .iter()
            .any(|check| { check["name"] == "recovery" && check["status"] == "error" })
    );
    for args in [
        &["install", "--force", plugin.to_str().unwrap()][..],
        &["verify", "--record-unverified"],
        &["uninstall", "--force", "local/plugin"],
    ] {
        let out = run(args);
        assert!(!out.status.success());
        assert!(
            output_text(&out).contains(".pez-recovery-fixture"),
            "{}",
            output_text(&out)
        );
    }
    assert_eq!(fs::read_to_string(&installed).unwrap(), "user edits");
    assert_eq!(fs::read(root.join("pez-lock.toml")).unwrap(), lock);
    assert_eq!(
        fs::read_to_string(record.join("operations.jsonl")).unwrap(),
        "incomplete"
    );
}
