//! Session lifecycle. Docker labels are the only state: the session container
//! carries `pandora.session=<name>`, its port sidecars `pandora.forward-of=<name>`.

use anyhow::{bail, Context, Result};
use serde_json::json;
use std::path::{Path, PathBuf};

use crate::config::{self, Settings};
use crate::devcontainer::{self, container_name, network_name, volume_name, OverrideInput};
use crate::run::{sh_join, sh_quote, Cmd};
use crate::{agent, dotenv, git, handoff, image, ports, tmux};

pub const RESUME_PROMPT: &str = "We are resuming after a pause. Read .pandora/HANDOFF.md (if present) and your memory, then give me a short summary of where we left off and what comes next.";

pub fn check_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 48
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if !ok {
        bail!("session names use lowercase letters, digits, '-' and '_' (got `{name}`)");
    }
    Ok(())
}

pub fn id_label(session: &str) -> String {
    format!("pandora.session={session}")
}

#[derive(Debug, Clone)]
pub struct Info {
    pub id: String,
    pub running: bool,
    pub workdir: String,
    pub host_dir: String,
}

/// The main container of a session, if any.
pub fn find(session: &str) -> Result<Option<Info>> {
    let out = Cmd::new("docker")
        .args([
            "ps",
            "-a",
            "--filter",
            &format!("label={}", id_label(session)),
        ])
        .args(["--filter", "label=pandora.workdir"])
        .args([
            "--format",
            r#"{{.ID}}	{{.State}}	{{.Label "pandora.workdir"}}	{{.Label "pandora.hostdir"}}"#,
        ])
        .read()?;
    Ok(out.lines().next().and_then(|l| {
        let f: Vec<&str> = l.split('\t').collect();
        (f.len() == 4).then(|| Info {
            id: f[0].into(),
            running: f[1] == "running",
            workdir: f[2].into(),
            host_dir: f[3].into(),
        })
    }))
}

/// One row of session activity, as read from `docker inspect`.
#[derive(Debug, Clone, PartialEq)]
pub struct Activity {
    pub session: String,
    pub running: bool,
    /// Latest of the container's start and stop times (RFC 3339, UTC).
    pub last: String,
}

/// The session with the newest activity, optionally only among running ones.
pub fn pick_recent(rows: &[Activity], running_only: bool) -> Option<String> {
    rows.iter()
        .filter(|a| a.running || !running_only)
        .max_by(|a, b| a.last.cmp(&b.last))
        .map(|a| a.session.clone())
}

fn activity() -> Result<Vec<Activity>> {
    let ids = Cmd::new("docker")
        .args(["ps", "-aq", "--filter", "label=pandora.workdir"])
        .read()?;
    let ids: Vec<&str> = ids.split_whitespace().collect();
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let out = Cmd::new("docker")
        .args([
            "inspect",
            "--format",
            r#"{{index .Config.Labels "pandora.session"}}	{{.State.Running}}	{{.State.StartedAt}}	{{.State.FinishedAt}}"#,
        ])
        .args(&ids)
        .read()?;
    Ok(out
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (f.len() == 4 && !f[0].is_empty()).then(|| Activity {
                session: f[0].into(),
                running: f[1] == "true",
                last: std::cmp::max(f[2], f[3]).into(),
            })
        })
        .collect())
}

/// Resolve an omitted session name to the most recently active session.
pub fn most_recent(running_only: bool) -> Result<String> {
    pick_recent(&activity()?, running_only).with_context(|| {
        if running_only {
            "no running sessions (see `pandora list`)"
        } else {
            "no sessions (see `pandora list`)"
        }
    })
}

fn require(session: &str) -> Result<Info> {
    find(session)?.with_context(|| format!("no session named `{session}` (see `pandora list`)"))
}

/// `devcontainer exec` against the session, so remoteUser/remoteEnv apply.
pub fn dc_exec(session: &str) -> Cmd {
    Cmd::new("devcontainer").args(["exec", "--id-label", &id_label(session)])
}

pub fn dc_sh(session: &str, script: &str) -> Cmd {
    dc_exec(session).args(["sh", "-c", script])
}

fn override_path(session: &str) -> PathBuf {
    config::state_dir()
        .join("sessions")
        .join(session)
        .join("override.json")
}

