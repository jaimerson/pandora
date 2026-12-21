//! Disk usage reporting (`stats`) and cleanup (`cache prune`, `system prune`).

use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

use crate::config::{self, Settings};
use crate::prompt::{ask, confirm, require_tty};
use crate::run::Cmd;
use crate::{ports, session};

/// Label put on every image pandora builds.
pub const IMAGE_LABEL: &str = "pandora.image";

/// Docker prints decimal units (kB = 1000 B).
pub fn parse_size(s: &str) -> u64 {
    let s = s.trim();
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let n: f64 = num.parse().unwrap_or(0.0);
    let unit = unit.split_whitespace().next().unwrap_or_default();
    let mult = match unit.to_ascii_lowercase().as_str() {
        "b" | "" => 1.0,
        "kb" => 1e3,
        "mb" => 1e6,
        "gb" => 1e9,
        "tb" => 1e12,
        _ => 0.0,
    };
    (n * mult) as u64
}

pub fn fmt_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes}B")
    } else {
        format!("{v:.1}{}", UNITS[i])
    }
}

/// Shorten long names for table output, keeping the (distinguishing) end.
fn short(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let tail: String = s.chars().skip(n - (max - 1)).collect();
    format!("…{tail}")
}

/// Pull one label's value out of docker's comma-joined `k=v,k=v` string.
fn label_value<'a>(labels: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("{key}=");
    let start = if labels.starts_with(&needle) {
        0
    } else {
        labels.find(&format!(",{needle}"))? + 1
    };
    let rest = &labels[start + needle.len()..];
    Some(rest.split(',').next().unwrap_or(rest))
}

pub fn is_session_volume(name: &str) -> bool {
    name.starts_with("pandora-") && name.ends_with("-work")
}

pub fn is_session_network(name: &str) -> bool {
    name.starts_with("pandora-") && name.ends_with("-net")
}

/// Images pandora built: labelled ones, plus older ones recognised by name.
pub fn is_pandora_repo(repo: &str, registry: Option<&str>) -> bool {
    if repo.starts_with("pandora-local/") {
        return true;
    }
    match registry {
        Some(r) => repo.starts_with(&format!("{r}/")) && repo.ends_with("-devcontainer"),
        None => false,
    }
}

#[derive(Debug)]
pub struct SessionUse {
    pub name: String,
    pub state: String,
    pub container: u64,
    pub workspace: u64,
}

#[derive(Debug)]
pub struct ImageUse {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub in_use: bool,
}

#[derive(Debug, Default)]
pub struct Usage {
    pub sessions: Vec<SessionUse>,
    pub sidecars: u64,
    pub orphan_volumes: Vec<(String, u64)>,
    pub images: Vec<ImageUse>,
    pub build_cache: u64,
    pub state_dir: u64,
}

fn str_field<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or_default()
}

