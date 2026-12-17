//! `pandora setup`: walk through dependencies, configuration and the Claude token.

use anyhow::{Context, Result};
use std::io::Write;
use std::path::Path;

use crate::config::{self, Settings};
use crate::prompt::{ask, confirm, mask, require_tty, secret};
use crate::run::{on_path, sh_quote, Cmd};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Pkg {
    Brew,
    Apt,
    Dnf,
    Pacman,
}

impl Pkg {
    fn detect() -> Option<Pkg> {
        if cfg!(target_os = "macos") && on_path("brew").is_some() {
            return Some(Pkg::Brew);
        }
        [
            ("apt-get", Pkg::Apt),
            ("dnf", Pkg::Dnf),
            ("pacman", Pkg::Pacman),
            ("brew", Pkg::Brew),
        ]
        .into_iter()
        .find(|(bin, _)| on_path(bin).is_some())
        .map(|(_, p)| p)
    }

    /// Shell line installing the given packages.
    fn install_line(self, pkgs: &[&str]) -> String {
        let list = pkgs.join(" ");
        let sudo = if is_root() { "" } else { "sudo " };
        match self {
            Pkg::Brew => format!("brew install {list}"),
            Pkg::Apt => format!("{sudo}apt-get update && {sudo}apt-get install -y {list}"),
            Pkg::Dnf => format!("{sudo}dnf install -y {list}"),
            Pkg::Pacman => format!("{sudo}pacman -S --needed --noconfirm {list}"),
        }
    }
}

fn is_root() -> bool {
    Cmd::new("id")
        .arg("-u")
        .read()
        .map(|u| u == "0")
        .unwrap_or(false)
}

/// Package names differ between distributions.
fn package_names(tool: &str, pm: Pkg) -> Vec<&'static str> {
    match (tool, pm) {
        ("git", _) => vec!["git"],
        ("tmux", _) => vec!["tmux"],
        ("gh", Pkg::Pacman) => vec!["github-cli"],
        ("gh", _) => vec!["gh"],
        ("node", Pkg::Brew) => vec!["node"],
        ("node", _) => vec!["nodejs", "npm"],
        _ => vec![],
    }
}

/// Newest devcontainer CLI release that supports the installed Node major version.
pub fn devcontainer_cli_version(node_major: u32) -> Option<&'static str> {
    match node_major {
        22.. => Some("latest"),
        20 | 21 => Some("0.91.0"),
        16..=19 => Some("0.83.3"),
        _ => None,
    }
}

fn node_major() -> Option<u32> {
    let v = Cmd::new("node").arg("--version").read().ok()?;
    v.trim_start_matches('v').split('.').next()?.parse().ok()
}

/// How to install a missing tool, as a shell line.
fn install_plan(tool: &str, pm: Option<Pkg>) -> Option<String> {
    let mac = cfg!(target_os = "macos");
    match tool {
        "docker" if mac => Some("brew install --cask docker".into()),
        "docker" => Some("curl -fsSL https://get.docker.com | sh".into()),
        "claude" => Some("curl -fsSL https://claude.ai/install.sh | bash".into()),
        "devcontainer" => {
            let v = devcontainer_cli_version(node_major()?)?;
            let prefix = config::home_dir().join(".local");
            let npm = format!(
                "npm install -g --prefix {} @devcontainers/cli@{v}",
                sh_quote(&prefix.to_string_lossy())
            );
            if on_path("npm").is_some() {
                return Some(npm);
            }
            // Some distros ship node without npm.
            let pm = pm?;
            let pkg = if pm == Pkg::Brew { "node" } else { "npm" };
            Some(format!("{} && {npm}", pm.install_line(&[pkg])))
        }
        other => {
            let pm = pm?;
            let pkgs = package_names(other, pm);
            (!pkgs.is_empty()).then(|| pm.install_line(&pkgs))
        }
    }
}

const TOOLS: &[(&str, &str)] = &[
    ("git", "clones and sparse checkouts"),
    ("tmux", "one window per session"),
    ("docker", "runs the session containers"),
    ("node", "needed by the devcontainer CLI"),
    ("devcontainer", "builds and starts devcontainers"),
    ("gh", "`pandora init` and owner lookup"),
    ("claude", "`pandora init` and creating a token"),
];

fn heading(n: usize, title: &str) {
    println!("\n\x1b[1m[{n}/5] {title}\x1b[0m");
}

pub fn run() -> Result<()> {
    require_tty()?;
    println!(
        "pandora setup: checks tools, writes config, and stores your Claude and GitHub tokens."
    );
    tools()?;
    ssh_agent()?;
    let settings = configuration()?;
    claude_token()?;
    github_token()?;
    if settings.registry().is_some() {
        registry_login(&settings)?;
    }
    println!("\n\x1b[1mSummary\x1b[0m");
    crate::doctor::run()
}

