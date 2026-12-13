//! Kiro CLI adapter, driven through the `Agent` interface with the fakes
//! and payload fixtures under `tests/fixtures/kiro/`.

mod common;

use std::path::{Path, PathBuf};

use common::Fixture;
use herdr_wake::agents::kiro::{Kiro, CONTINUE_PROMPT};
use herdr_wake::agents::{self, Agent, EditKind, Observation, Plan};
use herdr_wake::platform::ProcInfo;
use herdr_wake::record::{AgentKind, Record};

const ID: &str = "sess_00000000-0000-4000-8000-000000000001";

fn fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/kiro")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// The tree a kiro hook sees on a desktop that starts it through a sandbox launcher: zsh (300) runs
/// `sbx run --client kiro-cli <args>` (400), whose launcher (450) runs
/// kiro-cli (500), whose node worker (600) runs the hook's `sh -c` (700).
fn with_kiro(f: &mut Fixture, launcher_args: &[&str], kiro_args: &[&str]) {
    f.platform
        .add_process(ProcInfo::new(300, 200, 1_300, strings(&["/bin/zsh"])));
    let mut launcher = vec!["sbx", "run", "--client", "kiro-cli"];
    launcher.extend_from_slice(launcher_args);
    f.platform
        .add_process(ProcInfo::new(400, 300, 1_400, strings(&launcher)));
    f.platform.add_process(ProcInfo::new(
        450,
        400,
        1_450,
        strings(&["/opt/sbx/libexec/launcher", "--session-id", "x"]),
    ));
    let mut kiro = vec!["/opt/tools/kiro-cli/3.8.1/kiro-cli"];
    kiro.extend_from_slice(kiro_args);
    f.platform
        .add_process(ProcInfo::new(500, 450, 1_500, strings(&kiro)));
    f.platform.add_process(ProcInfo::new(
        600,
        500,
        1_600,
        strings(&["/opt/kiro/node", "acp-server.js"]),
    ));
    f.platform.add_process(ProcInfo::new(
        700,
        600,
        1_700,
        strings(&["/bin/sh", "-c", "'/opt/hw/herdr-wake' hook kiro-cli start"]),
    ));
    f.env.insert("HERDR_WAKE_PPID".into(), "700".into());
}

fn session_file(home: &Path, id: &str, body: &str) {
    let dir = home.join(".kiro/sessions/ws").join(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("session.json"), body).unwrap();
}

#[test]
fn session_start_records_the_launcher_as_the_agent() {
    let mut f = Fixture::temp();
    with_kiro(&mut f, &["--resume"], &["--resume"]);
    let obs = Kiro.observe("start", &fixture("session_start.json"), &mut f.ctx());
    assert_eq!(
        obs,
        Observation::Started {
            session_id: ID.into(),
            session_file: None,
            cwd: PathBuf::from("/home/u/proj"),
            terminal: None,
            agent_pid: Some(400),
            argv: Some(strings(&["kiro-cli", "--resume"])),
        }
    );
}

#[test]
fn a_prompt_records_a_resumed_session_that_sent_no_start() {
    let mut f = Fixture::temp();
    with_kiro(
        &mut f,
        &["chat", "--resume-id", ID],
        &["chat", "--resume-id", ID],
    );
    let obs = Kiro.observe("prompt", &fixture("user_prompt_submit.json"), &mut f.ctx());
    assert!(
        matches!(
            obs,
            Observation::Started {
                agent_pid: Some(400),
                ..
            }
        ),
        "{obs:?}"
    );
}

#[test]
fn kiro_started_directly_from_the_shell_is_its_own_launch() {
    let mut f = Fixture::temp();
    f.platform
        .add_process(ProcInfo::new(300, 200, 1_300, strings(&["-zsh"])));
    f.platform.add_process(ProcInfo::new(
        500,
        300,
        1_500,
        strings(&["kiro-cli", "chat", "--agent", "kiro_default"]),
    ));
    f.platform.add_process(ProcInfo::new(
        700,
        500,
        1_700,
        strings(&["/bin/sh", "-c", "hook"]),
    ));
    f.env.insert("HERDR_WAKE_PPID".into(), "700".into());
    let obs = Kiro.observe("start", &fixture("session_start.json"), &mut f.ctx());
    assert!(
        matches!(&obs, Observation::Started { agent_pid: Some(500), argv: Some(a), .. }
            if a == &strings(&["kiro-cli", "chat", "--agent", "kiro_default"])),
        "{obs:?}"
    );
}

#[test]
fn one_shot_runs_are_ignored() {
    let mut f = Fixture::temp();
    with_kiro(&mut f, &[], &["chat", "--no-interactive", "hi"]);
    let obs = Kiro.observe("start", &fixture("session_start.json"), &mut f.ctx());
    assert_eq!(obs, Observation::Ignore("one-shot run"));
}

#[test]
fn sub_agent_sessions_are_ignored() {
    let mut f = Fixture::temp();
    with_kiro(&mut f, &[], &[]);
    session_file(
        &f.home,
        ID,
        r#"{"status":"idle","parentSessionId":"sess_parent","createdReason":"subagent"}"#,
    );
    let obs = Kiro.observe("start", &fixture("session_start.json"), &mut f.ctx());
    assert_eq!(obs, Observation::Ignore("sub-agent"));
}

