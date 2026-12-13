//! Kiro CLI adapter. Source: `docs/research/agents-kiro.md`.
//!
//! # Hook contract
//!
//! Kiro CLI reads global hooks from `~/.kiro/hooks/*.json`. Install writes
//! `~/.kiro/hooks/herdr-wake.json` with two command hooks, each getting one
//! JSON object on stdin (payloads captured from kiro-cli 3.8.1):
//!
//! | Event | Hook trigger | Payload |
//! |---|---|---|
//! | `start` | `SessionStart` (a new session; not fired on `--resume-id`) | `{"session_id", "hook_event_name": "SessionStart", "cwd"}` |
//! | `prompt` | `UserPromptSubmit` (every prompt) | `{"session_id", "hook_event_name": "UserPromptSubmit", "cwd", "prompt"}` |
//!
//! Kiro has no session-end hook, so a quit is judged by the watcher (the
//! agent process ended while its shell lives on). Because a resumed session
//! fires no `SessionStart`, `prompt` records it at its first prompt; when the
//! terminal already holds a running record of the same session and process,
//! `prompt` is ignored, so a busy session costs a short process walk and one
//! label read per prompt.
//!
//! The process walk starts at `HERDR_WAKE_PPID` and goes up to the first
//! `kiro-cli` process. A one-shot run (`--no-interactive`) and a sub-agent
//! session (its `session.json` names a parent) are ignored. Above kiro-cli
//! the walk goes on to the process the shell started, which may be a
//! launcher such as `sbx run --client kiro-cli ...`: that process is the
//! one whose exit means a quit, and its command line is read as kiro-cli's.
//!
//! # Resume
//!
//! `cd <cwd> && kiro-cli chat <flags..> --resume-id <id>`. With the
//! `kiro_continue` setting on (off by default), the message `continue` is
//! added when the session was cut off mid-turn (see `interrupted`). A launcher that must wrap
//! kiro-cli again is set with `programs` in herdr-wake's config, for example
//! a script that runs `exec sbx run --client kiro-cli "$@"`.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{Agent, Ctx, Edit, EditKind, Observation, Plan};
use crate::config::Config;
use crate::core::TerminalId;
use crate::platform::{Platform, ProcInfo};
use crate::record::{self, AgentKind, Record, State};

/// The env key the hook command sets to its own parent pid.
const PPID_ENV: &str = "HERDR_WAKE_PPID";
/// The env var the wake engine sets on every resumed agent.
const SUPERVISED: &str = "HERDR_WAKE_SUPERVISED";
/// How many processes up from `HERDR_WAKE_PPID` to look for kiro-cli: the
/// hook's shell, Kiro's node and bun workers, and kiro-cli itself.
const MAX_WALK: usize = 12;
/// How many launchers may sit between the shell and kiro-cli.
const MAX_LAUNCHERS: usize = 6;
/// The message a session that was mid-turn is resumed with.
pub const CONTINUE_PROMPT: &str = "continue";
/// Shells: the process right under one of these is the agent's launch.
/// Also `herdr-wake`, whose `shell` wrapper runs a resumed agent. A shell
/// missing here would itself be taken for a launcher and recorded as the
/// agent, so a quit would never be seen.
const SHELLS: &[&str] = &[
    "zsh",
    "bash",
    "sh",
    "dash",
    "fish",
    "ksh",
    "mksh",
    "yash",
    "tcsh",
    "csh",
    "nu",
    "xonsh",
    "elvish",
    "pwsh",
    "ion",
    "osh",
    "ysh",
    "herdr-wake",
];

#[derive(Debug, Default)]
pub struct Kiro;

#[derive(Deserialize, Default)]
#[serde(default)]
struct Payload {
    session_id: String,
    hook_event_name: String,
    cwd: String,
}

/// The fields of Kiro's `session.json` this adapter reads.
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct SessionFile {
    status: Option<String>,
    parent_session_id: Option<String>,
    created_reason: Option<String>,
    workspace_paths: Vec<PathBuf>,
    root_paths: Vec<PathBuf>,
}