fn tools() -> Result<()> {
    heading(1, "Tools");
    let pm = Pkg::detect();
    for (tool, why) in TOOLS {
        if on_path(tool).is_some() {
            println!("  ok    {tool:<13} {why}");
            continue;
        }
        println!("  MISS  {tool:<13} {why}");
        let Some(line) = install_plan(tool, pm) else {
            println!("        no automatic install available here; please install it manually");
            continue;
        };
        println!("        install with: {line}");
        if !confirm("        run it now?", true)? {
            continue;
        }
        let ok = Cmd::new("sh").args(["-c", &line]).live_status()?.success();
        let local_bin = config::home_dir().join(".local/bin");
        let found = on_path(tool).is_some() || local_bin.join(tool).is_file();
        match (ok, found) {
            (true, true) => println!("        installed {tool}"),
            (true, false) => {
                println!("        installed, but `{tool}` is not on PATH yet; open a new shell")
            }
            _ => println!("        install failed; continue manually"),
        }
        if *tool == "devcontainer" && !path_contains(&local_bin) {
            println!("        add {} to your PATH", local_bin.display());
        }
    }
    docker_access()?;
    Ok(())
}

fn path_contains(dir: &Path) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d == dir))
        .unwrap_or(false)
}

fn docker_access() -> Result<()> {
    if on_path("docker").is_none() {
        return Ok(());
    }
    let info = Cmd::new("docker")
        .args(["info", "--format", "{{.ServerVersion}}"])
        .capture()?;
    if info.ok {
        println!("  ok    docker daemon reachable");
        return Ok(());
    }
    if info.stderr.contains("permission denied") && !cfg!(target_os = "macos") {
        println!("  MISS  docker needs sudo for your user");
        let user = std::env::var("USER").unwrap_or_default();
        let line = format!("sudo usermod -aG docker {}", sh_quote(&user));
        println!("        fix with: {line}  (then log out and back in)");
        if confirm("        run it now?", true)? {
            Cmd::new("sh").args(["-c", &line]).live()?;
        }
    } else {
        println!("  MISS  docker daemon not reachable; start Docker and re-run setup");
    }
    Ok(())
}

fn ssh_agent() -> Result<()> {
    heading(2, "SSH agent (used to clone inside sessions)");
    let sock = std::env::var("SSH_AUTH_SOCK")
        .ok()
        .filter(|p| Path::new(p).exists());
    if sock.is_none() && !cfg!(target_os = "macos") {
        println!("  MISS  no agent: SSH_AUTH_SOCK is not set");
        println!(
            "        start one in your shell profile, e.g.  eval \"$(ssh-agent -s)\" && ssh-add"
        );
        return Ok(());
    }
    if Cmd::new("ssh-add").arg("-l").succeeds() {
        println!("  ok    agent has keys loaded");
    } else {
        println!("  MISS  agent has no keys");
        if confirm("        run `ssh-add` now?", true)? {
            let _ = Cmd::new("ssh-add").live_status();
        }
    }
    Ok(())
}

fn configuration() -> Result<Settings> {
    heading(3, "Configuration");
    let path = config::config_dir().join("config.toml");
    let current = Settings::load().unwrap_or_default();
    println!("  file: {}", path.display());

    let guessed_owner = current.owner.clone().or_else(|| {
        Cmd::new("gh")
            .args(["api", "user", "--jq", ".login"])
            .read()
            .ok()
    });
    let owner = ask(
        "  GitHub owner (user or org) for `clone <name>` / `init`",
        guessed_owner.as_deref(),
    )?;
    let default_registry = current
        .registry
        .clone()
        .or_else(|| (!owner.is_empty()).then(|| format!("ghcr.io/{}", owner.to_lowercase())));
    println!(
        "  Image registry caches built images between sessions. Type `none` to keep images local."
    );
    let registry = ask("  Registry", default_registry.as_deref())?;
    let registry = (!registry.is_empty() && registry != "none").then_some(registry);

    let text = render_config(
        (!owner.is_empty()).then_some(owner.as_str()),
        registry.as_deref(),
        current.git_host.as_deref(),
    );
    std::fs::create_dir_all(config::config_dir())?;
    std::fs::write(&path, text)?;
    println!("  saved");
    Settings::load()
}

pub fn render_config(
    owner: Option<&str>,
    registry: Option<&str>,
    git_host: Option<&str>,
) -> String {
    let q = |s: &str| toml::Value::String(s.to_string()).to_string();
    let mut out = String::from("# pandora settings (see `pandora setup`)\n");
    match owner {
        Some(o) => out.push_str(&format!("owner = {}\n", q(o))),
        None => out.push_str("# owner = \"your-github-user\"\n"),
    }
    match registry {
        Some(r) => out.push_str(&format!("registry = {}\n", q(r))),
        None => out.push_str("# registry = \"ghcr.io/your-github-user\"\n"),
    }
    if let Some(h) = git_host {
        out.push_str(&format!("git_host = {}\n", q(h)));
    }
    out
}