fn labelled_image_ids() -> Vec<String> {
    Cmd::new("docker")
        .args(["images", "-q", "--no-trunc", "--filter"])
        .arg(format!("label={IMAGE_LABEL}"))
        .read()
        .map(|o| o.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

pub fn measure() -> Result<Usage> {
    let raw = Cmd::new("docker")
        .args(["system", "df", "-v", "--format", "{{json .}}"])
        .read()
        .context("could not query docker disk usage")?;
    let df: Value = serde_json::from_str(&raw).context("unexpected `docker system df` output")?;
    let list = |k: &str| {
        df.get(k)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let settings = Settings::load().unwrap_or_default();
    let labelled = labelled_image_ids();

    let volumes: Vec<(String, u64)> = list("Volumes")
        .iter()
        .map(|v| {
            (
                str_field(v, "Name").to_string(),
                parse_size(str_field(v, "Size")),
            )
        })
        .filter(|(n, _)| is_session_volume(n))
        .collect();

    let mut u = Usage::default();
    for c in list("Containers") {
        let labels = str_field(&c, "Labels");
        let size = parse_size(str_field(&c, "Size"));
        if label_value(labels, "pandora.forward-of").is_some() {
            u.sidecars += size;
            continue;
        }
        if label_value(labels, "pandora.workdir").is_none() {
            continue;
        }
        let Some(name) = label_value(labels, "pandora.session") else {
            continue;
        };
        let vol = crate::devcontainer::volume_name(name);
        let workspace = volumes
            .iter()
            .find(|(n, _)| *n == vol)
            .map(|(_, s)| *s)
            .unwrap_or(0);
        u.sessions.push(SessionUse {
            name: name.to_string(),
            state: str_field(&c, "State").to_string(),
            container: size,
            workspace,
        });
    }
    u.sessions.sort_by(|a, b| a.name.cmp(&b.name));
    u.orphan_volumes = volumes
        .into_iter()
        .filter(|(n, _)| {
            !u.sessions
                .iter()
                .any(|s| crate::devcontainer::volume_name(&s.name) == *n)
        })
        .collect();

    for i in list("Images") {
        let id = str_field(&i, "ID").to_string();
        let repo = str_field(&i, "Repository");
        let tag = str_field(&i, "Tag");
        if !(labelled.contains(&id) || is_pandora_repo(repo, settings.registry())) {
            continue;
        }
        let name = if repo == "<none>" {
            let short: String = id.trim_start_matches("sha256:").chars().take(12).collect();
            format!("<untagged {short}>")
        } else {
            format!("{repo}:{tag}")
        };
        u.images.push(ImageUse {
            id,
            name,
            size: parse_size(str_field(&i, "Size")),
            in_use: str_field(&i, "Containers").parse::<u32>().unwrap_or(0) > 0,
        });
    }
    mark_bases_in_use(&mut u.images);
    u.build_cache = list("BuildCache")
        .iter()
        .map(|b| parse_size(str_field(b, "Size")))
        .sum();
    u.state_dir = dir_size(&config::state_dir());
    Ok(u)
}

/// True when `img` is built on top of `base`: Docker stacks layers, so the
/// base's layer list is a prefix of the derived image's.
pub fn builds_on(base: &[String], img: &[String]) -> bool {
    !base.is_empty() && img.starts_with(base)
}

/// Layer digests per image id, from one `docker image inspect` call.
fn layers(ids: &[String]) -> Vec<(String, Vec<String>)> {
    if ids.is_empty() {
        return vec![];
    }
    Cmd::new("docker")
        .args(["image", "inspect", "--format"])
        // `join` refuses this field on some Docker versions; JSON always works.
        .arg("{{.Id}} {{json .RootFS.Layers}}")
        .args(ids)
        .read()
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (id, ls) = l.split_once(' ')?;
            Some((id.to_string(), serde_json::from_str(ls).ok()?))
        })
        .collect()
}

/// Sessions run on a small derived image (the devcontainer CLI's `-uid`
/// layer), not on the cached tag itself. Count a cached image as in use when
/// any container's image is built on it.
fn mark_bases_in_use(images: &mut [ImageUse]) {
    let containers = Cmd::new("docker")
        .args(["ps", "-aq"])
        .read()
        .unwrap_or_default();
    let containers: Vec<&str> = containers.split_whitespace().collect();
    if containers.is_empty() {
        return;
    }
    let used: Vec<String> = Cmd::new("docker")
        .args(["inspect", "--format", "{{.Image}}"])
        .args(&containers)
        .read()
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let used = layers(&used);
    let ids: Vec<String> = images.iter().map(|i| i.id.clone()).collect();
    let cached = layers(&ids);
    for img in images.iter_mut().filter(|i| !i.in_use) {
        let short = img.id.trim_start_matches("sha256:");
        let Some((_, base)) = cached
            .iter()
            .find(|(id, _)| id.trim_start_matches("sha256:").starts_with(short))
        else {
            continue;
        };
        img.in_use = used.iter().any(|(_, l)| builds_on(base, l));
    }
}

/// Disk taken by a set of images with shared layers counted once. Layers are
/// identified by their build history entry (size, creation time, command).
pub fn footprint<'a>(ids: impl IntoIterator<Item = &'a str>) -> u64 {
    let ids: BTreeSet<&str> = ids.into_iter().collect();
    let mut layers: BTreeSet<String> = BTreeSet::new();
    for id in ids {
        let Ok(out) = Cmd::new("docker")
            .args([
                "history",
                "--no-trunc",
                "--format",
                "{{.Size}}\t{{.CreatedAt}}\t{{.CreatedBy}}",
                id,
            ])
            .read()
        else {
            continue;
        };
        layers.extend(out.lines().map(str::to_string));
    }
    layers
        .iter()
        .map(|l| parse_size(l.split('\t').next().unwrap_or_default()))
        .sum()
}

