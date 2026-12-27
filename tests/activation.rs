use std::{env, fs, path::Path, process::Command};

fn session(home: &Path, script: &str) {
    let bin = Path::new(env!("CARGO_BIN_EXE_pez")).parent().unwrap();
    let path = env::join_paths(
        std::iter::once(bin.to_owned()).chain(env::split_paths(&env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let result = Command::new("fish")
        .env_clear()
        .env("PATH", path)
        .env("HOME", home)
        .env("TMPDIR", home)
        .env("PEZ_CONFIG_DIR", home.join("config"))
        .env("PEZ_DATA_DIR", home.join("data"))
        .env("PEZ_TARGET_DIR", home.join("custom target"))
        .current_dir(home)
        .args(["--no-config", "-c"])
        .arg(format!("command pez activate fish | source\n{script}"))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{:?}\n{}\n{}",
        result.status.code(),
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
#[ignore = "requires fish"]
fn fish_handles_repeated_completions_from_autoload() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let dir = home.join("demo/completions");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("pez_autoload.fish"),
        "complete -c pez_autoload -fa old\ncomplete -c pez_autoload -fa other\n",
    )
    .unwrap();
    session(
        home,
        r#"
        set -p fish_complete_path "$PEZ_TARGET_DIR/completions"
        function pez_autoload
        end
        pez install ./demo; or exit 1
        complete -C 'pez_autoload ' | string match -q old; or exit 2
        echo 'complete -c pez_autoload -fa new' >demo/completions/pez_autoload.fish
        pez install ./demo; or exit 3
        complete -C 'pez_autoload ' | string match -q new; or exit 4
        complete -C 'pez_autoload ' | string match -q old; and exit 5
        pez uninstall --force local/demo; or exit 6
        complete -C 'pez_autoload ' | string match -q new; and exit 7
        exit 0
    "#,
    );
}

#[test]
#[ignore = "requires fish"]
fn fish_refreshes_only_unchanged_completion_sets() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let dir = home.join("demo/completions");
    fs::create_dir_all(&dir).unwrap();
    for command in ["pez_sample", "pez_custom", "pez_mixed", "pez_retired"] {
        fs::write(
            dir.join(format!("{command}.fish")),
            format!("complete -c {command} -fa first\n"),
        )
        .unwrap();
    }
    fs::write(
        dir.join("pez_unsafe.fish"),
        "complete -c pez_custom -e\ncomplete -c pez_unsafe -fa unsafe\n",
    )
    .unwrap();
    session(
        home,
        r#"
        function has --argument-names name item
            complete -C "$name " | string match -q -- "$item"
        end
        complete -c pez_custom -fa personal
        pez install ./demo --no-hooks; or exit 1
        has pez_sample first; and exit 2
        pez install ./demo; or exit 3
        has pez_sample first; or exit 4
        has pez_unsafe unsafe; and exit 5
        has pez_custom personal; or exit 6
        has pez_custom first; and exit 7
        has pez_retired first; or exit 8
        has pez_mixed first; or exit 9
        complete -c pez_mixed -fa extra
        command rm demo/completions/pez_retired.fish
        echo 'complete -c pez_sample -fa second' >demo/completions/pez_sample.fish
        pez install ./demo --dry-run; or exit 10
        has pez_sample first; or exit 11
        pez install ./demo; or exit 12
        has pez_retired first; and exit 13
        has pez_sample first; and exit 14
        has pez_sample second; or exit 15
        has pez_mixed extra; or exit 16
        pez uninstall --force local/demo; or exit 17
        has pez_sample second; and exit 18
        has pez_custom personal; or exit 19
        has pez_mixed extra; or exit 20
        exit 0
    "#,
    );
}

#[test]
#[ignore = "requires fish"]
fn fish_tracks_private_helpers_in_the_same_file() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let dir = home.join("demo/functions");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("bundle.fish"),
        "function bundle; _helper; end\nfunction _helper; echo original; end\nfunction _old; end\n",
    )
    .unwrap();
    fs::write(
        dir.join("blocked.fish"),
        "function blocked; end\nfunction _taken; echo bad; end\n",
    )
    .unwrap();
    session(
        home,
        r#"
        function _taken; echo personal; end
        pez install ./demo; or exit 1
        test (bundle) = original; or exit 2
        functions -q blocked; and exit 3
        test (_taken) = personal; or exit 4
        functions -q _old; or exit 5
        echo 'function bundle; _helper; end; function _helper; echo changed; end' >demo/functions/bundle.fish
        pez install ./demo; or exit 6
        test (bundle) = changed; or exit 7
        functions -q _old; and exit 8
        function _helper; echo personal; end
        pez uninstall --force local/demo; or exit 9
        functions -q bundle; and exit 10
        test (_helper) = personal; or exit 11
        test (_taken) = personal; or exit 12
        exit 0
    "#,
    );
}

