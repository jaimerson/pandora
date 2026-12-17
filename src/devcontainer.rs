//! Reading `devcontainer.json` and producing the session-specific override that
//! is handed to the devcontainer CLI.

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Bump to invalidate every cached image (e.g. when the injected features change).
pub const IMAGE_GENERATION: &str = "pandora-image-v1";

/// Features pandora adds on top of whatever the project asks for.
///
/// Node comes from the official feature because the Claude Code feature's own
/// fallback breaks on some bases: on Debian trixie, apt prefers the distro's
/// nodejs over NodeSource's and installs it without npm.
pub const EXTRA_FEATURES: &str = r#"{"ghcr.io/devcontainers/features/node:1":{},"ghcr.io/anthropics/devcontainer-features/claude-code:1":{}}"#;

#[derive(Debug, Clone)]
pub struct Located {
    /// Path to the json file itself.
    pub file: PathBuf,
    /// Directory whose contents determine the image (the `.devcontainer` folder,
    /// or just the file when it lives at the repo root).
    pub hash_root: PathBuf,
}

pub fn locate(dir: &Path) -> Result<Located> {
    let nested = dir.join(".devcontainer").join("devcontainer.json");
    if nested.is_file() {
        return Ok(Located {
            file: nested,
            hash_root: dir.join(".devcontainer"),
        });
    }
    let flat = dir.join(".devcontainer.json");
    if flat.is_file() {
        return Ok(Located {
            hash_root: flat.clone(),
            file: flat,
        });
    }
    bail!(
        "no devcontainer config in {}\nexpected .devcontainer/devcontainer.json or .devcontainer.json",
        dir.display()
    )
}

pub fn read(file: &Path) -> Result<Value> {
    let raw =
        std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?;
    parse_jsonc(&raw).with_context(|| format!("invalid JSON in {}", file.display()))
}

pub fn parse_jsonc(raw: &str) -> Result<Value> {
    let cleaned = strip_jsonc(raw);
    let v: Value = serde_json::from_str(&cleaned)?;
    if !v.is_object() {
        bail!("top level must be an object");
    }
    Ok(v)
}

/// Remove `//` and `/* */` comments and trailing commas, leaving strings intact.
pub fn strip_jsonc(src: &str) -> String {
    let chars: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            out.push(c);
            i += 1;
            while i < chars.len() {
                let d = chars[i];
                out.push(d);
                i += 1;
                if d == '\\' && i < chars.len() {
                    out.push(chars[i]);
                    i += 1;
                } else if d == '"' {
                    break;
                }
            }
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 2;
            out.push(' ');
            continue;
        }
        if c == ',' {
            // Drop the comma when the next meaningful char closes a container.
            let mut j = i + 1;
            loop {
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                if chars.get(j) == Some(&'/') && chars.get(j + 1) == Some(&'/') {
                    while j < chars.len() && chars[j] != '\n' {
                        j += 1;
                    }
                } else if chars.get(j) == Some(&'/') && chars.get(j + 1) == Some(&'*') {
                    j += 2;
                    while j < chars.len() && !(chars[j] == '*' && chars.get(j + 1) == Some(&'/')) {
                        j += 1;
                    }
                    j += 2;
                } else {
                    break;
                }
            }
            if matches!(chars.get(j), Some('}') | Some(']')) {
                i += 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Content hash of everything that goes into the image.
pub fn fingerprint(root: &Path) -> Result<String> {
    let mut files = Vec::new();
    collect(root, &mut files)?;
    files.sort();
    let mut h = Sha256::new();
    h.update(IMAGE_GENERATION.as_bytes());
    h.update(EXTRA_FEATURES.as_bytes());
    for f in &files {
        let rel = f.strip_prefix(root).unwrap_or(f);
        h.update(rel.to_string_lossy().as_bytes());
        h.update([0u8]);
        h.update(std::fs::read(f)?);
        h.update([0u8]);
    }
    let digest = h.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(16);
    for b in digest.iter().take(8) {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0xf) as usize] as char);
    }
    Ok(s)
}