/// Docker's own total for all images, used to report what a prune really freed.
fn docker_images_total() -> u64 {
    Cmd::new("docker")
        .args(["system", "df", "--format", "{{.Type}}\t{{.Size}}"])
        .read()
        .ok()
        .and_then(|o| {
            o.lines()
                .find_map(|l| l.strip_prefix("Images\t").map(parse_size))
        })
        .unwrap_or(0)
}

fn dir_size(p: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(p) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(p)
        .map(|rd| rd.flatten().map(|e| dir_size(&e.path())).sum())
        .unwrap_or(0)
}

pub fn stats() -> Result<()> {
    let u = measure()?;
    let forwards = ports::list(None).unwrap_or_default();

    println!("\x1b[1mSessions\x1b[0m");
    if u.sessions.is_empty() {
        println!("  none");
    } else {
        println!(
            "  {:<20} {:<9} {:>10} {:>10} {:>10}  PORTS",
            "NAME", "STATE", "CONTAINER", "WORKSPACE", "TOTAL"
        );
        for s in &u.sessions {
            let p: Vec<String> = forwards
                .iter()
                .filter(|f| f.session == s.name)
                .map(|f| f.host.clone())
                .collect();
            println!(
                "  {:<20} {:<9} {:>10} {:>10} {:>10}  {}",
                s.name,
                s.state,
                fmt_size(s.container),
                fmt_size(s.workspace),
                fmt_size(s.container + s.workspace),
                p.join(",")
            );
        }
    }
    for (n, s) in &u.orphan_volumes {
        println!("  orphaned volume {n}: {}", fmt_size(*s));
    }

    println!("\n\x1b[1mImage cache\x1b[0m");
    if u.images.is_empty() {
        println!("  none");
    } else {
        println!("  {:<62} {:>9}  USED", "IMAGE", "SIZE");
        for i in &u.images {
            println!(
                "  {:<62} {:>9}  {}",
                short(&i.name, 62),
                fmt_size(i.size),
                if i.in_use { "yes" } else { "" }
            );
        }
    }

    let sessions_total: u64 = u
        .sessions
        .iter()
        .map(|s| s.container + s.workspace)
        .sum::<u64>()
        + u.orphan_volumes.iter().map(|(_, s)| s).sum::<u64>()
        + u.sidecars;
    let images_total = footprint(u.images.iter().map(|i| i.id.as_str()));

    println!("\n\x1b[1mTotals\x1b[0m");
    let row = |label: &str, v: String| println!("  {label:<44} {v:>10}");
    row(
        "sessions (containers + workspaces)",
        fmt_size(sessions_total),
    );
    row(
        "cached images (shared layers counted once)",
        fmt_size(images_total),
    );
    row("pandora state", fmt_size(u.state_dir));
    row("docker build cache (all tools)", fmt_size(u.build_cache));
    println!("\n  State lives in {}.", config::state_dir().display());
    println!("\n  Image totals include base layers other images may also use,");
    println!("  so a prune can free less than shown.");
    Ok(())
}

fn remove_images(images: &[&ImageUse]) -> usize {
    let mut removed = 0;
    let mut done: BTreeSet<&str> = BTreeSet::new();
    for i in images {
        let target = if i.name.starts_with("<untagged") {
            &i.id
        } else {
            &i.name
        };
        if !done.insert(target) {
            continue;
        }
        match Cmd::new("docker").args(["rmi", target]).capture() {
            Ok(c) if c.ok => {
                removed += 1;
                println!("  removed {}", i.name);
            }
            // Already gone, e.g. removed together with its session.
            Ok(c) if c.stderr.contains("No such image") => removed += 1,
            Ok(c) => eprintln!("  kept {}: {}", i.name, c.stderr.trim()),
            Err(e) => eprintln!("  kept {}: {e:#}", i.name),
        }
    }
    removed
}

