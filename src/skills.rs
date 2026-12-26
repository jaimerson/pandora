//! `pandora install-claude-skills`: copy the Claude Code skills shipped with pandora
//! into the current directory's `.claude/skills/`.

use anyhow::{bail, Context, Result};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

macro_rules! skill_files {
    ($($path:literal),+ $(,)?) => {
        &[$(($path, include_str!(concat!("skills/", $path)))),+]
    };
}

/// Every file of every skill, by its path under `.claude/skills/`. They are part of
/// the binary, so the skill always matches the pandora it drives.
const FILES: &[(&str, &str)] = skill_files![
    "supervising-pandora-sessions/SKILL.md",
    "supervising-pandora-sessions/brief-template.md",
    "supervising-pandora-sessions/journal-template.md",
    "supervising-pandora-sessions/scripts/lib.sh",
    "supervising-pandora-sessions/scripts/overview.sh",
    "supervising-pandora-sessions/scripts/status.sh",
    "supervising-pandora-sessions/scripts/tell.sh",
    "supervising-pandora-sessions/scripts/watch.sh",
];

pub fn install(force: bool) -> Result<()> {
    let root = Path::new(".claude/skills");
    let written = install_into(root, force)?;
    if written.is_empty() {
        println!("skills in {} are already up to date", root.display());
        return Ok(());
    }
    for path in &written {
        println!("  wrote {}", path.display());
    }
    println!("\nStart a new Claude Code session here to use them, e.g. ask it to");
    println!("\"act as a supervisor and implement issues 12, 15 and 18 with pandora sessions\".");
    println!("Commit .claude/skills/ to share them with the project.");
    Ok(())
}

/// Write the files that are missing or, with `force`, different. Looks at all of them
/// before writing any, so a refusal leaves the directory as it was.
fn install_into(root: &Path, force: bool) -> Result<Vec<PathBuf>> {
    let mut pending = Vec::new();
    let mut edited = Vec::new();
    for (rel, content) in FILES {
        let path = root.join(rel);
        match std::fs::read(&path) {
            Ok(current) if current == content.as_bytes() => continue,
            Ok(_) => edited.push(path.display().to_string()),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => {
                return Err(e).with_context(|| format!("could not read {}", path.display()));
            }
        }
        pending.push((path, content));
    }
    if !edited.is_empty() && !force {
        bail!(
            "these files differ from the ones in this version of pandora:\n  {}\n\
             nothing was changed; use --force to replace them (local edits are lost)",
            edited.join("\n  ")
        );
    }

    let mut written = Vec::new();
    for (path, content) in pending {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("could not create {}", dir.display()))?;
        }
        std::fs::write(&path, content)
            .with_context(|| format!("could not write {}", path.display()))?;
        written.push(path);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// An empty directory of its own, removed when the test ends.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("pandora-skills-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn files_under(dir: &Path, base: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files_under(&path, base, out);
            } else {
                out.push(path.strip_prefix(base).unwrap().display().to_string());
            }
        }
    }

    #[test]
    fn every_file_in_the_source_tree_is_shipped() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/skills");
        let mut on_disk = Vec::new();
        files_under(&base, &base, &mut on_disk);
        on_disk.sort();
        let mut shipped: Vec<_> = FILES.iter().map(|(p, _)| p.to_string()).collect();
        shipped.sort();
        assert_eq!(on_disk, shipped);
    }

    #[test]
    fn installs_everything_then_has_nothing_to_do() {
        let dir = TempDir::new("fresh");
        let root = dir.0.join(".claude/skills");
        assert_eq!(install_into(&root, false).unwrap().len(), FILES.len());
        for (rel, content) in FILES {
            assert_eq!(&fs::read_to_string(root.join(rel)).unwrap(), content);
        }
        assert!(install_into(&root, false).unwrap().is_empty());
    }

    #[test]
    fn keeps_local_edits_unless_forced() {
        let dir = TempDir::new("edited");
        install_into(&dir.0, false).unwrap();
        let edited = dir.0.join(FILES[0].0);
        let missing = dir.0.join(FILES[1].0);
        fs::write(&edited, "mine").unwrap();
        fs::remove_file(&missing).unwrap();

        let error = install_into(&dir.0, false).unwrap_err().to_string();
        assert!(error.contains(FILES[0].0) && error.contains("--force"));
        assert!(!error.contains(FILES[1].0));
        assert_eq!(fs::read_to_string(&edited).unwrap(), "mine");
        assert!(!missing.exists(), "a refusal must not write anything");

        assert_eq!(install_into(&dir.0, true).unwrap(), [edited, missing]);
        assert!(install_into(&dir.0, false).unwrap().is_empty());
    }

    #[test]
    fn leaves_other_skills_alone() {
        let dir = TempDir::new("others");
        let other = dir.0.join("deploy/SKILL.md");
        fs::create_dir_all(other.parent().unwrap()).unwrap();
        fs::write(&other, "other").unwrap();
        install_into(&dir.0, true).unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), "other");
    }
}
