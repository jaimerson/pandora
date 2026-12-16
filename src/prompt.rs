//! Tiny interactive helpers: questions, yes/no, and masked secret entry.

use anyhow::{bail, Context, Result};
use std::io::{BufRead, IsTerminal, Read, Write};
use std::process::{Command, Stdio};

pub fn require_tty() -> Result<()> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!("this command is interactive; run it from a terminal");
    }
    Ok(())
}

fn read_line() -> Result<String> {
    let mut s = String::new();
    let n = std::io::stdin().lock().read_line(&mut s)?;
    if n == 0 {
        bail!("input closed");
    }
    Ok(s.trim().to_string())
}

/// Ask a question; an empty answer takes the default.
pub fn ask(question: &str, default: Option<&str>) -> Result<String> {
    match default {
        Some(d) if !d.is_empty() => print!("{question} [{d}]: "),
        _ => print!("{question}: "),
    }
    std::io::stdout().flush()?;
    let a = read_line()?;
    Ok(if a.is_empty() {
        default.unwrap_or_default().to_string()
    } else {
        a
    })
}

pub fn confirm(question: &str, default_yes: bool) -> Result<bool> {
    let hint = if default_yes { "Y/n" } else { "y/N" };
    loop {
        print!("{question} [{hint}] ");
        std::io::stdout().flush()?;
        match read_line()?.to_lowercase().as_str() {
            "" => return Ok(default_yes),
            "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            _ => println!("  please answer y or n"),
        }
    }
}

/// How a secret is shown while typing: stars, plus the last few characters
/// once it is long enough that they give nothing away.
pub fn mask(secret: &str) -> String {
    const TAIL: usize = 4;
    const MAX_STARS: usize = 16;
    let n = secret.chars().count();
    if n <= 2 * TAIL {
        return "*".repeat(n);
    }
    let tail: String = secret.chars().skip(n - TAIL).collect();
    let hidden = n - TAIL;
    if hidden > MAX_STARS {
        format!("{}…{tail} ({n} chars)", "*".repeat(MAX_STARS))
    } else {
        format!("{}{tail}", "*".repeat(hidden))
    }
}

/// Restores the terminal mode when dropped, even on early return.
struct RawMode {
    saved: String,
}

impl RawMode {
    fn enter() -> Result<Self> {
        let saved = stty(&["-g"])?;
        stty(&["raw", "-echo"])?;
        Ok(RawMode { saved })
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = stty(&[self.saved.as_str()]);
    }
}

fn stty(args: &[&str]) -> Result<String> {
    let out = Command::new("stty")
        .args(args)
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .output()
        .context("could not run stty")?;
    if !out.status.success() {
        bail!("stty failed");
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Read a secret without echoing it, redrawing a masked preview as it is typed or pasted.
pub fn secret(label: &str) -> Result<String> {
    let mut value = String::new();
    let mut out = std::io::stdout();
    let redraw = |v: &str, out: &mut std::io::Stdout| -> Result<()> {
        write!(out, "\r\x1b[2K{label}{}", mask(v))?;
        out.flush()?;
        Ok(())
    };
    {
        let _raw = RawMode::enter()?;
        redraw(&value, &mut out)?;
        let mut stdin = std::io::stdin().lock();
        let mut byte = [0u8; 1];
        loop {
            if stdin.read(&mut byte)? == 0 {
                break;
            }
            match byte[0] {
                b'\r' | b'\n' => break,
                3 => {
                    write!(out, "\r\n")?;
                    bail!("cancelled");
                }
                4 if value.is_empty() => {
                    write!(out, "\r\n")?;
                    bail!("cancelled");
                }
                8 | 127 => {
                    value.pop();
                }
                21 => value.clear(), // Ctrl-U
                27 => skip_escape(&mut stdin)?,
                b if (32..127).contains(&b) => value.push(b as char),
                _ => {}
            }
            redraw(&value, &mut out)?;
        }
        write!(out, "\r\n")?;
        out.flush()?;
    }
    Ok(value.trim().to_string())
}

/// Swallow an escape sequence such as an arrow key or bracketed-paste marker.
fn skip_escape(input: &mut impl Read) -> Result<()> {
    let mut b = [0u8; 1];
    if input.read(&mut b)? == 0 || b[0] != b'[' {
        return Ok(());
    }
    while input.read(&mut b)? == 1 {
        if (0x40..=0x7e).contains(&b[0]) {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_secrets_are_fully_hidden() {
        assert_eq!(mask(""), "");
        assert_eq!(mask("abcdefgh"), "********");
    }

    #[test]
    fn long_secrets_show_only_the_tail() {
        assert_eq!(mask("abcdefghij"), "******ghij");
        let long = format!("sk-{}WXYZ", "x".repeat(100));
        let m = mask(&long);
        assert!(m.ends_with("WXYZ (107 chars)"));
        assert!(!m.contains("sk-"));
    }

    #[test]
    fn escape_sequences_are_skipped() {
        let mut input: &[u8] = b"[200~rest";
        skip_escape(&mut input).unwrap();
        assert_eq!(input, b"rest");
    }
}
