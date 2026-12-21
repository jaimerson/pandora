//! Small wrapper around `std::process` so every external tool call looks the same
//! and fails with a readable message.

use anyhow::{bail, Context, Result};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Cmd {
    program: String,
    args: Vec<OsString>,
    dir: Option<PathBuf>,
    input: Option<Vec<u8>>,
}

impl Cmd {
    pub fn new(program: &str) -> Self {
        Cmd {
            program: program.to_string(),
            args: Vec::new(),
            dir: None,
            input: None,
        }
    }

    pub fn arg(mut self, a: impl Into<OsString>) -> Self {
        self.args.push(a.into());
        self
    }

    pub fn args<I, S>(mut self, items: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args.extend(items.into_iter().map(Into::into));
        self
    }

    pub fn current_dir(mut self, d: impl AsRef<Path>) -> Self {
        self.dir = Some(d.as_ref().to_path_buf());
        self
    }

    pub fn stdin_bytes(mut self, data: impl Into<Vec<u8>>) -> Self {
        self.input = Some(data.into());
        self
    }

    fn describe(&self) -> String {
        let mut s = self.program.clone();
        for a in &self.args {
            s.push(' ');
            s.push_str(&a.to_string_lossy());
        }
        s
    }

    fn build(&self) -> Command {
        let mut c = Command::new(&self.program);
        c.args(&self.args);
        if let Some(d) = &self.dir {
            c.current_dir(d);
        }
        c
    }

    /// Run and capture stdout; stderr is captured too and shown on failure.
    pub fn read(&self) -> Result<String> {
        let out = self.capture()?;
        if !out.ok {
            bail!("`{}` failed: {}", self.describe(), out.stderr.trim());
        }
        Ok(out.stdout.trim_end().to_string())
    }

    /// Run and capture everything, never failing on a non-zero exit.
    pub fn capture(&self) -> Result<Captured> {
        let mut c = self.build();
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
        c.stdin(if self.input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        let mut child = c
            .spawn()
            .with_context(|| format!("could not launch `{}`", self.program))?;
        if let Some(data) = &self.input {
            let mut sink = child.stdin.take().expect("stdin was piped");
            sink.write_all(data)?;
        }
        let o = child.wait_with_output()?;
        Ok(Captured {
            ok: o.status.success(),
            code: o.status.code(),
            stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
        })
    }

    /// Run with the terminal attached; error on non-zero exit.
    pub fn live(&self) -> Result<()> {
        let st = self.live_status()?;
        if !st.success() {
            bail!("`{}` exited with {}", self.describe(), st);
        }
        Ok(())
    }

    pub fn live_status(&self) -> Result<ExitStatus> {
        self.build()
            .status()
            .with_context(|| format!("could not launch `{}`", self.program))
    }

    /// Run with output shown but no terminal input, so stray keys cannot reach
    /// the child. Calls `tick` every `every` while it runs; Ctrl-C ends the
    /// wait instead of killing this process.
    pub fn watched(
        &self,
        limit: Duration,
        every: Duration,
        mut tick: impl FnMut(Duration),
    ) -> Result<Watched> {
        let mut c = self.build();
        c.stdin(Stdio::null());
        let _guard = InterruptGuard::install();
        let mut child = c
            .spawn()
            .with_context(|| format!("could not launch `{}`", self.program))?;
        let started = Instant::now();
        let mut next = every;
        loop {
            // The child shares our process group, so a Ctrl-C usually ends it
            // too: check the flag before trusting its exit.
            if let Some(st) = child.try_wait()? {
                return Ok(if INTERRUPTED.load(Ordering::SeqCst) {
                    Watched::Interrupted
                } else {
                    Watched::Exited(st)
                });
            }
            let gone = started.elapsed();
            let stop = if INTERRUPTED.load(Ordering::SeqCst) {
                Some(Watched::Interrupted)
            } else if gone >= limit {
                Some(Watched::TimedOut)
            } else {
                None
            };
            if let Some(w) = stop {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(w);
            }
            if gone >= next {
                tick(gone);
                next += every;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// True when the command exits zero; output discarded.
    pub fn succeeds(&self) -> bool {
        self.capture().map(|c| c.ok).unwrap_or(false)
    }
}

/// How a [`Cmd::watched`] run ended.
#[derive(Debug)]
pub enum Watched {
    Exited(ExitStatus),
    TimedOut,
    Interrupted,
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn note_interrupt(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::SeqCst);
}

/// Routes SIGINT to a flag while alive, restoring the default on drop.
struct InterruptGuard;

impl InterruptGuard {
    fn install() -> Self {
        INTERRUPTED.store(false, Ordering::SeqCst);
        // SAFETY: the handler only stores to an atomic, which is signal safe.
        unsafe {
            libc::signal(
                libc::SIGINT,
                note_interrupt as *const () as libc::sighandler_t,
            );
        }
        InterruptGuard
    }
}

impl Drop for InterruptGuard {
    fn drop(&mut self) {
        // SAFETY: restoring the default disposition.
        unsafe {
            libc::signal(libc::SIGINT, libc::SIG_DFL);
        }
    }
}

#[derive(Debug)]
pub struct Captured {
    pub ok: bool,
    #[allow(dead_code)]
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Look a binary up on PATH.
pub fn on_path(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(bin))
        .find(|p| p.is_file())
}

/// Quote a string for POSIX `sh`.
pub fn sh_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:@,+%".contains(c))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Join argv into one shell-safe line.
pub fn sh_join<S: AsRef<str>>(parts: &[S]) -> String {
    parts
        .iter()
        .map(|p| sh_quote(p.as_ref()))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watched_ticks_while_waiting_and_reports_the_exit() {
        let mut ticks = 0;
        let r = Cmd::new("sh")
            .args(["-c", "sleep 0.7; exit 3"])
            .watched(Duration::from_secs(10), Duration::from_millis(200), |_| {
                ticks += 1
            })
            .unwrap();
        assert!(matches!(r, Watched::Exited(st) if st.code() == Some(3)));
        assert!(ticks >= 2, "only {ticks} ticks");
    }

    #[test]
    fn watched_kills_what_overruns() {
        let r = Cmd::new("sleep")
            .arg("30")
            .watched(Duration::from_millis(300), Duration::from_secs(60), |_| {})
            .unwrap();
        assert!(matches!(r, Watched::TimedOut));
    }

    #[test]
    fn quoting_leaves_plain_words_alone() {
        assert_eq!(sh_quote("abc-1.2"), "abc-1.2");
        assert_eq!(sh_quote(""), "''");
    }

    #[test]
    fn quoting_handles_single_quotes() {
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
        assert_eq!(sh_join(&["echo", "a b"]), "echo 'a b'");
    }
}
