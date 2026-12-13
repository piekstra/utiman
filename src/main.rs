//! utiman — a local dashboard over your utility-provider CLIs.
//!
//! `utiman` starts a localhost web server, opens the dashboard, and shells
//! out to provider CLIs (fpl, tojfl, lrfl, ...) behind the scenes. It holds
//! no credentials: each CLI manages its own (typically in the OS keychain),
//! and anything interactive (logins) happens in your terminal, not here.

mod anomaly;
mod archive;
mod check;
mod dates;
mod detect;
mod export;
mod extract;
mod install;
mod manifest;
mod pending;
mod profiles;
mod remind;
mod runner;
mod server;
mod snapshots;
mod summary;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "utiman", version, about = "Local utility-account manager")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    /// Port for the dashboard (default 7877).
    #[arg(long, global = true, default_value_t = 7877)]
    port: u16,
    /// Don't open the browser automatically.
    #[arg(long, global = true)]
    no_open: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Start the dashboard (the default when no command is given).
    Serve,
    /// List known providers and whether their CLIs are installed.
    List,
    /// Copy a provider manifest into ~/.config/utiman/providers/.
    Register {
        /// Path to a manifest TOML file.
        file: PathBuf,
    },
    /// Report which bills are due (and how soon). Exit code 2 if anything is
    /// due within --within days or overdue — handy from cron. With --anomalies,
    /// report unusually-high recent bills instead (exit 2 if any are flagged).
    Check {
        /// Days-ahead window for "due soon" (and notifications).
        #[arg(long, default_value_t = 5)]
        within: i64,
        /// Raise a macOS notification for due-soon (or, with --anomalies, unusual) bills.
        #[arg(long)]
        notify: bool,
        /// Emit JSON instead of a text table.
        #[arg(long)]
        json: bool,
        /// Report unusually-high recent bills instead of the due-date table.
        #[arg(long)]
        anomalies: bool,
    },
    /// Update utiman to the latest release from GitHub (like the CLIs it manages).
    SelfUpdate(pk_cli_selfupdate::SelfUpdateArgs),
    /// Which profile of a provider's CLI utiman acts for, for a CLI with profiles
    /// (fpl, xfin, lrfl, tojfl). Until one is set, utiman calls the CLI as before.
    Profile {
        #[command(subcommand)]
        action: ProfileAction,
    },
    /// Manage a daily bill reminder (a macOS launchd agent running `check --notify`).
    Remind {
        #[command(subcommand)]
        action: RemindAction,
    },
}

#[derive(Subcommand)]
enum ProfileAction {
    /// Call the provider's CLI with `--profile <NAME>` from now on.
    Set {
        /// The provider's id (`utiman list`).
        provider: String,
        /// The name of the CLI's profile (`<binary> profiles list`).
        name: String,
    },
    /// Call the provider's CLI as its manifest says again, with no profile.
    Unset { provider: String },
    /// The profile set for each provider whose CLI has profiles.
    List,
}

#[derive(Subcommand)]
enum RemindAction {
    /// Install (or replace) the daily reminder.
    Install {
        /// Time of day to check, HH:MM (24-hour).
        #[arg(long, default_value = "09:00")]
        at: String,
        /// Days-ahead window counted as "due soon".
        #[arg(long, default_value_t = 5)]
        within: i64,
    },
    /// Remove the daily reminder.
    Uninstall,
    /// Show whether a reminder is installed and when it runs.
    Status,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let command = cli.command.unwrap_or(Command::Serve);

    // self-update drives a blocking HTTP client that panics if its internal
    // runtime is dropped inside a tokio context, so run it before (outside)
    // the async runtime. Every other command needs tokio.
    if let Command::SelfUpdate(args) = &command {
        return self_update(args);
    }

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        match command {
            Command::Serve => serve(cli.port, !cli.no_open).await,
            Command::List => list().await,
            Command::Register { file } => register(&file),
            Command::Check {
                within,
                notify,
                json,
                anomalies,
            } => {
                let code = check::run(within, notify, json, anomalies).await?;
                std::process::exit(code);
            }
            Command::Remind { action } => remind_cmd(action),
            Command::Profile { action } => profile_cmd(action),
            Command::SelfUpdate(_) => unreachable!("handled before the runtime"),
        }
    })
}

