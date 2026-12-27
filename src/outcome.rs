use crate::{cli::Commands, models::PluginRepo};
use anyhow::Result;
use serde_derive::Serialize;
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

struct Batch {
    json: bool,
    rows: RefCell<Results>,
}

tokio::task_local! {
    static BATCH: Batch;
}

pub(crate) fn json_requested() -> bool {
    BATCH.try_with(|batch| batch.json).unwrap_or(false)
}

impl Outcome {
    pub(crate) fn record(self, repo: &PluginRepo, action: &'static str) {
        let _ = BATCH.try_with(|batch| {
            batch
                .rows
                .borrow_mut()
                .insert((repo.as_str(), action), self)
        });
    }
}

#[derive(Default, Serialize)]
struct Summary {
    applied: usize,
    unchanged: usize,
    skipped: usize,
    blocked: usize,
    failed: usize,
}

#[derive(Serialize)]
struct Item {
    repo: String,
    action: &'static str,
    status: &'static str,
    reason: Option<&'static str>,
}

#[derive(Serialize)]
struct Report {
    operation: &'static str,
    success: bool,
    summary: Summary,
    results: Vec<Item>,
}

fn report(operation: &'static str, results: Results, success: bool) -> Result<()> {
    let mut counts = Summary::default();
    let mut items = Vec::new();
    for ((repo, action), result) in results {
        let (status, reason, count) = match result {
            Outcome::Applied => ("applied", "", &mut counts.applied),
            Outcome::Unchanged(reason) => ("unchanged", reason, &mut counts.unchanged),
            Outcome::Skipped(reason) => ("skipped", reason, &mut counts.skipped),
            Outcome::Blocked(reason) => ("blocked", reason, &mut counts.blocked),
            Outcome::Failed(reason) => ("failed", reason, &mut counts.failed),
        };
        *count += 1;
        if json_requested() {
            items.push(Item {
                repo,
                action,
                status,
                reason: (!reason.is_empty()).then_some(reason),
            });
        } else {
            info!("{action}  {}  {status}  {reason}", repo.escape_debug());
        }
    }
    if json_requested() {
        let report = Report {
            operation,
            success,
            summary: counts,
            results: items,
        };
        println!("{}", serde_json::to_string(&report)?);
        return Ok(());
    }
    info!(
        "{operation} summary: {} applied, {} unchanged, {} skipped, {} blocked, {} failed",
        counts.applied, counts.unchanged, counts.skipped, counts.blocked, counts.failed
    );
    Ok(())
}

pub(crate) async fn track(
    command: &Commands,
    operation: impl Future<Output = Result<()>>,
) -> Result<()> {
    let (name, args) = match command {
        Commands::Uninstall(args) => ("uninstall", &args.preview),
        Commands::Prune(args) => ("prune", &args.preview),
        Commands::Upgrade(args) => ("upgrade", &args.preview),
        Commands::Install(args) => ("install", &args.preview),
        Commands::Dev { preview, .. } => ("install", preview),
        _ => return operation.await,
    };
    if args.dry_run {
        return operation.await;
    }
    let batch = Batch {
        json: args.json,
        rows: Default::default(),
    };
    BATCH
        .scope(batch, async {
            let result = if args.json
                && !crate::hooks_disabled()
                && matches!(command, Commands::Install(_) | Commands::Upgrade(_))
                && std::env::var("PEZ_SUPPRESS_EMIT").as_deref() == Ok("fish-v1")
            {
                Err(anyhow::anyhow!(
                    "Reload the fish wrapper with 'pez activate fish | source' before using --json"
                ))
            } else {
                operation.await
            };
            report(name, BATCH.with(|batch| batch.rows.take()), result.is_ok())?;
            result
        })
        .await
}