/// The session's symlink to the host's agent, which is what gets mounted.
fn agent_link(session: &str) -> PathBuf {
    override_path(session).with_file_name("ssh-agent.sock")
}

/// Before a stopped session starts: make whatever it mounts as its agent socket
/// exist, and point it at the agent that is live now.
fn refresh_agent(session: &str, container: &str) -> Result<()> {
    // macOS mounts a fixed path inside Docker's VM; there is nothing to refresh.
    if cfg!(target_os = "macos") {
        return Ok(());
    }
    // The container's own record: `override.json` is ignored once it exists.
    let format = format!(
        r#"{{{{range .HostConfig.Mounts}}}}{{{{if eq .Target "{}"}}}}{{{{.Source}}}}{{{{end}}}}{{{{end}}}}"#,
        devcontainer::AGENT_IN_CONTAINER
    );
    let out = Cmd::new("docker")
        .args(["inspect", "--format", &format, container])
        .read()?;
    let mounted = out.trim();
    if mounted.is_empty() {
        return Ok(());
    }
    let agent = ssh_agent_source();
    if agent.is_none() {
        eprintln!("warning: no ssh agent found (SSH_AUTH_SOCK); git over ssh may not work inside the session");
    }
    let mounted = Path::new(mounted);
    agent::prepare(
        mounted,
        agent.as_deref().map(Path::new),
        mounted == agent_link(session),
    )
}

pub struct StartOpts {
    pub session: String,
    pub branch: Option<String>,
    pub push: bool,
    pub rebuild: bool,
}

