// The herdr-wake Sessions panel: closed agent sessions, from `herdr-wake resurrect`, with Resume.
// Every fact comes from the herdr-wake program through `exec`; this file reads no transcript.
// The look and the list mechanics are adapted from inlet/herdr-sessions (MIT, see LICENSE-THIRD-PARTY).
import { View, div, image, svg } from 'gpui-kit';
import { v_flex, h_flex, InputState, Input, Scrollbar, VirtualListScrollHandle, v_virtual_list } from 'gpui-base';
import { exec, hc, home, checking, theme, run, focused, spaces, panes, layout, knownAgents, settings,
  props, openOverlay, closeOverlay, notify, shared, setShared, agents, window } from 'herdr';
import { normalizeRow, filterSessions, spaceScope, repoFromGit, ago, sessionState, placeFromGit, placeFromPath,
  spaceFolders, spacePlaces, labelPlace, copyValues, cannotResume, canFork, cleanError, parseTicket,
  validSpaceId, validId, harnessName, ALL_MACHINES, THIS_COMPUTER, parseMachines, loadMachine, remoteArgs, remoteResult,
  withTimeout, mergeRows, rowKey, machineOptions, effectivePick, machineNote, noteLines, guessHome, prefetchCount,
  placeText, localSpaceId, resumeSpace, headline, PINS, pinList, togglePin, splitPinned, menuItems,
  TABNAMES, TABNAMES_SEEN, parseStatus, tabLinks, planTabNames, tabMemory, renameCommand, splitAddress,
  INSTALL_SCRIPT, versionOf, behind } from './logic.mjs';
import { sessionDetail } from './details.js';
import { segmented, iconButton, placeLine, pickerButton, button } from './ui.js';

const MOD = 'herdr-wake-sessions';
const PANEL = 'herdr-wake-sessions-panel';
const ROW = 46;
const PICK = 'herdr-wake-sessions.machine'; // the machine picker's choice, shared with its menu
const REMOTE_EVERY = 60000; // other machines are asked again this often while the panel is shown
const SCOPES = [['folder', 'This folder'], ['space', 'This space'], ['all', 'All spaces']];
const UPDATE_EVERY = 6 * 3600 * 1000; // how often the panel asks whether a newer herdr-wake is out
const NAMES_EVERY = 30000; // the tab-name copy asks every machine for its sessions' names this often

// A timer for withTimeout from a task's cx (the shell has no setTimeout).
const afterOf = cx => (ms, callback) => { cx.timer.after(ms, () => callback()); };

// The nodes from the layout's root down to this mod's panel block.
function panelPath(node, path = []) {
  if (!node) return null;
  path = [...path, node];
  if (node.id === PANEL) return path;
  for (const child of node.children ?? []) {
    const found = panelPath(child, path);
    if (found) return found;
  }
  return null;
}

// The agent's icon from the app's program table: a one-color glyph or a picture.
function icon(p, size, color) {
  if (!p?.icon) return div().size(size).flex_none();
  return p.tint ? svg(p.icon).size(size).flex_none().text_color(color) : image(p.icon).w(size).h(size).flex_none();
}

