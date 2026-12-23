// Kommand's screens are tabs of the main area, one per view, found by their tab name ("Triage",
// "Applications", "Timeline", "Helm", "Security", "Tools", "Resources", "Logs", "Terminal"): the kommand layout has no tab bar, so the sidebar and the top bar switch between them.
import { run, panes, focused, spaces, setShared } from "herdr";
import { visible } from "../api.js";

export const TABS = { triage: "Triage", apps: "Applications", history: "Timeline", helm: "Helm", security: "Security", tool: "Tools", resources: "Resources", logs: "Logs", terminal: "Terminal" };
/** What the host reads in a page's props: Terminal keeps this many px for its header, over the terminal shown in its pane. */
const HEADER = { terminal: { header: 78 } };

/** The space the person is in. */
function space() {
  const f = focused();
  return spaces().find((s) => s.id === f?.space) ?? spaces().find((s) => s.active);
}

/** Tabs opened before the interface was in English keep their old name in the app's saved layout. */
const RENAMED = { Ressources: TABS.resources, Sécurité: TABS.security, Chronologie: TABS.history };
const nameOf = (t) => RENAMED[t.name] ?? t.name ?? null;

/** A tab's name, or null when the host doesn't list it. */
export function tabName(id) {
  for (const s of spaces()) for (const t of s.tabs ?? []) if (t.id === id) return nameOf(t);
  return null;
}

const KEPT = 50;
let past = [], ahead = []; // the pages before, and those one came back from: `gb`, `gB`
/** Called before leaving the page shown. */
export function leaving(to = null) {
  const v = current();
  if (!v || v === to) return;
  past = [...past, v].slice(-KEPT); ahead = [];
}
/** One page back, or ahead again (`by` 1); false at the end. */
export function back(by = -1) {
  const v = current(), from = by < 0 ? past : ahead;
  let to = from.pop();
  while (to && to === v) to = from.pop();
  if (!to) return false;
  if (v) (by < 0 ? ahead : past).push(v);
  open(to);
  return true;
}

/** Shows `view`'s tab in this space (selected, its pane focused), or opens it. */
export function show(view) {
  leaving(view);
  open(view);
}
function open(view) {
  const tab = (space()?.tabs ?? []).find((t) => nameOf(t) === TABS[view]);
  if (!tab) {
    run("tab.new", { name: TABS[view], mod: "kommand", props: { view, ...HEADER[view] } });
    return;
  }
  run("tab.select", { id: tab.id });
  const p = panes().find((x) => x.mod === "kommand" && x.tab === tab.id);
  if (p) { run("pane.focus", { pane: p.pane }); return; }
  const left = panes().find((x) => x.tab === tab.id); // the page was closed (⌘⇧W), its terminals keep the tab
  if (left) run("pane.split", { direction: "down", pane: left.pane, mod: "kommand", props: { view, ...HEADER[view] } });
}

/** The pane of `view` when its page is the one shown, or null. */
export function paneOf(view) {
  const tab = focused()?.tab;
  return current() === view ? panes().find((p) => p.mod === "kommand" && p.tab === tab)?.pane ?? null : null;
}

/**
 * Opens Resources on a kind (⌘K, the sidebar): the shared resource, which the one Resources pane follows.
 * It asks for the kind, so the filter an opened object left there goes; one typed by hand stays.
 */
export function openRes(r) {
  setShared("kommand.res", { id: r.id, kind: r.kind, namespaced: Boolean(r.namespaced) });
  setShared("kommand.find", { res: r.id, clear: true, at: Date.now() });
  show("resources");
}

/**
 * Whether `view`'s tab is the one on screen (window shown, kommand layout). A focused tab the host
 * doesn't name counts when it holds a kommand pane.
 */
export function onScreen(view) {
  if (!visible()) return false;
  const f = focused();
  if (!f) return true;
  const name = tabName(f.tab);
  return name ? name === TABS[view] : panes().some((p) => p.mod === "kommand" && p.tab === f.tab);
}

/** The view whose tab is focused, or null. */
export function current() {
  const name = tabName(focused()?.tab);
  return Object.keys(TABS).find((v) => TABS[v] === name) ?? null;
}

// ---- the terminals under a page ------------------------------------------------------------------
const under = (tab = focused()?.tab) => panes().filter((p) => p.terminal && p.tab === tab);
const isLogs = (p) => /^Logs/.test(p.name ?? ""); // kommandd's titles; a shell or an editor never matches

/**
 * Opens `argv` under the page. The next ones go beside the last, never under: each cut would halve the page again. Logs
 * opened again take the place of the same ones, finished or forgotten; a shell or an editor is never replaced.
 */
export function openTerminal(argv, name) {
  const open = under(), last = open.at(-1), same = open.find((p) => isLogs(p) && p.name === name);
  if (last) run("pane.split", { direction: "right", pane: (same ?? last).pane, argv });
  else run("terminal.open", { argv, place: "down", name });
  opened.push({ name, at: Date.now(), tab: focused()?.tab, same: same?.pane, before: new Set(open.map((p) => p.pane)) });
}
const opened = [], claimed = new Set();
/**
 * Names the terminals just opened (a name stays with its tab: `q` knows the logs after a restart too) and closes the logs
 * they replace. The host lists a new pane only on a later turn, and then draws the page again: called from there.
 */
export function settle() {
  for (const o of [...opened]) {
    if (Date.now() - o.at > 5000) { opened.splice(opened.indexOf(o), 1); continue; } // it never opened: a terminal made by hand must not get its name
    const fresh = under(o.tab).filter((p) => !o.before.has(p.pane) && !p.name && !claimed.has(p.pane)), made = fresh[0];
    if (!made) continue;
    if (fresh.length > 1) { opened.splice(0); return; } // which is which? without a name, `q` closes none of them
    claimed.add(made.pane);
    opened.splice(opened.indexOf(o), 1);
    if (o.name) run("pane.rename", { pane: made.pane, name: o.name });
    if (o.same) run("pane.close", { pane: o.same });
  }
}

/** Closes the last logs under the page; false when there are none. Always by name: without one the host closes the page. */
export function closeLogs() {
  const p = under().filter(isLogs).at(-1);
  if (p) run("pane.close", { pane: p.pane });
  return Boolean(p);
}

/** How to close what is under the page, for its footer: [glyph, label]s. ⌘⇧W ends the terminal that has the keyboard, never the page. */
export function closeHints() {
  const open = under();
  return [open.some(isLogs) && ["q", "close the logs"], Boolean(focused()?.terminal) && ["⌘⇧W", "close this terminal"]].filter(Boolean);
}
