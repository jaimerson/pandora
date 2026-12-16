//! User settings: `~/.config/pandora/config.toml`, overridable by env vars.

use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::PathBuf;

use crate::run::Cmd;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// GitHub user/org used for `pandora clone <name>` and `pandora init`.
    pub owner: Option<String>,
    /// Image registry prefix, e.g. `ghcr.io/alice`. Unset = local images only.
    pub registry: Option<String>,
    /// Git host for shorthand repo names.
    pub git_host: Option<String>,
}

impl Settings {
    pub fn load() -> Result<Self> {
        let file = config_dir().join("config.toml");
        let mut s: Settings = if file.is_file() {
            let raw = std::fs::read_to_string(&file)?;
            toml::from_str(&raw).with_context(|| format!("bad config in {}", file.display()))?
        } else {
            Settings::default()
        };
        if let Some(v) = env_nonempty("PANDORA_OWNER") {
            s.owner = Some(v);
        }
        if let Some(v) = env_nonempty("PANDORA_REGISTRY") {
            s.registry = Some(v);
        }
        if let Some(v) = env_nonempty("PANDORA_GIT_HOST") {
            s.git_host = Some(v);
        }
        Ok(s)
    }

    pub fn host(&self) -> &str {
        self.git_host.as_deref().unwrap_or("github.com")
    }

    pub fn registry(&self) -> Option<&str> {
        self.registry
            .as_deref()
            .map(|r| r.trim().trim_end_matches('/'))
            .filter(|r| !r.is_empty() && !r.eq_ignore_ascii_case("none"))
    }

    /// Configured owner, falling back to the logged-in `gh` user.
    pub fn resolve_owner(&self) -> Result<String> {
        if let Some(o) = &self.owner {
            return Ok(o.clone());
        }
        Cmd::new("gh")
            .args(["api", "user", "--jq", ".login"])
            .read()
            .context("no `owner` configured and `gh api user` did not work; set owner in ~/.config/pandora/config.toml or PANDORA_OWNER")
    }
}

fn env_nonempty(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.trim().is_empty())
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => home().join(fallback),
    }
}

pub fn config_dir() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config").join("pandora")
}

/// Where per-session scratch files live (override configs, init drafts).
pub fn state_dir() -> PathBuf {
    xdg("XDG_STATE_HOME", ".local/state").join("pandora")
}

pub fn home_dir() -> PathBuf {
    home()
}
