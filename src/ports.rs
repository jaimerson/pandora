//! Port forwarding through tiny socat containers attached to the session network.

use anyhow::{bail, Context, Result};
use std::net::TcpListener;

use crate::config;
use crate::devcontainer::{container_name, network_name};
use crate::run::Cmd;

pub const SOCAT_IMAGE: &str = "alpine/socat:1.8.0.1";

pub fn sidecar_name(session: &str, host_port: u16) -> String {
    format!("pandora-{session}-port-{host_port}")
}

/// Parse `3000` or `3000:8080` (host:container).
pub fn parse_spec(spec: &str) -> Result<(u16, u16)> {
    let parse = |s: &str| {
        s.trim()
            .parse::<u16>()
            .with_context(|| format!("bad port `{s}`"))
    };
    match spec.split_once(':') {
        Some((h, c)) => Ok((parse(h)?, parse(c)?)),
        None => {
            let p = parse(spec)?;
            Ok((p, p))
        }
    }
}

pub fn host_port_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// How many ports past the requested one an automatic forward may move to.
const SEARCH_SPAN: u16 = 100;

/// Host ports held by pandora forwards, with the session owning each. Stopped
/// forwards count too: they take their port back when the session resumes.
fn reserved() -> Vec<(u16, String)> {
    list(None)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|f| f.host.parse().ok().map(|p| (p, f.session)))
        .collect()
}

/// The first port from `want` on that no forward reserves and `is_free` accepts.
pub fn pick_host_port(want: u16, reserved: &[u16], is_free: impl Fn(u16) -> bool) -> Option<u16> {
    (want..=want.saturating_add(SEARCH_SPAN))
        .find(|p| *p != 0 && !reserved.contains(p) && is_free(*p))
}

/// Forward `target`, on the same host port if possible, else the next free one.
/// Returns the host port used.
pub fn add_auto(session: &str, target: u16) -> Result<u16> {
    let taken: Vec<u16> = reserved().into_iter().map(|(p, _)| p).collect();
    let host = pick_host_port(target, &taken, host_port_free).with_context(|| {
        format!(
            "no free host port between {target} and {}",
            target.saturating_add(SEARCH_SPAN)
        )
    })?;
    add(session, host, target)?;
    Ok(host)
}

pub fn add(session: &str, host: u16, target: u16) -> Result<()> {
    if let Some((_, owner)) = reserved()
        .into_iter()
        .find(|(p, s)| *p == host && s != session)
    {
        bail!("host port {host} is reserved by a forward of session `{owner}` (see `pandora port ls`)");
    }
    if !host_port_free(host) {
        bail!("host port {host} is already in use");
    }
    let name = sidecar_name(session, host);
    let _ = Cmd::new("docker").args(["rm", "-f", &name]).capture();
    Cmd::new("docker")
        .args(["run", "-d", "--name", &name])
        .arg(format!("--network={}", network_name(session)))
        .arg(format!("--label=pandora.forward-of={session}"))
        .arg(format!("--label=pandora.port={host}"))
        .arg(format!("--label=pandora.target={target}"))
        .arg("-p")
        .arg(format!("127.0.0.1:{host}:{target}"))
        .arg(SOCAT_IMAGE)
        .arg(format!("TCP-LISTEN:{target},fork,reuseaddr"))
        .arg(format!("TCP:{}:{target}", container_name(session)))
        .read()
        .with_context(|| format!("could not forward port {host}"))?;
    println!("» localhost:{host} → {session}:{target}");
    Ok(())
}

pub fn remove(session: &str, host: u16) -> Result<()> {
    Cmd::new("docker")
        .args(["rm", "-f", &sidecar_name(session, host)])
        .read()
        .map(|_| ())
        .with_context(|| format!("no forward for port {host} in {session}"))
}

pub struct Forward {
    pub session: String,
    pub host: String,
    pub target: String,
    pub state: String,
}

pub fn list(session: Option<&str>) -> Result<Vec<Forward>> {
    let mut cmd = Cmd::new("docker").args(["ps", "-a", "--filter", "label=pandora.port"]);
    if let Some(s) = session {
        cmd = cmd.args(["--filter", &format!("label=pandora.forward-of={s}")]);
    }
    let out = cmd
        .args([
            "--format",
            r#"{{.Label "pandora.forward-of"}}	{{.Label "pandora.port"}}	{{.Label "pandora.target"}}	{{.State}}"#,
        ])
        .read()?;
    Ok(out
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (f.len() == 4).then(|| Forward {
                session: f[0].into(),
                host: f[1].into(),
                target: f[2].into(),
                state: f[3].into(),
            })
        })
        .collect())
}

