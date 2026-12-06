# Plan: tab names follow session names, and updating from the panel

Written 2026-12-06. Prompted by herdr-tab-sync (github.com/GiorgiTarsaidze/herdr-tab-sync), a Herdr TUI
plugin that keeps a tab's name and its agent session's name (`/rename`) the same. That plugin uses the
TUI's socket and plugin system; herdr-core has no tabs (the desktop app keeps them in its layout), so
herdr-wake needs its own version, in the desktop app.

## 1. Tab names (the Sessions mod, a second copy with `props.sync`)

A mod copy starts the first time its block shows and then stays alive, so the sync runs in a 0 px block
of the layout (`herdr-wake-sync`, `{ "mod": "herdr-wake-sessions", "props": { "sync": true } }`), not in
the panel, which may never be opened. It draws nothing.

Linked: a tab with exactly one agent (`agents()`), whose terminal has a herdr-wake record of Claude Code
or Codex that is running. Remembered per tab in shared state (`herdr-wake-sessions.tabnames`): the
session and the name both last agreed on.

- Session renamed (its `/rename` name differs from the remembered one): the tab takes it.
- Tab renamed by a person (`named`, differs from the remembered one): `hc send --if idle <t> "/rename <name>"`.
  hc holds it while the person has a draft (`draft_wait`); a busy agent is tried again when it is idle.
- First seen (no memory, or a different session in the tab): a named session names the tab; else a
  named tab names the session.
- Both changed: the session wins.
- Names: Claude Code only, read by herdr-wake (`status --json --names`: the last `custom-title` of the
  transcript, read incrementally with a private cache). Codex records generated names in the same
  place as chosen ones, so Codex sessions only take names from tabs.
- Asked again when an agent's terminal title changes (Claude shows its name there), when the agents
  change, and every 30 s while the window is visible. Other machines through `hc exec --on`.

## 2. Updating (binary, mod and other machines)

- The mod files are built into the binary. `herdr-wake install` writes them to
  `~/.config/herdr-app/mods/herdr-wake-sessions/` when the app's folder exists, so every install or
  update also updates the panel (the app reloads it on save).
- `herdr-wake update [--check] [--json]`: `--check` reports this version and the latest release;
  without it, downloads that release's `install.sh` and runs it for the folder this binary is in.
- The panel checks once at start and every 6 hours. When this computer or a connected machine is
  behind, its header shows "Update"; a click updates each one in turn (`herdr-wake update`, or the
  install one-liner on a machine whose herdr-wake has no `update`) and says how it went.

## Not now

Pi and OpenCode names, a switch in the panel (removing the block turns the sync off), and deleting
mod files a newer version no longer has.
