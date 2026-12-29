//! The host side of a session's ssh-agent bind mount.
//!
//! A container's mounts are fixed when it is created (`devcontainer up` only
//! `docker start`s an existing one), but the agent's socket path often changes
//! between logins, and Docker refuses to start a container whose bind source is
//! gone. So sessions mount a path that pandora controls, a symlink to the
//! current agent, and resume re-points it. Docker follows it at each start.

use anyhow::{bail, Context, Result};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::{symlink, DirBuilderExt, FileTypeExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::Path;

/// Make `mounted`, the host path a container binds as its agent socket, safe to
/// start from and, where possible, lead to `agent`.
///
/// `owned` says `mounted` is the session's own link, which always follows the
/// current agent. Otherwise it is a literal socket path from an older session:
/// it is left alone while something answers there, and replaced once dead.
/// With no agent, an empty file stands in so the container can still start.
pub fn prepare(mounted: &Path, agent: Option<&Path>, owned: bool) -> Result<()> {
    // An agent path that leads back to `mounted` would make a symlink loop.
    let agent = agent.filter(|a| {
        *a != mounted && fs::canonicalize(a).is_ok_and(|real| real.as_path() != mounted)
    });
    if answers(mounted) && (!owned || agent.is_none()) {
        return Ok(());
    }

    let parent = mounted.parent().context("agent path has no parent")?;
    // The old path is typically under /tmp: recreate it privately, and never
    // write into a directory someone else made.
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .with_context(|| format!("cannot create {}", parent.display()))?;
    // SAFETY: getuid has no preconditions and cannot fail.
    if fs::metadata(parent)?.uid() != unsafe { libc::getuid() } {
        bail!("{} belongs to another user", parent.display());
    }

    match fs::symlink_metadata(mounted) {
        Ok(m) => {
            let kind = m.file_type();
            if !(kind.is_symlink() || kind.is_socket() || (kind.is_file() && m.len() == 0)) {
                bail!("{} is not a socket", mounted.display());
            }
            fs::remove_file(mounted)?;
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    match agent {
        Some(a) => symlink(a, mounted)?,
        None => drop(fs::File::create(mounted)?),
    }
    Ok(())
}

/// Whether something is listening behind `path`.
fn answers(path: &Path) -> bool {
    // Resolved first: a long link path would not fit in a socket address.
    fs::canonicalize(path).is_ok_and(|p| UnixStream::connect(p).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;

    /// A fresh directory, kept short so socket paths fit.
    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pa-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::canonicalize(dir).unwrap()
    }

    #[test]
    fn own_link_follows_the_current_agent() {
        let d = tmp("own");
        let (a, b, link) = (d.join("a"), d.join("b"), d.join("s/link"));
        let _a = UnixListener::bind(&a).unwrap();
        let _b = UnixListener::bind(&b).unwrap();
        prepare(&link, Some(&a), true).unwrap();
        assert_eq!(fs::read_link(&link).unwrap(), a);
        // Re-pointed even though the previous agent is still alive.
        prepare(&link, Some(&b), true).unwrap();
        assert_eq!(fs::read_link(&link).unwrap(), b);
        // With no agent now, a live one is better than nothing.
        prepare(&link, None, true).unwrap();
        assert_eq!(fs::read_link(&link).unwrap(), b);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn vanished_path_of_an_older_session_is_restored() {
        let d = tmp("gone");
        let (old, new) = (d.join("ssh-x/agent.1"), d.join("new"));
        let _new = UnixListener::bind(&new).unwrap();
        prepare(&old, Some(&new), false).unwrap();
        assert_eq!(fs::read_link(&old).unwrap(), new);
        assert!(answers(&old));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn without_an_agent_a_placeholder_lets_the_container_start() {
        let d = tmp("none");
        let (old, new) = (d.join("ssh-x/agent.1"), d.join("new"));
        prepare(&old, None, false).unwrap();
        assert!(fs::symlink_metadata(&old).unwrap().is_file());
        // A later resume with an agent replaces it.
        let _new = UnixListener::bind(&new).unwrap();
        prepare(&old, Some(&new), false).unwrap();
        assert_eq!(fs::read_link(&old).unwrap(), new);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn dead_socket_is_replaced_but_a_live_one_is_not() {
        let d = tmp("dead");
        let (old, new) = (d.join("old"), d.join("new"));
        let listener = UnixListener::bind(&old).unwrap();
        let _new = UnixListener::bind(&new).unwrap();
        prepare(&old, Some(&new), false).unwrap();
        assert!(fs::symlink_metadata(&old).unwrap().file_type().is_socket());
        drop(listener);
        prepare(&old, Some(&new), false).unwrap();
        assert_eq!(fs::read_link(&old).unwrap(), new);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn never_overwrites_data_or_links_in_a_loop() {
        let d = tmp("safe");
        let (file, old, alias) = (d.join("file"), d.join("old"), d.join("alias"));
        fs::write(&file, "keep").unwrap();
        assert!(prepare(&file, None, false).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "keep");
        symlink(&old, &alias).unwrap();
        fs::write(&old, "").unwrap();
        prepare(&old, Some(&alias), false).unwrap();
        assert!(fs::symlink_metadata(&old).unwrap().is_file());
        fs::remove_dir_all(d).unwrap();
    }
}