pub fn start(o: StartOpts) -> Result<()> {
    check_name(&o.session)?;
    let cwd = std::env::current_dir()?;
    devcontainer::locate(&cwd)?;

    if find(&o.session)?.is_some() {
        bail!(
            "session `{0}` already exists; use `pandora resume {0}` or `pandora purge {0}`",
            o.session
        );
    }

    // The image comes from the config here, the code from a fresh clone of
    // origin: make sure the two agree before building anything.
    let wanted = o.branch.clone().or_else(|| git::current_branch(&cwd));
    match git::sync_config(&cwd, wanted.as_deref()) {
        git::ConfigSync::Current => {}
        git::ConfigSync::Updated(r) => {
            println!("» updated the devcontainer config here to match {r}")
        }
        git::ConfigSync::Differs(r) => eprintln!(
            "warning: the devcontainer config here differs from {r}, which the session will clone.\n\
             The image is built from this directory, so it may not match the code: a hook may need a tool the image lacks.\n\
             To fix it, run `pandora update` (or `git pull`) here, or push your local config changes, then start again."
        ),
        git::ConfigSync::Unknown(why) => {
            eprintln!("warning: could not check the devcontainer config against origin: {why}")
        }
    }
    let located = devcontainer::locate(&cwd)?;
    let original = devcontainer::read(&located.file)?;

    let url = git::to_ssh(&git::origin_url(&cwd)?);
    let repo = git::repo_name(&url);
    let branch = o.branch.clone().or_else(|| git::current_branch(&cwd));
    let workdir = format!("/workspaces/{repo}");

    let settings = Settings::load()?;
    let tag = image::tag_from_workspace(settings.registry(), &repo, &located)?;
    image::ensure(&image::Ensure {
        workspace: &cwd,
        located: &located,
        tag: &tag,
        push: o.push,
        rebuild: o.rebuild,
        remote: settings.registry().is_some(),
    })?;

    let agent = ssh_agent_source();
    if agent.is_none() {
        eprintln!("warning: no ssh agent found (SSH_AUTH_SOCK); cloning private repos will fail");
    }
    let ov = override_path(&o.session);
    std::fs::create_dir_all(ov.parent().expect("has parent"))?;
    // Mount a link, not the socket itself, so `resume` can follow a new agent.
    let agent = match agent {
        Some(sock) if !cfg!(target_os = "macos") => {
            let link = agent_link(&o.session);
            agent::prepare(&link, Some(Path::new(&sock)), true)?;
            Some(link.to_string_lossy().into_owned())
        }
        other => other,
    };
    let host_dir = cwd.to_string_lossy().into_owned();
    let cfg = devcontainer::make_override(
        &original,
        &OverrideInput {
            image: &tag,
            session: &o.session,
            workdir: &workdir,
            repo_url: &url,
            host_dir: &host_dir,
            ssh_agent: agent.as_deref(),
        },
    );
    std::fs::write(&ov, serde_json::to_vec_pretty(&cfg)?)?;

    let net = network_name(&o.session);
    if !Cmd::new("docker")
        .args(["network", "inspect", &net])
        .succeeds()
    {
        Cmd::new("docker")
            .args(["network", "create", &net])
            .read()?;
    }

    println!("» starting container");
    up(&o.session, &cwd, &ov, true, &[])?;
    let ctr = container_name(&o.session);
    let who = whoami(&o.session)?;

    // The workspace volume is created root-owned; hand it to the remote user.
    Cmd::new("docker")
        .args([
            "exec",
            "-u",
            "0",
            &ctr,
            "chown",
            &format!("{}:{}", who.uid, who.gid),
            &workdir,
        ])
        .read()?;

    println!("» cloning {url} inside the container");
    let mut script = String::from("set -e\nmkdir -p ~/.ssh && chmod 700 ~/.ssh\n");
    let identity = git::identity(&cwd);
    if identity.is_empty() {
        eprintln!("warning: no git user.name/user.email on the host; commits inside will fail until you set them");
    }
    script.push_str(&git::identity_script(&identity));
    if let Some(h) = git::host_of(&url) {
        script.push_str(&format!(
            "ssh-keyscan -t ed25519,ecdsa,rsa {} >> ~/.ssh/known_hosts 2>/dev/null || true\n",
            sh_quote(&h)
        ));
    }
    script.push_str(&format!(
        "cd {}\ngit clone {} .\n",
        sh_quote(&workdir),
        sh_quote(&url)
    ));
    if let Some(b) = &branch {
        let b = sh_quote(b);
        script.push_str(&format!(
            "git switch {b} 2>/dev/null || git switch -c {b}\n"
        ));
    }
    dc_sh(&o.session, &script)
        .live()
        .context("cloning inside the container failed")?;

    install_credentials(&ctr, &who, &workdir)?;
    let vars = project_env(&cwd);
    install_dotenv(&ctr, &who, &vars)?;
    pin_claude(&ctr);

    println!("» running lifecycle hooks");
    let hooks = Cmd::new("devcontainer")
        .args(["run-user-commands", "--workspace-folder"])
        .arg(&cwd)
        .arg("--override-config")
        .arg(&ov)
        .args(["--id-label", &id_label(&o.session)])
        .args(dotenv::remote_env_args(&vars))
        .live();
    if let Err(e) = hooks {
        eprintln!("warning: a lifecycle hook failed: {e:#}");
    }

    for p in devcontainer::forward_ports(&original) {
        match ports::add_auto(&o.session, p) {
            Ok(h) if h != p => println!("  (host port {p} was taken, so {p} is on localhost:{h})"),
            Ok(_) => {}
            Err(e) => eprintln!("warning: skipping forwardPorts {p}: {e:#}"),
        }
    }

    tmux::open(
        &o.session,
        &o.session,
        &claude_line(&o.session, &workdir, &[]),
    )?;
    println!("» session `{}` is up", o.session);
    Ok(())
}

/// `env` reaches the lifecycle hooks that `up` runs.
fn up(
    session: &str,
    host_dir: &Path,
    ov: &Path,
    skip_hooks: bool,
    env: &[(String, String)],
) -> Result<()> {
    let mut c = Cmd::new("devcontainer")
        .args(["up", "--workspace-folder"])
        .arg(host_dir)
        .arg("--override-config")
        .arg(ov)
        .args(["--id-label", &id_label(session)])
        .args(dotenv::remote_env_args(env));
    if skip_hooks {
        c = c.arg("--skip-post-create");
    }
    // The CLI prints a JSON result on stdout; keep the terminal tidy.
    let out = c.capture()?;
    if !out.ok {
        bail!("devcontainer up failed:\n{}{}", out.stdout, out.stderr);
    }
    Ok(())
}

fn ssh_agent_source() -> Option<String> {
    if cfg!(target_os = "macos") {
        return Some("/run/host-services/ssh-auth.sock".into());
    }
    std::env::var("SSH_AUTH_SOCK")
        .ok()
        .filter(|p| Path::new(p).exists())
}

pub struct Who {
    pub uid: String,
    pub gid: String,
    pub home: String,
}

