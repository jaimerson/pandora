mod agent;
mod cli;
mod config;
mod devcontainer;
mod doctor;
mod dotenv;
mod git;
mod handoff;
mod image;
mod init;
mod ports;
mod prompt;
mod run;
mod session;
mod setup;
mod skills;
mod storage;
mod tmux;

use anyhow::{Context, Result};
use clap::Parser;

use cli::{CacheAction, Cli, Command, PortAction, SystemAction};

fn main() {
    restore_sigpipe();
    if let Err(e) = dispatch(Cli::parse()) {
        eprintln!("pandora: {e:#}");
        std::process::exit(1);
    }
}

/// Rust ignores SIGPIPE, which turns `pandora stats | head` into a panic when the
/// reader exits early. Restore the default so pandora just stops quietly, like
/// other command-line tools.
fn restore_sigpipe() {
    // SAFETY: called once at startup before any threads exist; only changes
    // the disposition of SIGPIPE back to the OS default.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

fn dispatch(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Init { name, public } => init::run(&name, public),
        Command::Clone { repo, dir } => {
            let settings = config::Settings::load()?;
            let url = git::resolve_url(&repo, &settings)?;
            let dest = dir.unwrap_or_else(|| git::repo_name(&url).into());
            git::sparse_clone(&url, &dest)?;
            println!("\nNext: cd {} && pandora start <session>", dest.display());
            Ok(())
        }
        Command::Update => git::pull_sparse(&std::env::current_dir()?),
        Command::Start {
            session,
            branch,
            no_push,
            rebuild,
        } => session::start(session::StartOpts {
            session,
            branch,
            push: !no_push,
            rebuild,
        }),
        Command::Resume { session } => {
            let name = match session {
                Some(s) => s,
                None => {
                    let s = session::most_recent(false)?;
                    println!("» most recent session: `{s}`");
                    s
                }
            };
            session::resume(&name)
        }
        Command::Shell { session } => session::shell(&session),
        Command::Stop {
            session,
            force,
            prune,
        } => {
            let name = match session {
                Some(s) => s,
                None => {
                    let s = session::most_recent(true)?;
                    prompt::require_tty()
                        .context("name the session to stop when not at a terminal")?;
                    let what = if prune { "stop and remove" } else { "stop" };
                    if !prompt::confirm(
                        &format!("{what} `{s}`, the most recent running session?"),
                        false,
                    )? {
                        println!("nothing done");
                        return Ok(());
                    }
                    s
                }
            };
            session::stop(&name, force, prune)
        }
        Command::Purge { session } => session::purge(&session),
        Command::List => session::list(),
        Command::Port { action } => match action {
            PortAction::Add { session, spec } => {
                let info = session::find(&session)?;
                if !info.is_some_and(|i| i.running) {
                    anyhow::bail!("`{session}` is not running");
                }
                let (h, c) = ports::parse_spec(&spec)?;
                ports::add(&session, h, c)
            }
            PortAction::List { session } => {
                let all = ports::list(session.as_deref())?;
                if all.is_empty() {
                    println!("no forwards");
                }
                for f in all {
                    println!(
                        "{:<20} localhost:{:<6} → {:<6} {}",
                        f.session, f.host, f.target, f.state
                    );
                }
                Ok(())
            }
            PortAction::Remove { session, host_port } => ports::remove(&session, host_port),
        },
        Command::Doctor => doctor::run(),
        Command::Setup => setup::run(),
        Command::InstallClaudeSkills { force } => skills::install(force),
        Command::Stats => storage::stats(),
        Command::Cache {
            action: CacheAction::Prune { yes },
        } => storage::cache_prune(yes),
        Command::System {
            action: SystemAction::Prune { force },
        } => storage::system_prune(force),
    }
}
