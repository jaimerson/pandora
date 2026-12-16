//! `pandora init`: Claude interviews the user and drafts the devcontainer config,
//! then pandora creates the GitHub repo and leaves a sparse clone behind.

use anyhow::{bail, Context, Result};
use std::path::PathBuf;

use crate::config::{self, Settings};
use crate::devcontainer;
use crate::git;
use crate::run::{on_path, Cmd};

const INTERVIEW: &str = include_str!("prompts/interview.md");

pub fn run(name: &str, public: bool) -> Result<()> {
    if name.is_empty() || name.contains('/') || name.starts_with('.') {
        bail!("`{name}` is not a valid repository name");
    }
    for bin in ["claude", "gh", "git"] {
        if on_path(bin).is_none() {
            bail!("`{bin}` is required for `pandora init`");
        }
    }
    let dest = std::env::current_dir()?.join(name);
    if dest.exists() {
        bail!("{} already exists", dest.display());
    }
    let settings = Settings::load()?;
    let owner = settings.resolve_owner()?;

    let draft: PathBuf = config::state_dir().join("init").join(name);
    std::fs::create_dir_all(&draft)?;
    println!("» drafting in {}", draft.display());

    let kickoff = format!(
        "I want to create a new project called `{name}`. Let's figure out its devcontainer setup."
    );
    let status = Cmd::new("claude")
        .current_dir(&draft)
        .args([
            "--append-system-prompt",
            INTERVIEW,
            "--allowedTools=Read,Write,Edit",
        ])
        .arg(kickoff)
        .live_status()?;
    if !status.success() {
        eprintln!("warning: claude exited with {status}");
    }

    let located = devcontainer::locate(&draft).with_context(|| {
        format!(
            "Claude did not write a devcontainer config; the draft is kept in {}",
            draft.display()
        )
    })?;
    devcontainer::read(&located.file)
        .with_context(|| format!("fix the config in {} and re-run", draft.display()))?;

    println!("» creating {owner}/{name} on GitHub");
    let g = |args: &[&str]| Cmd::new("git").current_dir(&draft).args(args).live();
    if !draft.join(".git").exists() {
        g(&["init", "-q", "-b", "main"])?;
    }
    g(&["add", "-A"])?;
    g(&["commit", "-q", "-m", "Initial devcontainer setup"])?;
    Cmd::new("gh")
        .current_dir(&draft)
        .args(["repo", "create", &format!("{owner}/{name}")])
        .arg(if public { "--public" } else { "--private" })
        .args(["--source", ".", "--remote", "origin", "--push"])
        .live()
        .context("gh repo create failed")?;

    let url = format!("git@{}:{owner}/{name}.git", settings.host());
    git::sparse_clone(&url, &dest)?;
    let _ = std::fs::remove_dir_all(&draft);

    println!("\nAll set. Next:\n\n  cd {name} && pandora start <session>\n");
    Ok(())
}
