//! `pandora doctor`: a quick readiness report.

use anyhow::Result;

use crate::config::{self, Settings};
use crate::run::{on_path, Cmd};

fn line(ok: bool, what: &str, hint: &str) -> bool {
    if ok {
        println!("  ok    {what}");
    } else {
        println!("  MISS  {what}  — {hint}");
    }
    ok
}

pub fn run() -> Result<()> {
    let mut all = true;
    println!("tools:");
    for (bin, hint) in [
        ("docker", "install Docker"),
        ("devcontainer", "run `pandora setup` to install it"),
        ("git", "install git"),
        ("tmux", "install tmux"),
        ("claude", "needed for `pandora init`"),
        ("gh", "needed for `pandora init` and owner lookup"),
    ] {
        all &= line(on_path(bin).is_some(), bin, hint);
    }

    println!("environment:");
    all &= line(
        Cmd::new("docker")
            .args(["info", "--format", "{{.ServerVersion}}"])
            .succeeds(),
        "docker daemon reachable",
        "start Docker",
    );
    let agent = std::env::var("SSH_AUTH_SOCK")
        .ok()
        .filter(|p| std::path::Path::new(p).exists());
    all &= line(
        agent.is_some() || cfg!(target_os = "macos"),
        "ssh agent (SSH_AUTH_SOCK)",
        "start ssh-agent and ssh-add your key",
    );
    if agent.is_some() {
        let keys = Cmd::new("ssh-add").arg("-l").succeeds();
        all &= line(keys, "ssh agent has keys", "ssh-add ~/.ssh/id_ed25519");
    }
    let token = config::config_dir().join("claude-token").is_file()
        || std::env::var("CLAUDE_CODE_OAUTH_TOKEN").is_ok()
        || std::env::var("ANTHROPIC_API_KEY").is_ok();
    let login = config::home_dir()
        .join(".claude/.credentials.json")
        .is_file();
    all &= line(
        token || login,
        "Claude credentials",
        "run `claude setup-token` and save the token to ~/.config/pandora/claude-token",
    );
    if !token && login {
        println!(
            "  note  only the host login was found; copied logins can expire inside sessions."
        );
        println!("        `claude setup-token` > ~/.config/pandora/claude-token is more reliable.");
    }

    println!(
        "config ({}):",
        config::config_dir().join("config.toml").display()
    );
    let s = Settings::load()?;
    match &s.owner {
        Some(o) => println!("  owner     {o}"),
        None => println!("  owner     (unset, falls back to gh user)"),
    }
    match s.registry() {
        Some(r) => {
            println!("  registry  {r}");
            let host = r.split('/').next().unwrap_or(r);
            let cfg = config::home_dir().join(".docker/config.json");
            let logged = std::fs::read_to_string(cfg)
                .map(|c| c.contains(host))
                .unwrap_or(false);
            all &= line(
                logged,
                &format!("docker login {host}"),
                &format!("echo $TOKEN | docker login {host} -u <user> --password-stdin"),
            );
        }
        None => println!("  registry  (unset, images stay local)"),
    }

    println!(
        "{}",
        if all {
            "\nready."
        } else {
            "\nsome checks failed."
        }
    );
    Ok(())
}
