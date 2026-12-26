use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::{TempDir, tempdir};

const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn fixture(version: u32, files: &str) -> TempDir {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("fish/functions")).unwrap();
    fs::write(
        root.join("fish/config.fish"),
        "pez activate fish | source\n",
    )
    .unwrap();
    let source = root.join("example");
    let source = source.to_str().unwrap();
    fs::write(
        root.join("pez.toml"),
        format!("plugins = [{{path = '{source}'}}]"),
    )
    .unwrap();
    fs::write(
        root.join("pez-lock.toml"),
        format!(
            r#"version = {version}
[[plugins]]
name = "example"
repo = "local/example"
source = "{source}"
commit_sha = "local"
files = [{files}]
"#
        ),
    )
    .unwrap();
    dir
}

fn pez(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pez"))
        .env("PEZ_CONFIG_DIR", root)
        .env("PEZ_DATA_DIR", root.join("data"))
        .env("PEZ_TARGET_DIR", root.join("fish"))
        .env("__fish_config_dir", root.join("fish"))
        .args(args)
        .output()
        .unwrap()
}

fn json(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|err| panic!("{err}: {}", String::from_utf8_lossy(&out.stderr)))
}

fn check_doctor(root: &Path, expected: &str) {
    let normal = pez(root, &["doctor", "--format", "json"]);
    assert!(normal.status.success());
    let strict = pez(root, &["doctor", "--strict", "--format", "json"]);
    assert_eq!(strict.status.success(), expected == "ok");
    let checks = json(&normal);
    assert_eq!(checks, json(&strict));
    let integrity = checks
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "file_integrity")
        .unwrap();
    assert_eq!(integrity["status"], expected);
}

#[test]
fn legacy_files_need_explicit_review_and_recording() {
    let dir = fixture(1, r#"{ dir = "functions", name = "example.fish" }"#);
    let root = dir.path();
    let path = root.join("fish/functions/example.fish");
    fs::write(&path, "abc").unwrap();
    let lock = root.join("pez-lock.toml");
    let original = fs::read(&lock).unwrap();
    let before = pez(root, &["verify", "--format", "json"]);
    assert!(!before.status.success());
    let report = json(&before);
    assert_eq!(report[0]["status"], "unverified");
    assert_eq!(report[0]["repo"], "local/example");
    assert_eq!(report[0]["path"], path.to_str().unwrap());
    check_doctor(root, "warn");
    let verified_paths = || {
        let out = pez(
            root,
            &["files", "--all", "--verified-only", "--format", "json"],
        );
        assert!(out.status.success());
        json(&out)
    };
    assert_eq!(verified_paths(), serde_json::json!([]));
    let all = pez(root, &["files", "--all", "--format", "json"]);
    assert_eq!(json(&all), serde_json::json!([path]));
    assert_eq!(fs::read(&lock).unwrap(), original);

    let record = pez(root, &["verify", "--record-unverified", "--format", "json"]);
    assert!(record.status.success());
    assert_eq!(json(&record)[0]["status"], "recorded");
    assert_eq!(verified_paths(), serde_json::json!([path]));
    let recorded = fs::read_to_string(&lock).unwrap();
    let updated: toml::Value = toml::from_str(&recorded).unwrap();
    assert_eq!(updated["version"].as_integer(), Some(2));
    assert_eq!(
        updated["plugins"][0]["files"][0]["sha256"].as_str(),
        Some(ABC_SHA256)
    );
    let after = pez(root, &["verify", "--record-unverified"]);
    assert!(after.status.success());
    assert!(String::from_utf8_lossy(&after.stdout).starts_with("verified "));
    assert_eq!(fs::read_to_string(&lock).unwrap(), recorded);
    check_doctor(root, "ok");
}

#[test]
fn recording_is_all_or_nothing_and_never_replaces_a_checksum() {
    let dir = fixture(
        2,
        &format!(
            r#"
        {{ dir = "functions", name = "legacy.fish" }},
        {{ dir = "functions", name = "tracked.fish", sha256 = "{ABC_SHA256}" }}"#
        ),
    );
    let root = dir.path();
    let lock = root.join("pez-lock.toml");
    let original = fs::read(&lock).unwrap();
    let tracked = root.join("fish/functions/tracked.fish");
    fs::write(root.join("fish/functions/legacy.fish"), "abc").unwrap();
    for problem in ["missing", "modified"] {
        if problem == "modified" {
            fs::write(&tracked, "local edits").unwrap();
        }
        let report = pez(root, &["verify", "--record-unverified", "--format", "json"]);
        assert!(!report.status.success());
        let rows = json(&report);
        assert_eq!(rows[0]["status"], "unverified");
        assert_eq!(rows[1]["status"], problem);
        assert_eq!(fs::read(&lock).unwrap(), original);
        assert_eq!(tracked.exists(), problem == "modified");
    }
    let plain = pez(root, &["verify"]);
    assert!(!plain.status.success());
    assert!(String::from_utf8_lossy(&plain.stdout).contains("modified"));
    assert_eq!(fs::read_to_string(&tracked).unwrap(), "local edits");
    check_doctor(root, "error");

    fs::write(&tracked, "abc").unwrap();
    let retry = pez(root, &["verify", "--record-unverified", "--format", "json"]);
    assert!(retry.status.success());
    let rows = json(&retry);
    assert_eq!(rows[0]["status"], "recorded");
    assert_eq!(rows[1]["status"], "verified");
    assert!(pez(root, &["verify"]).status.success());
}

#[cfg(unix)]
#[test]
fn recording_rejects_symlinks() {
    let dir = fixture(1, r#"{ dir = "functions", name = "link.fish" }"#);
    let root = dir.path();
    let link = root.join("fish/functions/link.fish");
    std::os::unix::fs::symlink(root.join("pez.toml"), &link).unwrap();
    let lock = root.join("pez-lock.toml");
    let original = fs::read(&lock).unwrap();
    let report = pez(root, &["verify", "--record-unverified", "--format", "json"]);
    assert!(!report.status.success());
    assert_eq!(json(&report)[0]["status"], "unsafe");
    assert_eq!(fs::read(&lock).unwrap(), original);
    assert!(link.is_symlink());
    check_doctor(root, "error");
    let status = pez(root, &["status", "--strict", "--format", "json"]);
    assert!(!status.status.success());
    assert_eq!(json(&status)["plugins"][0]["files"]["unsafe"], 1);
    let report = pez(root, &["doctor", "--format", "json"]);
    assert!(
        json(&report)
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "target_files"
                && c["status"] == "warn"
                && c["details"].as_str().unwrap().contains("unsafe"))
    );
}

#[test]
fn recording_requires_an_existing_valid_lockfile() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let path = root.join("pez-lock.toml");
    for contents in [None, Some("version = 999\nplugins = []\n")] {
        if let Some(data) = contents {
            fs::write(&path, data).unwrap();
        }
        let output = pez(root, &["verify", "--record-unverified", "--format", "json"]);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert_eq!(fs::read_to_string(&path).ok().as_deref(), contents);
    }
}