pub fn cache_prune(yes: bool) -> Result<()> {
    let u = measure()?;
    let idle: Vec<&ImageUse> = u.images.iter().filter(|i| !i.in_use).collect();
    let busy = u.images.len() - idle.len();
    if idle.is_empty() {
        let note = if busy > 0 {
            format!(" ({busy} image(s) in use by sessions)")
        } else {
            String::new()
        };
        println!("nothing to prune{note}");
        return Ok(());
    }
    println!("Images to remove (not used by any session):");
    for i in &idle {
        println!("  {:<62} {:>9}", short(&i.name, 62), fmt_size(i.size));
    }
    if busy > 0 {
        println!("Keeping {busy} image(s) used by existing sessions.");
    }
    println!(
        "Up to {} can be freed. Registry copies are untouched; images are pulled or rebuilt again when needed.",
        fmt_size(footprint(idle.iter().map(|i| i.id.as_str())))
    );
    if !yes {
        require_tty()?;
        if !confirm("Remove these images?", false)? {
            println!("cancelled");
            return Ok(());
        }
    }
    let before = docker_images_total();
    let n = remove_images(&idle);
    let freed = before.saturating_sub(docker_images_total());
    println!("removed {n} image(s), {} freed", fmt_size(freed));
    if n > 0 && freed == 0 {
        println!("(their layers are still used by other images, e.g. running sessions)");
    }
    Ok(())
}

const CONFIRM_PHRASE: &str = "delete everything";

