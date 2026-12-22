//! Host-side git: sparse clones holding only the devcontainer config, and URL helpers.

use anyhow::{bail, Context, Result};
use std::path::Path;

use crate::config::Settings;
use crate::run::{sh_quote, Cmd};

/// Paths kept by the sparse checkout (non-cone mode, gitignore syntax): the
/// devcontainer config, plus `.env.example` as a template for the `.env`
/// that pandora loads into sessions.
const SPARSE_PATTERNS: &[&str] = &["/.devcontainer/", "/.devcontainer.json", "/.env.example"];

/// Turn `name`, `owner/name` or a full URL into a cloneable SSH URL.
pub fn resolve_url(spec: &str, settings: &Settings) -> Result<String> {
    let spec = spec.trim();
    if spec.is_empty() {
        bail!("empty repository name");
    }
    if spec.contains("://") || spec.starts_with("git@") {
        return Ok(to_ssh(spec));
    }
    let path = if spec.contains('/') {
        spec.to_string()
    } else {
        format!("{}/{}", settings.resolve_owner()?, spec)
    };
    Ok(format!(
        "git@{}:{}.git",
        settings.host(),
        path.trim_end_matches(".git")
    ))
}

/// Rewrite `https://host/owner/repo` to `git@host:owner/repo.git` so the
/// forwarded SSH agent can authenticate. Other forms are returned unchanged.
pub fn to_ssh(url: &str) -> String {
    let rest = match url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    {
        Some(r) => r,
        None => return url.to_string(),
    };
    let rest = rest.split_once('@').map(|(_, r)| r).unwrap_or(rest);
    match rest.split_once('/') {
        Some((host, path)) if !path.is_empty() => {
            let path = path.trim_end_matches('/').trim_end_matches(".git");
            format!("git@{host}:{path}.git")
        }
        _ => url.to_string(),
    }
}

/// Host part of an SSH or URL-style remote, used for `ssh-keyscan`.
pub fn host_of(url: &str) -> Option<String> {
    if let Some(rest) = url.split_once("://").map(|(_, r)| r) {
        let rest = rest.split_once('@').map(|(_, r)| r).unwrap_or(rest);
        let host = rest.split(['/', ':']).next()?;
        return Some(host.to_string()).filter(|h| !h.is_empty());
    }
    let rest = url.split_once('@').map(|(_, r)| r).unwrap_or(url);
    rest.split_once(':').map(|(h, _)| h.to_string())
}

/// Last path segment of a remote, minus `.git`.
pub fn repo_name(url: &str) -> String {
    let tail = url
        .trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()
        .unwrap_or(url);
    tail.trim_end_matches(".git").to_string()
}

pub fn sparse_clone(url: &str, dest: &Path) -> Result<()> {
    if dest.exists() {
        bail!("{} already exists", dest.display());
    }
    Cmd::new("git")
        .args([
            "clone",
            "--filter=blob:none",
            "--no-checkout",
            "--sparse",
            url,
        ])
        .arg(dest)
        .live()
        .context("git clone failed")?;
    Cmd::new("git")
        .current_dir(dest)
        .args(["sparse-checkout", "set", "--no-cone"])
        .args(SPARSE_PATTERNS)
        .live()?;
    Cmd::new("git").current_dir(dest).arg("checkout").live()?;
    Ok(())
}

pub fn is_sparse(dir: &Path) -> bool {
    Cmd::new("git")
        .current_dir(dir)
        .args(["config", "--bool", "core.sparseCheckout"])
        .read()
        .map(|v| v == "true")
        .unwrap_or(false)
}

pub fn pull_sparse(dir: &Path) -> Result<()> {
    if !is_sparse(dir) {
        bail!(
            "{} is not a sparse checkout made by `pandora clone`",
            dir.display()
        );
    }
    // Re-apply the patterns so clones made by older versions pick up new paths.
    Cmd::new("git")
        .current_dir(dir)
        .args(["sparse-checkout", "set", "--no-cone"])
        .args(SPARSE_PATTERNS)
        .live()?;
    Cmd::new("git")
        .current_dir(dir)
        .args(["pull", "--ff-only"])
        .live()
}

pub fn origin_url(dir: &Path) -> Result<String> {
    Cmd::new("git")
        .current_dir(dir)
        .args(["remote", "get-url", "origin"])
        .read()
        .context("this directory has no `origin` remote; pandora clones the repo from origin inside the container")
}

/// Settings carried from the host into a session's global git config.
/// Only identity: the rest of a host config tends to name host-only paths
/// (hooks, credential helpers) that would break git inside the container.
const CARRIED_KEYS: &[&str] = &["user.name", "user.email"];

/// The host's git identity as git resolves it in `dir`, so a repo-local
/// override beats the global one.
pub fn identity(dir: &Path) -> Vec<(String, String)> {
    CARRIED_KEYS
        .iter()
        .filter_map(|k| {
            Cmd::new("git")
                .current_dir(dir)
                .args(["config", "--get", k])
                .read()
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(|v| (k.to_string(), v))
        })
        .collect()
}

/// Shell lines that apply `pairs` to the global git config.
pub fn identity_script(pairs: &[(String, String)]) -> String {
    use std::fmt::Write;
    pairs.iter().fold(String::new(), |mut s, (k, v)| {
        let _ = writeln!(s, "git config --global {} {}", sh_quote(k), sh_quote(v));
        s
    })
}

pub fn current_branch(dir: &Path) -> Option<String> {
    Cmd::new("git")
        .current_dir(dir)
        .args(["symbolic-ref", "--short", "-q", "HEAD"])
        .read()
        .ok()
        .filter(|b| !b.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_script_quotes_values() {
        let s = identity_script(&[
            ("user.name".into(), "Zoë O'Hara".into()),
            ("user.email".into(), "z@example.com".into()),
        ]);
        assert_eq!(
            s,
            "git config --global user.name 'Zoë O'\\''Hara'\ngit config --global user.email z@example.com\n"
        );
        assert_eq!(identity_script(&[]), "");
    }

    fn settings() -> Settings {
        Settings {
            owner: Some("octo".into()),
            registry: None,
            git_host: None,
        }
    }

    #[test]
    fn shorthand_expands_with_owner() {
        assert_eq!(
            resolve_url("widget", &settings()).unwrap(),
            "git@github.com:octo/widget.git"
        );
        assert_eq!(
            resolve_url("acme/widget", &settings()).unwrap(),
            "git@github.com:acme/widget.git"
        );
    }

    #[test]
    fn https_becomes_ssh() {
        assert_eq!(
            to_ssh("https://github.com/acme/widget"),
            "git@github.com:acme/widget.git"
        );
        assert_eq!(
            to_ssh("https://tok@github.com/acme/widget.git"),
            "git@github.com:acme/widget.git"
        );
        assert_eq!(
            to_ssh("git@github.com:acme/widget.git"),
            "git@github.com:acme/widget.git"
        );
    }

    #[test]
    fn hosts_and_names() {
        assert_eq!(
            host_of("git@github.com:a/b.git").as_deref(),
            Some("github.com")
        );
        assert_eq!(
            host_of("ssh://git@gitlab.example:2222/a/b").as_deref(),
            Some("gitlab.example")
        );
        assert_eq!(repo_name("git@github.com:a/b.git"), "b");
        assert_eq!(repo_name("https://github.com/a/b/"), "b");
    }
}
