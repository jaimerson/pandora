//! Port forwarding through tiny socat containers attached to the session network.

use anyhow::{bail, Context, Result};
use std::net::TcpListener;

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

pub fn add(session: &str, host: u16, target: u16) -> Result<()> {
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

pub fn start_all(session: &str) {
    let ids = ids(session);
    if !ids.is_empty() {
        if let Err(e) = Cmd::new("docker").arg("start").args(&ids).read() {
            eprintln!("warning: some port forwards did not restart: {e:#}");
        }
    }
}

pub fn stop_all(session: &str) {
    let ids = ids(session);
    if !ids.is_empty() {
        let _ = Cmd::new("docker")
            .args(["stop", "-t", "1"])
            .args(&ids)
            .read();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs() {
        assert_eq!(parse_spec("3000").unwrap(), (3000, 3000));
        assert_eq!(parse_spec("8080:80").unwrap(), (8080, 80));
        assert!(parse_spec("x").is_err());
    }
}