fn collect(p: &Path, acc: &mut Vec<PathBuf>) -> Result<()> {
    if p.is_file() {
        acc.push(p.to_path_buf());
        return Ok(());
    }
    for entry in std::fs::read_dir(p)? {
        let path = entry?.path();
        if path.is_dir() {
            collect(&path, acc)?;
        } else if path.is_file() {
            acc.push(path);
        }
    }
    Ok(())
}

pub struct OverrideInput<'a> {
    pub image: &'a str,
    pub session: &'a str,
    pub workdir: &'a str,
    pub repo_url: &'a str,
    pub host_dir: &'a str,
    pub ssh_agent: Option<&'a str>,
}

/// Keys that `devcontainer build` does not bake into the image's metadata label,
/// so they must be carried over from the project's config by hand. Everything
/// else (hooks, env, mounts, remoteUser, ...) already travels with the image and
/// would be applied twice if repeated here.
const NOT_IN_IMAGE_METADATA: &[&str] = &["name", "runArgs", "appPort"];

/// Build the config the CLI will actually use: pinned to the prebuilt image,
/// with the workspace on a private volume and the session's own wiring.
pub fn make_override(original: &Value, inp: &OverrideInput) -> Value {
    let mut cfg: Map<String, Value> = Map::new();
    for k in NOT_IN_IMAGE_METADATA {
        if let Some(v) = original.get(*k) {
            cfg.insert((*k).into(), v.clone());
        }
    }
    cfg.insert("image".into(), json!(inp.image));
    cfg.insert(
        "workspaceMount".into(),
        json!(format!(
            "source={},target={},type=volume",
            volume_name(inp.session),
            inp.workdir
        )),
    );
    cfg.insert("workspaceFolder".into(), json!(inp.workdir));

    if let Some(sock) = inp.ssh_agent {
        let mounts = cfg.entry("mounts").or_insert_with(|| json!([]));
        if let Some(list) = mounts.as_array_mut() {
            list.push(json!(format!(
                "source={sock},target={AGENT_IN_CONTAINER},type=bind"
            )));
        }
        let env = cfg.entry("containerEnv").or_insert_with(|| json!({}));
        if let Some(map) = env.as_object_mut() {
            map.insert("SSH_AUTH_SOCK".into(), json!(AGENT_IN_CONTAINER));
        }
    }

    let run_args = cfg.entry("runArgs").or_insert_with(|| json!([]));
    if let Some(list) = run_args.as_array_mut() {
        // Drop user-provided names/networks; the session needs its own.
        let mut kept = Vec::new();
        let mut skip_next = false;
        for a in list.drain(..) {
            if skip_next {
                skip_next = false;
                continue;
            }
            let s = a.as_str().unwrap_or_default();
            if s == "--name" || s == "--network" || s == "--net" {
                skip_next = true;
                continue;
            }
            if s.starts_with("--name=") || s.starts_with("--network=") || s.starts_with("--net=") {
                continue;
            }
            kept.push(a);
        }
        kept.extend([
            json!(format!("--name={}", container_name(inp.session))),
            json!(format!("--network={}", network_name(inp.session))),
            json!(format!("--label=pandora.workdir={}", inp.workdir)),
            json!(format!("--label=pandora.repo={}", inp.repo_url)),
            json!(format!("--label=pandora.hostdir={}", inp.host_dir)),
        ]);
        *list = kept;
    }
    Value::Object(cfg)
}

pub const AGENT_IN_CONTAINER: &str = "/run/pandora-ssh-agent.sock";

pub fn container_name(session: &str) -> String {
    format!("pandora-{session}")
}
pub fn volume_name(session: &str) -> String {
    format!("pandora-{session}-work")
}
pub fn network_name(session: &str) -> String {
    format!("pandora-{session}-net")
}