/// Update the running binary from utiman's GitHub releases, via the family
/// updater — the same mechanism the managed CLIs use for `self-update`.
fn self_update(args: &pk_cli_selfupdate::SelfUpdateArgs) -> Result<()> {
    pk_cli_selfupdate::Updater {
        repo: "piekstra/utiman".into(),
        binary: "utiman".into(),
        target: env!("BUILD_TARGET").into(),
        current: env!("CARGO_PKG_VERSION").into(),
    }
    .run(args, args.json, false)
    .map_err(anyhow::Error::new)
}

async fn serve(port: u16, open_browser: bool) -> Result<()> {
    let app = Arc::new(server::App {
        tasks: Arc::new(install::InstallTasks::default()),
    });
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("cannot bind {addr} (is another utiman running?)"))?;
    let url = format!("http://127.0.0.1:{port}");
    eprintln!("utiman dashboard: {url}");
    if open_browser {
        let _ = open::that(&url);
    }
    axum::serve(listener, server::router(app)).await?;
    Ok(())
}

async fn list() -> Result<()> {
    println!("ID | NAME | KIND | BINARY | INSTALLED | VERSION | SOURCE");
    for p in manifest::load_providers() {
        let d = detect::detect(&p.manifest.binary).await;
        println!(
            "{} | {} | {} | {} | {} | {} | {:?}",
            p.manifest.id,
            p.manifest.name,
            p.manifest.kind,
            p.manifest.binary,
            if d.installed { "yes" } else { "no" },
            d.version.as_deref().unwrap_or("-"),
            p.source,
        );
    }
    Ok(())
}

fn register(file: &PathBuf) -> Result<()> {
    let text =
        std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?;
    let m = manifest::parse_manifest(&text)?;
    let dir = manifest::user_providers_dir();
    std::fs::create_dir_all(&dir)?;
    let dest = dir.join(format!("{}.toml", m.id));
    std::fs::write(&dest, &text)?;
    println!("registered {} -> {}", m.id, dest.display());
    Ok(())
}

fn profile_cmd(action: ProfileAction) -> Result<()> {
    let providers = manifest::load_providers();
    let find = |id: &str| {
        providers
            .iter()
            .find(|p| p.manifest.id == id)
            .map(|p| &p.manifest)
            .with_context(|| format!("no provider {id} (see `utiman list`)"))
    };
    match action {
        ProfileAction::Set { provider, name } => {
            let m = find(&provider)?;
            profiles::set(m, &name)?;
            let flag = m.profile_flag.as_deref().unwrap_or_default();
            println!(
                "{provider}: utiman now calls `{} {flag} {name} ...`.",
                m.binary
            );
        }
        ProfileAction::Unset { provider } => {
            if profiles::unset(&provider)? {
                println!("{provider}: utiman calls the CLI with no profile again.");
            } else {
                println!("{provider}: no profile was set.");
            }
        }
        ProfileAction::List => {
            let set = profiles::load();
            if let Some(e) = set.error() {
                anyhow::bail!("{e}");
            }
            println!("PROVIDER | PROFILE");
            for p in providers
                .iter()
                .filter(|p| p.manifest.profile_flag.is_some())
            {
                let name = set
                    .of(&p.manifest)
                    .ok()
                    .flatten()
                    .map_or("-", |(_, name)| name);
                println!("{} | {name}", p.manifest.id);
            }
            for (id, name, why) in set.stale(&providers) {
                println!("{id} | {name} (stale: {})", why.said());
            }
        }
    }
    Ok(())
}

fn remind_cmd(action: RemindAction) -> Result<()> {
    match action {
        RemindAction::Install { at, within } => {
            let (hour, minute) = remind::parse_time(&at)?;
            remind::install(remind::Reminder {
                hour,
                minute,
                within,
            })?;
            println!(
                "Reminder on — utiman will check daily at {at} and notify about bills due within {within} days."
            );
        }
        RemindAction::Uninstall => {
            remind::uninstall()?;
            println!("Reminder removed.");
        }
        RemindAction::Status => match remind::status() {
            Some(r) => println!(
                "Reminder on — daily at {:02}:{:02}, notifying about bills due within {} days.",
                r.hour, r.minute, r.within
            ),
            None => {
                println!("No reminder installed. Set one with: utiman remind install --at 09:00")
            }
        },
    }
    Ok(())
}