/// A sub-agent's session, which its parent runs and resumes. A session with
/// a parent is a sub-agent unless Kiro says it was made another way: a
/// `tangent` (a conversation forked from another) is the user's own.
fn is_subagent(sf: &SessionFile) -> bool {
    match sf.created_reason.as_deref() {
        Some("subagent") => true,
        Some(_) => false,
        None => sf.parent_session_id.is_some(),
    }
}

/// `~/.kiro/sessions`.
pub fn sessions_root(home: &Path) -> PathBuf {
    home.join(".kiro/sessions")
}

/// The folder of session `id`: `~/.kiro/sessions/<workspace hash>/<id>`.
pub fn session_dir(home: &Path, id: &str) -> Option<PathBuf> {
    let root = sessions_root(home);
    std::fs::read_dir(&root)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path().join(id))
        .find(|d| d.join("session.json").is_file())
}

fn read_session(home: &Path, id: &str) -> Option<SessionFile> {
    let dir = session_dir(home, id)?;
    let text = std::fs::read_to_string(dir.join("session.json")).ok()?;
    serde_json::from_str(&text).ok()
}

fn base(s: &str) -> &str {
    s.rsplit('/').next().unwrap_or(s)
}

/// True for the kiro-cli program itself (any build or launcher path).
fn is_kiro_cli(p: &ProcInfo) -> bool {
    p.argv.first().is_some_and(|a| base(a) == "kiro-cli")
        || p.exe.file_name().is_some_and(|n| n == "kiro-cli")
}

/// The words after `--client kiro-cli` (or `--client=kiro-cli`) in a
/// launcher's command line, when it names kiro-cli as its client.
fn after_client(argv: &[String]) -> Option<&[String]> {
    let mut i = 1;
    while i < argv.len() {
        match argv[i].as_str() {
            "--client" if argv.get(i + 1).is_some_and(|c| c == "kiro-cli") => {
                return Some(&argv[i + 2..])
            }
            "--client=kiro-cli" => return Some(&argv[i + 1..]),
            _ => i += 1,
        }
    }
    None
}

/// The command line as kiro-cli would read it: a launcher's
/// `sbx run --client kiro-cli <args>` becomes `kiro-cli <args>`.
pub fn launch_argv(argv: &[String]) -> Vec<String> {
    if argv.first().is_some_and(|a| base(a) == "kiro-cli") {
        let mut out = vec!["kiro-cli".to_string()];
        out.extend(argv[1..].iter().cloned());
        return out;
    }
    match after_client(argv) {
        Some(rest) => {
            let mut out = vec!["kiro-cli".to_string()];
            out.extend(rest.iter().cloned());
            out
        }
        None => argv.to_vec(),
    }
}

/// True for a process that launches kiro-cli: kiro-cli itself, or a
/// launcher whose `--client` is kiro-cli.
pub fn looks_like_kiro(p: &ProcInfo) -> bool {
    is_kiro_cli(p) || after_client(&p.argv).is_some()
}

/// True for a one-shot run: `--no-interactive` among kiro-cli's words.
fn one_shot(argv: &[String]) -> bool {
    argv.iter().skip(1).any(|a| a == "--no-interactive")
}

fn is_shell_or_core(p: &ProcInfo) -> bool {
    let name = p
        .argv
        .first()
        .map(|a| base(a).trim_start_matches('-'))
        .unwrap_or("");
    SHELLS.contains(&name) || name.starts_with("herdr-core")
}

/// The kiro-cli process above `pid` (itself included), within `MAX_WALK`.
fn find_kiro(platform: &dyn Platform, mut pid: u32) -> Option<ProcInfo> {
    for _ in 0..MAX_WALK {
        if pid <= 1 {
            return None;
        }
        let p = platform.process(pid)?;
        if is_kiro_cli(&p) {
            return Some(p);
        }
        pid = p.ppid;
    }
    None
}

/// The process the shell (or core) started for `kiro`: kiro-cli itself, or
/// the launcher above it.
fn launch_of(platform: &dyn Platform, kiro: ProcInfo) -> ProcInfo {
    let mut top = kiro;
    for _ in 0..MAX_LAUNCHERS {
        let Some(parent) = (top.ppid > 1).then(|| platform.process(top.ppid)).flatten() else {
            break;
        };
        if is_shell_or_core(&parent) {
            break;
        }
        top = parent;
    }
    top
}

