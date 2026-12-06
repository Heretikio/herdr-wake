//! The Sessions panel for the Herdr desktop app (`mods/herdr-wake-sessions`), built into the binary.
//!
//! `install` writes it into the app's mods folder when the app is installed (its home folder exists),
//! so installing or updating herdr-wake also updates the panel; the app reloads a mod when its files
//! change. Only files that differ are written, each replaced atomically. Files the panel no longer has
//! are left alone. The layout that shows the panel is the person's own and is never touched.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

include!(concat!(env!("OUT_DIR"), "/mod_files.rs"));

/// The mod's folder name, which its own code and the layout refer to.
pub const NAME: &str = "herdr-wake-sessions";

/// The app's home folder: `HERDR_APP_HOME` when it is an absolute path, else `~/.config/herdr-app`.
pub fn app_home(env: &BTreeMap<String, String>, home: &Path) -> PathBuf {
    match env.get("HERDR_APP_HOME").map(PathBuf::from) {
        Some(p) if p.is_absolute() => p,
        _ => home.join(".config/herdr-app"),
    }
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// Puts `FILES` in `<app home>/mods/herdr-wake-sessions`. `Ok(None)`: the app is not installed.
/// Otherwise the folder and how many files were (or, in a dry run, would be) written.
pub fn install(app_home: &Path, dry_run: bool) -> io::Result<Option<(PathBuf, usize)>> {
    if !app_home.is_dir() {
        return Ok(None);
    }
    let dir = app_home.join("mods").join(NAME);
    if is_link(&app_home.join("mods")) || is_link(&dir) {
        return Err(io::Error::other(format!(
            "{} is a symlink; not writing the panel through it",
            dir.display()
        )));
    }
    let changed: Vec<&(&str, &[u8])> = FILES
        .iter()
        .filter(|(name, bytes)| std::fs::read(dir.join(name)).ok().as_deref() != Some(*bytes))
        .collect();
    if dry_run || changed.is_empty() {
        return Ok(Some((dir, changed.len())));
    }
    std::fs::create_dir_all(&dir)?;
    for (name, bytes) in &changed {
        let path = dir.join(name);
        if is_link(&path) {
            return Err(io::Error::other(format!(
                "{} is a symlink; not writing through it",
                path.display()
            )));
        }
        let tmp = dir.join(format!(".{name}.tmp-{}", std::process::id()));
        std::fs::write(&tmp, bytes)?;
        if let Err(e) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    }
    Ok(Some((dir, changed.len())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_is_built_in() {
        let names: Vec<&str> = FILES.iter().map(|(n, _)| *n).collect();
        for want in ["main.js", "logic.mjs", "mod.json", "history.svg"] {
            assert!(names.contains(&want), "{want} missing from {names:?}");
        }
        assert!(!names
            .iter()
            .any(|n| n.ends_with(".d.ts") || n.starts_with("test_")));
    }

    #[test]
    fn writes_only_when_the_app_is_there_and_only_what_differs() {
        let root = std::env::temp_dir().join(format!("herdr-wake-appmod-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let app = root.join("herdr-app");
        assert_eq!(install(&app, false).unwrap(), None);
        std::fs::create_dir_all(&app).unwrap();
        let (dir, n) = install(&app, false).unwrap().unwrap();
        assert_eq!(n, FILES.len());
        assert_eq!(install(&app, false).unwrap().unwrap().1, 0);
        std::fs::write(dir.join("main.js"), "old").unwrap();
        assert_eq!(install(&app, true).unwrap().unwrap().1, 1);
        assert_eq!(std::fs::read_to_string(dir.join("main.js")).unwrap(), "old");
        assert_eq!(install(&app, false).unwrap().unwrap().1, 1);
        assert_ne!(std::fs::read_to_string(dir.join("main.js")).unwrap(), "old");
        let _ = std::fs::remove_dir_all(&root);
    }
}