export default class WakeSessions extends View {
  init(_props, cx) {
    // A copy opened as the copy menu (openMenu) is only that menu.
    if (props()?.copyMenu || props()?.machineMenu) {
      this.at = Math.max(0, (props().options ?? []).findIndex(o => o.key === props().current));
      this.handle = cx.focus_handle(); this.handle.focus(); return;
    }
    // The copy in the layout's 0 px block (props.sync) draws nothing and keeps tab names in step.
    if (props()?.sync) { this.initSync(cx); return; }
    this.local = []; this.remote = new Map(); // this computer's rows; machine -> { state, rows?, home? }
    this.inflight = new Set(); this.listingMachines = false; this.remoteAt = 0; this.merged = null;
    this.scope = 'space'; this.scopeChosen = false; this.loading = false; this.loaded = false;
    this.error = ''; this.pending = false; this.lastLaunch = 0;
    this.launched = new Map(); // row key -> when the panel opened it: hidden until the list catches up
    this.opened = null; // { session, summary, summaryLoading, error }
    this.listScroll = VirtualListScrollHandle.new();
    this.pointerY = null; // the pointer over the list, in list px from its first row's top, unscrolled
    this.input = InputState.new({ placeholder: 'Filter sessions…' });
    this.input.on('change', (_e, cx) => cx.notify());
    this.places = {}; this.locating = false; // folder -> { repo, tree }, from git
    this.repos = {}; // folder -> its repository (a worktree's main checkout), from git (null outside one)
    this.programs = {}; // program key -> its entry in the app's program table (name, icon)
    this.bin = null; // the herdr-wake program that answered last
    this.noSummaries = new Set(); // machines whose herdr-wake has no --summary ('' is this computer)
    this.prefetching = new Set(); this.prefetchedAt = new Map(); // by machine ('' is this computer)
    this.hostName = null; // this computer's name (`hostname -s`), for its rows' place line
    this.pinHover = null; // the pinned row under the pointer, by row key
    this.updates = { latest: null, versions: new Map(), at: 0, checking: false, running: false }; // see checkUpdates
    if (checking()) return;
    cx.spawn(async cx => {
      try {
        const r = await exec('hostname', ['-s'], { timeout: 5000 }), name = r.stdout.trim();
        if (r.code === 0 && name) { this.hostName = name; cx.notify(); }
      } catch (_e) { /* this computer's rows then show no machine */ }
    });
    cx.spawn(async cx => {
      try { this.programs = Object.fromEntries((await knownAgents()).map(p => [p.key, p])); cx.notify(); }
      catch (_e) { /* no icons: the rows keep their place for one */ }
    });
    this.refresh(cx);
    this.checkUpdates(cx);
    cx.timer.every(15000, cx => {
      if (!this.visible()) return;
      this.refresh(cx, true);
      if (Date.now() - this.remoteAt > REMOTE_EVERY) this.refreshRemotes(cx);
      if (Date.now() - this.updates.at > UPDATE_EVERY) this.checkUpdates(cx);
    });
  }
  // ------------------------------------------------------------ tab names (the props.sync copy)
  // A tab with one Claude Code or Codex agent and that session keep one name: renaming either renames
  // the other (planTabNames has the rules). The sessions and their `/rename` names come from each
  // machine's `herdr-wake status --json --names`, asked when an agent's title changes (Claude shows
  // its name there), when the agents change, and every 30 seconds while the window is shown.
  initSync(cx) {
    this.bin = null;
    this.status = new Map(); // machine (null: here) -> parseStatus result
    this.asking = new Set(); this.askedAt = new Map(); this.noNames = new Set();
    this.seen = ''; // the agents and tabs as last reconciled
    this.titles = new Map(); // agent address -> its terminal title
    this.sending = new Map(); // address -> when /rename was last typed there
    if (checking()) return;
    this.askAll(cx);
    cx.timer.every(NAMES_EVERY, cx => { if (window()?.visible !== false) this.askAll(cx, true); });
  }
  // The machines with an agent in a tab, this computer included.
  syncMachines() {
    return [...new Set([null, ...agents().map(a => splitAddress(a.address).machine)])];
  }
  askAll(cx, quiet = false) { for (const m of this.syncMachines()) this.askNames(m, cx, quiet); }
  // One machine's sessions and names. A herdr-wake without --names (older) still says which session
  // runs where, so tabs can still name Codex sessions there.
  askNames(machine, cx, quiet = false) {
    const key = machine ?? '';
    if (this.asking.has(key) || (quiet && Date.now() - (this.askedAt.get(key) ?? 0) < 3000)) return;
    this.asking.add(key); this.askedAt.set(key, Date.now());
    cx.spawn(async cx => {
      try {
        const names = !this.noNames.has(key);
        let r = await this.wakeOn(cx, machine, ['status', '--json', ...(names ? ['--names'] : [])], { timeout: 20000 });
        if (names && r.code === 2) { this.noNames.add(key); r = await this.wakeOn(cx, machine, ['status', '--json'], { timeout: 20000 }); }
        if (r.code === 0) this.status.set(machine, parseStatus(r.stdout, !this.noNames.has(key)));
      } catch (_e) { /* that machine keeps what it said last */ }
      this.asking.delete(key);
      this.reconcile(cx);
    });
  }
  // Called on every render of the sync copy (live data changed): asks again where a title changed or
  // an agent came or went, and reconciles when the agents or tabs differ from last time.
  syncRender(cx) {
    if (checking()) return;
    const list = agents(), changed = new Set();
    for (const a of list) if (this.titles.get(a.address) !== a.title) changed.add(splitAddress(a.address).machine);
    if (list.length !== this.titles.size || list.some(a => !this.titles.has(a.address))) for (const a of list) changed.add(splitAddress(a.address).machine);
    this.titles = new Map(list.map(a => [a.address, a.title]));
    for (const m of changed) this.askNames(m, cx, true);
    const seen = JSON.stringify([list.map(a => [a.address, a.tab, a.status]),
      spaces().flatMap(sp => (sp.tabs ?? []).map(t => [t.id, t.name, t.named]))]);
    if (seen !== this.seen) { this.seen = seen; this.reconcile(cx); }
  }
  reconcile(_cx) {
    if (checking()) return;
    // A machine's first run only remembers (see planTabNames); the machines done so are kept in
    // TABNAMES_SEEN ('' is this computer).
    const memory = tabMemory(shared(TABNAMES)), next = { ...memory }, now = Date.now();
    const known = new Set(Array.isArray(shared(TABNAMES_SEEN)) ? shared(TABNAMES_SEEN) : []);
    const fresh = [...this.status.keys()].map(m => m ?? '').filter(m => !known.has(m));
    const links = tabLinks(agents(), spaces(), this.status), first = l => fresh.includes(l.machine ?? '');
    let dirty = false;
    for (const p of planTabNames(links.filter(first), memory, true)) { next[p.tab] = { ...p.mem, at: now }; dirty = true; }
    if (fresh.length) setShared(TABNAMES_SEEN, [...known, ...fresh]);
    for (const p of planTabNames(links.filter(l => !first(l)), memory)) {
      const commit = () => { next[p.tab] = { ...p.mem, at: now }; dirty = true; };
      if (!p.action) {
        const m = memory[p.tab];
        if (!m || ['session', 'tab', 'name', 'knows'].some(k => m[k] !== p.mem[k])) commit();
      } else if (p.action.kind === 'tab') {
        run('tab.rename', { id: p.tab, name: p.action.name }); commit();
      } else {
        // Typed only into an agent that is idle or done (not `hc send --if idle`, which refuses a
        // done one), at most every 20 seconds per terminal; hc holds it while a person has an unsent
        // draft there. Remembered once it went in.
        const a = agents().find(x => x.address === p.address);
        if (!a || !['idle', 'done'].includes(a.status) || now - (this.sending.get(p.address) ?? 0) < 20000) continue;
        this.sending.set(p.address, now);
        const mem = p.mem, tab = p.tab;
        hc(['send', p.address, renameCommand(p.action.name)]).then(r => {
          if (r.code !== 0) return;
          setShared(TABNAMES, tabMemory({ ...tabMemory(shared(TABNAMES)), [tab]: { ...mem, at: Date.now() } }));
        }).catch(() => {});
      }
    }
    if (dirty) setShared(TABNAMES, tabMemory(next));
  }
  // ------------------------------------------------------------ updates
  // Asks this computer's herdr-wake for the latest release (`update --check`) and every machine that
  // gave a list for its version, at start and every 6 hours. An older herdr-wake here (no `update`)
  // shows nothing.
  checkUpdates(cx) {
    const u = this.updates;
    if (u.checking || u.running) return;
    u.checking = true; u.at = Date.now();
    cx.spawn(async cx => {
      try {
        const r = await this.wake(['update', '--check', '--json'], { timeout: 30000 });
        if (r.code === 0) {
          const j = JSON.parse(r.stdout);
          u.latest = versionOf(j.latest); u.versions.set(null, versionOf(j.current));
        }
        for (const m of this.answered()) {
          try {
            const v = await this.wakeOn(cx, m, ['--version'], { timeout: 15000 });
            if (v.code === 0 && versionOf(v.stdout)) u.versions.set(m, versionOf(v.stdout));
          } catch (_e) { /* that machine is left out */ }
        }
      } catch (_e) { /* no update check */ }
      u.checking = false; cx.notify();
    });
  }
  // The machines an Update would update, this computer first.
  outdated() { return this.updates.latest ? behind(this.updates.versions, this.updates.latest) : []; }
  // Updates every machine that is behind, one at a time, this computer last: updating it rewrites
  // this panel, which the app then reloads. Another machine's herdr-wake without `update` runs the
  // install one-liner instead.
  runUpdate(cx) {
    const u = this.updates, list = this.outdated();
    if (u.running || !list.length) return;
    u.running = true; cx.notify();
    cx.spawn(async cx => {
      const done = [], failed = [];
      for (const m of [...list.filter(Boolean), ...list.filter(m => m === null)]) {
        const where = m ?? this.hostName ?? 'this computer';
        if (m === null) notify({ title: `Updating herdr-wake on ${where}`, body: 'The Sessions panel reloads when it is done.', timeout: 5000 });
        try {
          let r = await this.wakeOn(cx, m, ['update'], { timeout: 300000 });
          if (m && r.code === 2 && /unrecognized subcommand|unexpected argument/.test(r.stderr ?? '')) {
            r = await hc(['exec', '--on', m, '--timeout', '300', '--', 'sh', '-c', INSTALL_SCRIPT]);
          }
          if (r.code === 0) { done.push(where); u.versions.set(m, u.latest); }
          else failed.push(`${where}: ${cleanError(r.stderr) || `exit ${r.code}`}`);
        } catch (e) { failed.push(`${where}: ${cleanError(e?.message ?? e)}`); }
      }
      u.running = false;
      notify({ title: failed.length ? 'herdr-wake update: some failed' : `herdr-wake ${u.latest} installed`,
        body: [done.length ? `Updated: ${done.join(', ')}` : '', ...failed].filter(Boolean).join('\n'),
        level: failed.length ? 'warning' : 'success', timeout: 8000 });
      cx.notify();
    });
  }
  // Every row of every machine that answered, newest first (cached until a machine's rows change).
  get rows() {
    return this.merged ??= mergeRows(new Map([[null, this.local], ...[...this.remote].map(([m, c]) => [m, c.rows ?? []])]));
  }
  // Machines that gave a list (even an empty one).
  answered() { return [...this.remote].filter(([, c]) => c.state === 'ok').map(([m]) => m); }
  // Every machine Herdr knows: the picker's choices (one that gave no list says why).
  machines() { return [...this.remote.keys()]; }
  machineNotes() {
    return new Map([...this.remote].flatMap(([m, c]) => { const n = c.state === 'ok' ? null : machineNote(c); return n ? [[m, n]] : []; }));
  }
  pick() { return effectivePick(shared(PICK), this.machines()); }
  // Runs herdr-wake: ~/.local/bin/herdr-wake first (the app may not have it on PATH), then PATH.
  async wake(args, options = {}) {
    const candidates = this.bin ? [this.bin] : [home() + '/.local/bin/herdr-wake', 'herdr-wake'];
    let last;
    for (const bin of candidates) {
      try { const r = await exec(bin, args, options); this.bin = bin; return r; } catch (e) { last = e; }
    }
    throw new Error(`Cannot run herdr-wake: ${String(last?.message ?? last)}`);
  }
  // Runs herdr-wake on `machine` (null: here). Another machine's goes through `hc exec --on` as an argv
  // (see remoteArgs), ended after the options' timeout; what hc itself reports reads as a short sentence.
  // `cx`: the one the calling task got (it sets the timer that gives up on a stuck connection).
  async wakeOn(cx, machine, args, options = {}) {
    if (!machine) return this.wake(args, options);
    const ms = options.timeout ?? 60000;
    const r = await withTimeout(hc(remoteArgs(machine, args, Math.ceil(ms / 1000))), ms + 5000,
      { code: 124, stdout: '', stderr: JSON.stringify({ error: { kind: 'timeout' } }) }, afterOf(cx));
    return remoteResult(machine, r);
  }
  // Shown now? Not while a node on the way is hidden, or a stack on the way shows another child
  // (the tab bar's side panel shows Files, Changes or this).
  visible() {
    const path = panelPath(layout());
    return Boolean(path) && path.every((node, i) => !node.hidden &&
      (node.type !== 'stack' || (node.active ?? node.children?.[0]?.id) === path[i + 1]?.id));
  }
  // `quiet`: a timer reload does not show the spinner or clear a message from a resume.
  refresh(cx, quiet = false) {
    if (!quiet) this.refreshRemotes(cx);
    if (this.loading) return;
    this.loading = true; if (!quiet) this.error = ''; if (!this.rendering) cx.notify();
    cx.spawn(async cx => {
      try {
        const r = await this.wake(['resurrect', '--json', '--limit', '0'], { timeout: 60000 });
        if (r.code !== 0) throw new Error(cleanError(r.stderr));
        const list = JSON.parse(r.stdout).sessions;
        this.local = list.map(j => normalizeRow(j)).filter(s => typeof s.id === 'string').sort((a, b) => b.activity - a.activity);
        this.merged = null; this.loaded = true;
        for (const [id, at] of this.launched) if (Date.now() - at > 90000) this.launched.delete(id);
        this.error = this.error && quiet ? this.error : '';
        this.locate(cx);
        this.prefetch(null, cx);
      } catch (e) { this.error = cleanError(e?.message ?? e); }
      this.loading = false; cx.notify();
    });
  }
  // Summaries for the newest sessions of a machine (null: this computer), made in the background by
  // its herdr-wake, so opening one shows it at once: the newest 60 here, 20 on another machine. Once
  // every ten minutes per machine; not at all when that herdr-wake has no such option.
  prefetch(machine, cx) {
    const key = machine ?? '';
    if (this.prefetching.has(key) || this.noSummaries.has(key) || Date.now() - (this.prefetchedAt.get(key) ?? 0) < 600000) return;
    this.prefetching.add(key); this.prefetchedAt.set(key, Date.now());
    cx.spawn(async cx => {
      try {
        const r = await this.wakeOn(cx, machine, ['resurrect', '--prefetch-summaries', String(prefetchCount(machine))], { timeout: 1800000 });
        if (r.code === 2) this.noSummaries.add(key);
        else if (r.code === 0) { this.prefetching.delete(key); if (machine) this.loadRemote(machine, cx); else this.refresh(cx, true); }
      } catch (_e) { /* best effort: opening a session still asks for its own */ }
      this.prefetching.delete(key);
    });
  }
  // Asks the machines `hc machine ls` lists, each on its own and in parallel: a slow or failing one
  // only leaves its own quiet note. A machine that is offline has no rows and a note.
  refreshRemotes(cx) {
    if (this.listingMachines) return;
    this.listingMachines = true; this.remoteAt = Date.now();
    cx.spawn(async cx => {
      let list = [];
      try { const r = await hc(['machine', 'ls', '--json']); if (r.code === 0) list = parseMachines(r.stdout); } catch (_e) { /* none */ }
      this.listingMachines = false;
      const names = new Set(list.map(m => m.name));
      for (const m of [...this.remote.keys()]) if (!names.has(m)) this.remote.delete(m);
      this.merged = null;
      for (const m of list) {
        if (!m.connected) this.remote.set(m.name, { state: 'offline' });
        else this.loadRemote(m.name, cx);
      }
      cx.notify();
    });
  }
  // One machine's list, kept until it is asked again. Not asked twice at once: a call that outlived
  // its 15 seconds is still running on that machine until it ends.
  loadRemote(machine, cx) {
    if (this.inflight.has(machine)) return;
    this.inflight.add(machine);
    const call = args => { const p = hc(args); p.finally(() => this.inflight.delete(machine)).catch(() => {}); return p; };
    cx.spawn(async cx => {
      const c = await loadMachine(machine, call, 15000, afterOf(cx)), before = this.remote.get(machine);
      if (c.state === 'ok') this.remote.set(machine, { state: 'ok', rows: c.rows, home: guessHome(c.rows.map(s => s.cwd)) });
      // A passing failure (slow, unreachable) keeps the last list and says so in the footer.
      else if (before?.state === 'ok' && ['slow', 'unreachable', 'error'].includes(c.state)) this.remote.set(machine, { ...before, stale: c });
      else this.remote.set(machine, { state: c.state, text: c.text });
      this.merged = null;
      if (c.state === 'ok') this.prefetch(machine, cx);
      cx.notify();
    });
  }
  // "repo > worktree" for every session folder that still exists and every space's folder (to find
  // the space a session ran in), asked of git once per folder, one at a time. Until it answers, and
  // for folders that are gone, the path tells what it can (placeFromPath).
  locate(cx) {
    if (this.locating) return;
    const want = [...this.local.filter(s => s.exists && s.cwd).map(s => s.cwd), ...spaceFolders(spaces(), panes())];
    const folders = [...new Set(want.filter(f => !(f in this.places)))];
    if (!folders.length) { this.chooseScope(); return; }
    this.locating = true;
    cx.spawn(async cx => {
      for (const cwd of folders) {
        try {
          const r = await exec('git', ['rev-parse', '--path-format=absolute', '--git-common-dir', '--show-toplevel'], { cwd, timeout: 5000 });
          this.places[cwd] = r.code === 0 ? placeFromGit(r.stdout, cwd) : placeFromPath(cwd, home());
          this.repos[cwd] = r.code === 0 ? repoFromGit(r.stdout) : null;
        } catch (_e) { this.places[cwd] = placeFromPath(cwd, home()); }
      }
      this.locating = false; this.chooseScope(); cx.notify();
    });
  }
  // The first scope shown: This space when it is a repository or folder of its own with sessions in
  // it; otherwise All spaces (a space at home would hold nearly everything, and an empty
  // This space helps nobody). Decided once, when the places are known; the person's pick wins.
  chooseScope() {
    if (this.scopeChosen || !this.loaded) return;
    this.scopeChosen = true;
    const f = focused(), space = spaces().find(p => p.id === f?.space) ?? spaces().find(p => p.active);
    if (!space || space.machine) { this.scope = 'all'; return; }
    const where = { ...spaceScope(space, panes(), this.repos, home()), machine: null };
    this.scope = where.wide || filterSessions(this.local, '', where, this.repos).length === 0 ? 'all' : 'space';
  }
  // Where a session ran: git's answer for this computer's folders; for another machine's (nothing
  // there is read, no git), what the path tells, with that machine's home guessed from its sessions.
  place(s) {
    if (s.machine) return placeFromPath(s.cwd, this.remote.get(s.machine)?.home ?? '');
    return this.places[s.cwd] ?? placeFromPath(s.cwd, home());
  }
  // The place as the list shows it: this computer's spaces name places; every row says its machine
  // first (this computer's by its host name, once known).
  label(s, names) { return labelPlace(this.place(s), s.machine ? new Map() : names, s.machine ?? this.hostName); }
  // The pins, kept in shared state so they outlive a restart (the right-click menu writes them too).
  pins() { return pinList(shared(PINS)); }
  isPinned(s) { return this.pins().includes(rowKey(s)); }
  togglePin(s) { setShared(PINS, togglePin(this.pins(), rowKey(s))); }
  // What the scope shows, for filterSessions: This folder is exactly the focused terminal's folder,
  // This space the focused space's repository with its worktrees, or its folder (see spaceScope), All
  // spaces everything (on the machines the picker chose). The first two are the folders of the
  // focused space's machine and show only that machine's sessions; for another machine nothing is
  // read from git, so its space is its folder.
  where() {
    if (this.scope === 'all') return null;
    const f = focused(), space = spaces().find(p => p.id === f?.space) ?? spaces().find(p => p.active);
    const machine = space?.machine ?? null;
    if (this.scope === 'folder' || !space) return { folder: f?.cwd ?? null, machine };
    return { ...spaceScope(space, panes(), machine ? {} : this.repos, machine ? '' : home()), machine };
  }
  // A click shows the session in the list's place; only Resume or Fork opens it.
  open(s, cx) {
    const d = this.opened = { session: s, summary: s.summary ?? null, summarySource: s.summarySource,
      summaryLoading: !s.summary && validId(s.id) && !this.noSummaries.has(s.machine ?? ''), error: '' };
    cx.notify();
    if (!d.summaryLoading) return;
    cx.spawn(async cx => {
      try {
        const r = await this.wakeOn(cx, s.machine, ['resurrect', '--summary', s.id], { timeout: 180000 });
        if (r.code === 2) this.noSummaries.add(s.machine ?? '');
        else if (r.code === 0) {
          const j = JSON.parse(r.stdout);
          if (typeof j.summary === 'string' && j.summary.trim()) { d.summary = j.summary; d.summarySource = j.summary_source; }
        }
      } catch (_e) { /* no summary: the block stays away */ }
      d.summaryLoading = false; if (this.opened === d) cx.notify();
    });
  }
  back(cx) { this.opened = null; cx.notify(); }
  // The copy menu at the pointer: session ID, resume command, folder. The resume command is asked of
  // the session's own herdr-wake (`resurrect --id <ID> --print`, the same checks as Resume); for another
  // machine it reads "on <machine>: cd <folder> && <command>", a command for that machine. Another copy
  // of this mod draws the menu (menu) from its props.
  openMenu(s, cx) {
    cx.spawn(async cx => {
      let command = null;
      try {
        if (!validId(s.id)) throw new Error('invalid id');
        const r = await this.wakeOn(cx, s.machine, ['resurrect', '--id', s.id, '--print'], { timeout: 15000 });
        if (r.code === 0) command = r.stdout.trim().split('\n')[0] || null;
        else notify({ title: 'Resume command not available', body: cleanError(r.stderr), level: 'warning', timeout: 4000 });
      } catch (_e) { /* the row reads "not found" */ }
      if (command && s.machine) command = `on ${s.machine}: ${command}`;
      const where = placeText(this.label(s, spacePlaces(spaces(), panes(), this.places))), about = s.title;
      const pinned = this.isPinned(s);
      openOverlay({ mod: MOD, kind: 'popup', width: 340, height: 26 + menuItems(pinned).length * 31 + 12,
        props: { copyMenu: true, title: about && about !== where ? `${about} · ${where}` : where, values: copyValues(s, command),
          pinKey: rowKey(s), pinned } });
    });
  }
  // The machine picker's menu at the pointer: it writes the choice to shared state, which the panel reads.
  openMachineMenu() {
    const options = machineOptions(this.machines(), this.machineNotes());
    openOverlay({ mod: MOD, kind: 'popup', width: 220, height: 12 + options.length * 31,
      props: { machineMenu: true, options, current: this.pick() } });
  }
  choose(item, cx) {
    const p = props();
    if (item.key === 'pin') {
      if (typeof p.pinKey === 'string') setShared(PINS, togglePin(pinList(shared(PINS)), p.pinKey));
      closeOverlay(p.overlay); return;
    }
    const value = p.values[item.key];
    if (!value) return;
    cx.write_to_clipboard(value);
    closeOverlay(p.overlay);
    notify({ title: item.label.replace(/^Copy/, 'Copied'), body: value, level: 'success', timeout: 2500 });
  }
  machineMenu(t) {
    const p = props(), options = p.options ?? [];
    const pick = (i, _cx) => { setShared(PICK, options[i].key); closeOverlay(p.overlay); };
    return v_flex().id('machine-menu').track_focus(this.handle).w_full().p(5).bg(t.popover).text_size(12.8)
      .on_key_down((e, cx) => {
        if (e.key === 'down') this.at = (this.at + 1) % options.length;
        else if (e.key === 'up') this.at = (this.at + options.length - 1) % options.length;
        else if (e.key === 'enter') pick(this.at, cx);
        else if (e.key === 'escape') closeOverlay(p.overlay);
        else return;
        cx.notify();
      })
      .children(options.map((o, i) => h_flex().id(`machine-${i}`).h(31).px(8).gap(9).rounded(7).items_center()
        .text_color(t.foreground).when(i === this.at, el => el.bg(t.selected)).hover(el => el.bg(t.hover))
        .on_click((_e, cx) => pick(i, cx))
        .child(div().w(12).flex_none().text_color(t.muted).child(o.key === p.current ? '✓' : ''))
        .child(div().flex_1().min_w(0).truncate().child(o.label))));
  }
  menu(t) {
    const p = props(), items = menuItems(Boolean(p.pinned)), pick = (i, cx) => this.choose(items[i], cx);
    return v_flex().id('copy-menu').track_focus(this.handle).w_full().p(5).bg(t.popover).text_size(12.8)
      .on_key_down((e, cx) => {
        if (e.key === 'down') this.at = (this.at + 1) % items.length;
        else if (e.key === 'up') this.at = (this.at + items.length - 1) % items.length;
        else if (e.key === 'enter') pick(this.at, cx);
        else if (e.key === 'escape') closeOverlay(p.overlay);
        else return;
        cx.notify();
      })
      .child(div().px(8).pt(4).pb(6).text_size(11).text_color(t.dim).truncate().child(p.title))
      .children(items.map((it, i) => {
        const isPin = it.key === 'pin', value = isPin ? '' : p.values[it.key], off = !isPin && !value;
        return h_flex().id(`copy-${it.key}`).h(31).px(8).gap(9).rounded(7).items_center()
          .text_color(off ? t.dim : t.foreground)
          .when(i === this.at && !off, el => el.bg(t.selected))
          .when(!off, el => el.hover(s => s.bg(t.hover)).on_click((_e, cx) => pick(i, cx)))
          .child(svg(`mods/${MOD}/${it.icon}.svg`).size(14).flex_none().text_color(off ? t.dim : t.muted))
          .child(div().flex_none().child(it.label))
          .child(div().flex_1().min_w(0).truncate().text_right().text_size(11.5).text_color(t.dim).child(isPin ? '' : value ?? 'not found'));
      }));
  }
  // Where Resume opens a session: the focused space when it is on the session's machine, else the first
  // space there; null when that machine has none (a remote one is made, see launch).
  targetSpace(s) {
    const f = focused(), focusedSpace = spaces().find(p => p.id === f?.space) ?? spaces().find(p => p.active);
    return resumeSpace(s.machine ?? null, focusedSpace, spaces());
  }
  // Resume (or Fork, a copy of a Claude session): the session's own herdr-wake (on its machine, through
  // `hc exec --on`) checks it and writes a launch ticket (`--ticket`, nothing is opened); the panel then
  // opens the tab itself, named after the title, in a space on that machine and the session's folder, and
  // runs the ticket in it (a terminal of a space on a machine starts there). A machine with no space gets
  // one, named after it, whose first tab runs the ticket. A refusal's text is shown.
  launch(s, fork, cx) {
    if (this.pending || Date.now() - this.lastLaunch < 2000) return;
    const d = this.opened, machine = s.machine ?? null;
    const fail = text => { if (d) d.error = text; else this.error = text; };
    if (d) d.error = '';
    const space = this.targetSpace(s);
    if (!space && !machine) { fail('Open a space on this computer to open the session in.'); cx.notify(); return; }
    const spaceId = space ? localSpaceId(space.id, machine) : null;
    if (spaceId && !validSpaceId(spaceId)) { fail('This space has an id herdr-wake cannot use.'); cx.notify(); return; }
    this.pending = true; cx.notify();
    cx.spawn(async cx => {
      try {
        const args = ['resurrect', '--id', s.id, ...(spaceId ? ['--space', spaceId] : []), '--ticket', ...(fork ? ['--fork'] : [])];
        const r = await this.wakeOn(cx, machine, args, { timeout: 60000 });
        if (r.code !== 0) throw new Error(cleanError(r.stderr));
        const t = parseTicket(r.stdout), name = t.title ?? `${harnessName(s)} session`;
        if (space) run('tab.new', { space: space.id, folder: t.cwd, name, argv: t.argv });
        else run('space.new', { machine, name: machine, folder: t.cwd, tab: name, argv: t.argv });
        this.lastLaunch = Date.now();
        if (!fork) this.launched.set(rowKey(s), Date.now());
        // It runs now, so it leaves the list of closed sessions: back to the list.
        if (this.opened === d) this.opened = null;
        cx.timer.after(3000, cx => { this.refresh(cx, true); if (machine) this.loadRemote(machine, cx); });
      } catch (e) { fail(cleanError(e?.message ?? e)); }
      this.pending = false; cx.notify();
    });
  }
  render(cx) {
    if (props()?.sync) { this.syncRender(cx); return div(); }
    const t = theme();
    if (props()?.copyMenu) return this.menu(t);
    if (props()?.machineMenu) return this.machineMenu(t);
    // Opening the panel again reloads the list: sessions may have closed meanwhile.
    const shown = this.visible();
    if (shown && this.shown === false && !checking()) {
      this.rendering = true;
      try { this.refresh(cx); } finally { this.rendering = false; }
    }
    this.shown = shown;
    if (shown && !checking()) this.locate(cx);
    const f = focused();
    const query = this.input.value();
    const pick = this.pick();
    // Pinned sessions sit above the list whatever the scope and machine picker say (the filter text
    // still applies); the list shows the rest.
    const notLaunched = s => !this.launched.has(rowKey(s));
    const pinned = splitPinned(filterSessions(this.rows, query, null, this.repos), this.pins()).pinned.filter(notLaunched);
    const rows = splitPinned(filterSessions(this.rows, query, this.where(), this.repos, pick), this.pins()).rest.filter(notLaunched);
    const count = this.pending ? 'Opening…' : this.loading && !this.rows.length ? '' : `${rows.length} closed`;
    // The card, header and list in the style of Herdr's side panels.
    const card = v_flex().id('wake-sessions-root').size_full().min_h(0).rounded(10).overflow_hidden()
      .bg(t.background).border_1().border_color(t.border).text_color(t.foreground).text_size(13);
    const d = this.opened;
    if (d) {
      const s = d.session, space = this.targetSpace(s);
      const place = this.label(s, spacePlaces(spaces(), panes(), this.places));
      const spaceName = space?.name ?? (s.machine ? `new space on ${s.machine}` : undefined);
      const machineName = s.machine ?? this.hostName ?? 'this computer';
      return card.child(sessionDetail(s, { ...d, pending: this.pending, spaceName, place, machineName, pinned: this.isPinned(s) }, t, {
        back: (_e, cx) => this.back(cx), resume: (_e, cx) => this.launch(s, false, cx),
        fork: (_e, cx) => this.launch(s, true, cx), copy: (_e, cx) => this.openMenu(s, cx),
        pin: (_e, _cx) => this.togglePin(s) }));
    }
    // The machine picker shows once Herdr knows another machine; it sits under the scope control (the
    // panel is too narrow for both in one line) and takes the count with it.
    const picker = this.machines().length > 0;
    const countText = div().flex_1().min_w(0).truncate().text_right().text_size(12).text_color(t.dim).child(count);
    const notes = noteLines([...this.remote].sort(([a], [b]) => (a < b ? -1 : 1)).flatMap(([machine, c]) => {
      const n = c.state === 'ok' ? (c.stale ? machineNote(c.stale) : null) : machineNote(c);
      return n ? [{ machine, text: n }] : [];
    }));
    return card
      .child(v_flex().flex_none().border_b(1).border_color(t.border)
        .child(h_flex().h(42).flex_none().px(10).gap(8).items_center()
          .child(segmented('scope', SCOPES, this.scope, (k, cx) => { this.scope = k; this.scopeChosen = true; cx.notify(); }, t))
          .when(!picker, el => el.child(countText))
          .when(picker, el => el.child(div().flex_1()))
          .when(this.outdated().length > 0 || this.updates.running, el => el.child(this.updateButton(t)))
          .child(iconButton('reload', `mods/${MOD}/refresh.svg`, (_e, cx) => this.refresh(cx), t, this.loading || this.inflight.size > 0)))
        .when(picker, el => el.child(h_flex().h(34).flex_none().px(10).pb(8).gap(8).items_center()
          .child(div().w(150).flex_none().flex()
            .child(pickerButton('machine-pick', machineOptions(this.machines()).find(o => o.key === pick)?.label ?? 'All machines',
              (_e, _cx) => this.openMachineMenu(), t)))
          .child(countText))))
      .child(v_flex().flex_none().px(10).pt(10)
        .child(h_flex().h(30).flex_none().px(8).items_center().rounded(8).border_1().border_color(t.border).bg(t.background)
          .child(Input.new(this.input).flex_1().h_full().text_size(12.5).text_color(t.foreground))))
      .when(Boolean(this.error), el => el.child(div().flex_none().px(12).pt(8).text_size(12).text_color(t.blocked).child(this.error)))
      .when(pinned.length > 0, el => el.child(this.pinnedList(pinned, t)))
      .child(this.list(rows, query, t, cx, pick))
      // Machines that gave no list say why, once and quietly.
      .when(notes.length > 0, el => el.child(v_flex().flex_none().px(12).py(6).gap(2).border_t(1).border_color(t.border)
        .children(notes.map(text => div().text_size(11).text_color(t.dim).child(text)))));
  }
  // "Update" in the header while a newer herdr-wake is out for this computer or a machine; it says
  // which on hover.
  // It asks first: a click shows "Confirm update", and only a second click within 6 seconds updates.
  updateButton(t) {
    const u = this.updates, names = this.outdated().map(m => m ?? this.hostName ?? 'this computer');
    if (u.running) return button('update', div().child('Updating…'), () => {}, t, true, 'Updating herdr-wake');
    const tip = `herdr-wake ${u.latest} is out: update ${names.join(', ')}`;
    if (Date.now() - (u.confirmAt ?? 0) < 6000) {
      return button('update', div().child('Confirm update'), (_e, cx) => { u.confirmAt = 0; this.runUpdate(cx); }, t, true).tooltip(tip);
    }
    return button('update', div().child('Update'), (_e, cx) => {
      u.confirmAt = Date.now(); cx.notify();
      cx.timer.after(6100, cx => cx.notify());
    }, t, true).tooltip(tip);
  }
  // The list: a virtual list, so hundreds of sessions cost what the visible rows cost.
  list(rows, query, t, cx, pick = ALL_MACHINES) {
    if (!rows.length) {
      const why = pick && pick !== ALL_MACHINES ? this.machineNotes().get(pick) : null;
      const text = this.loading ? 'Loading sessions…' : why ? `${pick}: ${why}` : query.trim() ? 'No matches'
        : { all: 'No closed sessions', space: 'No closed sessions in this space. Choose All spaces.',
          folder: 'No closed sessions in this folder. Choose This space or All spaces.' }[this.scope];
      return v_flex().flex_1().min_h(0).p(6).child(div().p(8).text_size(12).text_color(t.dim).child(text));
    }
    const at = Object.fromEntries(rows.map(s => [rowKey(s), s]));
    const names = spacePlaces(spaces(), panes(), this.places);
    // Hover: a row's own .hover() isn't redrawn inside a virtual list, and rows can't have handlers,
    // so the list follows the pointer and says which row is under it.
    const PAD = 6;
    return v_flex().id('history-area').relative().flex_1().min_h(0).p(PAD).cursor_pointer()
      .on_mouse_move((e, cx) => {
        if (!e.local_position) return;
        const before = this.hoverIndex();
        this.pointerY = e.local_position.y / (settings().zoom || 1) - PAD;
        if (this.hoverIndex() !== before) cx.notify();
      })
      .on_hover((on, cx) => { if (!on && this.pointerY != null) { this.pointerY = null; cx.notify(); } })
      .child(v_virtual_list('history-list', rows.length, ROW, i => rowKey(rows[i]),
        range => { const h = this.hoverIndex(); return rows.slice(range.start, range.end).map((s, k) => this.row(s, t, range.start + k === h, names)); })
        .track_scroll(this.listScroll)
        .on_item_click((key, cx) => { if (at[key]) this.open(at[key], cx); })
        // Right-click: the copy menu.
        .on_item_secondary_click((key, _e, cx) => { if (at[key]) this.openMenu(at[key], cx); }))
      .child(Scrollbar.vertical('history-list').absolute().inset_0());
  }
  // The pinned sessions, above the list: a plain list (they are few), so a row can carry buttons. A
  // click opens the session; on hover, ▶ resumes it on its machine at once and the pin unpins it.
  pinnedList(pinned, t) {
    const names = spacePlaces(spaces(), panes(), this.places);
    const tool = (id, child, tip, action) => div().id(id).size(22).flex_none().flex().items_center().justify_center()
      .rounded(6).cursor_pointer().text_color(t.muted).hover(el => el.bg(t.selected).text_color(t.foreground)).tooltip(tip)
      .on_click((_e, cx) => { cx.stop_propagation(); action(cx); }).child(child);
    return v_flex().flex_none().px(6).pt(8).pb(4).border_b(1).border_color(t.border)
      .child(div().px(8).pb(2).text_size(11).text_color(t.dim).child('Pinned'))
      .child(v_flex().id('pinned-list').max_h(ROW * 4.5).overflow_y_scrollbar()
        .children(pinned.map(s => {
          const key = rowKey(s), hovered = this.pinHover === key, why = cannotResume(s);
          const actions = h_flex().flex_none().gap(2).items_center()
            .when(!why, el => el.child(tool(`pin-resume-${key}`, div().text_size(11).child('▶'),
              `Resume on ${s.machine ?? this.hostName ?? 'this computer'}`, cx => this.launch(s, false, cx))))
            .child(tool(`pin-off-${key}`, svg(`mods/${MOD}/pin-off.svg`).size(13), 'Unpin', _cx => this.togglePin(s)));
          return div().id(`pinned-${key}`).cursor_pointer()
            .on_hover((on, cx) => {
              if (on) this.pinHover = key; else if (this.pinHover === key) this.pinHover = null;
              cx.notify();
            })
            .on_click((_e, cx) => this.open(s, cx))
            .on_mouse_down('right', (_e, cx) => this.openMenu(s, cx))
            .child(this.row(s, t, hovered, names, hovered ? actions : null));
        })));
  }
  // The row under the pointer, by index in the shown list; -1 when the pointer is elsewhere.
  hoverIndex() {
    if (this.pointerY == null || this.pointerY < 0) return -1;
    return Math.floor((this.pointerY + this.listScroll.offset().y) / ROW);
  }
  // One row: the agent's icon and the session's title (else its summary); under it, small and dim,
  // where it ran ("machine · repo > worktree"); then how long ago and a mark. Drawn inside the virtual
  // list, so no handlers here (the list has them). `actions`: buttons shown in place of the age (a
  // pinned row under the pointer).
  row(s, t, hovered = false, names = new Map(), actions = null) {
    const state = sessionState(s).key;
    const where = placeLine(this.label(s, names), state === 'missing', t, true);
    return h_flex().h(ROW).flex_none().px(8).gap(9).items_center().rounded(8).when(hovered, el => el.bg(t.hover))
      .child(v_flex().flex_1().min_w(0).gap(2)
        .child(h_flex().min_w(0).gap(9).items_center()
          .child(div().flex_none().relative().top(1).child(icon(this.programs[s.program ?? 'claude'], 16, t.foreground)))
          .child(div().flex_1().min_w(0).truncate().text_color(t.foreground).child(headline(s))))
        .child(div().min_w(0).pl(25).text_size(11.5).child(where)))
      .when(Boolean(actions), el => el.child(actions))
      .when(!actions, el => el.child(div().flex_none().text_size(11).text_color(t.dim).child(ago(s.activity))))
      // Left mid-work: a yellow dot. Otherwise the place stays empty.
      .child(div().size(7).mx(3).flex_none().rounded(4).when(state === 'stopped', el => el.bg(t.ansi3)));
  }
}