/// The terminal's running record already names `session_id` and `agent_pid`.
fn already_recorded(ctx: &mut Ctx, session_id: &str, agent_pid: u32) -> bool {
    let Some(t) = ctx.env.get("HC_TERMINAL_ID").filter(|v| !v.is_empty()) else {
        return false;
    };
    let Ok(term) = ctx.core.get(&TerminalId(t.clone())) else {
        return false;
    };
    record::of_terminal(&term).is_some_and(|r| {
        r.agent == AgentKind::Kiro
            && r.state == State::Running
            && r.session_id == session_id
            && r.agent_proc.is_some_and(|a| a.pid == agent_pid)
    })
}

/// What a flag needs after it.
#[derive(Clone, Copy)]
enum Arity {
    None,
    Next,
}

#[derive(Clone, Copy, PartialEq)]
enum Verdict {
    Restore,
    /// Restored only when `restore_bypass` is on.
    Bypass,
    Drop,
}

/// `kiro-cli chat --help` in 3.8.1, with the policy from
/// `docs/research/agents-kiro.md`.
const FLAGS: &[(&[&str], Arity, Verdict)] = &[
    (&["--agent"], Arity::Next, Verdict::Restore),
    (&["--model"], Arity::Next, Verdict::Restore),
    (&["--effort"], Arity::Next, Verdict::Restore),
    (&["--mode"], Arity::Next, Verdict::Restore),
    (&["--agent-engine"], Arity::Next, Verdict::Restore),
    (&["--wrap", "-w"], Arity::Next, Verdict::Restore),
    (&["--trust-workspace"], Arity::None, Verdict::Restore),
    (&["--require-mcp-startup"], Arity::None, Verdict::Restore),
    (&["--tui"], Arity::None, Verdict::Restore),
    (&["--legacy-ui"], Arity::None, Verdict::Restore),
    (&["--v2"], Arity::None, Verdict::Restore),
    (&["--v3"], Arity::None, Verdict::Restore),
    (&["--trust-all-tools", "-a"], Arity::None, Verdict::Bypass),
    (&["--trust-tools"], Arity::Next, Verdict::Bypass),
    (&["--resume", "-r"], Arity::None, Verdict::Drop),
    (&["--resume-id"], Arity::Next, Verdict::Drop),
    (&["--resume-picker"], Arity::None, Verdict::Drop),
    (&["--sessions"], Arity::None, Verdict::Drop),
    (&["--no-interactive"], Arity::None, Verdict::Drop),
    (&["--list-sessions", "-l"], Arity::None, Verdict::Drop),
    (&["--all-cwds"], Arity::None, Verdict::Drop),
    (&["--list-models"], Arity::None, Verdict::Drop),
    (&["--format", "-f"], Arity::Next, Verdict::Drop),
    (&["--output-format"], Arity::Next, Verdict::Drop),
    (&["--delete-session", "-d"], Arity::Next, Verdict::Drop),
    (&["--session-source"], Arity::Next, Verdict::Drop),
    (&["--cloud"], Arity::None, Verdict::Drop),
    (&["--repo"], Arity::Next, Verdict::Drop),
    (&["--verbose", "-v"], Arity::None, Verdict::Drop),
    (&["--help", "-h"], Arity::None, Verdict::Drop),
];

/// The restorable flags of a kiro-cli command line (`argv[0]` is the
/// program; an optional `chat` subcommand follows it). Positional words (an
/// initial message) and unknown flags are dropped.
fn filter_flags(argv: &[String], cfg: &Config) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 1;
    if argv.get(1).is_some_and(|a| a == "chat") {
        i = 2;
    }
    while i < argv.len() {
        let arg = argv[i].as_str();
        if arg == "--" {
            break;
        }
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v)),
            _ => (arg, None),
        };
        let Some(&(_, arity, verdict)) = FLAGS.iter().find(|(names, _, _)| names.contains(&name))
        else {
            i += 1;
            continue;
        };
        let value = match (arity, inline) {
            (Arity::None, _) => None,
            (Arity::Next, Some(v)) => Some(v),
            (Arity::Next, None) => argv.get(i + 1).map(String::as_str),
        };
        let keep = match verdict {
            Verdict::Restore => true,
            Verdict::Bypass => cfg.restore_bypass,
            Verdict::Drop => false,
        };
        let usable = matches!(arity, Arity::None)
            || value.is_some_and(|v| !v.is_empty() && !v.starts_with('-'));
        if keep && usable {
            out.push(name.to_string());
            out.extend(value.map(str::to_string));
        }
        i += 1 + usize::from(matches!(arity, Arity::Next) && inline.is_none());
    }
    out
}