/// Container-side ports listed in `forwardPorts` (numbers or "host:port" strings).
pub fn forward_ports(cfg: &Value) -> Vec<u16> {
    let Some(list) = cfg.get("forwardPorts").and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|v| match v {
            Value::Number(n) => n.as_u64().and_then(|n| u16::try_from(n).ok()),
            Value::String(s) => s.rsplit(':').next().and_then(|p| p.parse().ok()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_comments_and_trailing_commas() {
        let src = r#"{
            // line comment
            "name": "x // not a comment", /* block */
            "list": [1, 2,],
            "url": "http://a/*b*/",
        }"#;
        let v = parse_jsonc(src).unwrap();
        assert_eq!(v["name"], "x // not a comment");
        assert_eq!(v["list"], json!([1, 2]));
        assert_eq!(v["url"], "http://a/*b*/");
    }

    #[test]
    fn escaped_quotes_survive() {
        let v = parse_jsonc(r#"{"a": "say \"hi\" // ok"}"#).unwrap();
        assert_eq!(v["a"], "say \"hi\" // ok");
    }

    #[test]
    fn override_pins_image_and_isolates_workspace() {
        let orig = json!({
            "build": {"dockerfile": "Dockerfile"},
            "features": {"x": {}},
            "runArgs": ["--name", "mine", "--cap-add=SYS_PTRACE"],
            "postCreateCommand": "make setup",
            "mounts": ["source=a,target=/a,type=volume"]
        });
        let o = make_override(
            &orig,
            &OverrideInput {
                image: "reg/app:abc",
                session: "s1",
                workdir: "/workspaces/app",
                repo_url: "git@h:o/app.git",
                host_dir: "/home/u/app",
                ssh_agent: Some("/tmp/agent.sock"),
            },
        );
        assert_eq!(o["image"], "reg/app:abc");
        assert!(o.get("build").is_none() && o.get("features").is_none());
        // Hooks and mounts come from the image metadata; repeating them would double them.
        assert!(o.get("postCreateCommand").is_none());
        assert_eq!(
            o["workspaceMount"],
            "source=pandora-s1-work,target=/workspaces/app,type=volume"
        );
        let ra: Vec<&str> = o["runArgs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(ra.contains(&"--cap-add=SYS_PTRACE"));
        assert!(!ra.contains(&"mine"));
        assert!(ra.contains(&"--name=pandora-s1"));
        assert!(ra.contains(&"--network=pandora-s1-net"));
        assert_eq!(o["mounts"].as_array().unwrap().len(), 1);
        assert_eq!(o["containerEnv"]["SSH_AUTH_SOCK"], AGENT_IN_CONTAINER);
    }

    #[test]
    fn ports_from_numbers_and_strings() {
        let v = json!({"forwardPorts": [3000, "db:5432", "nope", 70000]});
        assert_eq!(forward_ports(&v), vec![3000, 5432]);
    }

    #[test]
    fn fingerprint_tracks_content() {
        let dir = std::env::temp_dir().join(format!("pandora-fp-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("devcontainer.json"), "{}").unwrap();
        std::fs::write(dir.join("sub/script.sh"), "echo 1").unwrap();
        let a = fingerprint(&dir).unwrap();
        assert_eq!(a, fingerprint(&dir).unwrap());
        std::fs::write(dir.join("sub/script.sh"), "echo 2").unwrap();
        assert_ne!(a, fingerprint(&dir).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn extra_features_bring_node_for_claude() {
        let v: Value = serde_json::from_str(EXTRA_FEATURES).unwrap();
        let ids: Vec<&String> = v.as_object().unwrap().keys().collect();
        assert!(ids
            .iter()
            .any(|k| k.starts_with("ghcr.io/devcontainers/features/node")));
        assert!(ids.iter().any(|k| k.contains("claude-code")));
    }

    #[test]
    fn missing_config_is_an_error() {
        let dir = std::env::temp_dir().join(format!("pandora-empty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(locate(&dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
