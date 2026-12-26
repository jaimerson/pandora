use clap::{Parser, Subcommand};
use std::path::PathBuf;

/// Release builds stamp their version through `PANDORA_BUILD_VERSION`; local
/// builds fall back to the crate version.
pub const VERSION: &str = match option_env!("PANDORA_BUILD_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

/// Run Claude Code inside throwaway devcontainers, one tmux window per session.
#[derive(Debug, Parser)]
#[command(name = "pandora", version = VERSION, about)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Scaffold a new repo with Claude, or `init .` to add a devcontainer to this project.
    Init {
        /// New repository name, or `.` for the project in the current directory.
        name: String,
        /// Create a public GitHub repository (private by default).
        #[arg(long)]
        public: bool,
    },
    /// Sparse-clone a repo, checking out only its devcontainer config.
    Clone {
        /// `name`, `owner/name`, or a git URL.
        repo: String,
        dir: Option<PathBuf>,
    },
    /// Pull the latest devcontainer config into a sparse clone.
    Update,
    /// Start a new session from the devcontainer config in this directory.
    Start {
        session: String,
        /// Branch to use inside the container (default: current host branch).
        #[arg(long)]
        branch: Option<String>,
        /// Build locally but do not push the image to the registry.
        #[arg(long)]
        no_push: bool,
        /// Ignore cached images and build again.
        #[arg(long)]
        rebuild: bool,
    },
    /// Get back into a stopped session (or reopen its Claude window).
    Resume {
        /// Defaults to the most recently active session.
        session: Option<String>,
    },
    /// Open a shell in a running session.
    Shell { session: String },
    /// Stop a session after letting Claude save its context.
    Stop {
        /// Defaults to the most recently active running session (asks first).
        session: Option<String>,
        /// Skip the context save and stop right away.
        #[arg(long)]
        force: bool,
        /// Remove everything afterwards (same as `purge`).
        #[arg(long)]
        prune: bool,
    },
    /// Delete a session's container, workspace volume, network and forwards.
    Purge { session: String },
    /// Show sessions.
    #[command(alias = "ls")]
    List,
    /// Forward host ports to a session.
    Port {
        #[command(subcommand)]
        action: PortAction,
    },
    /// Check that required tools are installed and configured.
    Doctor,
    /// Interactive first-time setup: install tools, write config, store the Claude token.
    Setup,
    /// Add pandora's Claude Code skills to .claude/skills/ in this directory.
    InstallClaudeSkills {
        /// Replace files that differ from this version's, losing local edits.
        #[arg(long)]
        force: bool,
    },
    /// Show disk usage of sessions, workspaces and cached images.
    Stats,
    /// Manage the local image cache.
    Cache {
        #[command(subcommand)]
        action: CacheAction,
    },
    /// Machine-wide maintenance.
    System {
        #[command(subcommand)]
        action: SystemAction,
    },
}

#[derive(Debug, Subcommand)]
pub enum PortAction {
    /// Forward `HOST[:CONTAINER]` from localhost into the session.
    Add { session: String, spec: String },
    /// List forwards.
    #[command(alias = "ls")]
    List { session: Option<String> },
    /// Remove a forward by host port.
    #[command(alias = "rm")]
    Remove { session: String, host_port: u16 },
}

#[derive(Debug, Subcommand)]
pub enum CacheAction {
    /// Remove cached images not used by any session.
    Prune {
        /// Do not ask for confirmation.
        #[arg(short, long)]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum SystemAction {
    /// Delete ALL sessions, workspaces, cached images and pandora state on this machine.
    Prune {
        /// Skip the typed confirmation (dangerous).
        #[arg(long)]
        force: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_prune_commands() {
        let c = Cli::try_parse_from(["pandora", "cache", "prune", "-y"]).unwrap();
        assert!(matches!(
            c.command,
            Command::Cache {
                action: CacheAction::Prune { yes: true }
            }
        ));
        let c = Cli::try_parse_from(["pandora", "system", "prune"]).unwrap();
        assert!(matches!(
            c.command,
            Command::System {
                action: SystemAction::Prune { force: false }
            }
        ));
    }

    #[test]
    fn parses_stop_prune() {
        let c = Cli::try_parse_from(["pandora", "stop", "s1", "--prune"]).unwrap();
        assert!(matches!(
            c.command,
            Command::Stop {
                prune: true,
                force: false,
                ..
            }
        ));
    }

    #[test]
    fn session_is_optional_for_resume_and_stop() {
        let c = Cli::try_parse_from(["pandora", "resume"]).unwrap();
        assert!(matches!(c.command, Command::Resume { session: None }));
        let c = Cli::try_parse_from(["pandora", "stop"]).unwrap();
        assert!(matches!(c.command, Command::Stop { session: None, .. }));
        let c = Cli::try_parse_from(["pandora", "init", "."]).unwrap();
        assert!(matches!(c.command, Command::Init { name, .. } if name == "."));
    }

    #[test]
    fn parses_install_claude_skills() {
        let c = Cli::try_parse_from(["pandora", "install-claude-skills"]).unwrap();
        assert!(matches!(
            c.command,
            Command::InstallClaudeSkills { force: false }
        ));
    }

    #[test]
    fn parses_port_add() {
        let c = Cli::try_parse_from(["pandora", "port", "add", "s1", "3000:80"]).unwrap();
        assert!(matches!(
            c.command,
            Command::Port {
                action: PortAction::Add { .. }
            }
        ));
    }
}
