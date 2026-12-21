//! Safe stop: end the interactive Claude cleanly, then let it write down its
//! context so `pandora resume` can pick up the thread.

use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{bail, Result};

use crate::devcontainer::container_name;
use crate::run::{sh_quote, Cmd, Watched};
use crate::session::dc_sh;
use crate::tmux;

const HANDOFF_PROMPT: &str = include_str!("prompts/handoff.md");
const HANDOFF_TIMEOUT: Duration = Duration::from_secs(300);
const HEARTBEAT: Duration = Duration::from_secs(15);

/// Ends a context save still running in the container. Killing the local exec
/// client does not reach it. The needle is split so this script never matches.
const END_HANDOFF: &str = r#"needle="--continue -p --dangerously""-skip-permissions"
for p in /proc/[0-9]*; do
  c=$(tr '\0' ' ' < "$p/cmdline" 2>/dev/null) || continue
  case "$c" in *"$needle"*) kill -INT "${p#/proc/}" 2>/dev/null ;; esac
done"#;

fn end_handoff(session: &str) {
    let _ = Cmd::new("docker")
        .args([
            "exec",
            "-u",
            "0",
            &container_name(session),
            "sh",
            "-c",
            END_HANDOFF,
        ])
        .capture();
}

/// Lists PIDs of interactive Claude processes. The needle is split in two so this
/// script's own command line never matches it.
const FIND_CLAUDE: &str = r#"needle="claude --dangerously""-skip-permissions"
for p in /proc/[0-9]*; do
  c=$(tr '\0' ' ' < "$p/cmdline" 2>/dev/null) || continue
  case "$c" in *"$needle"*) case "$c" in *" -p "*|*" --print "*) ;; *) echo "${p#/proc/}" ;; esac ;; esac
done"#;

pub fn claude_pids(session: &str) -> Vec<String> {
    Cmd::new("docker")
        .args([
            "exec",
            "-u",
            "0",
            &container_name(session),
            "sh",
            "-c",
            FIND_CLAUDE,
        ])
        .read()
        .map(|o| o.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

fn signal(session: &str, sig: &str, pids: &[String]) {
    let _ = Cmd::new("docker")
        .args(["exec", "-u", "0", &container_name(session), "kill", sig])
        .args(pids)
        .capture();
}

fn wait_gone(session: &str, limit: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if claude_pids(session).is_empty() {
            return true;
        }
        sleep(Duration::from_millis(500));
    }
    claude_pids(session).is_empty()
}

fn end_interactive(session: &str) {
    let pids = claude_pids(session);
    if pids.is_empty() {
        return;
    }
    println!("» asking Claude to exit");
    for w in tmux::windows_for(session) {
        tmux::send_keys(&w, &["Escape"]);
        sleep(Duration::from_millis(400));
        tmux::send_text(&w, "/exit");
        sleep(Duration::from_millis(300));
        tmux::send_keys(&w, &["Enter"]);
    }
    if wait_gone(session, Duration::from_secs(10)) {
        return;
    }
    println!("  still running; interrupting");
    for _ in 0..2 {
        signal(session, "-INT", &pids);
        sleep(Duration::from_millis(600));
    }
    if !wait_gone(session, Duration::from_secs(3)) {
        signal(session, "-TERM", &pids);
        wait_gone(session, Duration::from_secs(3));
    }
}

/// Best effort: problems become warnings so stopping proceeds. The one error is
/// a Ctrl-C, which cancels the stop and leaves the session running.
pub fn save(session: &str, workdir: &str) -> Result<()> {
    end_interactive(session);
    crate::session::pin_claude(&container_name(session));

    let prep = format!(
        "cd {w} || exit 1; mkdir -p .pandora; ex=.git/info/exclude; \
         [ -d .git ] && {{ grep -qxF '.pandora/' \"$ex\" 2>/dev/null || echo '.pandora/' >> \"$ex\"; }}; \
         if [ -f \"$HOME/.config/pandora/env\" ]; then . \"$HOME/.config/pandora/env\"; fi; \
         exec claude --continue -p --dangerously-skip-permissions {p}",
        w = sh_quote(workdir),
        p = sh_quote(HANDOFF_PROMPT),
    );
    println!(
        "» saving session context (up to {}s; Ctrl-C cancels the stop)",
        HANDOFF_TIMEOUT.as_secs()
    );
    let run = dc_sh(session, &prep).watched(HANDOFF_TIMEOUT, HEARTBEAT, |gone| {
        println!("  … still saving ({}s)", gone.as_secs());
    });
    match run {
        Ok(Watched::Exited(st)) if st.success() => {}
        Ok(Watched::Exited(st)) => eprintln!("warning: context save exited with {st}"),
        Ok(Watched::TimedOut) => eprintln!("warning: context save timed out"),
        Ok(Watched::Interrupted) => {
            end_handoff(session);
            bail!(
                "stop cancelled; `{session}` is still running. \
                 `pandora resume {session}` reopens Claude, `pandora stop {session} --force` stops without saving"
            );
        }
        Err(e) => eprintln!("warning: context save failed: {e:#}"),
    }

    if let Some(w) = unsaved_work(session, workdir) {
        eprintln!("note: the session has uncommitted or unpushed work (kept in the stopped container):\n{w}");
    }
    Ok(())
}

/// Uncommitted changes or commits not on any remote, if any.
pub fn unsaved_work(session: &str, workdir: &str) -> Option<String> {
    let script = format!(
        "cd {} 2>/dev/null || exit 0; git status --porcelain 2>/dev/null | grep -v '^?? .pandora/' | head -n 10; \
         git log --oneline --branches --not --remotes 2>/dev/null | head -n 10",
        sh_quote(workdir)
    );
    let out = dc_sh(session, &script).read().ok()?;
    let out = out.trim();
    (!out.is_empty()).then(|| out.to_string())
}
