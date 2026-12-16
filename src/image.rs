//! Image cache: reuse a local image, else pull from the registry, else build and push.

use anyhow::{Context, Result};
use std::path::Path;

use crate::devcontainer::{self, Located, EXTRA_FEATURES};
use crate::run::Cmd;

pub fn tag_for(registry: Option<&str>, repo: &str, fingerprint: &str) -> String {
    let clean: String = repo
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect();
    match registry {
        Some(r) => format!("{r}/{clean}-devcontainer:{fingerprint}"),
        None => format!("pandora-local/{clean}:{fingerprint}"),
    }
}

pub struct Ensure<'a> {
    pub workspace: &'a Path,
    pub located: &'a Located,
    pub tag: &'a str,
    pub push: bool,
    pub rebuild: bool,
    pub remote: bool,
}

pub fn ensure(e: &Ensure) -> Result<()> {
    if !e.rebuild {
        if exists_locally(e.tag) {
            println!("» image {} found locally", e.tag);
            return Ok(());
        }
        if e.remote {
            println!("» pulling {}", e.tag);
            if Cmd::new("docker").args(["pull", "-q", e.tag]).succeeds() {
                return Ok(());
            }
            println!("  not in registry yet, building");
        }
    }

    println!("» building {}", e.tag);
    Cmd::new("devcontainer")
        .args(["build", "--workspace-folder"])
        .arg(e.workspace)
        .arg("--config")
        .arg(&e.located.file)
        .args([
            "--image-name",
            e.tag,
            "--additional-features",
            EXTRA_FEATURES,
            "--label",
        ])
        .arg(format!("{}=true", crate::storage::IMAGE_LABEL))
        .live()
        .context("devcontainer build failed")?;

    if e.remote && e.push {
        println!("» pushing {}", e.tag);
        if let Err(err) = Cmd::new("docker").args(["push", e.tag]).live() {
            eprintln!("warning: push failed ({err:#}); the image is still usable locally");
        }
    }
    Ok(())
}

fn exists_locally(tag: &str) -> bool {
    Cmd::new("docker")
        .args(["image", "inspect", tag])
        .succeeds()
}

/// Convenience used by `start`.
pub fn tag_from_workspace(registry: Option<&str>, repo: &str, located: &Located) -> Result<String> {
    let fp = devcontainer::fingerprint(&located.hash_root)?;
    Ok(tag_for(registry, repo, &fp))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags() {
        assert_eq!(
            tag_for(Some("ghcr.io/me"), "My App", "ab12"),
            "ghcr.io/me/my-app-devcontainer:ab12"
        );
        assert_eq!(tag_for(None, "app", "ab12"), "pandora-local/app:ab12");
    }
}
