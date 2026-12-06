//! The names people gave their sessions with `/rename`, for the desktop app's tab names
//! (`status --json --names`).
//!
//! Claude Code appends `{"type":"custom-title","customTitle":...}` to the session's transcript on
//! every `/rename`; the last one wins. A transcript only grows, so each is read once and after that
//! only from where the last read stopped. The offsets and names are kept in a private cache
//! (`<state>/names.json`), so asking every few seconds costs what was written since.
//!
//! Codex appends the names it makes up itself to the same index as the ones you choose, with nothing
//! that tells them apart, so Codex sessions have no name here (a tab can still name them).

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::transcripts::{tidy, HIDDEN_TITLE};

/// The cache's file name in the state folder.
pub const CACHE_FILE: &str = "names.json";

const CACHE_VERSION: u32 = 1;

/// A rename line is short; a longer line is a message that mentions the word, never parsed.
const MAX_LINE: usize = 8192;

const MARKER: &[u8] = b"\"custom-title\"";

#[derive(Debug, Default, Serialize, Deserialize)]
struct Cache {
    v: u32,
    files: BTreeMap<String, Entry>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Entry {
    /// Bytes read so far: always the end of a whole line.
    offset: u64,
    /// The file read (device, inode): a transcript replaced by another is read again from the start.
    file: (u64, u64),
    name: Option<String>,
}

/// The name in one transcript line, `Some(None)` for a rename that clears it, `None` for any other line.
fn rename_in(line: &[u8]) -> Option<Option<String>> {
    if line.len() > MAX_LINE || !line.windows(MARKER.len()).any(|w| w == MARKER) {
        return None;
    }
    let v: Value = serde_json::from_slice(line).ok()?;
    if v.get("type").and_then(Value::as_str) != Some("custom-title") {
        return None;
    }
    let name = v
        .get("customTitle")
        .and_then(Value::as_str)
        .map(tidy)
        .filter(|t| !t.is_empty() && t != HIDDEN_TITLE);
    Some(name)
}

/// Brings `entry` up to date with `path`. False when the file cannot be read.
fn refresh(path: &Path, entry: &mut Entry) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let Ok(md) = f.metadata() else {
        return false;
    };
    let file = (md.dev(), md.ino());
    if file != entry.file || md.len() < entry.offset {
        *entry = Entry {
            file,
            ..Entry::default()
        };
    }
    if md.len() == entry.offset || f.seek(SeekFrom::Start(entry.offset)).is_err() {
        return true;
    }
    let mut reader = BufReader::new(f);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            // A line still being written is left for the next read.
            Ok(n) if n > 0 && line.ends_with(b"\n") => entry.offset += n as u64,
            _ => break,
        }
        if let Some(name) = rename_in(&line) {
            entry.name = name;
        }
    }
    true
}

/// The `/rename` names of Claude Code sessions, by session id, from `(session id, transcript)` pairs.
/// Sessions without one are left out. The cache in `state_dir` keeps only the transcripts asked for.
pub fn claude_names(state_dir: &Path, sessions: &[(String, PathBuf)]) -> BTreeMap<String, String> {
    let path = state_dir.join(CACHE_FILE);
    let before: Cache = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .filter(|c: &Cache| c.v == CACHE_VERSION)
        .unwrap_or_default();
    let mut after = Cache {
        v: CACHE_VERSION,
        files: BTreeMap::new(),
    };
    let mut names = BTreeMap::new();
    for (id, transcript) in sessions {
        let key = transcript.to_string_lossy().into_owned();
        let mut entry = before.files.get(&key).cloned().unwrap_or_default();
        if !refresh(transcript, &mut entry) {
            continue;
        }
        if let Some(name) = &entry.name {
            names.insert(id.clone(), name.clone());
        }
        after.files.insert(key, entry);
    }
    if after.files != before.files {
        if let Ok(bytes) = serde_json::to_vec(&after) {
            let _ = crate::private::write(&path, &bytes);
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmp(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("herdr-wake-names-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn last_rename_wins_and_only_new_lines_are_read() {
        let dir = tmp("last");
        let t = dir.join("s.jsonl");
        let mut f = File::create(&t).unwrap();
        writeln!(
            f,
            r#"{{"type":"user","message":"about \"custom-title\" lines"}}"#
        )
        .unwrap();
        writeln!(
            f,
            r#"{{"type":"custom-title","customTitle":"first","sessionId":"s"}}"#
        )
        .unwrap();
        writeln!(
            f,
            r#"{{"type":"custom-title","customTitle":"  second   name ","sessionId":"s"}}"#
        )
        .unwrap();
        let state = dir.join("state");
        let pairs = vec![("s".to_string(), t.clone())];
        assert_eq!(
            claude_names(&state, &pairs).get("s").map(String::as_str),
            Some("second name")
        );

        // A line still being written waits; once whole, it counts.
        write!(f, r#"{{"type":"custom-title","customTitle":"third""#).unwrap();
        assert_eq!(
            claude_names(&state, &pairs).get("s").map(String::as_str),
            Some("second name")
        );
        writeln!(f, r#","sessionId":"s"}}"#).unwrap();
        assert_eq!(
            claude_names(&state, &pairs).get("s").map(String::as_str),
            Some("third")
        );

        // The cache holds an offset at the end of the file, not the whole text.
        let cache: Cache =
            serde_json::from_slice(&std::fs::read(state.join(CACHE_FILE)).unwrap()).unwrap();
        let e = cache.files.values().next().unwrap();
        assert_eq!(e.offset, std::fs::metadata(&t).unwrap().len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cleared_or_secret_name_is_none() {
        assert_eq!(
            rename_in(br#"{"type":"custom-title","customTitle":""}"#),
            Some(None)
        );
        assert_eq!(rename_in(br#"{"type":"ai-title","aiTitle":"x"}"#), None);
        let secret = br#"{"type":"custom-title","customTitle":"sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}"#;
        assert_eq!(rename_in(secret), Some(None));
    }

    #[test]
    fn a_replaced_file_is_read_again_and_unasked_files_leave_the_cache() {
        let dir = tmp("replaced");
        let (a, b) = (dir.join("a.jsonl"), dir.join("b.jsonl"));
        std::fs::write(&a, "{\"type\":\"custom-title\",\"customTitle\":\"old\"}\n").unwrap();
        std::fs::write(&b, "{\"type\":\"custom-title\",\"customTitle\":\"bee\"}\n").unwrap();
        let state = dir.join("state");
        let both = vec![("a".to_string(), a.clone()), ("b".to_string(), b.clone())];
        assert_eq!(claude_names(&state, &both).len(), 2);
        // A new, longer file in a's place.
        let _ = std::fs::remove_file(&a);
        std::fs::write(
            &a,
            "{\"type\":\"user\"}\n{\"type\":\"custom-title\",\"customTitle\":\"new\"}\n",
        )
        .unwrap();
        let only_a = vec![("a".to_string(), a.clone())];
        assert_eq!(
            claude_names(&state, &only_a).get("a").map(String::as_str),
            Some("new")
        );
        let cache: Cache =
            serde_json::from_slice(&std::fs::read(state.join(CACHE_FILE)).unwrap()).unwrap();
        assert_eq!(cache.files.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