#[test]
fn a_tangent_session_is_recorded_like_the_users_own() {
    // A tangent is a conversation the user forked from another: it has a
    // parent, but it runs in its own terminal and must be resumed.
    let mut f = Fixture::temp();
    with_kiro(&mut f, &[], &[]);
    session_file(
        &f.home,
        ID,
        r#"{"status":"idle","parentSessionId":"sess_parent","createdReason":"tangent"}"#,
    );
    let obs = Kiro.observe("start", &fixture("session_start.json"), &mut f.ctx());
    assert!(matches!(obs, Observation::Started { .. }), "{obs:?}");
}

#[test]
fn a_session_with_a_parent_and_no_reason_is_a_sub_agent() {
    let mut f = Fixture::temp();
    with_kiro(&mut f, &[], &[]);
    session_file(
        &f.home,
        ID,
        r#"{"status":"idle","parentSessionId":"sess_parent"}"#,
    );
    let obs = Kiro.observe("start", &fixture("session_start.json"), &mut f.ctx());
    assert_eq!(obs, Observation::Ignore("sub-agent"));
}

#[test]
fn other_events_are_ignored() {
    let mut f = Fixture::temp();
    with_kiro(&mut f, &[], &[]);
    let obs = Kiro.observe("stop", &fixture("stop.json"), &mut f.ctx());
    assert_eq!(obs, Observation::Ignore("unknown event"));
    let obs = Kiro.observe("start", &fixture("stop.json"), &mut f.ctx());
    assert_eq!(obs, Observation::Ignore("unexpected hook event"));
}

fn record(f: &Fixture, flags: &[&str]) -> Record {
    let cwd = f.home.join("proj");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut rec = Record::new(
        AgentKind::Kiro,
        ID,
        cwd,
        PathBuf::from("/opt/bin/kiro-cli"),
        "b",
    );
    rec.flags = strings(flags);
    rec
}

#[test]
fn resume_rebuilds_chat_with_the_session_id() {
    let mut f = Fixture::temp();
    session_file(&f.home, ID, r#"{"status":"idle"}"#);
    let rec = record(&f, &["--agent", "kiro_default"]);
    match Kiro.resume_plan(&rec, &mut f.ctx()) {
        Plan::Run { argv, env, .. } => {
            assert_eq!(
                argv,
                strings(&[
                    "/opt/bin/kiro-cli",
                    "chat",
                    "--agent",
                    "kiro_default",
                    "--resume-id",
                    ID
                ])
            );
            assert_eq!(
                env.get("HERDR_WAKE_SUPERVISED").map(String::as_str),
                Some("1")
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_session_lost_mid_turn_resumes_with_continue_only_when_asked() {
    let mut f = Fixture::temp();
    session_file(&f.home, ID, r#"{"status":"in_progress"}"#);
    let rec = record(&f, &[]);
    match Kiro.resume_plan(&rec, &mut f.ctx()) {
        Plan::Run { argv, .. } => {
            assert_eq!(argv.last().map(String::as_str), Some(ID), "{argv:?}")
        }
        other => panic!("{other:?}"),
    }
    f.cfg.kiro_continue = true;
    match Kiro.resume_plan(&rec, &mut f.ctx()) {
        Plan::Run { argv, .. } => {
            assert_eq!(argv.last().map(String::as_str), Some(CONTINUE_PROMPT))
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_missing_session_or_folder_is_permanent() {
    let mut f = Fixture::temp();
    let rec = record(&f, &[]);
    assert_eq!(
        Kiro.resume_plan(&rec, &mut f.ctx()),
        Plan::Permanent("session not found".into())
    );
    session_file(&f.home, ID, r#"{"status":"idle"}"#);
    let mut gone = rec.clone();
    gone.cwd = f.home.join("deleted");
    assert_eq!(
        Kiro.resume_plan(&gone, &mut f.ctx()),
        Plan::Permanent("folder missing".into())
    );
}

#[test]
fn install_writes_one_global_hook_file() {
    let mut f = Fixture::temp();
    let edits = Kiro.integration(Path::new("/opt/hw/herdr-wake"), &mut f.ctx());
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].path, f.home.join(".kiro/hooks/herdr-wake.json"));
    let EditKind::WriteFile { body, .. } = &edits[0].kind else {
        panic!("{:?}", edits[0].kind)
    };
    let v: serde_json::Value = serde_json::from_str(body).unwrap();
    let triggers: Vec<_> = v["hooks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| {
            (
                h["trigger"].as_str().unwrap(),
                h["action"]["command"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        triggers,
        vec![
            ("SessionStart", "/opt/hw/herdr-wake hook kiro-cli start"),
            (
                "UserPromptSubmit",
                "/opt/hw/herdr-wake hook kiro-cli prompt"
            ),
        ]
    );
}

#[test]
fn identify_knows_kiro_and_its_launcher() {
    let p = ProcInfo::new(
        1,
        0,
        0,
        strings(&["sbx", "run", "--client", "kiro-cli", "--resume"]),
    );
    assert_eq!(agents::identify(&p), Some(AgentKind::Kiro));
    let q = ProcInfo::new(2, 0, 0, strings(&["/home/u/.local/opt/bin/kiro-cli"]));
    assert_eq!(agents::identify(&q), Some(AgentKind::Kiro));
}
