use crate::{cli::Commands, models::PluginRepo};
use anyhow::Result;
use std::{cell::RefCell, collections::BTreeMap};
use tracing::info;

pub(crate) enum Outcome {
    Applied,
    Unchanged(&'static str),
    Skipped(&'static str),
    Blocked(&'static str),
    Failed(&'static str),
}

type Results = BTreeMap<(String, &'static str), Outcome>;

tokio::task_local! {
    static RESULTS: RefCell<Results>;
}

impl Outcome {
    pub(crate) fn record(self, repo: &PluginRepo, action: &'static str) {
        let _ = RESULTS.try_with(|rows| rows.borrow_mut().insert((repo.as_str(), action), self));
    }
}

#[derive(Default)]
struct Summary {
    applied: usize,
    unchanged: usize,
    skipped: usize,
    blocked: usize,
    failed: usize,
}

fn report(operation: &str, results: Results) {
    let mut counts = Summary::default();
    for ((repo, action), result) in results {
        let (status, reason, count) = match result {
            Outcome::Applied => ("applied", "", &mut counts.applied),
            Outcome::Unchanged(reason) => ("unchanged", reason, &mut counts.unchanged),
            Outcome::Skipped(reason) => ("skipped", reason, &mut counts.skipped),
            Outcome::Blocked(reason) => ("blocked", reason, &mut counts.blocked),
            Outcome::Failed(reason) => ("failed", reason, &mut counts.failed),
        };
        *count += 1;
        info!("{action}  {}  {status}  {reason}", repo.escape_debug());
    }
    info!(
        "{operation} summary: {} applied, {} unchanged, {} skipped, {} blocked, {} failed",
        counts.applied, counts.unchanged, counts.skipped, counts.blocked, counts.failed
    );
}

pub(crate) async fn track(
    command: &Commands,
    operation: impl Future<Output = Result<()>>,
) -> Result<()> {
    let name = match command {
        Commands::Uninstall(args) if !args.preview.dry_run => "uninstall",
        Commands::Prune(args) if !args.preview.dry_run => "prune",
        Commands::Upgrade(args) if !args.preview.dry_run => "upgrade",
        Commands::Install(args) if !args.preview.dry_run => "install",
        _ => return operation.await,
    };
    RESULTS
        .scope(Default::default(), async {
            let result = operation.await;
            report(name, RESULTS.with(|rows| rows.take()));
            result
        })
        .await
}