fn claude_token() -> Result<()> {
    heading(4, "Claude token");
    let path = config::config_dir().join("claude-token");
    if let Some(existing) = std::fs::read_to_string(&path)
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
    {
        println!("  a token is already saved: {}", mask(&existing));
        if !confirm("  replace it?", false)? {
            return Ok(());
        }
    }
    println!("  Sessions authenticate with a long-lived token from `claude setup-token`.");
    if on_path("claude").is_some() && !confirm("  do you already have a token to paste?", false)? {
        println!("  starting `claude setup-token`; copy the token it prints\n");
        let _ = Cmd::new("claude").arg("setup-token").live_status();
        println!();
    }
    let token = secret("  paste token (hidden): ")?;
    if token.is_empty() {
        println!("  nothing entered; skipped");
        return Ok(());
    }
    if !token.starts_with("sk-ant-")
        && !confirm(
            "  that does not look like a Claude token; save anyway?",
            false,
        )?
    {
        return Ok(());
    }
    save_secret(&path, &token)?;
    println!("  saved {} to {}", mask(&token), path.display());
    Ok(())
}

fn github_token() -> Result<()> {
    heading(5, "GitHub token for sessions");
    let path = config::config_dir().join("gh-token");
    if let Some(existing) = std::fs::read_to_string(&path)
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
    {
        println!("  a token is already saved: {}", mask(&existing));
        if !confirm("  replace it?", false)? {
            return Ok(());
        }
    }
    println!("  `gh` inside sessions uses this token. Without one, pandora reuses your");
    println!("  host `gh` login, which gives every session all of its scopes. A");
    println!("  fine-grained token limited to the repos you work on is safer.");
    if !confirm("  save a dedicated token?", false)? {
        return Ok(());
    }
    let token = secret("  paste token (hidden): ")?;
    if token.is_empty() {
        println!("  nothing entered; skipped");
        return Ok(());
    }
    if !token.starts_with("github_pat_")
        && !token.starts_with("ghp_")
        && !confirm(
            "  that does not look like a GitHub token; save anyway?",
            false,
        )?
    {
        return Ok(());
    }
    save_secret(&path, &token)?;
    println!("  saved {} to {}", mask(&token), path.display());
    Ok(())
}

fn save_secret(path: &Path, value: &str) -> Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    std::fs::create_dir_all(path.parent().context("bad path")?)?;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    // `mode` only applies on creation; tighten an existing file too.
    f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    writeln!(f, "{value}")?;
    Ok(())
}

fn registry_login(settings: &Settings) -> Result<()> {
    let Some(reg) = settings.registry() else {
        return Ok(());
    };
    let host = reg.split('/').next().unwrap_or(reg);
    let docker_cfg = config::home_dir().join(".docker/config.json");
    if std::fs::read_to_string(docker_cfg)
        .map(|c| c.contains(host))
        .unwrap_or(false)
    {
        println!("\n  docker is already logged in to {host}");
        return Ok(());
    }
    if host != "ghcr.io" || on_path("gh").is_none() || on_path("docker").is_none() {
        println!("\n  log in to push images:  docker login {host}");
        return Ok(());
    }
    println!("\n  Pushing to ghcr.io needs a token with the `write:packages` scope.");
    if !confirm(
        "  add that scope to your gh login and log docker in with it?",
        true,
    )? {
        return Ok(());
    }
    Cmd::new("gh")
        .args([
            "auth",
            "refresh",
            "-h",
            "github.com",
            "-s",
            "write:packages",
        ])
        .live()?;
    let token = Cmd::new("gh").args(["auth", "token"]).read()?;
    let user = Cmd::new("gh")
        .args(["api", "user", "--jq", ".login"])
        .read()?;
    Cmd::new("docker")
        .args(["login", "ghcr.io", "-u", &user, "--password-stdin"])
        .stdin_bytes(token.into_bytes())
        .read()
        .context("docker login failed")?;
    println!("  docker logged in to ghcr.io as {user}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_version_follows_node() {
        assert_eq!(devcontainer_cli_version(24), Some("latest"));
        assert_eq!(devcontainer_cli_version(20), Some("0.91.0"));
        assert_eq!(devcontainer_cli_version(18), Some("0.83.3"));
        assert_eq!(devcontainer_cli_version(14), None);
    }

    #[test]
    fn config_round_trips() {
        let text = render_config(Some("octo"), Some("ghcr.io/octo"), None);
        let s: Settings = toml::from_str(&text).unwrap();
        assert_eq!(s.owner.as_deref(), Some("octo"));
        assert_eq!(s.registry.as_deref(), Some("ghcr.io/octo"));
        let empty: Settings = toml::from_str(&render_config(None, None, None)).unwrap();
        assert!(empty.owner.is_none() && empty.registry.is_none());
    }

    #[test]
    fn distro_package_names() {
        assert_eq!(package_names("gh", Pkg::Pacman), vec!["github-cli"]);
        assert!(Pkg::Apt
            .install_line(&["tmux"])
            .contains("apt-get install -y tmux"));
    }

    #[test]
    fn secret_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let p = std::env::temp_dir().join(format!("pandora-secret-{}", std::process::id()));
        save_secret(&p, "x").unwrap();
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::remove_file(p).unwrap();
    }
}
