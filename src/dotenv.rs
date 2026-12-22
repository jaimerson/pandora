//! Reads a project's `.env` so its variables can be set inside the session.
//!
//! Supported syntax: `KEY=value` lines, an optional `export ` prefix, `#`
//! comments, single quotes (taken literally), and double quotes (which may span
//! lines and understand `\n`, `\t`, `\"`, `\\` and `\$`). Unquoted values end at
//! the line end or at a ` #` comment. `${VAR}` references are not expanded.

use std::path::Path;

use crate::run::sh_quote;

/// The file pandora reads, in the project directory on the host.
pub const FILE: &str = ".env";

#[derive(Debug, Default, PartialEq)]
pub struct Parsed {
    /// Variables in file order; a repeated key keeps its last value.
    pub vars: Vec<(String, String)>,
    /// One message per line that could not be understood.
    pub problems: Vec<String>,
}

/// Parse `.env` in `dir`; `None` when there is no such file.
pub fn load(dir: &Path) -> Option<Parsed> {
    let text = std::fs::read_to_string(dir.join(FILE)).ok()?;
    Some(parse(&text))
}

pub fn parse(text: &str) -> Parsed {
    let mut out = Parsed::default();
    let chars: Vec<char> = text.trim_start_matches('\u{feff}').chars().collect();
    let mut i = 0;
    let mut line_no = 1;
    while i < chars.len() {
        let start_line = line_no;
        // One logical entry; a double-quoted value may consume more lines.
        let line_end = chars[i..]
            .iter()
            .position(|&c| c == '\n')
            .map_or(chars.len(), |p| i + p);
        let raw: String = chars[i..line_end].iter().collect();
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            i = line_end + 1;
            line_no += 1;
            continue;
        }
        let body = trimmed
            .strip_prefix("export ")
            .map(str::trim_start)
            .unwrap_or(trimmed);
        let Some((key, _)) = body.split_once('=') else {
            out.problems
                .push(format!("line {start_line}: expected KEY=value"));
            i = line_end + 1;
            line_no += 1;
            continue;
        };
        let key = key.trim();
        if !valid_key(key) {
            out.problems.push(format!(
                "line {start_line}: `{key}` is not a valid variable name"
            ));
            i = line_end + 1;
            line_no += 1;
            continue;
        }
        // Position of the first value character in `chars`.
        let eq = raw.find('=').expect("checked above");
        let mut j = i + raw[..eq].chars().count() + 1;
        while j < line_end && (chars[j] == ' ' || chars[j] == '\t') {
            j += 1;
        }
        let (value, next) = match chars.get(j) {
            Some('\'') => match chars[j + 1..line_end].iter().position(|&c| c == '\'') {
                Some(p) => (chars[j + 1..j + 1 + p].iter().collect(), line_end),
                None => {
                    out.problems
                        .push(format!("line {start_line}: unclosed single quote"));
                    i = line_end + 1;
                    line_no += 1;
                    continue;
                }
            },
            Some('"') => match double_quoted(&chars, j + 1) {
                Some((v, close)) => {
                    line_no += chars[j..close].iter().filter(|&&c| c == '\n').count();
                    let end = chars[close..]
                        .iter()
                        .position(|&c| c == '\n')
                        .map_or(chars.len(), |p| close + p);
                    (v, end)
                }
                None => {
                    out.problems
                        .push(format!("line {start_line}: unclosed double quote"));
                    break;
                }
            },
            _ => {
                let rest: String = chars[j..line_end].iter().collect();
                (unquoted(&rest), line_end)
            }
        };
        match out.vars.iter_mut().find(|(k, _)| k == key) {
            Some(slot) => slot.1 = value,
            None => out.vars.push((key.to_string(), value)),
        }
        i = next + 1;
        line_no += 1;
    }
    out
}