pub fn whoami(session: &str) -> Result<Who> {
    let out = dc_sh(
        session,
        r#"printf '%s\n%s\n%s\n' "$(id -u)" "$(id -g)" "$HOME""#,
    )
    .read()?;
    let mut it = out.lines().map(str::trim).filter(|l| !l.is_empty()).rev();
    // The CLI may print banner lines first; our three values are the last three.
    let home = it
        .next()
        .context("could not read container user")?
        .to_string();
    let gid = it
        .next()
        .context("could not read container user")?
        .to_string();
    let uid = it
        .next()
        .context("could not read container user")?
        .to_string();
    Ok(Who { uid, gid, home })
}

/// Write a file as the container user via stdin (keeps secrets off argv).
fn put_file(ctr: &str, who: &Who, path: &str, data: &[u8], only_if_missing: bool) -> Result<()> {
    let guard = if only_if_missing {
        r#"[ -e "$1" ] && exit 0; "#
    } else {
        ""
    };
    let script = format!(r#"{guard}mkdir -p "$(dirname "$1")" && umask 077 && cat > "$1""#);
    Cmd::new("docker")
        .args([
            "exec",
            "-i",
            "-u",
            &format!("{}:{}", who.uid, who.gid),
            "-e",
            &format!("HOME={}", who.home),
        ])
        .args([ctr, "sh", "-c", &script, "sh", path])
        .stdin_bytes(data.to_vec())
        .read()
        .map(|_| ())
}

fn install_credentials(ctr: &str, who: &Who, workdir: &str) -> Result<()> {
    let mut have_auth = false;
    let mut env = String::new();
    // Preferred: a long-lived token from `claude setup-token`.
    let token_file = config::config_dir().join("claude-token");
    let file_token = std::fs::read_to_string(&token_file)
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    let env_token = std::env::var("CLAUDE_CODE_OAUTH_TOKEN")
        .ok()
        .filter(|t| !t.is_empty());
    if let Some(t) = env_token.or(file_token) {
        env.push_str(&format!(
            "export CLAUDE_CODE_OAUTH_TOKEN={}\n",
            sh_quote(&t)
        ));
        have_auth = true;
    }
    if let Some(k) = std::env::var("ANTHROPIC_API_KEY")
        .ok()
        .filter(|k| !k.is_empty())
    {
        env.push_str(&format!("export ANTHROPIC_API_KEY={}\n", sh_quote(&k)));
        have_auth = true;
    }
    // Fallback: the host login, reduced to the Claude entry only.
    if !have_auth {
        if let Some(c) = host_claude_login()? {
            put_file(
                ctr,
                who,
                &format!("{}/.claude/.credentials.json", who.home),
                &c,
                false,
            )?;
            have_auth = true;
        }
    }
    match github_token() {
        Some(t) => env.push_str(&format!("export GH_TOKEN={}\n", sh_quote(&t))),
        None => eprintln!("warning: no GitHub token (no ~/.config/pandora/gh-token and no host `gh` login); `gh` inside will be logged out"),
    }
    if !env.is_empty() {
        put_file(
            ctr,
            who,
            &format!("{}/.config/pandora/env", who.home),
            env.as_bytes(),
            false,
        )?;
    }
    if !have_auth {
        eprintln!("warning: no Claude credentials found on the host; you will need to log in inside the session");
    }
    let state = json!({
        "hasCompletedOnboarding": true,
        "bypassPermissionsModeAccepted": true,
        "projects": { workdir: { "hasTrustDialogAccepted": true } }
    });
    put_file(
        ctr,
        who,
        &format!("{}/.claude.json", who.home),
        &serde_json::to_vec(&state)?,
        true,
    )?;
    Ok(())
}

/// Token for `gh` inside sessions: the dedicated file wins, otherwise the
/// host's own `gh` login is reused.
fn github_token() -> Option<String> {
    let path = config::config_dir().join("gh-token");
    std::fs::read_to_string(path)
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .or_else(|| {
            Cmd::new("gh")
                .args(["auth", "token"])
                .read()
                .ok()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
        })
}

fn host_claude_login() -> Result<Option<Vec<u8>>> {
    let path = config::home_dir().join(".claude").join(".credentials.json");
    let Ok(raw) = std::fs::read(&path) else {
        return Ok(None);
    };
    let v: serde_json::Value =
        serde_json::from_slice(&raw).context("unreadable ~/.claude/.credentials.json")?;
    Ok(v.get("claudeAiOauth")
        .map(|o| serde_json::to_vec(&json!({ "claudeAiOauth": o })))
        .transpose()?)
}

/// Shell run as root that points `/usr/local/bin/claude` at the real binary.
/// Node version managers resolve `claude` through a switchable symlink (nvm's
/// `current`); when work inside the session switches Node, `claude` vanishes
/// from PATH. The link sits later on PATH, so it only acts as a fallback.
const PIN_CLAUDE: &str = r#"link=/usr/local/bin/claude
[ -e "$link" ] && [ ! -L "$link" ] && exit 0
c=$(command -v claude 2>/dev/null)
[ "$c" = "$link" ] && [ -e "$link" ] && exit 0
[ -n "$c" ] || c=$(ls -1 /usr/local/share/nvm/versions/node/*/bin/claude 2>/dev/null | tail -n 1)
[ -n "$c" ] || exit 0
ln -sfn "$(readlink -f "$c")" "$link""#;

/// Best effort: a failure only means the PATH lookup stays as it was.
pub fn pin_claude(ctr: &str) {
    if let Err(e) = Cmd::new("docker")
        .args(["exec", "-u", "0", ctr, "sh", "-c", PIN_CLAUDE])
        .read()
    {
        eprintln!("warning: could not pin the claude binary: {e:#}");
    }
}

/// Where the project's `.env` variables are written inside the container.
const DOTENV_FILE: &str = ".config/pandora/dotenv";

/// Shell that loads the session's variables: the project's `.env` first, then
/// pandora's tokens, so a `.env` entry cannot shadow them.
pub const LOAD_ENV: &str = r#"for f in "$HOME/.config/pandora/dotenv" "$HOME/.config/pandora/env"; do if [ -f "$f" ]; then . "$f"; fi; done; "#;

/// Variables from the project's `.env` on the host, with any problems reported.
fn project_env(host_dir: &Path) -> Vec<(String, String)> {
    let Some(parsed) = dotenv::load(host_dir) else {
        return Vec::new();
    };
    for p in &parsed.problems {
        eprintln!("warning: {}: {p} (skipped)", dotenv::FILE);
    }
    let n = parsed.vars.len();
    println!(
        "» loading {n} variable{} from {}",
        if n == 1 { "" } else { "s" },
        dotenv::FILE
    );
    parsed.vars
}

/// Write (or, with no variables, remove) the session's copy of `.env`.
fn install_dotenv(ctr: &str, who: &Who, vars: &[(String, String)]) -> Result<()> {
    let path = format!("{}/{DOTENV_FILE}", who.home);
    if vars.is_empty() {
        return Cmd::new("docker")
            .args([
                "exec",
                "-u",
                &format!("{}:{}", who.uid, who.gid),
                ctr,
                "rm",
                "-f",
                &path,
            ])
            .read()
            .map(|_| ());
    }
    put_file(ctr, who, &path, dotenv::render(vars).as_bytes(), false)
}

/// The shell line a tmux window runs to talk to Claude in the session.
pub fn claude_line(session: &str, workdir: &str, extra: &[&str]) -> String {
    let mut first = vec!["claude", "--dangerously-skip-permissions"];
    first.extend_from_slice(extra);
    let mut inner = format!("cd {} || exit 1; {LOAD_ENV}", sh_quote(workdir));
    if extra.is_empty() {
        inner.push_str(&format!("exec {}", sh_join(&first)));
    } else {
        // e.g. `--continue` fails when there is no earlier conversation; fall back to a fresh one.
        inner.push_str(&format!(
            "{} || exec claude --dangerously-skip-permissions",
            sh_join(&first)
        ));
    }
    window_line(session, &inner)
}

/// Shell line for a tmux window that runs `inner` inside the session. The CLI is
/// referenced by absolute path because the tmux server's PATH may differ from
/// ours, and on failure the window waits so the error stays readable.
pub fn window_line(session: &str, inner: &str) -> String {
    let bin = crate::run::on_path("devcontainer")
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "devcontainer".into());
    let id = id_label(session);
    let cmd = sh_join(&[
        bin.as_str(),
        "exec",
        "--id-label",
        id.as_str(),
        "sh",
        "-c",
        inner,
    ]);
    format!("{cmd} || {{ st=$?; echo; echo \"[pandora] exited with status $st - press Enter to close\"; read _; }}")
}

/// The last `n` lines of `text` worth reading, for quoting long tool output:
/// blank lines and JavaScript stack frames are dropped.
fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with("at ")
        })
        .collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

pub fn resume(session: &str) -> Result<()> {
    let info = require(session)?;
    // Re-read the project's `.env` on every resume so edits take effect. When
    // the project directory is gone, the session keeps the copy it has.
    let host = PathBuf::from(&info.host_dir);
    let vars = host.is_dir().then(|| project_env(&host));
    if !info.running {
        // Every window of a stopped session is a leftover whose exec has ended.
        tmux::kill_windows(&tmux::all_windows_for(session));
        println!("» starting `{session}`");
        if let Err(e) = refresh_agent(session, &info.id) {
            eprintln!("warning: could not refresh the ssh agent mount: {e:#}");
        }
        let ov = override_path(session);
        if ov.is_file() && host.is_dir() {
            let env = vars.as_deref().unwrap_or_default();
            if let Err(e) = up(session, &host, &ov, false, env) {
                // A failing postStart hook fails `up` after the container is
                // already running. The session is still usable, so finish the
                // resume rather than leave it half done.
                if !require(session)?.running {
                    return Err(e);
                }
                eprintln!(
                    "warning: a lifecycle hook (postStartCommand or similar) failed; continuing anyway.\n{}\n\
                     note: a session keeps the image it was created with. If the project's .devcontainer changed since \
                     (for example, to add a service), its hooks may need tools this image lacks; start a new session to get the new image.",
                    last_lines(&format!("{e:#}"), 15)
                );
            }
        } else {
            Cmd::new("docker").args(["start", &info.id]).read()?;
        }
        ports::restore(session);
    }
    if let Some(vars) = &vars {
        let refreshed =
            whoami(session).and_then(|who| install_dotenv(&container_name(session), &who, vars));
        if let Err(e) = refreshed {
            eprintln!(
                "warning: could not update the session's {}: {e:#}",
                dotenv::FILE
            );
        }
    }
    pin_claude(&container_name(session));
    let open = tmux::windows_for(session);
    if !open.is_empty() {
        if !handoff::claude_pids(session).is_empty() {
            let w = &open[0];
            println!("» `{session}` already has a tmux window ({w})");
            Cmd::new("tmux").args(["select-window", "-t", w]).succeeds();
            return Ok(());
        }
        // Claude is gone, so these windows are only showing its exit status.
        println!("» closing {} dead window(s) of `{session}`", open.len());
        tmux::kill_windows(&open);
    }
    tmux::open(
        session,
        session,
        &claude_line(session, &info.workdir, &["--continue", RESUME_PROMPT]),
    )
}

pub fn shell(session: &str) -> Result<()> {
    let info = require(session)?;
    if !info.running {
        bail!("`{session}` is stopped; run `pandora resume {session}` first");
    }
    let inner = format!(
        "cd {} || exit 1; {LOAD_ENV}command -v bash >/dev/null && exec bash -l; exec sh -l",
        sh_quote(&info.workdir)
    );
    let line = window_line(session, &inner);
    tmux::open(&format!("{session}-sh"), &format!("{session}/shell"), &line)
}

pub fn stop(session: &str, force: bool, prune: bool) -> Result<()> {
    let info = require(session)?;
    if info.running && !force && !prune {
        handoff::save(session, &info.workdir)?;
    }
    if prune {
        return purge(session);
    }
    println!("» stopping `{session}`");
    ports::release(session);
    Cmd::new("docker").args(["stop", &info.id]).read()?;
    println!("» stopped; bring it back with `pandora resume {session}`");
    Ok(())
}

pub fn purge(session: &str) -> Result<()> {
    check_name(session)?;
    if let Some(info) = find(session)? {
        if info.running {
            if let Some(w) = handoff::unsaved_work(session, &info.workdir) {
                eprintln!("warning: discarding work that is not pushed:\n{w}");
            }
        }
    }
    for w in tmux::all_windows_for(session) {
        let _ = Cmd::new("tmux").args(["kill-window", "-t", &w]).read();
    }
    let ids = Cmd::new("docker")
        .args([
            "ps",
            "-aq",
            "--filter",
            &format!("label={}", id_label(session)),
        ])
        .read()?;
    let mut ids: Vec<String> = ids.lines().map(str::to_string).collect();
    // `devcontainer up` derives a per-container `vsc-…-uid` image; drop it with the session.
    let derived: Vec<String> = ids
        .iter()
        .filter_map(|id| {
            Cmd::new("docker")
                .args(["inspect", "-f", "{{.Config.Image}}", id])
                .read()
                .ok()
        })
        .filter(|img| img.starts_with("vsc-") && img.contains("-uid"))
        .collect();
    ids.extend(ports::ids(session));
    if !ids.is_empty() {
        Cmd::new("docker").args(["rm", "-f"]).args(&ids).read()?;
    }
    for img in derived {
        // Fails harmlessly if another container still uses it.
        let _ = Cmd::new("docker").args(["rmi", &img]).capture();
    }
    let _ = Cmd::new("docker")
        .args(["volume", "rm", &volume_name(session)])
        .capture();
    let _ = Cmd::new("docker")
        .args(["network", "rm", &network_name(session)])
        .capture();
    if let Some(dir) = override_path(session).parent() {
        let _ = std::fs::remove_dir_all(dir);
    }
    println!("» purged `{session}`");
    Ok(())
}

pub fn list() -> Result<()> {
    let out = Cmd::new("docker")
        .args(["ps", "-a", "--filter", "label=pandora.workdir"])
        .args([
            "--format",
            r#"{{.Label "pandora.session"}}	{{.State}}	{{.Label "pandora.repo"}}"#,
        ])
        .read()?;
    if out.trim().is_empty() {
        println!("no sessions");
        return Ok(());
    }
    let fwd = ports::list(None).unwrap_or_default();
    println!("{:<20} {:<10} {:<45} PORTS", "SESSION", "STATE", "REPO");
    for l in out.lines() {
        let f: Vec<&str> = l.split('\t').collect();
        if f.len() != 3 {
            continue;
        }
        let p: Vec<String> = fwd
            .iter()
            .filter(|x| x.session == f[0])
            .map(|x| format!("{}→{}", x.host, x.target))
            .collect();
        println!("{:<20} {:<10} {:<45} {}", f[0], f[1], f[2], p.join(","));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{pick_recent, Activity};

    fn row(session: &str, running: bool, last: &str) -> Activity {
        Activity {
            session: session.into(),
            running,
            last: last.into(),
        }
    }

    #[test]
    fn last_lines_skips_blanks_and_keeps_the_end() {
        assert_eq!(super::last_lines("a\n\nb\n c\n\n", 2), "b\n c");
        assert_eq!(
            super::last_lines("Error: boom\n    at Q (cli.js:1:2)\n    at async R\n", 3),
            "Error: boom"
        );
        assert_eq!(super::last_lines("only", 5), "only");
    }

    #[test]
    fn picks_the_newest_session() {
        let rows = [
            row("old", true, "2026-12-01T10:00:00Z"),
            row("new", false, "2026-12-19T09:30:00Z"),
            row("mid", true, "2026-12-10T08:00:00Z"),
        ];
        assert_eq!(pick_recent(&rows, false).as_deref(), Some("new"));
        assert_eq!(pick_recent(&rows, true).as_deref(), Some("mid"));
        assert_eq!(pick_recent(&rows[..1], true).as_deref(), Some("old"));
        assert_eq!(
            pick_recent(&[row("x", false, "2026-01-01T00:00:00Z")], true),
            None
        );
        assert_eq!(pick_recent(&[], false), None);
    }

    use super::*;

    #[test]
    fn names() {
        assert!(check_name("feat-1").is_ok());
        assert!(check_name("Feat").is_err());
        assert!(check_name("-x").is_err());
        assert!(check_name("").is_err());
    }

    #[test]
    fn claude_line_quotes_prompt() {
        let l = claude_line("s1", "/workspaces/app", &["--continue", "it's time"]);
        assert!(l.contains("exec --id-label pandora.session=s1 sh -c "));
        assert!(l.contains("--continue"));
        assert!(l.contains("|| exec claude"));
    }
}
