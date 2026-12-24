use std::{env, fs, path::Path, process::Command};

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
    check(
        "pez --jobs 1 upgrade -v local/two",
        0,
        "two_source two_update",
    );
    check(
        "pez --jobs 1 upgrade",
        0,
        "one_source one_update two_source two_update",
    );
    check("pez install --locked", 0, "");
    check("pez install --offline", 0, "");
    check("pez install --frozen", 0, "");
    check("pez install --help", 0, "");
    check("pez --help uninstall local/one", 0, "");
    check("pez uninstall --help local/one", 0, "");
    check("pez remove local/one", 2, "");
    check("pez --jobs 0 uninstall local/one", 2, "");
    check("pez uninstall --bad local/one", 2, "");
    check("pez install --prune './my plugins/one'", 2, "");
    let hook = target.join("conf.d/one.fish");
    let original = fs::read(&hook).unwrap();
    fs::write(&hook, "set -ga hooks edited_hook\n").unwrap();
    check("pez uninstall -f local/one", 1, "");
    check("pez upgrade", 0, "two_source two_update");
    assert_eq!(
        fs::read_to_string(&hook).unwrap(),
        "set -ga hooks edited_hook\n"
    );
    fs::write(&hook, original).unwrap();
    check("pez uninstall -f local/one", 0, "one_source one_uninstall");
    check(
        "pez install -- './my plugins/one'",
        0,
        "one_source one_install",
    );
    check("pez upgrade local/nonexistent", 1, "");
    check("printf '' | pez uninstall --stdin --force", 1, "");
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
    check("pez install ./odd", 0, "sourced");
}