/// What `adopt` learns about a running kiro launch `p` without a hook: its
/// session from Kiro's session locks (`<session>/.lock` names the pid that
/// holds it), the one held by a process under `p` on this boot.
pub fn adoptable(
    platform: &dyn Platform,
    p: &ProcInfo,
    home: &Path,
) -> Result<(String, PathBuf, Vec<String>), String> {
    if one_shot(&launch_argv(&p.argv)) {
        return Err("is a one-shot run".into());
    }
    #[derive(Deserialize)]
    struct Lock {
        pid: u32,
        #[serde(default)]
        linux_boot_id: Option<String>,
        #[serde(default)]
        started_at: Option<String>,
    }
    let boot = platform.boot_id();
    let under = |mut pid: u32| {
        for _ in 0..MAX_WALK + MAX_LAUNCHERS {
            if pid == p.pid {
                return true;
            }
            match platform.process(pid) {
                Some(q) if q.ppid > 1 => pid = q.ppid,
                _ => return false,
            }
        }
        false
    };
    let mut found: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    let root = sessions_root(home);
    for ws in
        std::fs::read_dir(&root).map_err(|e| format!("cannot read {}: {e}", root.display()))?
    {
        let Ok(ws) = ws else { continue };
        let Ok(sessions) = std::fs::read_dir(ws.path()) else {
            continue;
        };
        for s in sessions.filter_map(Result::ok) {
            let dir = s.path();
            let Ok(text) = std::fs::read_to_string(dir.join(".lock")) else {
                continue;
            };
            let Ok(lock) = serde_json::from_str::<Lock>(&text) else {
                continue;
            };
            if lock
                .linux_boot_id
                .as_deref()
                .is_some_and(|b| !boot.contains(b) && !b.contains(&boot))
            {
                continue;
            }
            if !under(lock.pid) || reused_pid(platform, lock.pid, lock.started_at.as_deref()) {
                continue;
            }
            let id = s.file_name().to_string_lossy().into_owned();
            let Some(sf) = read_session(home, &id) else {
                continue;
            };
            if is_subagent(&sf) {
                continue;
            }
            let Some(cwd) = sf
                .workspace_paths
                .first()
                .or(sf.root_paths.first())
                .cloned()
            else {
                continue;
            };
            let mtime = std::fs::metadata(dir.join("session.json"))
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            found.push((mtime, id, cwd));
        }
    }
    found.sort();
    let (_, id, cwd) = found
        .pop()
        .ok_or_else(|| "holds no session lock under this process".to_string())?;
    Ok((id, cwd, launch_argv(&p.argv)))
}

/// How much later than its lock's `started_at` the lock's process may have
/// started. Kiro writes the lock a few seconds after its worker starts.
const LOCK_SLACK_MS: u64 = 5_000;

/// True when the process now at `pid` started after the lock naming it was
/// written: the pid was reused, after a reboot or later. Kiro's lock on macOS
/// has no boot id, so this is what keeps a stale lock from a session before
/// the reboot off another process.
fn reused_pid(platform: &dyn Platform, pid: u32, started_at: Option<&str>) -> bool {
    let Some(at) = started_at.and_then(parse_utc_ms) else {
        return false;
    };
    platform
        .process(pid)
        .and_then(|q| platform.started_ms(&q))
        .is_some_and(|start| start > at + LOCK_SLACK_MS)
}

/// How long before the resume a cancelled turn still counts as cut off by
/// the restart rather than by the user (Esc). A restart cancels the running
/// turn exactly as Esc does, so time is the only difference.
pub const CONTINUE_WINDOW_MS: u64 = 15 * 60 * 1000;
/// How much of the end of `messages.jsonl` is read.
const TAIL_BYTES: u64 = 512 * 1024;

/// The last `TAIL_BYTES` of `path`.
fn read_tail(path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TAIL_BYTES)))
        .ok()?;
    let mut buf = Vec::new();
    f.take(TAIL_BYTES).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// Milliseconds since the epoch of an RFC 3339 UTC time such as
