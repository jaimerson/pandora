//! `pandora init`: Claude interviews the user and drafts the devcontainer config,
//! then pandora creates the GitHub repo and leaves a sparse clone behind.
//! `pandora init .` instead has Claude study the project in the current
//! directory and add a devcontainer to it.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

use crate::config::{self, Settings};
use crate::devcontainer;
use crate::git;
use crate::prompt;
use crate::run::{on_path, Cmd};

const INTERVIEW: &str = include_str!("prompts/interview.md");
const SCAN: &str = include_str!("prompts/scan.md");

pub fn run(name: &str, public: bool) -> Result<()> {
    if name == "." {
        if public {
            bail!("`--public` only applies when creating a new repository");
        }
        return here();
    }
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
            // Pre-approving tools does not forbid the others; pandora runs git itself.
            "--disallowedTools=Bash",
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

/// `git status --porcelain` lines, or nothing outside a repository.
fn dirty(dir: &Path) -> Vec<String> {
    Cmd::new("git")
        .current_dir(dir)
        .args(["status", "--porcelain", "--untracked-files=all"])
        .read()
        .map(|o| o.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

/// Changed paths that were not already dirty before and lie outside `.devcontainer/`.
fn stray_changes(before: &[String], after: &[String]) -> Vec<String> {
    after
        .iter()
        .filter(|l| !before.contains(l))
        .filter(|l| {
            let path = l.get(3..).unwrap_or("");
            !(path.starts_with(".devcontainer/") || path == ".devcontainer.json")
        })
        .cloned()
        .collect()
}

fn here() -> Result<()> {
    if on_path("claude").is_none() {
        bail!("`claude` is required for `pandora init`");
    }
    let dir = std::env::current_dir()?;
    if let Ok(found) = devcontainer::locate(&dir) {
        bail!(
            "this project already has a devcontainer config ({})",
            found.file.display()
        );
    }
    let is_repo = dir.join(".git").exists();
    let before = dirty(&dir);

    println!("» Claude will study this project and draft a devcontainer for it");
    let status = Cmd::new("claude")
        .current_dir(&dir)
        .args([
            "--append-system-prompt",
            SCAN,
            "--allowedTools=Read,Glob,Grep,Write,Edit",
            "--disallowedTools=Bash",
        ])
        .arg("Scan this project and set up a devcontainer for it.")
        .live_status()?;
    if !status.success() {
        eprintln!("warning: claude exited with {status}");
    }

    let located = devcontainer::locate(&dir)
        .context("Claude did not write a devcontainer config; nothing was changed")?;
    devcontainer::read(&located.file).context("fix the config and re-run `pandora start`")?;
    println!("» wrote {}", located.hash_root.display());

    let stray = stray_changes(&before, &dirty(&dir));
    if !stray.is_empty() {
        eprintln!(
            "warning: files outside .devcontainer/ changed; review them:\n{}",
            stray.join("\n")
        );
    }

    if !is_repo {
        println!("\nThis directory is not a git repository. pandora sessions clone the");
        println!("project from its `origin` remote, so push it somewhere first.");
        return Ok(());
    }
    // Sessions clone from origin and run the hooks from that clone, so the
    // config must be pushed before `pandora start` can use it.
    let branch = git::current_branch(&dir).unwrap_or_else(|| "HEAD".into());
    let has_origin = git::origin_url(&dir).is_ok();
    let target = if has_origin { " and push it" } else { "" };
    let committed = prompt::require_tty().is_ok()
        && prompt::confirm(
            &format!("commit the devcontainer to `{branch}`{target}?"),
            false,
        )?;
    if committed {
        let g = |args: &[&str]| Cmd::new("git").current_dir(&dir).args(args).live();
        let rel = located
            .hash_root
            .strip_prefix(&dir)
            .unwrap_or(&located.hash_root)
            .to_string_lossy()
            .into_owned();
        g(&["add", "--", &rel])?;
        g(&["commit", "-q", "-m", "Add devcontainer", "--", &rel])?;
        if has_origin {
            if let Err(e) = g(&["push", "-u", "origin", "HEAD"]) {
                eprintln!(
                    "warning: push failed ({e:#}); push it yourself before starting a session"
                );
            }
        }
    }

    println!("\nNext:");
    if !committed {
        println!("  review .devcontainer/, then commit and push it");
        println!("  (sessions clone the project from origin, hooks included)");
    } else if !has_origin {
        println!("  add an `origin` remote and push; sessions clone from it");
    }
    println!("  pandora start <session>\n");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::stray_changes;

    #[test]
    fn only_new_changes_outside_the_config_are_stray() {
        let before = vec![" M app/models/user.rb".to_string()];
        let after = vec![
            " M app/models/user.rb".to_string(),
            "?? .devcontainer/devcontainer.json".to_string(),
            "?? .devcontainer/setup.sh".to_string(),
            " M Gemfile".to_string(),
        ];
        assert_eq!(
            stray_changes(&before, &after),
            vec![" M Gemfile".to_string()]
        );
    }
}
