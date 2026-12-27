use crate::{cli, lock_file::FileStatus, utils};
use serde_derive::Serialize;

#[derive(Serialize)]
struct FileCheck {
    repo: String,
    path: String,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<String>,
}

pub(crate) fn run(args: &cli::VerifyArgs) -> anyhow::Result<()> {
    let (mut lock, lock_path) = utils::load_lock_file()?;
    lock.index()?;
    let root = utils::load_fish_config_dir()?;
    let mut checks = Vec::new();
    let mut pending = Vec::new();
    let mut failed = false;

    for plugin in &mut lock.plugins {
        for file in &mut plugin.files {
            let result = file.status(&root);
            let status = crate::lock_file::file_status_label(&result);
            let mut details = None;
            match result {
                Ok(FileStatus::Verified) => {}
                Ok(FileStatus::Unverified(hash)) if args.record_unverified => {
                    file.sha256 = Some(hash);
                    pending.push(checks.len());
                }
                Ok(_) => failed = true,
                Err(err) => {
                    failed = true;
                    details = Some(format!("{err:#}"));
                }
            }
            checks.push(FileCheck {
                repo: plugin.repo.as_str(),
                path: file.get_path(&root).display().to_string(),
                status,
                details,
            });
        }
    }

    if !failed && !pending.is_empty() {
        for plugin in &lock.plugins {
            plugin.check_source_digest()?;
        }
        lock.save(&lock_path)?;
        for i in pending {
            checks[i].status = "recorded";
        }
    }

    match args.format {
        Some(cli::ReportFormat::Json) => println!("{}", serde_json::to_string_pretty(&checks)?),
        None => {
            for check in checks {
                println!("{:<10} {} {}", check.status, check.repo, check.path);
                if let Some(details) = check.details {
                    println!("  {details}");
                }
            }
        }
    }
    if failed {
        anyhow::bail!("Installed file verification failed");
    }
    Ok(())
}