pub fn system_prune(force: bool) -> Result<()> {
    let u = measure()?;
    let networks: Vec<String> = Cmd::new("docker")
        .args(["network", "ls", "--format", "{{.Name}}"])
        .read()
        .map(|o| {
            o.lines()
                .filter(|n| is_session_network(n))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let socat = Cmd::new("docker")
        .args(["images", "-q", ports::SOCAT_IMAGE])
        .read()
        .map(|o| !o.trim().is_empty())
        .unwrap_or(false);

    let sessions_total: u64 = u.sessions.iter().map(|s| s.container + s.workspace).sum();
    let orphan_total: u64 = u.orphan_volumes.iter().map(|(_, s)| s).sum();
    let images_total = footprint(u.images.iter().map(|i| i.id.as_str()));

    if u.sessions.is_empty()
        && u.images.is_empty()
        && u.orphan_volumes.is_empty()
        && networks.is_empty()
        && u.state_dir == 0
        && !socat
    {
        println!("nothing to prune");
        return Ok(());
    }

    let banner = "\x1b[1;37;41m";
    let red = "\x1b[1;31m";
    let reset = "\x1b[0m";
    let blank = " ".repeat(64);
    eprintln!();
    eprintln!("{banner}{blank}{reset}");
    eprintln!(
        "{banner}{:^64}{reset}",
        "!!!  WARNING: PANDORA SYSTEM PRUNE  !!!"
    );
    eprintln!(
        "{banner}{:^64}{reset}",
        "This permanently deletes everything pandora created here."
    );
    eprintln!("{banner}{blank}{reset}");
    eprintln!();
    if !u.sessions.is_empty() {
        eprintln!(
            "{red}  • {} session(s), {}, INCLUDING ANY UNCOMMITTED OR UNPUSHED WORK:{reset}",
            u.sessions.len(),
            fmt_size(sessions_total)
        );
        for s in &u.sessions {
            eprintln!(
                "{red}      {:<20} {:<9} {}{reset}",
                s.name,
                s.state,
                fmt_size(s.container + s.workspace)
            );
        }
    }
    if !u.orphan_volumes.is_empty() {
        eprintln!(
            "  • {} orphaned workspace volume(s), {}",
            u.orphan_volumes.len(),
            fmt_size(orphan_total)
        );
    }
    if !networks.is_empty() {
        eprintln!(
            "  • {} session network(s) and all port forwards",
            networks.len()
        );
    }
    if !u.images.is_empty() {
        eprintln!(
            "  • {} cached image(s), up to {}",
            u.images.len(),
            fmt_size(images_total)
        );
    }
    if socat {
        eprintln!("  • the port-forward helper image ({})", ports::SOCAT_IMAGE);
    }
    eprintln!(
        "  • pandora state in {} ({})",
        config::state_dir().display(),
        fmt_size(u.state_dir)
    );
    eprintln!();
    eprintln!(
        "  Kept: your config and Claude token ({}),",
        config::config_dir().display()
    );
    eprintln!("  images in remote registries, GitHub repositories and your sparse clones.");
    eprintln!();

    if !force {
        require_tty()?;
        let answer = ask(&format!("Type '{CONFIRM_PHRASE}' to continue"), None)?;
        if answer != CONFIRM_PHRASE {
            println!("cancelled; nothing was removed");
            return Ok(());
        }
    }

    let images_before = docker_images_total();
    for s in &u.sessions {
        if let Err(e) = session::purge(&s.name) {
            eprintln!("  could not purge {}: {e:#}", s.name);
        }
    }
    // Leftovers whose session container was already gone.
    let stray = Cmd::new("docker")
        .args(["ps", "-aq", "--filter", "label=pandora.forward-of"])
        .read()
        .unwrap_or_default();
    let stray: Vec<&str> = stray.lines().collect();
    if !stray.is_empty() {
        let _ = Cmd::new("docker").args(["rm", "-f"]).args(&stray).capture();
    }
    for (v, _) in &u.orphan_volumes {
        let _ = Cmd::new("docker").args(["volume", "rm", v]).capture();
    }
    for n in &networks {
        let _ = Cmd::new("docker").args(["network", "rm", n]).capture();
    }
    let all: Vec<&ImageUse> = u.images.iter().collect();
    let n = remove_images(&all);
    if socat {
        let _ = Cmd::new("docker")
            .args(["rmi", ports::SOCAT_IMAGE])
            .capture();
    }
    let state = config::state_dir();
    if state.exists() {
        std::fs::remove_dir_all(&state)
            .with_context(|| format!("could not remove {}", state.display()))?;
    }
    let freed = sessions_total
        + orphan_total
        + u.state_dir
        + images_before.saturating_sub(docker_images_total());
    println!(
        "system prune done: {} session(s), {n} image tag(s), {} freed",
        u.sessions.len(),
        fmt_size(freed)
    );
    let left = measure()?;
    if !left.images.is_empty() {
        bail!("some images could not be removed (see above)");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn derived_images_keep_their_base_in_use() {
        let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let base = v(&["a", "b"]);
        assert!(super::builds_on(&base, &v(&["a", "b", "uid"])));
        assert!(super::builds_on(&base, &base));
        assert!(!super::builds_on(&base, &v(&["a", "c", "uid"])));
        assert!(!super::builds_on(&base, &v(&["a"])));
        assert!(!super::builds_on(&[], &v(&["a"])));
    }

    use super::*;

    #[test]
    fn sizes_round_trip() {
        assert_eq!(parse_size("0B"), 0);
        assert_eq!(parse_size("99B"), 99);
        assert_eq!(parse_size("12.5kB"), 12_500);
        assert_eq!(parse_size("1.6GB"), 1_600_000_000);
        assert_eq!(parse_size("12.28GB (56%)"), 12_280_000_000);
        assert_eq!(parse_size("N/A"), 0);
        assert_eq!(fmt_size(999), "999B");
        assert_eq!(fmt_size(1_600_000_000), "1.6GB");
    }

    #[test]
    fn labels_are_found_even_after_commas_in_values() {
        let l = "devcontainer.metadata=[{\"a\":1},{\"b\":2}],pandora.session=s1,pandora.workdir=/w";
        assert_eq!(label_value(l, "pandora.session"), Some("s1"));
        assert_eq!(label_value(l, "pandora.workdir"), Some("/w"));
        assert_eq!(
            label_value("pandora.session=x", "pandora.session"),
            Some("x")
        );
        assert_eq!(label_value(l, "pandora.port"), None);
    }

    #[test]
    fn recognises_pandora_resources() {
        assert!(is_pandora_repo("pandora-local/app", None));
        assert!(is_pandora_repo(
            "ghcr.io/me/app-devcontainer",
            Some("ghcr.io/me")
        ));
        assert!(!is_pandora_repo("ghcr.io/me/app", Some("ghcr.io/me")));
        assert!(!is_pandora_repo("postgres", Some("ghcr.io/me")));
        assert!(is_session_volume("pandora-s1-work"));
        assert!(!is_session_volume("dev_blackfish_elastic_data"));
        assert!(is_session_network("pandora-s1-net"));
    }
}