/// `2026-12-05T19:47:39.123Z`; `None` for anything else.
pub fn parse_utc_ms(t: &str) -> Option<u64> {
    let b = t.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || !t.ends_with('Z') {
        return None;
    }
    let n = |r: std::ops::Range<usize>| t.get(r)?.parse::<u64>().ok();
    let (y, mo, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (h, mi, s) = (n(11..13)?, n(14..16)?, n(17..19)?);
    let ms = match t.get(19..20) {
        Some(".") => {
            let frac = &t[20..t.len() - 1];
            let digits: String = frac.chars().take(3).collect();
            format!("{digits:0<3}").parse::<u64>().ok()?
        }
        _ => 0,
    };
    if !(1..=12).contains(&mo) || d == 0 || d > 31 || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    // Days from 1970-01-01 (civil-from-days inverse, Howard Hinnant).
    let (y, mo) = if mo <= 2 {
        (y - 1, mo + 9)
    } else {
        (y, mo - 3)
    };
    let era = y / 400;
    let yoe = y - era * 400;
    let doy = (153 * mo + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = (era * 146_097 + doe).checked_sub(719_468)?;
    Some(((days * 24 + h) * 60 + mi) * 60_000 + s * 1000 + ms)
}

/// True when the session was cut off mid-turn: its status still says
/// `in_progress` (a hard kill), its transcript ends in a turn that never
/// ended, or its last turn was cancelled within `CONTINUE_WINDOW_MS` of
/// `now_ms` (a restart sends the same cancel as Esc).
pub fn interrupted(status: Option<&str>, tail: &str, now_ms: u64) -> bool {
    if status == Some("in_progress") {
        return true;
    }
    let mut last: Option<(bool, Option<String>, Option<u64>)> = None;
    for line in tail.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let payload = &v["payload"];
        let at = v["timestamp"].as_str().and_then(parse_utc_ms);
        match payload["type"].as_str() {
            Some("turn_start") => last = Some((false, None, at)),
            Some("turn_end") => {
                last = Some((true, payload["stopReason"].as_str().map(str::to_string), at))
            }
            _ => {}
        }
    }
    match last {
        Some((false, _, _)) => true,
        Some((true, Some(reason), Some(at))) if reason == "cancelled" => {
            now_ms.saturating_sub(at) <= CONTINUE_WINDOW_MS
        }
        _ => false,
    }
}

impl Agent for Kiro {
    fn kind(&self) -> AgentKind {
        AgentKind::Kiro
    }

    fn observe(&self, event: &str, payload: &[u8], ctx: &mut Ctx) -> Observation {
        if event != "start" && event != "prompt" {
            return Observation::Ignore("unknown event");
        }
        let Ok(p) = serde_json::from_slice::<Payload>(payload) else {
            return Observation::Ignore("unreadable payload");
        };
        let expected = if event == "start" {
            "SessionStart"
        } else {
            "UserPromptSubmit"
        };
        if !p.hook_event_name.is_empty() && p.hook_event_name != expected {
            return Observation::Ignore("unexpected hook event");
        }
        if !crate::trust::valid_session_id(&p.session_id) {
            return Observation::Ignore("no usable session id");
        }
        let cwd = PathBuf::from(&p.cwd);
        if !cwd.is_absolute() {
            return Observation::Ignore("no absolute cwd");
        }
        let Some(ppid) = ctx
            .env
            .get(PPID_ENV)
            .and_then(|v| v.trim().parse::<u32>().ok())
        else {
            return Observation::Ignore("no parent pid");
        };
        let Some(kiro) = find_kiro(ctx.platform, ppid) else {
            return Observation::Ignore("no kiro-cli process above the hook");
        };
        if one_shot(&kiro.argv) {
            return Observation::Ignore("one-shot run");
        }
        let launch = launch_of(ctx.platform, kiro);
        if event == "prompt" && already_recorded(ctx, &p.session_id, launch.pid) {
            return Observation::Ignore("already recorded");
        }
        if let Some(sf) = read_session(ctx.home, &p.session_id) {
            if is_subagent(&sf) {
                return Observation::Ignore("sub-agent");
            }
        }
        Observation::Started {
            session_id: p.session_id,
            session_file: None,
            cwd,
            terminal: None,
            agent_pid: Some(launch.pid),
            argv: Some(launch_argv(&launch.argv)),
        }
    }

    fn restorable_flags(&self, argv: &[String], cfg: &Config) -> Vec<String> {
        filter_flags(&launch_argv(argv), cfg)
    }

    fn resume_plan(&self, rec: &Record, ctx: &mut Ctx) -> Plan {
        if !rec.cwd.is_dir() {
            return Plan::Permanent("folder missing".into());
        }
        let Some(session) = read_session(ctx.home, &rec.session_id) else {
            return Plan::Permanent("session not found".into());
        };
        let mut launch = vec!["kiro-cli".to_string()];
        launch.extend(rec.flags.iter().cloned());
        let mut argv = vec![rec.bin.to_string_lossy().into_owned(), "chat".to_string()];
        argv.extend(filter_flags(&launch, ctx.cfg));
        argv.push("--resume-id".into());
        argv.push(rec.session_id.clone());
        if ctx.cfg.kiro_continue {
            let messages = session_dir(ctx.home, &rec.session_id).map(|d| d.join("messages.jsonl"));
            let tail = messages.as_deref().and_then(read_tail).unwrap_or_default();
            if interrupted(session.status.as_deref(), &tail, ctx.platform.now_ms()) {
                argv.push(CONTINUE_PROMPT.into());
            }
        }
        let mut env = rec.env.clone();
        env.insert(SUPERVISED.into(), "1".into());
        Plan::Run {
            argv,
            env,
            cwd: rec.cwd.clone(),
            before: Vec::new(),
            confirm_within_ms: None,
        }
    }

    fn present(&self, ctx: &Ctx) -> bool {
        super::installed(self.kind(), &ctx.home.join(".kiro"), ctx.env)
    }

    fn integration(&self, bin: &Path, ctx: &mut Ctx) -> Vec<Edit> {
        let quoted = crate::wake::shell_quote(&bin.to_string_lossy());
        let hook = |trigger: &str, event: &str| {
            serde_json::json!({
                "name": format!("herdr-wake {event}"),
                "description": "herdr-wake: records this session on its herdr-core terminal so it can be resumed after a reboot",
                "trigger": trigger,
                "timeout": 10,
                "action": {"type": "command", "command": format!("{quoted} hook kiro-cli {event}")}
            })
        };
        let body = serde_json::json!({
            "version": "v1",
            "hooks": [hook("SessionStart", "start"), hook("UserPromptSubmit", "prompt")]
        });
        vec![Edit {
            path: ctx.home.join(".kiro/hooks/herdr-wake.json"),
            kind: EditKind::WriteFile {
                body: serde_json::to_string_pretty(&body).unwrap_or_default() + "\n",
                mode: 0o644,
            },
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn launcher_command_line_reads_as_kiro_cli() {
        assert_eq!(
            launch_argv(&s(&["sbx", "run", "--client", "kiro-cli", "--resume"])),
            s(&["kiro-cli", "--resume"])
        );
        assert_eq!(
            launch_argv(&s(&[
                "/x/sbx",
                "run",
                "--client=kiro-cli",
                "chat",
                "--agent",
                "a"
            ])),
            s(&["kiro-cli", "chat", "--agent", "a"])
        );
        assert_eq!(
            launch_argv(&s(&["/home/u/.local/opt/bin/kiro-cli", "--v3"])),
            s(&["kiro-cli", "--v3"])
        );
    }

    #[test]
    fn flags_keep_agent_and_model_and_drop_resume_and_messages() {
        let cfg = Config {
            restore_bypass: false,
            ..Config::default()
        };
        let got = filter_flags(
            &s(&[
                "kiro-cli",
                "chat",
                "--agent",
                "kiro_default",
                "--model=opus",
                "--resume",
                "--resume-id",
                "sess_x",
                "hello",
                "-a",
            ]),
            &cfg,
        );
        assert_eq!(got, s(&["--agent", "kiro_default", "--model", "opus"]));
        let bypass = Config {
            restore_bypass: true,
            ..Config::default()
        };
        let got = filter_flags(&s(&["kiro-cli", "-a", "--trust-tools", "fs_read"]), &bypass);
        assert_eq!(got, s(&["-a", "--trust-tools", "fs_read"]));
    }

    #[test]
    fn one_shot_runs_are_recognized() {
        assert!(one_shot(&s(&[
            "kiro-cli",
            "chat",
            "--no-interactive",
            "hi"
        ])));
        assert!(!one_shot(&s(&["kiro-cli", "--resume"])));
    }

    #[test]
    fn looks_like_kiro_knows_the_launcher() {
        let p = ProcInfo::new(10, 1, 0, s(&["sbx", "run", "--client", "kiro-cli"]));
        assert!(looks_like_kiro(&p));
        let q = ProcInfo::new(11, 1, 0, s(&["sbx", "run", "--client", "claude"]));
        assert!(!looks_like_kiro(&q));
    }

    #[test]
    fn utc_times_parse_to_epoch_ms() {
        assert_eq!(parse_utc_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_utc_ms("2026-12-05T19:47:39.123Z"),
            Some(1_796_500_059_123)
        );
        assert_eq!(parse_utc_ms("2026-13-05T19:47:39Z"), None);
    }

    /// A Kiro session folder whose lock names `pid`, written as Kiro on
    /// macOS writes it: no boot id.
    fn mac_session(home: &Path, id: &str, pid: u32, started_at: &str) {
        let dir = sessions_root(home).join("ws").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(".lock"),
            format!("{{\"pid\":{pid},\"started_at\":\"{started_at}\"}}"),
        )
        .unwrap();
        std::fs::write(
            dir.join("session.json"),
            format!("{{\"id\":\"{id}\",\"workspacePaths\":[\"/w\"],\"rootPaths\":[\"/w\"],\"status\":\"idle\"}}"),
        )
        .unwrap();
    }

    #[test]
    fn adopt_skips_a_macos_lock_whose_pid_started_after_it() {
        let home = tempfile::tempdir().unwrap();
        let at = "2026-12-08T19:59:35.689Z";
        let at_us = parse_utc_ms(at).unwrap() * 1000;
        let fake = crate::platform::fake::FakePlatform::new();
        let shell_child = ProcInfo::new(100, 1, 0, s(&["kiro-cli"]));
        fake.add_process(shell_child.clone());
        // The worker that wrote the lock started two seconds before it.
        fake.add_process(ProcInfo::new(101, 100, at_us - 2_000_000, s(&["bun"])));
        mac_session(home.path(), "sess_live", 101, at);
        let (id, cwd, _) = adoptable(&fake, &shell_child, home.path()).unwrap();
        assert_eq!((id.as_str(), cwd), ("sess_live", PathBuf::from("/w")));

        // After a reboot the same pid belongs to a process that started later.
        fake.remove_process(101);
        fake.add_process(ProcInfo::new(101, 100, at_us + 3_600_000_000, s(&["bun"])));
        assert!(adoptable(&fake, &shell_child, home.path()).is_err());
    }

    fn line(t: &str, payload: &str) -> String {
        format!("{{\"timestamp\":\"{t}\",\"payload\":{payload}}}\n")
    }

    #[test]
    fn turns_cut_off_by_a_restart_are_interrupted() {
        let now = parse_utc_ms("2026-12-05T20:00:00Z").unwrap();
        let start = line("2026-12-05T19:50:00Z", r#"{"type":"turn_start"}"#);
        let cancel = line(
            "2026-12-05T19:55:00Z",
            r#"{"type":"turn_end","stopReason":"cancelled"}"#,
        );
        let old_cancel = line(
            "2026-12-05T19:00:00Z",
            r#"{"type":"turn_end","stopReason":"cancelled"}"#,
        );
        let done = line(
            "2026-12-05T19:55:00Z",
            r#"{"type":"turn_end","stopReason":"end_turn"}"#,
        );
        assert!(interrupted(Some("in_progress"), "", now));
        assert!(interrupted(Some("idle"), &start, now));
        assert!(interrupted(Some("idle"), &(start.clone() + &cancel), now));
        assert!(!interrupted(
            Some("idle"),
            &(start.clone() + &old_cancel),
            now
        ));
        assert!(!interrupted(Some("idle"), &(start + &done), now));
        assert!(!interrupted(Some("idle"), "", now));
    }
}
