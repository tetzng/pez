use anyhow::{Context, Result, ensure};
use std::{
    ffi::OsString,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const WORKER: &str = "--internal-fetch-mirror";
const SOURCE: &str = "PEZ_INTERNAL_MIRROR_SOURCE";
const DIRECTORY: &str = "incoming.git";

pub(crate) fn limit() -> Result<Option<Duration>> {
    match std::env::var("PEZ_GIT_DEADLINE_SECONDS") {
        Err(std::env::VarError::NotPresent) => return Ok(None),
        Ok(raw) => raw.parse::<u32>().ok().filter(|n| *n > 0),
        Err(_) => None,
    }
    .map(|n| Some(Duration::from_secs(n.into())))
    .context("PEZ_GIT_DEADLINE_SECONDS must be a positive whole number of seconds up to 4294967295")
}

pub(crate) fn is_worker(args: &[OsString]) -> bool {
    args.len() == 2 && args[1] == WORKER && std::env::var_os(SOURCE).is_some()
}

pub(crate) fn fetch() -> Result<()> {
    let url = std::env::var(SOURCE)?;
    crate::models::check_remote_url(&url)?;
    std::fs::create_dir(DIRECTORY)?;
    let repo = git2::Repository::init_bare(DIRECTORY)?;
    let remote = super::retry_transfer(super::retry_limit()?, || {
        let mut remote = repo.remote_anonymous(&url)?;
        let mut options = super::setup_fetch_options(super::setup_remote_callbacks());
        remote.fetch(
            &["+refs/heads/*:refs/heads/*", "+refs/tags/*:refs/tags/*"],
            Some(&mut options),
            None,
        )?;
        Ok(remote)
    })?;
    let head = remote
        .default_branch()
        .context("Cannot determine remote HEAD for the temporary mirror")?;
    let branch = head.as_str()?;
    ensure!(
        branch.starts_with("refs/heads/"),
        "Remote HEAD does not name a branch"
    );
    repo.set_head(branch)?;
    Ok(())
}

pub(super) struct Mirror {
    _temp: tempfile::TempDir,
    pub(super) url: url::Url,
}

pub(super) fn download(source: &str) -> Result<Option<Mirror>> {
    let limit = limit()?;
    let transport = super::auth::transport(source)?;
    if limit.is_none() && transport.is_none() {
        return Ok(None);
    }
    crate::models::check_remote_url(source)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix("pez-transfer-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let temp = builder.tempdir()?;
    let url = url::Url::from_directory_path(temp.path().join(DIRECTORY))
        .map_err(|_| anyhow::anyhow!("Cannot locate temporary Git directory"))?;
    let start = Instant::now();
    let mut command = if let Some(mut git) = transport {
        git.arg(DIRECTORY);
        git
    } else {
        let mut worker = Command::new(std::env::current_exe()?);
        worker
            .arg(WORKER)
            .env(SOURCE, source)
            .env("TOKIO_WORKER_THREADS", "1");
        worker
    };
    let mut worker = command
        .current_dir(temp.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .context("Cannot start Git transfer")?;
    if let Some(limit) = limit {
        wait(worker, start, limit)?;
    } else {
        ensure!(
            worker.wait()?.success(),
            "System Git transfer failed. Check access with Git"
        );
    }
    Ok(Some(Mirror { _temp: temp, url }))
}

fn wait(mut worker: Child, start: Instant, limit: Duration) -> Result<()> {
    loop {
        match worker.try_wait() {
            Ok(Some(status)) => {
                ensure!(status.success(), "Git transfer failed");
                return Ok(());
            }
            Ok(None) if start.elapsed() < limit => {
                let remaining = limit.saturating_sub(start.elapsed());
                std::thread::sleep(remaining.min(Duration::from_millis(20)));
            }
            result => {
                let _ = worker.kill();
                worker.wait().context("Cannot reap Git transfer")?;
                result?;
                anyhow::bail!("Git transfer exceeded the deadline of {limit:?}");
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn deadline_stops_a_blocked_worker() -> Result<()> {
        let child = Command::new("sleep").arg("30").spawn()?;
        let err = wait(child, Instant::now(), Duration::from_millis(20)).unwrap_err();
        assert!(err.to_string().contains("deadline"));
        Ok(())
    }
}
