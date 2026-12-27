use clap::Parser;
use tracing::Level;
use tracing_subscriber::EnvFilter;

mod cli;
mod cmd;
mod config;
mod copy;
mod fisher;
mod git;
mod lock_file;
mod models;
mod operation_lock;
mod outcome;
mod plan;
mod recovery;
mod resolver;
mod snapshot;
mod utils;

#[cfg(feature = "schema-gen")]
pub mod schema;

#[cfg(test)]
mod tests_support;

static NO_HOOKS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn hooks_disabled() -> bool {
    NO_HOOKS.load(std::sync::atomic::Ordering::Relaxed)
}

pub async fn run() -> anyhow::Result<()> {
    git::retry_limit()?;
    let args = std::env::args_os().collect::<Vec<_>>();
    if git::deadline::is_worker(&args) {
        tracing_subscriber::fmt()
            .with_writer(std::io::stderr)
            .without_time()
            .with_target(false)
            .init();
        return git::deadline::fetch().map_err(|err| {
            if let Some(git) = err.downcast_ref::<git2::Error>() {
                anyhow::anyhow!(
                    "Git mirror transfer failed ({:?}, {:?})",
                    git.class(),
                    git.code()
                )
            } else {
                err
            }
        });
    }
    git::deadline::limit()?;
    for arg in args.iter().skip(1) {
        let arg = arg.to_string_lossy();
        if !git::is_local_source(&arg)
            && (arg.contains("://")
                || arg
                    .split_once('@')
                    .is_some_and(|(prefix, _)| !prefix.contains('/')))
        {
            models::check_remote_url(&arg)?;
        }
    }
    let mut cli = cli::Cli::parse_from(args);
    if let cli::Commands::Install(install) = &mut cli.command
        && install.stdin
    {
        install.plugins = Some(cmd::install::read_targets(std::io::stdin().lock())?);
    }
    NO_HOOKS.store(
        cli.no_hooks
            || matches!(
                cli.command,
                cli::Commands::Dev { .. } | cli::Commands::Sync(_)
            ),
        std::sync::atomic::Ordering::Relaxed,
    );
    let jobs_override = cli.jobs;
    utils::set_cli_jobs_override(jobs_override);
    // Configure console color policy up front (affects console::style rendering)
    let colors_enabled = utils::colors_enabled_for_stderr();
    console::set_colors_enabled(colors_enabled);
    console::set_colors_enabled_stderr(colors_enabled);

    // Configure logging level from -v count, or RUST_LOG if provided
    let level = match cli.verbose {
        0 => Level::INFO,
        1 => Level::INFO,
        _ => Level::DEBUG,
    };
    let filter = if matches!(&cli.command, cli::Commands::Doctor(args) if args.report) {
        "off".to_owned()
    } else if cli.quiet {
        Level::WARN.as_str().to_lowercase()
    } else {
        std::env::var("RUST_LOG").unwrap_or_else(|_| level.as_str().to_lowercase())
    };

    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .compact()
        .with_level(false)
        .with_target(false)
        .without_time()
        .with_env_filter(EnvFilter::new(filter))
        .with_ansi(colors_enabled)
        .init();

    if let cli::Commands::Migrate(args) = &cli.command {
        cmd::migrate::preflight(args)?;
    }
    outcome::track(&cli.command, utils::defer_events(run_locked(&cli.command))).await
}

async fn run_locked(command: &cli::Commands) -> anyhow::Result<()> {
    let _locks = operation_lock::acquire(command)?;
    let backup = snapshot::history::begin(command)?;
    let result = execute(command).await;
    if let Some(backup) = backup
        && let Err(err) = backup.finish(result.is_ok())
    {
        tracing::warn!("Could not finish history. Inspect the incomplete backup: {err:#}");
    }
    result
}

async fn execute(command: &cli::Commands) -> anyhow::Result<()> {
    match command {
        cli::Commands::Rollback { apply, .. } => snapshot::rollback::run(apply.as_deref())?,
        cli::Commands::History { format } => snapshot::history::show(format.is_some())?,
        cli::Commands::Snapshot(command) => snapshot::run(command)?,
        cli::Commands::Init => {
            cmd::init::run()?;
        }
        cli::Commands::Config(cli::ConfigCommand::Validate) => {
            let (config, path) = utils::load_config()?;
            for plugin in config.plugins.iter().flatten() {
                plugin.to_resolved()?;
            }
            println!("Valid configuration at {}", path.display());
        }
        cli::Commands::Lock { command, .. } => cmd::lock::run(command.as_ref())?,
        cli::Commands::Plan { format, json } => {
            cmd::install::plan(if *json {
                Some(cli::ReportFormat::Json)
            } else {
                format.clone()
            })
            .await?;
        }
        cli::Commands::Dev { path, preview } => cmd::install::dev(path, preview).await?,
        cli::Commands::Sync(args) => cmd::install::sync::run(args).await?,
        cli::Commands::Install(args) => {
            cmd::install::run(args).await?;
        }
        cli::Commands::Uninstall(args) => {
            cmd::uninstall::run(args).await?;
        }
        cli::Commands::Diff(args) => cmd::upgrade::diff::run(args).await?,
        cli::Commands::Upgrade(args) => {
            cmd::upgrade::run(args).await?;
        }
        cli::Commands::Status(args) => cmd::status::run(args)?,
        cli::Commands::Outdated { format } => cmd::list::outdated::run(format.as_ref())?,
        cli::Commands::Info { repo, format } => cmd::info::run(repo, format.is_some())?,
        cli::Commands::List(args) => {
            let _ = cmd::list::run(args)?;
        }
        cli::Commands::Pin(args) => cmd::pin::run(args, cmd::pin::Change::Pin)?,
        cli::Commands::Unpin {
            args,
            default_branch,
        } => {
            let change = if *default_branch {
                cmd::pin::Change::DefaultBranch
            } else {
                cmd::pin::Change::Restore
            };
            cmd::pin::run(args, change)?;
        }
        cli::Commands::Prune(args) => {
            cmd::prune::run(args).await?;
        }
        cli::Commands::Doctor(args) if args.fix => cmd::doctor::repair(args).await?,
        cli::Commands::Doctor(args) => {
            let _ = cmd::doctor::run(args)?;
        }
        cli::Commands::Verify(args) => {
            cmd::verify::run(args)?;
        }
        cli::Commands::Migrate(args) => {
            cmd::migrate::run(args).await?;
        }
        cli::Commands::Why(args) => cmd::why::run(args)?,
        cli::Commands::Conflicts(args) => cmd::conflicts::run(args)?,
        cli::Commands::Themes { format } => cmd::files::themes(format.is_some())?,
        cli::Commands::Files(args) => {
            let _ = cmd::files::run(args)?;
        }
        cli::Commands::Activate(args) => match args.shell {
            cli::ShellType::Fish if args.check => cmd::activate::check_fish()?,
            cli::ShellType::Fish => {
                let _ = cmd::activate::run_fish();
            }
        },
        cli::Commands::Completions { shell } => match shell {
            cli::ShellType::Fish => {
                let _ = cmd::completion::generate_fish_completion()?;
            }
        },
    }

    Ok(())
}