pub fn ids(session: &str) -> Vec<String> {
    Cmd::new("docker")
        .args(["ps", "-aq", "--filter", "label=pandora.port"])
        .args(["--filter", &format!("label=pandora.forward-of={session}")])
        .read()
        .map(|o| o.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

/// Where a stopped session remembers its forwards, one `host:target` per line.
fn saved_path(session: &str) -> std::path::PathBuf {
    config::state_dir()
        .join("sessions")
        .join(session)
        .join("ports")
}

pub fn parse_saved(text: &str) -> Vec<(u16, u16)> {
    text.lines().filter_map(|l| parse_spec(l).ok()).collect()
}

fn specs_of(session: &str) -> Vec<(u16, u16)> {
    list(Some(session))
        .unwrap_or_default()
        .iter()
        .filter_map(|f| Some((f.host.parse().ok()?, f.target.parse().ok()?)))
        .collect()
}

/// On stop: remember the session's forwards, then remove them so their host
/// ports are free for other sessions while this one is down.
pub fn release(session: &str) {
    let specs = specs_of(session);
    if specs.is_empty() {
        return;
    }
    let path = saved_path(session);
    let text = specs.iter().fold(String::new(), |mut acc, (h, t)| {
        acc.push_str(&format!("{h}:{t}\n"));
        acc
    });
    let saved = path
        .parent()
        .map(std::fs::create_dir_all)
        .transpose()
        .and_then(|_| std::fs::write(&path, text));
    if let Err(e) = saved {
        // Without the record the forwards could not be restored; keep them.
        eprintln!("warning: could not record port forwards ({e}); leaving them stopped instead");
        let _ = Cmd::new("docker")
            .args(["stop", "-t", "1"])
            .args(ids(session))
            .read();
        return;
    }
    let _ = Cmd::new("docker")
        .args(["rm", "-f"])
        .args(ids(session))
        .read();
}

/// On resume: recreate the recorded forwards (plus any left behind by an
/// unclean shutdown), on the same host ports when they are still free.
pub fn restore(session: &str) {
    let path = saved_path(session);
    let mut specs = std::fs::read_to_string(&path)
        .map(|t| parse_saved(&t))
        .unwrap_or_default();
    for s in specs_of(session) {
        if !specs.contains(&s) {
            specs.push(s);
        }
    }
    let leftovers = ids(session);
    if !leftovers.is_empty() {
        let _ = Cmd::new("docker")
            .args(["rm", "-f"])
            .args(&leftovers)
            .read();
    }
    for (host, target) in specs {
        let done = match add(session, host, target) {
            Ok(()) => Ok(host),
            Err(_) => add_auto(session, target),
        };
        match done {
            Ok(h) if h != host => {
                println!("  (host port {host} was taken, so {target} is on localhost:{h})")
            }
            Ok(_) => {}
            Err(e) => eprintln!("warning: could not restore the forward to {target}: {e:#}"),
        }
    }
    let _ = std::fs::remove_file(&path);
}

#[cfg(test)]
mod tests {
    #[test]
    fn saved_forwards_round_trip() {
        assert_eq!(
            super::parse_saved("3000:3000\n18085:3000\n\nbad\n"),
            vec![(3000, 3000), (18085, 3000)]
        );
    }

    #[test]
    fn picks_the_next_port_that_is_free_and_unreserved() {
        use super::pick_host_port;
        let busy = [3000u16, 3002];
        let free = |p: u16| !busy.contains(&p);
        assert_eq!(pick_host_port(4000, &[], free), Some(4000));
        assert_eq!(pick_host_port(3000, &[], free), Some(3001));
        // 3001 is held by a stopped session's forward, so it is skipped too.
        assert_eq!(pick_host_port(3000, &[3001], free), Some(3003));
        assert_eq!(pick_host_port(5000, &[], |_| false), None);
        assert_eq!(pick_host_port(65535, &[], |_| false), None);
    }

    use super::*;

    #[test]
    fn specs() {
        assert_eq!(parse_spec("3000").unwrap(), (3000, 3000));
        assert_eq!(parse_spec("8080:80").unwrap(), (8080, 80));
        assert!(parse_spec("x").is_err());
    }
}