/// Value between double quotes starting at `from`; returns it and the index of
/// the closing quote.
fn double_quoted(chars: &[char], from: usize) -> Option<(String, usize)> {
    let mut v = String::new();
    let mut k = from;
    while k < chars.len() {
        match chars[k] {
            '"' => return Some((v, k)),
            '\\' if k + 1 < chars.len() => {
                k += 1;
                match chars[k] {
                    'n' => v.push('\n'),
                    't' => v.push('\t'),
                    'r' => v.push('\r'),
                    c @ ('"' | '\\' | '$') => v.push(c),
                    c => {
                        v.push('\\');
                        v.push(c);
                    }
                }
            }
            c => v.push(c),
        }
        k += 1;
    }
    None
}

fn unquoted(rest: &str) -> String {
    let cut = rest
        .char_indices()
        .find(|&(n, c)| c == '#' && n > 0 && rest[..n].ends_with([' ', '\t']))
        .map_or(rest.len(), |(n, _)| n);
    rest[..cut].trim().to_string()
}

fn valid_key(k: &str) -> bool {
    let mut cs = k.chars();
    matches!(cs.next(), Some(c) if c == '_' || c.is_ascii_alphabetic())
        && cs.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

/// A shell file that exports every variable.
pub fn render(vars: &[(String, String)]) -> String {
    vars.iter().fold(String::new(), |mut s, (k, v)| {
        s.push_str("export ");
        s.push_str(k);
        s.push('=');
        s.push_str(&sh_quote(v));
        s.push('\n');
        s
    })
}

/// `--remote-env K=V` arguments for the devcontainer CLI, so lifecycle hooks
/// see the variables too.
pub fn remote_env_args(vars: &[(String, String)]) -> Vec<String> {
    vars.iter()
        .flat_map(|(k, v)| ["--remote-env".to_string(), format!("{k}={v}")])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(text: &str) -> Vec<(String, String)> {
        let p = parse(text);
        assert!(p.problems.is_empty(), "{:?}", p.problems);
        p.vars
    }

    fn pair(k: &str, v: &str) -> (String, String) {
        (k.to_string(), v.to_string())
    }

    #[test]
    fn reads_the_common_forms() {
        let text = "# comment\n\nPLAIN=abc\nexport EXPORTED=1\nSPACED = padded value  \nEMPTY=\nURL=postgres://u:p@h/db?x=1#frag\nTRAIL=val # note\n";
        assert_eq!(
            vars(text),
            vec![
                pair("PLAIN", "abc"),
                pair("EXPORTED", "1"),
                pair("SPACED", "padded value"),
                pair("EMPTY", ""),
                pair("URL", "postgres://u:p@h/db?x=1#frag"),
                pair("TRAIL", "val"),
            ]
        );
    }

    #[test]
    fn handles_quotes() {
        let text = "S='it''s $HOME # kept'\nD=\"line1\\nline2 \\\"q\\\" \\$X\" # gone\nM=\"a\nb\"\nAFTER=ok\n";
        assert_eq!(
            vars(text),
            vec![
                pair("S", "it"),
                pair("D", "line1\nline2 \"q\" $X"),
                pair("M", "a\nb"),
                pair("AFTER", "ok"),
            ]
        );
        assert_eq!(vars("S='a # b'\n"), vec![pair("S", "a # b")]);
    }

    #[test]
    fn later_values_win_and_bad_lines_are_reported() {
        let p = parse("A=1\nnot a pair\n1BAD=x\nA=2\nQ='open\n");
        assert_eq!(p.vars, vec![pair("A", "2")]);
        assert_eq!(p.problems.len(), 3, "{:?}", p.problems);
        assert!(p.problems[0].starts_with("line 2:"));
        assert!(p.problems[1].starts_with("line 3:"));
        assert!(p.problems[2].starts_with("line 5:"));
    }

    #[test]
    fn line_numbers_count_multiline_values() {
        let p = parse("M=\"a\nb\nc\"\nbroken\n");
        assert_eq!(p.problems, vec!["line 4: expected KEY=value".to_string()]);
    }

    #[test]
    fn renders_shell_exports() {
        let out = render(&[pair("A", "x y"), pair("B", "it's")]);
        assert_eq!(out, "export A='x y'\nexport B='it'\\''s'\n");
        assert_eq!(
            remote_env_args(&[pair("A", "1=2")]),
            vec!["--remote-env".to_string(), "A=1=2".to_string()]
        );
    }
}
