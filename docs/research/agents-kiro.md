# Kiro CLI

Researched on kiro-cli 3.8.1 (Linux, 2026-12-05), from captured hook payloads and from `kiro-cli chat --help`. The CLI is closed source, so each claim below says how it was checked.

## 1. How a session start is reported

- **Hook files.** Kiro reads global hooks from `~/.kiro/hooks/*.json`, and a folder's own hooks from `<folder>/.kiro/hooks/*.json`, the latter only once the folder is trusted. The file format is `{"version":"v1","hooks":[{"name","trigger","timeout","action":{"type":"command","command"}}]}`. The command gets one JSON object on stdin.
- **Which triggers fire.** I put probe hooks for seven triggers in a scratch folder and ran one prompt that used one tool. Five fired:
  - `SessionStart`: `{session_id, hook_event_name, cwd}`.
  - `UserPromptSubmit`: adds `prompt`.
  - `PreToolUse` and `PostToolUse`: add `tool_name` and `tool_input`.
  - `Stop`: adds `running_jobs`.

  `AgentSpawn` and `SessionEnd` never fired.
- **`SessionStart` fires only for a new session.** `chat --resume-id <id>` fired no `SessionStart`; its first event was `UserPromptSubmit` (checked in a scratch terminal). So the adapter records on both events, and skips `UserPromptSubmit` when the terminal's record already names that session and process.
- **Hook environment.** The hook sees `KIRO_SESSION_ID` (equal to the payload's id) and the terminal's `HC_TERMINAL_ID`, `HC_TERMINAL_SOCKET` and `HC_SCOPE`. That also holds inside a sandbox launcher `sbx run --client kiro-cli`, which shares the host's pid namespace and environment.

## 2. Ids, sub-agents and one-shot runs

- **Session ids** look like `sess_<uuid>`. Session data lives in `~/.kiro/sessions/<workspace hash>/<id>/`, which holds `session.json`, `messages.jsonl` and `.lock`.
- **Sub-agents** are separate sessions. Their `session.json` has `parentSessionId` and `createdReason: "subagent"`, and the adapter ignores them.
- **One-shot runs** (`kiro-cli chat --no-interactive ...`) fire the same hooks and are ignored by their command line. Without that check, a one-shot run inside an agent's terminal would replace that agent's record. Kiro agents often start such runs.
- **`/clear` and new chats** change the id. The next prompt then records the new id, because the record no longer matches.

## 3. Quit vs kill

- Kiro fires no end hook. herdr-wake's watcher decides: the recorded process ended while its shell lives on, so the user quit.
- The recorded process is the one the shell started: kiro-cli itself, or the `sbx run` launcher above it. Quitting kiro ends the launcher too.

## 4. Resume

- **Command.** `kiro-cli chat [flags] --resume-id <id> [message]` resumes that session in its folder. A message given as the positional `INPUT` is sent as the first prompt (checked: `continue` was sent and answered).
- **Interrupted turns.** `session.json` has `status`: `idle`, or `in_progress` while a turn runs. A session lost mid-turn keeps `in_progress`, so the adapter appends the message `continue`.
- **Launchers.** The plan always names kiro-cli. A launcher such as `sbx run --client kiro-cli` is set with `programs`, as a private script that runs `exec sbx run --client kiro-cli "$@"`.
- **Missing session.** A session folder that's gone is `Permanent("session not found")`.
- **Trust prompt.** A folder kiro hasn't trusted asks "Trust this workspace?" on start. Keep agents in folders that are already trusted, as with Claude.

## 5. Adopt

- A running session is found through `<session>/.lock`: `{pid, started_at, linux_boot_id, linux_start_ticks}` on Linux. The lock whose pid runs under the terminal's foreground process, on this boot, gives the session.
- **macOS** (kiro-cli 3.7.1, checked 2026-12-08 on an Apple silicon Mac): the lock is only `{pid, started_at}`, with no boot id. A lock left by a session from before a reboot could then name a pid that now belongs to another process, so adopt skips a lock whose process started more than 5 s after `started_at` (the pid was reused). Kiro writes the lock about 2 s after its worker starts, as seen on three live sessions. The session folder layout, `session.json` (`status`, `workspacePaths`), the global hook folder `~/.kiro/hooks` and the `kiro-cli` → `bun` → `node` process tree are the same as on Linux.
- When several match, the newest `session.json` wins. Sub-agent sessions are skipped.

## 6. Flags (`kiro-cli chat --help`, 3.8.1)

| Policy | Flags |
|---|---|
| Restore | `--agent`, `--model`, `--effort`, `--mode`, `--agent-engine`, `--wrap/-w`, `--trust-workspace`, `--require-mcp-startup`, `--tui`, `--legacy-ui`, `--v2`, `--v3` |
| Bypass (with `restore_bypass`) | `--trust-all-tools/-a`, `--trust-tools` |
| Never | `--resume/-r`, `--resume-id`, `--resume-picker`, `--sessions`, `--no-interactive`, `--list-sessions/-l`, `--all-cwds`, `--list-models`, `--format/-f`, `--output-format`, `--delete-session/-d`, `--session-source`, `--cloud`, `--repo`, `--verbose/-v`, `--help/-h`, and the positional message |

Unknown flags are dropped. A leading `chat` subcommand is optional: plain `kiro-cli` starts a chat too.