#[test]
#[ignore = "requires fish"]
fn fish_does_not_source_a_new_autoloaded_function_twice() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let dir = home.join("demo/functions");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("pez_loaded.fish"),
        "set -ga loads once\nfunction pez_loaded; end\nfunction _pez_private; end\n",
    )
    .unwrap();
    session(
        home,
        r#"
        set -p fish_function_path "$PEZ_TARGET_DIR/functions"
        pez install ./demo; or exit 1
        functions -q -- pez_loaded; or exit 2
        test (count $loads) -eq 1; or exit 3
        pez uninstall --force local/demo; or exit 4
        functions -q pez_loaded; and exit 5
        functions -q _pez_private; and exit 6
        exit 0
    "#,
    );
}

#[test]
#[ignore = "requires fish"]
fn fish_refreshes_only_owned_functions_after_success() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let dir = home.join("demo/functions");
    fs::create_dir_all(dir.join("internal")).unwrap();
    for name in [
        "pez_demo_sample",
        "retired",
        "personal",
        "edited",
        "internal/nested",
    ] {
        let base = name.rsplit('/').next().unwrap();
        fs::write(
            dir.join(format!("{name}.fish")),
            format!("function {base}\n echo original\nend\n"),
        )
        .unwrap();
    }
    fs::write(
        dir.join("mismatch.fish"),
        "function unrelated; echo bad; end\n",
    )
    .unwrap();
    fs::create_dir_all(home.join("demo/conf.d")).unwrap();
    fs::write(
        home.join("demo/conf.d/observe.fish"),
        "function observe_install --on-event observe_install\n set -g received (pez_demo_sample)\nend\n",
    )
    .unwrap();
    session(
        home,
        r#"
        function personal; echo user; end
        pez install ./demo --dry-run; or exit 1
        functions -q pez_demo_sample; and exit 2
        pez install ./demo --no-hooks; or exit 3
        functions -q pez_demo_sample; and exit 4
        pez install ./demo; or exit 5
        test "$received" = original; or exit 6
        test (personal) = user; or exit 7
        functions -q nested; and exit 8
        functions -q unrelated; and exit 9
        function edited; echo user; end
        echo 'function pez_demo_sample; echo updated; end' >demo/functions/pez_demo_sample.fish
        command rm demo/functions/retired.fish
        pez install --json ./demo >report.json; or exit 10
        test (pez_demo_sample) = updated; or exit 11
        functions -q retired; and exit 12
        test (edited) = user; or exit 13
        echo changed >"$PEZ_TARGET_DIR/functions/pez_demo_sample.fish"
        pez uninstall --force local/demo; and exit 14
        test (pez_demo_sample) = updated; or exit 15
        command cp demo/functions/pez_demo_sample.fish "$PEZ_TARGET_DIR/functions/pez_demo_sample.fish"
        pez uninstall --force local/demo; or exit 16
        functions -q pez_demo_sample; and exit 17
        test (personal) = user; or exit 18
        test (edited) = user; or exit 19
        pez install ./demo; or exit 20
        test (pez_demo_sample) = updated; or exit 21
        printf 'local/demo\n' | pez uninstall --force --stdin; or exit 22
        functions -q pez_demo_sample; and exit 23
        exit 0
    "#,
    );
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(home.join("report.json")).unwrap()).unwrap();
    assert_eq!(report["success"], true);
}

