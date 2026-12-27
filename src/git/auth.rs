use anyhow::{Context, Result, ensure};
use std::process::{Command, Stdio};

fn protocol(source: &str, host: &str) -> Option<&'static str> {
    for (prefix, separator, transport) in [
        ("https://", '/', "https"),
        ("ssh://git@", '/', "ssh"),
        ("git@", ':', "ssh"),
    ] {
        if let Some((remote, path)) = source
            .strip_prefix(prefix)
            .and_then(|s| s.split_once(separator))
            && remote.eq_ignore_ascii_case(host)
            && !path.is_empty()
        {
            return Some(transport);
        }
    }
    None
}

pub(super) fn transport(source: &str) -> Result<Option<Command>> {
    let Some(host) = std::env::var_os("PEZ_GIT_AUTH_HOST") else {
        return Ok(None);
    };
    let host = host.to_str().context("Expected a single Git hostname")?;
    ensure!(
        !host.starts_with('-') && crate::models::validate_host_segment(host).is_ok(),
        "PEZ_GIT_AUTH_HOST must be one hostname without a scheme, path or port"
    );
    let Some(protocol) = protocol(source, host) else {
        return Ok(None);
    };
    crate::models::check_remote_url(source)?;
    let mut git = Command::new("git");
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        git.env_remove(key);
    }
    const SSH: &str = "ssh -oBatchMode=yes -oStrictHostKeyChecking=yes -oForwardAgent=no -oClearAllForwardings=yes";
    git.args([
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "http.followRedirects=false",
        "clone",
        "--bare",
        "--no-local",
        "--template=",
        "--quiet",
        "--",
        source,
    ])
    .env("GIT_ALLOW_PROTOCOL", protocol)
    .env("GIT_TERMINAL_PROMPT", "0")
    .env("GIT_SSH_COMMAND", SSH)
    .env("GIT_SSH_VARIANT", "ssh")
    .stderr(Stdio::null());
    Ok(Some(git))
}

#[cfg(test)]
mod tests {
    use super::protocol;

    #[test]
    fn only_the_requested_host_and_supported_transports_use_system_git() {
        let host = "forge.test";
        for source in [
            "http://forge.test/o/r",
            "https://other.forge.test/o/r",
            "https://forge.test.invalid/o/r",
            "https://forge.test@other.test/o/r",
            "https://forge.test:8443/o/r",
            "git@other.test:o/r",
            "ssh://other@forge.test/o/r",
            "file:///forge.test/o/r",
        ] {
            assert_eq!(protocol(source, host), None, "{source}");
        }
        assert_eq!(protocol("https://FORGE.test/o/r", host), Some("https"));
        assert_eq!(protocol("ssh://git@forge.test/o/r", host), Some("ssh"));
        assert_eq!(protocol("git@forge.test:o/r", host), Some("ssh"));
    }
}
