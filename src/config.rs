//! Settings in `~/.config/herdr-wake/config.toml` (see `paths::config_file`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

/// User settings. Every field is optional in the file; missing ones take the
/// defaults from `Config::default()`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Master switch: false means every terminal wakes to a plain shell.
    pub enabled: bool,
    /// Restore permission-bypass flags on resume.
    pub restore_bypass: bool,
    /// Resume attempts per terminal per boot.
    pub attempts: u8,
    /// Gap between agent starts after the first of a kind, in ms.
    pub stagger_ms: u64,
    /// How long the first agent of each kind starts alone, in ms.
    pub first_alone_ms: u64,
    /// Folders (and everything under them) that never resume.
    pub exclude_dirs: Vec<PathBuf>,
    /// How many sessions the history journal keeps (`herdr-wake resurrect`
    /// lists them). The oldest are pruned first. 0 keeps no journal.
    pub history_limit: usize,
    /// Whether `herdr-wake resurrect --summary` and `--prefetch-summaries`
    /// may make summaries with the local `claude` (which costs a little of
    /// your Claude usage). False stops that; Claude Code's own recaps and
    /// summaries made earlier still show.
    pub summaries: bool,
    /// Whether a Kiro CLI session that was cut off mid-turn is resumed with
    /// the message `continue`. Off by default: herdr-wake otherwise never
    /// sends anything to a resumed agent, and Kiro records an Esc the same
    /// way as a restart, so a turn stopped on purpose shortly before can run
    /// again.
    pub kiro_continue: bool,
    /// The program to resume an agent with instead of the one recorded, by
    /// agent name (`claude`, `codex`, `pi`, `opencode`, `kiro-cli`). For agents started
    /// through a wrapper (a script that sets up the environment, then runs
    /// the agent): the resume goes through the wrapper again. An absolute
    /// path, or one starting with `~/`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub programs: BTreeMap<String, PathBuf>,
    /// herdr-core's `shell` setting saved at install (None: core's default).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub real_shell: Option<Vec<String>>,
}

/// True when `cwd` is one of `dirs` (the `exclude_dirs` setting) or inside
/// one. A leading `~` in an entry means `home`; whole path components are
/// compared, so `~/private` does not cover `~/private-notes`; relative
/// entries (and `~name`) never match. The one rule for the wrapper, the
/// hook and the boot summary.
pub fn is_excluded(cwd: &Path, dirs: &[PathBuf], home: &Path) -> bool {
    dirs.iter().any(|d| {
        let d = match d.strip_prefix("~") {
            Ok(rest) => home.join(rest),
            Err(_) => d.clone(),
        };
        d.is_absolute() && cwd.starts_with(&d)
    })
}

impl Default for Config {
    fn default() -> Self {
        Config {
            enabled: true,
            restore_bypass: true,
            attempts: 3,
            stagger_ms: 1500,
            first_alone_ms: 8000,
            exclude_dirs: Vec::new(),
            history_limit: 500,
            summaries: true,
            kiro_continue: false,
            programs: BTreeMap::new(),
            real_shell: None,
        }
    }
}

/// The program `cfg` sets for agent `kind` (see `Config::programs`), with a
/// leading `~/` read as `home`. `None` when there is none.
pub fn program_for(cfg: &Config, kind: &str, home: &Path) -> Option<PathBuf> {
    let p = cfg.programs.get(kind)?;
    Some(match p.strip_prefix("~") {
        Ok(rest) if p.to_string_lossy().starts_with("~/") => home.join(rest),
        _ => p.clone(),
    })
}

impl Config {
    /// Reads `path`. A missing file gives the defaults; an unreadable or
    /// malformed file is an error.
    pub fn load(path: &Path) -> anyhow::Result<Config> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        toml_edit::de::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// Writes `path` atomically as a private file (`private::write`: 0600
    /// in a 0700 folder, never through a symlink). Keys and comments
    /// already in the file are kept; only the values change. A `None`
    /// `real_shell` removes that key.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let mut doc = match std::fs::read_to_string(path) {
            Ok(t) => t
                .parse::<toml_edit::DocumentMut>()
                .with_context(|| format!("parsing {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => toml_edit::DocumentMut::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let fresh = toml_edit::ser::to_document(self).context("encoding config")?;
        if self.real_shell.is_none() {
            doc.remove("real_shell");
        }
        if self.programs.is_empty() {
            doc.remove("programs");
        }
        for (key, item) in fresh.iter() {
            // A table (`programs`) is updated entry by entry, so the file
            // keeps its `[programs]` section and any comments in it.
            if let (Some(slot), Some(new)) = (doc.get_mut(key), item.as_inline_table()) {
                if let Some(old) = slot.as_table_like_mut() {
                    let stale: Vec<String> = old
                        .iter()
                        .map(|(k, _)| k.to_string())
                        .filter(|k| !new.contains_key(k))
                        .collect();
                    for k in stale {
                        old.remove(&k);
                    }
                    for (k, v) in new.iter() {
                        let v = toml_edit::Item::Value(v.clone());
                        match old.get_mut(k) {
                            Some(s) => *s = v,
                            None => {
                                old.insert(k, v);
                            }
                        }
                    }
                    continue;
                }
            }
            match doc.get_mut(key) {
                Some(slot) => *slot = item.clone(),
                None => match item.as_inline_table() {
                    // A new table is written as a `[section]`, like a person would.
                    Some(t) => {
                        doc.insert(key, toml_edit::Item::Table(t.clone().into_table()));
                    }
                    None => {
                        doc.insert(key, item.clone());
                    }
                },
            }
        }
        crate::private::write(path, doc.to_string().as_bytes())
            .with_context(|| format!("writing {}", path.display()))
    }
}