#[test]
#[ignore = "requires fish"]
fn fish_activation_runs_hooks_for_the_requested_plugins() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let config = home.join(".config/fish");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.fish"),
        "echo extra >>$HOME/extra-shell\n",
    )
    .unwrap();
    let target = home.join("fish config\nsecond line");
    for name in ["one", "two"] {
        let conf = home.join("my plugins").join(name).join("conf.d");
        fs::create_dir_all(&conf).unwrap();
        let mut script = format!("set -ga hooks {name}_source\n");
        for phase in ["install", "update", "uninstall"] {
            let event = format!("{name}_{phase}");
            script.push_str(&format!(
                "function on_{event} --on-event {event}\n    set -ga hooks {event}\nend\n"
            ));
        }
        fs::write(conf.join(format!("{name}.fish")), script).unwrap();
    }

    let functions = home.join("my plugins/one/functions");
    fs::create_dir_all(&functions).unwrap();
    fs::write(functions.join("one.fish"), "echo one").unwrap();

    let bin = Path::new(env!("CARGO_BIN_EXE_pez")).parent().unwrap();
    let path = env::join_paths(
        std::iter::once(bin.to_path_buf()).chain(env::split_paths(&env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let check = |command: &str, status: i32, hooks: &str| {
        let output = Command::new("fish")
            .env_clear()
            .env("PATH", &path)
            .env("HOME", home)
            .env("TMPDIR", home)
            .env("PEZ_CONFIG_DIR", home.join("config"))
            .env("PEZ_DATA_DIR", home.join("data"))
            .env("PEZ_TARGET_DIR", &target)
            .current_dir(home)
            .args(["--no-config", "-c"])
            .arg(format!(
                r#"
                command pez activate fish | source
                functions -q pez; or exit 127
                {command} >/dev/null
                set -l result $status
                set -q PEZ_SUPPRESS_EMIT; and exit 125
                set -q PEZ_ACTIVE_FISH_VERSION; and exit 124
                echo $hooks
                exit $result
                "#
            ))
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(status), "{command}\n{stderr}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            hooks,
            "{command}\n{stderr}"
        );
        assert!(!home.join("extra-shell").exists(), "{command} spawned fish");
    };

    let noisy = home.join("my plugins/noisy/conf.d");
    fs::create_dir_all(&noisy).unwrap();
    fs::write(
        noisy.join("noisy.fish"),
        "echo HOOK_OUTPUT\nset -ga hooks noisy\n",
    )
    .unwrap();
    for command in [
        "install --json './my plugins/noisy'",
        "uninstall --json --force local/noisy",
    ] {
        check(
            &format!("pez {command} >out.json; test $status -eq 0"),
            0,
            "noisy",
        );
        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(home.join("out.json")).unwrap()).unwrap();
        assert_eq!(report["success"], true);
    }
    check("pez activate fish --check", 0, "");
    check("command pez activate fish --check", 1, "");
    check(
        "functions -e pez; command pez activate fish | source; pez activate fish --check",
        0,
        "",
    );
    check(
        "set -g __pez_activate_version old; pez activate fish --check",
        1,
        "",
    );
    check(
        "set -g __pez_activate_version old; pez activate fish | source; pez --jobs 2 activate fish --check",
        0,
        "",
    );
    check(
        "pez doctor --format json | string match -q '*current fish wrapper is active*'",
        0,
        "",
    );
    check(
        "set -g __pez_activate_version old; pez doctor --format json | string match -q '*fish wrapper version mismatch*'",
        0,
        "",
    );
    check(
        "pez -vv --jobs=1 install --force './my plugins/one' './my plugins/two'",
        0,
        "one_source one_install two_source two_install",
    );
    check(
        "pez --verbose install './my plugins/one' --jobs 1 --force",
        0,
        "one_source one_install",
    );
    check("pez --jobs 1 upgrade -v local/two", 0, "");
    check("pez --jobs 1 upgrade", 0, "");
    check(
        "test (pez install --help | string collect) = (command pez install --help | string collect)",
        0,
        "",
    );
    check("pez install --locked", 0, "");
    check("pez install --offline", 0, "");
    check("pez install --frozen", 0, "");
    check("pez install --help", 0, "");
    check("pez --help uninstall local/one", 0, "");
    check("pez uninstall --help local/one", 0, "");
    check("pez upgrade local/nonexistent", 1, "");
    check("pez upgrade", 0, "");
    check("pez remove local/one", 2, "");
    check("pez --jobs 0 uninstall local/one", 2, "");
    check("pez uninstall --bad local/one", 2, "");
    check("pez install --prune './my plugins/one'", 2, "");
    let hook = target.join("conf.d/one.fish");
    check(r#"printf 'local/one\n' | pez uninstall --stdin"#, 1, "");
    assert!(hook.exists());
    let function = target.join("functions/one.fish");
    fs::write(&function, "edited").unwrap();
    check(
        r#"printf 'local/one\n' | pez uninstall --force --stdin"#,
        1,
        "",
    );
    assert_eq!(fs::read_to_string(&function).unwrap(), "edited");
    fs::write(&function, "echo one").unwrap();
    let original = fs::read(&hook).unwrap();
    fs::write(&hook, "set -ga hooks edited_hook\n").unwrap();
    check("pez uninstall -f local/one", 1, "");
    check("pez upgrade", 0, "");
    assert_eq!(
        fs::read_to_string(&hook).unwrap(),
        "set -ga hooks edited_hook\n"
    );
    fs::write(&hook, original).unwrap();
    check("pez uninstall --dry-run -f local/one", 0, "");
    check(
        r#"printf 'local/one\n' | pez uninstall --stdin -f --dry-run --format json"#,
        0,
        "",
    );
    assert!(hook.exists());
    check(
        "pez uninstall -f -q local/one",
        0,
        "one_source one_uninstall",
    );
    check(
        "pez install -- './my plugins/one'",
        0,
        "one_source one_install",
    );
    check("printf '' | pez uninstall --stdin --force", 1, "");
    check(
        r#"printf '# selection\nlocal/missing\r\nlocal/one\nlocal/one' | pez uninstall --stdin --force"#,
        1,
        "one_source one_uninstall",
    );
    assert!(!hook.exists() && target.join("conf.d/two.fish").exists());
    check("printf '' | pez install --stdin", 1, "");
    check(
        r#"printf './my plugins/one\n' | pez install --stdin --dry-run --json"#,
        0,
        "",
    );
    check(
        r#"printf './my plugins/one\ninvalid' | pez install --stdin"#,
        1,
        "",
    );
    assert!(!hook.exists());
    check(
        r#"printf '# selection\n./my plugins/one\n' | pez install --stdin"#,
        0,
        "one_source one_install",
    );
    check(
        r#"printf "local/two\nlocal/one" | pez --jobs 1 uninstall --stdin --force"#,
        0,
        "one_source one_uninstall two_source two_uninstall",
    );
    for name in ["one", "two"] {
        assert!(!target.join(format!("conf.d/{name}.fish")).exists());
    }
    let conf = home.join("odd/conf.d");
    fs::create_dir_all(&conf).unwrap();
    fs::write(
        conf.join("foo\nbar.fish"),
        "set -ga hooks sourced\nfunction unrelated --on-event 'foo bar_install'\n set -ga hooks wrong_event\nend\n",
    ).unwrap();
    check("pez install --dry-run ./odd", 0, "");
    assert!(!target.join("conf.d/foo\nbar.fish").exists());
    check("pez --quiet install ./odd", 0, "sourced");

    let remote = home.join("owner/remote");
    let repo = git2::Repository::init(&remote).unwrap();
    repo.set_head("refs/heads/main").unwrap();
    fs::create_dir_all(remote.join("conf.d")).unwrap();
    let commit = |value: &str| {
        let file = Path::new("conf.d/remote.fish");
        let mut script = format!("set -g remote_revision {value}\nset -ga hooks {value}\n");
        for phase in ["install", "update", "uninstall"] {
            script.push_str(&format!(
                "function remote_{phase} --on-event remote_{phase}\n    set -ga hooks {phase}-(count $argv) \"$argv[1]\"\nend\n"
            ));
        }
        fs::write(remote.join(file), script).unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(file).unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let author = git2::Signature::now("tester", "tester@example.com").unwrap();
        let parent = repo.head().ok().map(|head| head.peel_to_commit().unwrap());
        repo.commit(
            Some("HEAD"),
            &author,
            &author,
            value,
            &tree,
            &parent.iter().collect::<Vec<_>>(),
        )
        .unwrap();
    };
    commit("initial");
    let url = url::Url::from_file_path(&remote).unwrap();
    let install = format!("pez install '{url}'");
    check(&install, 0, "initial install-1 owner/remote");
    check(&install, 0, "");
    check(&format!("{install} ./odd"), 0, "sourced");
    check("pez upgrade", 0, "");
    commit("second");
    check("pez upgrade --dry-run --format json", 0, "");
    check("pez plan --json", 0, "");
    check("pez diff --install --conf-d", 0, "");
    check("pez diff --conf-d owner/remote", 0, "");
    assert!(
        fs::read_to_string(target.join("conf.d/remote.fish"))
            .unwrap()
            .contains("initial")
    );
    check("pez upgrade", 0, "second update-1 owner/remote");
    check("pez upgrade owner/remote", 0, "");
    commit("third");
    check(
        "pez upgrade --json owner/remote local/missing >partial.json; test $status -eq 1",
        0,
        "",
    );
    let partial: serde_json::Value =
        serde_json::from_slice(&fs::read(home.join("partial.json")).unwrap()).unwrap();
    assert_eq!(partial["success"], false);
    assert_eq!(partial["summary"]["applied"], 1);
    assert_eq!(partial["summary"]["blocked"], 1);
    check("pez upgrade owner/remote", 0, "");
    commit("fourth");
    check("pez upgrade --no-hooks owner/remote", 0, "");
    assert!(
        fs::read_to_string(target.join("conf.d/remote.fish"))
            .unwrap()
            .contains("fourth")
    );
    check(
        "pez uninstall --force owner/remote",
        0,
        "fourth uninstall-1 owner/remote",
    );
    check(
        r#"printf './my plugins/one\n' | pez --no-hooks install --stdin"#,
        0,
        "",
    );
    check("pez install --no-hooks './my plugins/two'", 0, "");
    check("pez --no-hooks uninstall --force local/one", 0, "");
    check(
        r#"printf 'local/two\n' | pez uninstall --stdin --no-hooks --force"#,
        0,
        "",
    );
    for name in ["one", "two"] {
        assert!(!target.join(format!("conf.d/{name}.fish")).exists());
    }

    let config_path = home.join("config/pez.toml");
    fs::write(
        &config_path,
        format!("plugins = [{{url='{url}', branch='main'}}]\n"),
    )
    .unwrap();
    check("pez install", 0, "fourth install-1 owner/remote@main");
    check("pez upgrade owner/remote", 0, "");
    commit("next");
    check(
        "pez upgrade owner/remote",
        0,
        "next update-1 owner/remote@main",
    );
    fs::write(
        &config_path,
        format!("plugins = [{{url='{url}', tag='changed'}}]\n"),
    )
    .unwrap();
    check(
        r#"printf 'owner/remote\n' | pez uninstall --stdin"#,
        0,
        "next uninstall-1 owner/remote@main",
    );

    let local = home.join("my plugins/$literal (echo oops)/local-test/conf.d");
    fs::create_dir_all(&local).unwrap();
    fs::write(local.join("custom.fish"), "function local_event --on-event custom_install\n set -ga hooks (count $argv) \"$argv[1]\"\nend\n").unwrap();
    check(
        r#"pez install "$HOME/my plugins/\$literal (echo oops)/local-test""#,
        0,
        "1 ~/my plugins/$literal (echo oops)/local-test",
    );

    fs::write(local.join("custom.fish"), "function local_event --on-event custom_update\n set -ga hooks (count $argv) \"$argv[1]\"\nend\n").unwrap();
    check(
        "pez upgrade --include-local --dry-run local/local-test",
        0,
        "",
    );
    check(
        "pez upgrade --include-local local/local-test",
        0,
        "1 ~/my plugins/$literal (echo oops)/local-test",
    );
    check("pez upgrade --include-local local/local-test", 0, "");
    fs::write(
        local.join("custom.fish"),
        "function skipped_update --on-event custom_update\n set -ga hooks unexpected\nend\n",
    )
    .unwrap();
    check(
        "pez upgrade --include-local --no-hooks local/local-test",
        0,
        "",
    );

    let direct = home.join("direct");
    let runtime = direct.join(".config/fish");
    fs::create_dir_all(&runtime).unwrap();
    let mut observers = String::from("set -q remote_revision; or set -g remote_revision absent\n");
    for phase in ["install", "update", "uninstall"] {
        observers.push_str(&format!(
            "function observe_{phase} --on-event remote_{phase}\n    echo {phase} (count $argv) $argv $remote_revision >>$HOME/events\nend\n"
        ));
    }
    fs::write(runtime.join("config.fish"), observers).unwrap();
    let run = |args: &[&str]| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_pez"))
            .env_clear()
            .env("PATH", &path)
            .env("HOME", &direct)
            .env("TMPDIR", &direct)
            .current_dir(&direct)
            .arg("--quiet")
            .args(args)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let start = std::time::Instant::now();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "{args:?} exited with {status}");
                break;
            }
            if start.elapsed() > std::time::Duration::from_secs(30) {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("{args:?} did not finish while emitting fish events");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    run(&["install", url.as_str()]);
    run(&["install", url.as_str()]);
    run(&["upgrade"]);
    commit("fifth");
    run(&["upgrade"]);
    run(&["uninstall", "--force", "owner/remote"]);
    run(&["--no-hooks", "install", url.as_str()]);
    run(&["uninstall", "--no-hooks", "--force", "owner/remote"]);
    assert_eq!(
        fs::read_to_string(direct.join("events")).unwrap(),
        "install 1 owner/remote next\nupdate 1 owner/remote fifth\nuninstall 1 owner/remote absent\n"
    );
}
