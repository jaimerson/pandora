//! Host tmux integration: each session's Claude lives in a window tagged with
//! the `@pandora` user option so it can be found again later.

use anyhow::Result;

use crate::run::Cmd;

const HOME_SESSION: &str = "pandora";
const TAG: &str = "@pandora";

/// Open a window running `command` (a shell line). Inside tmux it goes into the
/// current tmux session; otherwise a `pandora` tmux session is created/attached.
pub fn open(window_name: &str, session_tag: &str, command: &str) -> Result<()> {
    let inside = std::env::var_os("TMUX").is_some_and(|v| !v.is_empty());
    let id = if inside {
        Cmd::new("tmux")
            .args([
                "new-window",
                "-P",
                "-F",
                "#{window_id}",
                "-n",
                window_name,
                command,
            ])
            .read()?
    } else if Cmd::new("tmux")
        .args(["has-session", "-t", HOME_SESSION])
        .succeeds()
    {
        Cmd::new("tmux")
            .args(["new-window", "-d", "-P", "-F", "#{window_id}", "-t"])
            .arg(format!("{HOME_SESSION}:"))
            .args(["-n", window_name, command])
            .read()?
    } else {
        Cmd::new("tmux")
            .args([
                "new-session",
                "-d",
                "-P",
                "-F",
                "#{window_id}",
                "-s",
                HOME_SESSION,
                "-n",
                window_name,
                command,
            ])
            .read()?
    };
    let _ = Cmd::new("tmux")
        .args(["set-option", "-w", "-t", &id, TAG, session_tag])
        .read();
    if !inside {
        Cmd::new("tmux")
            .args(["select-window", "-t", &id])
            .succeeds();
        Cmd::new("tmux")
            .args(["attach-session", "-t", HOME_SESSION])
            .live()?;
    }
    Ok(())
}

/// Window ids running this session's Claude, across all tmux sessions.
pub fn windows_for(session_tag: &str) -> Vec<String> {
    tagged(|t| t == session_tag)
}

/// Every window belonging to the session (Claude plus extra shells).
pub fn all_windows_for(session: &str) -> Vec<String> {
    let prefix = format!("{session}/");
    tagged(|t| t == session || t.starts_with(&prefix))
}

fn tagged(keep: impl Fn(&str) -> bool) -> Vec<String> {
    let fmt = format!("#{{window_id}} #{{{TAG}}}");
    let Ok(out) = Cmd::new("tmux")
        .args(["list-windows", "-a", "-F", &fmt])
        .read()
    else {
        return Vec::new();
    };
    out.lines()
        .filter_map(|l| l.split_once(' '))
        .filter(|(_, tag)| keep(tag))
        .map(|(id, _)| id.to_string())
        .collect()
}

pub fn kill_windows(ids: &[String]) {
    for id in ids {
        let _ = Cmd::new("tmux").args(["kill-window", "-t", id]).read();
    }
}

pub fn send_keys(target: &str, keys: &[&str]) {
    let _ = Cmd::new("tmux")
        .args(["send-keys", "-t", target])
        .args(keys)
        .read();
}

pub fn send_text(target: &str, text: &str) {
    let _ = Cmd::new("tmux")
        .args(["send-keys", "-l", "-t", target, text])
        .read();
}
