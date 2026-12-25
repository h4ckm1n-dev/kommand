// Resources: one table, in one pane of the main area, that switches resource in place. The resource is
// shared ("kommand.res", set by the ⌘K picker, the sidebar and what opens an object), as are the context and namespace (the top bar's). A
// breadcrumb says what is shown (<Kind> · <ns>, then the context, peach on prod); the key hints stay under
// the table: those that suit the kind shown, dimmed with the reason when they can't act (read-only, no row).
// The rows come from /v1/table by long poll (since=rev&wait=20), only while this pane is on screen, and
// stop when it closes. An error replaces the rows in plain words; `r` shows the raw detail. The clusters
// (policy: prod, read-only) are read on their own pace, never on the table's path: a dead context must
// not stall the table of a live one. The filter field takes a regex, or `-l <selector>` for labels.
// A shell opens in the terminal window, logs in the Logs view; delete, scale, restart, undo,
// port-forwards and a shell on a strict cluster go through the confirm dialog; YAML, describe and rollout
// history open the detail dialog, edit, metrics and drain their own; `x` marks rows, and what can be done to several (MANY) then
// goes to all of them, each named in the dialog; `v` shows the object's events, in this same table.
import { div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, v_virtual_list, VirtualListScrollHandle, Scrollbar } from "gpui-base";
import { run, shared, setShared, openOverlay, panes, spaces, machines, checking, settings } from "herdr";
import { call, get, ctx, ns, setNs, clusterOf, isProd, isReadOnly, isStrict, visible, DOWN, RETRY_MS, LAYOUT } from "../api.js";
import { columnsToShow, columnsLeft, colWidth, fmtCell, nextPage, sortBy, sortColumn, tableQuery, selectedIndex, stateTone, parseFilter, isUsage, resOf, csvOf, WORKLOADS as ALL } from "../logic/table.js";
import { actionFor, keyOf, coreKind, labelOf, MANY, WORKLOADS, HINTS, TABLE_HINTS } from "../logic/keys.js";
import { replicasOf, eventsFilter, exactName, filterOf } from "../logic/ops.js";
import { pluralOf } from "../logic/side.js";
import { cellOf, sharesOf, toneOf } from "../logic/metrics.js";
import { saveAs } from "./save.js";
import { isCordoned, activityLines } from "../logic/nodes.js";
import { MAUVE, RED, YELLOW, SIZE, isTiny, theme, keyCap, TONE, CARD } from "./look.js";
import { waitPage } from "./emblem.js";
import { confirmSpec } from "./confirm.js";
import { detailSpec } from "./detail.js";
import { editSpec } from "./edit.js";
import { drainSpec } from "./drain.js";
import { metricsSpec } from "./metrics.js";
import { textSpec } from "./text.js";
import { sealSpec } from "./seal.js";
import { customSpec, hasCustom, readCustom, added } from "./custom.js";
import { logsSpec } from "./logs.js";
import { containersSpec } from "./containers.js";
import { filesSpec } from "./files.js";
import { START, step as startStep } from "../logic/startup.js";
import * as nav from "./nav.js";
import { zoomOf, hintEl } from "./split.js";
import { openShell } from "./term.js";
import { area, scrollKey, closeEl } from "./frame.js";
import { moveTo } from "../logic/vim.js";
import { lookOf } from "./tables/index.js";
import { link } from "./links.js";

export const DEFAULT_RES = { id: "v1/pods", kind: "Pod", namespaced: true };
export const WAIT_S = 20; // long-poll wait (kommandd clamps to 25 s; fetch gives up at 30 s)
const MIN_GAP_MS = 1000; // at most one table request a second, however busy the cluster
export const CLUSTERS_MS = 8000; // the clusters' policy and status, read this often while on screen
const ACTIVITY_MS = 2000; // drains and debug pods, read while the nodes show
const ROW_H = 30;
const NOTE_H = 22;
const NS_W = 150;
const FRESH_Q = () => ({ filter: "", faults: false, sort: null, desc: false, offset: 0, limit: 200 });

/** The resource shown: the shared one, else pods. */
export function resource() {
  const r = shared("kommand.res");
  return r && typeof r === "object" && typeof r.id === "string" ? r : DEFAULT_RES;
}

let started = false; // once per load of the mod, however many top bars init

/**
 * At start (the top bar's init): the Triage tab on screen, making the space it needs on a fresh app
 * home (logic/startup.js). Checks every 250 ms and stops when done, or after 20 s. Runs once per load of
 * the mod: a second init (another bar copy, a layout switch back) doesn't start a second one.
 */
export function openAtStart(cx) {
  if (started || checking() || shared("layout") !== LAYOUT) return;
  started = true;
  let state = START;
  const t0 = Date.now();
  const task = cx.timer.every(250, () => {
    const here = machines().find((m) => m.name === null);
    const r = startStep(state, { layout: here?.layout ?? "loading", spaces: spaces(), panes: panes(), elapsed: Date.now() - t0 });
    state = r.state;
    for (const [name, args] of r.runs) run(name, args);
    if (r.show) nav.show("triage");
    if (state.phase === "done") task.cancel();
  });
}

/** On screen: the kommand layout, the window, and the Resources tab is the shown one. */
export const shown = () => nav.onScreen("resources");

/** What the table shows now. */
const query = (self) => {
  const res = resource();
  return { ctx: ctx(), res, ns: res.namespaced ? ns() : "", ...self.q };
};
/** Which table: another context, resource or namespace drops the rows at once (none under a new title). */
const tableKey = (q) => JSON.stringify([q.ctx, q.res.id, q.ns]);
/** Which view of it: another filter, sort or page asks again but keeps the rows until the answer. */
const viewKey = (q) => JSON.stringify([tableKey(q), q.filter, q.faults, q.sort, q.desc, q.offset, q.limit]);

export function init(self, cx) {
  self.q = FRESH_Q();
  self.resId = resource().id;
  self.table = null; self.error = null; self.rev = null; self.key = null; self.tkey = null;
  self.inflight = null; self.next = 0; self.closed = false;
  self.clusters = null; self.clustersAt = -Infinity; self.clustersBusy = false;
  self.activity = null; self.activityAt = -Infinity; self.activityBusy = false;
  self.shownView = null; // the view (viewKey) whose rows are on screen: a row gone from it is news
  self.at = 0; self.selUid = null; self.wide = false; self.skip = 0; self.showRaw = false;
  self.flash = null; self.filtering = false;
  self.hidden = new Map(); // "<ns>/<name>" → the rev it was hidden at (a 404 on delete: gone already)
  self.removedAt = shared("kommand.removed")?.at ?? null; // a persisted old one is not news
  self.found = null; // the filter "kommand.find" set
  self.manyAt = shared("kommand.many") ?? null;
  self.marks = new Map(); self.markAt = null; // uid → {ns, name, uid}; the last one marked
  self.trail = []; self.going = false; // the tables gone through with ↵, gu and go, for Esc
  self.findAt = shared("kommand.find")?.at ?? null; // likewise: only a new "open from Triage" filters
  self.width = 900; self.height = 500;
  self.vscroll = VirtualListScrollHandle.new();
  self.input = InputState.new({ placeholder: "regex, !regex, -f letters, -l app=web" });
  self.input.on("change", (_e, cx) => {
    const v = self.input.value();
    if (v === self.q.filter) return;
    self.q.filter = v; self.q.offset = 0;
    tick(self, cx); cx.notify();
  });
  self.input.on("submit", (_e, cx) => leaveFilter(self, cx));
  self.input.on("focus", (_e, cx) => { self.filtering = true; cx.notify(); });
  self.input.on("blur", (_e, cx) => { self.filtering = false; cx.notify(); });
  if (checking()) return; // `herdr-app check` runs init for real: no network there
  cx.timer.after(0, () => self.handle?.focus());
  readCustom(cx);
  tick(self, cx);
  cx.timer.every(300, (cx) => tick(self, cx)); // cheap: compares a key; loads only when one is due
}

export async function close(self) {
  self.closed = true;
  self.input?.release();
  self.vscroll?.release();
}

/**
 * Brings the view's state in line with the shared context, resource and namespace: another resource
 * starts on its own filter, sort and page; another table drops its rows, error and selection. Runs in
 * tick and before a key acts (not in render: it may reset the filter field). Returns the query.
 */
export function reconcile(self) {
  const res = resource();
  if (res.id !== self.resId) { // another resource: its own filter, sort and page
    self.resId = res.id; self.q = FRESH_Q(); self.wide = false; self.skip = 0;
    self.input?.set_value?.("");
  }
  const find = shared("kommand.find"); // an object opened from Triage (its exact name), one's events (a ready filter), or the kind alone (clear)
  if (find && find.at !== self.findAt) {
    self.findAt = find.at;
    if (find.res === res.id && (!find.clear || (self.found && self.q.filter === self.found))) {
      self.found = find.clear ? null : find.filter ?? exactName(find.name);
      self.q.filter = self.found ?? ""; self.q.offset = 0; self.q.faults = Boolean(find.faults);
      self.input?.set_value?.(self.q.filter);
      if (find.sort) { self.q.sort = find.sort; self.q.desc = Boolean(find.desc); }
      self.selUid = null; self.at = 0;
    }
  }
  const q = query(self), k = viewKey(q);
  if (k !== self.key) {
    self.key = k; self.rev = null; self.next = 0;
    if (tableKey(q) !== self.tkey) {
      self.marks?.clear(); self.markAt = null;
      self.tkey = tableKey(q); self.look = {}; self.table = null; self.error = null; self.showRaw = false;
      if (q.res.id !== self.shownRes) { self.at = 0; self.selUid = null; self.shownRes = q.res.id; }
    }
  }
  return q;
}

/** The table and error held belong to what the shared state shows now (not a context left meanwhile). */
export const current = (self) => self.tkey === tableKey(query(self));

/**
 * The poll loop's step: drops what belongs to another query, then starts the next /v1/table request
 * when none is in flight for this query, the pane is on screen and the pace allows (one a second; every
 * RETRY_MS while kommandd or the cluster fails). The first request of a query answers at once; the next
 * ones wait for a change (since=rev) up to WAIT_S.
 */
export function tick(self, cx, isShown = shown) {
  if (self.closed || checking()) return;
  const q = reconcile(self), k = viewKey(q);
  if (!isShown()) return;
  refreshClusters(self, cx);
  refreshActivity(self, cx);
  if (q.ctx && self.table && !self.error) lookOf(q.res).tick?.(self, cx, q);
  if (!q.ctx || self.inflight === k || Date.now() < self.next) return;
  const since = self.rev;
  self.inflight = k;
  const started = Date.now();
  cx.spawn(async (cx) => {
    const r = await call("GET", `/v1/table?${tableQuery({ ...q, since, wait: WAIT_S })}`);
    if (self.inflight === k) self.inflight = null;
    if (self.closed) return;
    // switched meanwhile (even if no tick saw it yet): not this table's reply
    if (self.key !== k || viewKey(query(self)) !== k) { tick(self, cx, isShown); return; }
    const d = r?.data;
    if (r?.ok && d && typeof d === "object" && Array.isArray(d.rows)) {
      self.table = d; self.rev = d.rev ?? null;
      dropLostSelection(self, cx, k);
      self.error = d.error ? { message: d.error.message || "Cluster error", raw: d.error.raw ?? null, kind: d.error.kind ?? null } : null;
      self.next = started + (self.error ? RETRY_MS : MIN_GAP_MS);
    } else {
      self.error = r?.ok
        ? { message: "Unexpected answer from kommandd", raw: typeof d === "string" ? d : JSON.stringify(d) }
        : { message: r?.message ?? DOWN, raw: r?.raw ?? null, status: r?.status ?? 0 };
      self.next = Date.now() + RETRY_MS;
    }
    cx.notify();
    tick(self, cx, isShown); // the next long poll, at once when the pace allows
  });
}

/**
 * /v1/clusters on its own, every CLUSTERS_MS while on screen (one request at a time): the table never
 * waits for it. Until the first answer the policy is unknown, and the keys take the safe side.
 */
function refreshClusters(self, cx) {
  if (self.clustersBusy || Date.now() - self.clustersAt < CLUSTERS_MS) return;
  self.clustersBusy = true; self.clustersAt = Date.now();
  cx.spawn(async (cx) => {
    const c = await get("/v1/clusters", CLUSTERS_MS);
    self.clustersBusy = false;
    if (self.closed) return;
    if (c?.ok && Array.isArray(c.data)) { self.clusters = c.data; cx.notify(); }
  });
}

/** On the nodes: the drains kommandd runs and the debug pods left, on their own pace like the clusters. */
function refreshActivity(self, cx) {
  const c = ctx();
  if (!c || resource().id !== "v1/nodes") { self.activity = null; self.activityAt = -Infinity; return; }
  if (self.activityBusy || Date.now() - self.activityAt < ACTIVITY_MS) return;
  self.activityBusy = true; self.activityAt = Date.now();
  cx.spawn(async (cx) => {
    const r = await call("GET", `/v1/nodes/activity?${new URLSearchParams({ ctx: c })}`);
    self.activityBusy = false;
    if (self.closed || ctx() !== c) return;
    const before = JSON.stringify(self.activity);
    self.activity = r.ok ? { ctx: c, ...r.data } : null;
    if (JSON.stringify(self.activity) !== before) cx.notify();
  });
}
const notesOf = (self) => (resource().id === "v1/nodes" && self.activity?.ctx === ctx() ? activityLines(self.activity) : []);

/**
 * The row picked is gone from the rows just received: nothing is selected (the next ctrl-d must not
 * land on its neighbour). In the same view it vanished under the user's eyes: say so. In another view
 * (filter, namespace, page changed) it is simply not there.
 */
function dropLostSelection(self, cx, k) {
  const sameView = self.shownView === k;
  self.shownView = k;
  if (!self.selUid || rowsOf(self).some((r) => r.uid === self.selUid)) return;
  self.selUid = null; self.at = -1;
  if (sameView) say(self, cx, "Selection gone");
}

// ---- what the keys act on ----------------------------------------------------------------------

const cluster = (self) => clusterOf(self.clusters);
const rowKey = (r) => `${r.namespace ?? ""}/${r.name}`;

/** The rows drawn: the table's, less those a delete found already gone (until the table changes). */
export function rowsOf(self) {
  if (!current(self)) return []; // another context, resource or namespace: none of these rows is in it
  const rows = Array.isArray(self.table?.rows) ? self.table.rows : [];
  if (!self.hidden.size) return rows;
  return rows.filter((r) => self.hidden.get(rowKey(r)) !== self.rev);
}

/** The context actionFor needs. */
export function keyContext(self, rows = rowsOf(self)) {
  const res = resOf(resource(), selected(self, rows));
  return { table: true, kind: coreKind(res), res: res.id, scalable: Boolean(self.table?.scalable), jumps: added().jumps, custom: hasCustom(res.kind), readOnly: isReadOnly(cluster(self)), ctx: ctx(), hasRow: current(self) && !self.error && selected(self, rows) !== null };
}

export function say(self, cx, text, tone = "warn", raw = null) {
  const f = { text, tone, raw };
  self.flash = f;
  cx.timer.after(6000, (cx) => { if (self.flash === f) { self.flash = null; cx.notify(); } });
}

/** The selected row, or null. A picked row that is gone leaves nothing selected (self.at -1, no highlight). */
function selected(self, rows = rowsOf(self)) {
  const i = selectedIndex(rows, self.selUid, self.at);
  if (i >= 0 || self.selUid) self.at = i; // no rows yet (loading): the implicit selection waits
  return rows[i] ?? null;
}

function move(self, rows, to) {
  if (!rows.length) return;
  self.at = Math.max(0, Math.min(rows.length - 1, to));
  self.selUid = rows[self.at].uid;
  self.vscroll.scroll_to_item(self.at); // only as far as needed
}

function leaveFilter(self, cx) {
  self.input.blur();
  self.handle?.focus();
  self.filtering = false;
  cx.notify();
}

/** The columns drawn at the current width, the Namespace column first when every namespace shows. */
export function columnsOf(self) {
  const allNs = resource().namespaced && !ns();
  const usable = Math.max(0, self.width - 32 - (allNs ? NS_W : 0));
  const all = lookOf(resource()).columns?.(self.table?.columns ?? [], usable) ?? self.table?.columns;
  const cols = columnsToShow(all, usable, self.wide, self.skip ?? 0);
  self.colsLeft = columnsLeft(all, self.wide, self.skip ?? 0, cols);
  return allNs ? [{ w: NS_W, name: "Namespace", type: "string", priority: 0, index: -1 }, ...cols] : cols;
}

/**
 * Runs an action on one object, from any view: `target` {ctx, res, kind, ns, name}, `c` its cluster (null:
 * not known yet → strict, the safe side), `replicas` what it asks for now. False: not an object's action.
 */
export function actOn(self, cmd, target, c, cx, replicas = null) {
  const guard = { strict: !c || isStrict(c), prod: isProd(c) };
  switch (cmd) {
    case "yaml": case "describe": case "history":
      openOverlay(detailSpec({ ...target, mode: cmd, prod: isProd(c) }));
      return true;
    case "delete": case "scale": case "restart": case "undo": case "forward": case "renew": case "refresh":
      openOverlay(confirmSpec({ ...target, action: cmd, ...guard, ...(cmd === "scale" && { replicas }) }));
      return true;
    case "edit":
      openOverlay(editSpec({ ...target, ...guard }));
      return true;
    case "cordon": case "uncordon": case "taint":
      openOverlay(confirmSpec({ ...target, action: cmd, ...guard }));
      return true;
    case "debug": // a node's debug pod needs a namespace: the one shown
      openOverlay(confirmSpec({ ...target, ns: target.ns || ns() || "default", action: cmd, ...guard }));
      return true;
    case "drain":
      openOverlay(drainSpec({ ...target, ...guard }));
      return true;
    case "metrics":
      openOverlay(metricsSpec(target));
      return true;
    case "events":
      setShared("kommand.res", { id: "v1/events", kind: "Event", namespaced: true });
      if (target.res === "v1/namespaces") { // all of what happens in it
        setNs(target.name);
        setShared("kommand.find", { res: "v1/events", filter: "", at: Date.now() });
        return true;
      }
      setNs(target.ns); // the object's namespace, not its namesakes' elsewhere; a cluster object's sit in "default": all
      setShared("kommand.find", { res: "v1/events", filter: eventsFilter(target.kind, target.name, WORKLOADS.has(coreKind({ id: target.res, kind: target.kind }))), at: Date.now() });
      return true;
    case "access": case "scan": // the Security screen answers both
      setShared("kommand.security", { tab: cmd === "access" ? "rights" : "images", ...target, at: Date.now() });
      nav.show("security");
      return true;
    case "differences":
      openOverlay(textSpec({ ctx: target.ctx, prod: guard.prod, title: `Diff with the repository · ${target.name}`, path: "/v1/argo/diff", query: { ns: target.ns, name: target.name }, diff: true, empty: "Argo CD compared this application with the repository: synced, nothing to report." }));
      return true;
    case "seal":
      openOverlay(sealSpec({ ctx: target.ctx, prod: guard.prod, ns: target.ns, name: target.name }));
      return true;
    case "custom":
      openOverlay(customSpec({ ...target, ...guard, cells: self.table?.columns ? cells(self) : undefined }));
      return true;
    case "nvim": case "nvim-edit":
      openText(self, target, cmd === "nvim" ? "yaml" : "edit", cx);
      return true;
    case "containers": {
      const { ctx: c1, ns: n1, name } = target;
      openOverlay(containersSpec({ ctx: c1, ns: n1, name, ...guard, readOnly: isReadOnly(c) }));
      return true;
    }
    case "attach":
      cx.spawn(() => openShell({ ...target, attach: true }));
      return true;
    case "logs": case "previous": case "shell": case "nvim-logs":
      terminal(self, cmd, target, c, cx);
      return true;
  }
  return false;
}

/** The object's `what` (yaml, describe, history, or edit) in the user's editor, in a terminal. */
export function openText(self, target, what, cx) {
  cx.spawn(async (cx) => {
    const r = await call("POST", "/v1/actions/editor", { ctx: target.ctx, res: target.res, ns: target.ns ?? "", name: target.name, what });
    if (r.ok && Array.isArray(r.data?.argv)) nav.openTerminal(r.data.argv, r.data.title ?? undefined);
    else say(self, cx, r.message ?? "Unexpected answer from kommandd", "bad", r.raw);
    cx.notify();
  });
}

/** The row chosen, by column, as an action's `{col:…}` takes it. */
export function cells(self) {
  const r = selected(self), columns = self.table?.columns ?? [];
  return r ? Object.fromEntries(columns.map((c, i) => [c.name, r.cells?.[i]]).filter(([, v]) => v != null && typeof v !== "object").map(([k, v]) => [k, String(v)])) : {};
}

const SAVED = 20000; // rows, forty pages
/** ⌘S: the table as it is filtered and sorted, every page of it, in a CSV file. */
export function saveTable(self, cx) {
  if (self.saving) return;
  self.saving = true;
  const q = query(self), name = `${[q.ctx, q.ns, q.res.id.split("/").pop()].filter(Boolean).join("-").replace(/[^\w.-]+/g, "_")}.csv`;
  cx.spawn(async (cx) => {
    try {
      let columns = [], rows = [], total = 1;
      for (let offset = 0; offset < Math.min(total, SAVED); offset += 500) {
        const r = await call("GET", `/v1/table?${tableQuery({ ...q, offset, limit: 500 })}`);
        if (!r.ok || r.data?.error) throw new Error(r.message ?? r.data.error.message);
        columns = r.data.columns; total = r.data.total; rows.push(...r.data.rows);
      }
      const path = await saveAs("Save this table", name, csvOf(columns, rows));
      if (path) say(self, cx, `${rows.length} rows${total > rows.length ? ` of ${total}` : ""} in ${path}`, "ok");
    } catch (e) { say(self, cx, `The table was not saved: ${e.message ?? e}`, "bad"); }
    self.saving = false; cx.notify();
  });
}

// ---- from an object to another table, and back -------------------------------------------------

/** The table shown, as a step of the path remembers it. */
const place = () => ({ ctx: ctx(), ns: ns(), res: resource() });
const samePlace = (a, b) => a.ctx === b.ctx && a.ns === b.ns && a.res.id === b.res.id;
/** The path that led to the table shown; none once another cluster, namespace or resource was chosen otherwise. */
export const pathOf = (self) => (self.trail?.length && samePlace(self.trail.at(-1).to, place()) ? self.trail : []);

/** Shows `res` in `namespace` with this filter, in this same pane. */
function showTable(self, res, namespace, filter) {
  setNs(namespace);
  setShared("kommand.res", res);
  setShared("kommand.find", { res: res.id, filter, at: `${Date.now()}-${self.steps = (self.steps ?? 0) + 1}` }); // two in one millisecond are two
  reconcile(self);
}

/** ↵, gu, go: kommandd says which table, and which of its rows. */
function travel(self, cmd, target, cx) {
  if (self.going) return;
  self.going = true;
  const from = { ...place(), q: { ...self.q }, uid: self.selUid ?? selected(self)?.uid, label: `${target.kind} ${target.name}` }, path = pathOf(self);
  const ask = { into: "down", up: "up", node: "node" }[cmd];
  cx.spawn(async (cx) => {
    const r = await call("GET", `/v1/relations?${new URLSearchParams({ ask, ctx: target.ctx, res: target.res, ns: target.ns, name: target.name })}`);
    self.going = false;
    if (self.closed || !samePlace(from, place())) return; // gone elsewhere meanwhile
    const d = r.data;
    if (!r.ok || typeof d?.res !== "string") say(self, cx, r.message ?? "Unexpected answer from kommandd", "warn", r.raw);
    else {
      const filter = filterOf(d.only);
      // a cluster-wide table keeps the namespace chosen: it comes back with the next namespaced one
      showTable(self, { id: d.res, kind: d.kind, namespaced: Boolean(d.namespaced) }, d.namespaced ? d.ns : ns(), filter);
      self.trail = [...path, { ...from, to: place(), filter }];
      tick(self, cx);
    }
    cx.notify();
  });
}

/** Back to the table of step `i` of the path, as it was: its filter, sort, page and row. */
export function backTo(self, i, cx) {
  const path = pathOf(self), step = path[i];
  if (!step) return false;
  showTable(self, step.res, step.ns, step.q.filter);
  Object.assign(self.q, step.q);
  self.selUid = step.uid ?? null; self.at = 0;
  self.trail = path.slice(0, i);
  tick(self, cx);
  return true;
}

function mark(self, r) { self.marks.set(r.uid, { ns: r.namespace ?? "", name: r.name, uid: r.uid, res: resOf(resource(), r), cordoned: isCordoned(self.table?.columns, r) }); self.markAt = r.uid; }

const TOGETHER = {
  delete: { verb: "Delete", button: "Delete all", sending: "Deleting…" },
  restart: { verb: "Restart", button: "Restart all", sending: "Restarting…", note: "Pods are replaced gradually." },
  scale: { verb: "Change the replicas of", button: "Apply to all", sending: "Applying…" },
  cordon: { verb: "Cordon", button: "Cordon all", sending: "Cordoning…", note: "Their pods keep running; no new pod is placed on them." },
  uncordon: { verb: "Uncordon", button: "Uncordon all", sending: "Uncordoning…", note: "Pending pods can be placed on them." },
};
/** One action on every marked object: a single dialog that names each, one answer for each. */
function together(self, cmd) {
  const c = cluster(self), items = [...self.marks.values()], res = items[0].res, count = `${items.length} objects`;
  if (items.some((i) => i.res.id !== res.id)) { self.flash = { text: "The marked objects are of several kinds: mark those of one", tone: "warn" }; return; }
  const rows = new Map(rowsOf(self).map((r) => [r.uid, r])); // a marked node may be filtered out, or on another page
  const open = items.some((i) => !(rows.has(i.uid) ? isCordoned(self.table?.columns, rows.get(i.uid)) : i.cordoned));
  const action = cmd === "cordon" && !open ? "uncordon" : cmd;
  openOverlay(confirmSpec({ ctx: ctx(), ns: ns(), kind: "", name: items.length === 1 ? items[0].name : count, action, strict: !c || isStrict(c), prod: isProd(c), many: `${items.length} × ${res.kind}`,
    words: TOGETHER[action], lines: items.map((i) => ({ text: [i.ns, i.name].filter(Boolean).join("/") })),
    send: { path: "/v1/actions/many", body: { res: res.id, action, items: items.map(({ ns, name, uid }) => ({ ns, name, uid })) } } }));
}

/** Runs an action from actionFor. */
export function perform(self, a, cx) {
  const row = selected(self), res = resOf(resource(), row);
  if (self.marks?.size && MANY.has(a.cmd)) { together(self, a.cmd); return; }
  const target = row && { ctx: ctx(), res: res.id, kind: res.kind, ns: row.namespace ?? "", name: row.name };
  if (target && ["into", "up", "node"].includes(a.cmd)) { travel(self, a.cmd, target, cx); return; }
  const cmd = a.cmd === "cordon" && isCordoned(self.table?.columns, row) ? "uncordon" : a.cmd;
  if (target && actOn(self, cmd, cmd === "delete" ? { ...target, uid: row.uid } : target, cluster(self), cx, a.cmd === "scale" ? replicasOf(self.table?.columns, row) : null)) { tick(self, cx); return; }
  switch (a.cmd) {
    case "filter":
      self.input.focus();
      break;
    case "resources":
      run("kommand.resources");
      break;
    case "faults":
      self.q.faults = !self.q.faults; self.q.offset = 0;
      break;
    case "mark":
      if (!row) break;
      if (!self.marks.delete(row.uid)) mark(self, row);
      move(self, rowsOf(self), self.at + 1);
      break;
    case "marks": {
      const rows = rowsOf(self), from = rows.findIndex((r) => r.uid === self.markAt);
      if (row) for (const r of rows.slice(...(from < 0 ? [self.at, self.at + 1] : [Math.min(from, self.at), Math.max(from, self.at) + 1]))) mark(self, r);
      break;
    }
    case "save": saveTable(self, cx); break;
    case "create": {
      const c = cluster(self);
      openOverlay(filesSpec({ ctx: ctx(), ns: ns(), strict: !c || isStrict(c), prod: isProd(c), readOnly: isReadOnly(c) }));
      break;
    }
    case "wide":
      self.wide = !self.wide; self.skip = 0;
      break;
    case "page":
      Object.assign(self.q, nextPage({ offset: self.q.offset, limit: self.q.limit, total: self.table?.total ?? 0 }, a.dir));
      break;
    case "sort": {
      const col = sortColumn(columnsOf(self), a.letter);
      if (col) Object.assign(self.q, sortBy(self.q, col.name, isUsage(col)));
      else say(self, cx, `No column starting with "${a.letter.toUpperCase()}"`);
      break;
    }
  }
  tick(self, cx);
}

/**
 * Logs, previous or not, open the Logs view; a shell, the terminal window (views/term.js), which asks for the name on a strict cluster.
 * Logs in nvim open a terminal under the table with the argv kommandd gives; a refusal shows kommandd's message.
 */
export function terminal(self, kind, target, c, cx) {
  if (kind === "logs" || kind === "previous") { openOverlay(logsSpec({ ...target, prod: isProd(c), ...(kind === "previous" && { previous: true }) })); return; }
  if (kind === "shell") { cx.spawn(() => openShell(target)); return; }
  cx.spawn(async (cx) => {
    const r = await call("POST", "/v1/actions/terminal", { ctx: target.ctx, ns: target.ns,
      page: true, ...(target.kind !== "Pod" ? { res: target.res, name: target.name, kind: "workload-logs" } : { pod: target.name, kind: "logs" }) });
    if (r.ok && Array.isArray(r.data?.argv)) nav.openTerminal(r.data.argv, `nvim · ${r.data.title ?? ""}`); // an editor, not logs that `q` closes
    else say(self, cx, r.message ?? "Unexpected answer from kommandd", "bad", r.raw);
    cx.notify();
  });
}

export function onKey(self, e, cx) {
  reconcile(self); // a context switched since the last tick: no key may act on the old table's row
  const k = keyOf(e);
  if (self.filtering) { // the field has the keyboard: only Esc is ours
    if (k === "escape") { cx.stop_propagation(); leaveFilter(self, cx); }
    return;
  }
  const rows = self.error ? [] : rowsOf(self);
  selected(self, rows);
  const to = moveTo(k, self.at, rows.length);
  if (self.error && scrollKey(self, k, cx)) { // the error's own text
  } else if (to !== undefined) {
    move(self, rows, to);
  } else if (k === "right" || k === "left") { // the columns that have no room
    columnsOf(self);
    self.skip = Math.max(0, self.skip + (k === "left" ? -1 : self.colsLeft ? 1 : 0));
  } else if (k === "escape" && self.marks.size) { // the marks first
    self.marks.clear(); self.markAt = null;
  } else if (k === "escape" && pathOf(self).length && self.q.filter === self.trail.at(-1).filter) { // Esc goes back along the path…
    backTo(self, self.trail.length - 1, cx);
  } else if (k === "escape" && (self.q.filter || pathOf(self).length)) { // …after a filter typed: it goes, the path's own comes back
    self.q.filter = pathOf(self).at(-1)?.filter ?? ""; self.q.offset = 0;
    self.input.set_value(self.q.filter);
    tick(self, cx);
  } else if (k === "r" && self.error?.raw) {
    self.showRaw = !self.showRaw;
  } else {
    const a = actionFor(k, keyContext(self, rows));
    if (!a) return false;
    if (a.disabled) say(self, cx, a.disabled);
    else perform(self, a, cx);
  }
  cx.stop_propagation();
  cx.notify();
  return true;
}

/** `gh`: every column of the row, those cut or that don't fit too. */
export function about(self) {
  const r = selected(self);
  return r ? [r.namespace && `Namespace: ${r.namespace}`, ...(self.table?.columns ?? []).map((c, i) => `${c.name}: ${fmtCell(c.type, r.cells?.[i]) || "–"}`)] : [];
}

/** What the keys act on, for ⌘K. */
export function subject(self) {
  const r = selected(self), res = resOf(resource(), r);
  return r && { ctx: ctx(), res: res.id, kind: res.kind, ns: r.namespace ?? "", name: r.name };
}

/** The keys of an object of this kind: where ↵ goes down, the YAML is said to be on y. */
const hintsOf = (kc) => (actionFor("enter", { ...kc, hasRow: true })?.cmd !== "yaml" ? [HINTS[0], { key: "y", glyph: "y" }, ...HINTS.slice(1)] : HINTS);

/** `?`: the keys that suit the kind shown, with the reason when they can't act. */
export function keys(self) {
  const kc = keyContext(self);
  return [...[...hintsOf(kc), ...TABLE_HINTS].map((h) => [h, actionFor(h.key, kc)]).filter(([, a]) => a && !a.na).map(([h, a]) => ({ glyph: h.glyph, label: a.label ?? labelOf(h.key), why: a.disabled })),
    pathOf(self).length && { glyph: "Esc", label: `back to ${self.trail.at(-1).label}` }, { glyph: "← →", label: "the columns that don't fit" }, self.error?.raw && { glyph: "r", label: "see the raw error" }].filter(Boolean);
}

// ---- drawing -----------------------------------------------------------------------------------


/** The marks go once their action went through, not when its dialog is left. */
function takeMany(self) {
  const at = shared("kommand.many") ?? null;
  if (at === self.manyAt) return;
  self.manyAt = at; self.marks?.clear(); self.markAt = null;
}

/** Picks up a delete that found its object gone (confirm.js sets "kommand.removed"): hide that row. */
function takeRemoved(self) {
  const rm = shared("kommand.removed");
  if (!rm || rm.at === self.removedAt) return;
  self.removedAt = rm.at;
  if (rm.ctx === ctx() && rm.res === resource().id) self.hidden.set(`${rm.ns ?? ""}/${rm.name}`, self.rev);
}



function header(self, t, res) {
  const filterOn = self.filtering || Boolean(self.q.filter);
  const labels = parseFilter(self.q.filter).labels;
  const path = pathOf(self), from = Math.max(0, path.length - 2); // the last two: the filter needs its room
  return h_flex().id("res-head").h(48).flex_none().px(16).gap(10).items_center().border_b_1().border_color(t.border)
    .when(from > 0, (el) => el.child(div().flex_none().text_color(t.dim).child("… ›")))
    .children(path.slice(from).map((s, j) => h_flex().gap(8).items_center().min_w(0)
      .child(link(div().id(`res-path-${from + j}`).max_w(220).truncate().text_color(t.muted).cursor_pointer().hover((x) => x.text_color(t.foreground)).tooltip(`Back to ${s.label}`).child(s.label),
        (cx) => { backTo(self, from + j, cx); self.handle?.focus(); cx.notify(); }))
      .child(div().flex_none().text_color(t.dim).child("›"))))
    .child(h_flex().id("res-kind").gap(6).items_center().flex_none().cursor_pointer().rounded(4).px(4)
      .hover((s) => s.bg(t.hover)).tooltip(`${res.kind}\nChange resource (: or ⌘K)`)
      .on_click(() => run("kommand.resources"))
      .child(div().max_w(260).truncate().text_size(SIZE.head).font_semibold().child(res.id === ALL.id ? "All workloads" : pluralOf(res.kind, res.id.split("/").pop()))))
    .when(Boolean(labels), (el) => el.child(div().text_color(t.dim).child("·"))
      .child(div().id("res-labels").flex_none().max_w(260).truncate().text_color(MAUVE).tooltip("Label selector (Esc clears it)")
        .child(`-l ${labels}`)))
    .when(!res.namespaced, (el) => el.child(div().flex_none().text_color(t.dim).child("cluster-wide")))
    .when(self.q.faults, (el) => el.child(link(h_flex().id("res-faults").flex_none().h(24).px(8).gap(6).items_center().rounded(6).cursor_pointer().bg(t.selected).tooltip("ctrl-z shows every row again")
      .child(div().text_color(YELLOW).child("only faults")).when(Boolean(self.table) && current(self), (x) => x.child(div().text_color(t.muted).child(`${self.table.hidden ?? 0} hidden`))),
    (cx) => { perform(self, { cmd: "faults" }, cx); self.handle?.focus(); cx.notify(); })))
    .when(self.marks.size > 0, (el) => el.child(div().id("res-marks").flex_none().text_color(MAUVE).tooltip("ctrl-d, ctrl-r, c and o act on all of them; Esc unmarks").child(`${self.marks.size} marked`)))
    .child(div().flex_1())
    .child(h_flex().id("res-filter").w(300).min_w(120).h(30).px(8).gap(6).items_center().rounded(6).border_1()
      .border_color(filterOn ? MAUVE : t.border).bg(CARD)
      .child(keyCap(t, "/"))
      .child(Input.new(self.input).flex_1().h_full().text_color(t.foreground))
      .when(filterOn, (el) => el.child(div().text_size(SIZE.small).text_color(t.dim).child("Esc"))));
}

function columnHeader(self, t, cols) {
  return h_flex().id("res-cols").h(30).flex_none().pl(20).pr(12).gap(12).items_center().border_b_1().border_color(t.border)
    .text_size(SIZE.micro).text_color(t.dim).font_semibold()
    .children(cols.map((c) => {
      const arrow = self.q.sort === c.name ? (self.q.desc ? " ▼" : " ▲") : "";
      return cell(c, div().truncate().child(c.name.toUpperCase() + arrow));
    }));
}

const CUT = 10; // characters: longer may be cut, so the whole is one hover away
const cell = (c, el) => (c.index >= 0 && /^name$/i.test(c.name) ? el.flex_1().min_w(80) : el.w(colWidth(c)).flex_none());

/** One row; exported for the tests (the virtual list draws it only in a window). */
export function rowEl(self, t, cols, r, i) {
  const on = i === self.at, look = lookOf(resource());
  return h_flex().id(`res-row-${r.uid}`).h(ROW_H).pl(20).pr(12).gap(12).items_center().cursor_pointer()
    .when(on, (el) => el.bg(t.selected))
    .when(self.marks.has(r.uid), (el) => el.border_l_2().pl(18).border_color(MAUVE).when(!on, (x) => x.bg(`${MAUVE}1f`)))
    .when(!on, (el) => el.hover((s) => s.bg(t.hover)))
    .children(cols.map((c) => {
      const own = c.index === -1 ? null : look.cell?.(self, t, c, r);
      if (own) return cell(c, own);
      if (isUsage(c)) {
        const a = self.table?.metrics?.items?.[r.uid]?.[c.type];
        return cell(c, div().id(`res-${c.type}-${r.uid}`).truncate().text_color(TONE[toneOf(a, c.type)] ?? t.foreground)
          .when(Boolean(a), (el) => el.tooltip(sharesOf(c.type, a).join("\n"))).child(cellOf(c.type, a)));
      }
      const text = c.index < 0 ? r.namespace ?? "" : fmtCell(c.type, r.cells?.[c.index]);
      const tone = TONE[stateTone(c.name, text)];
      return cell(c, div().id(`res-c${c.index}-${r.uid}`).truncate().text_color(tone ?? (c.index < 0 ? t.muted : t.foreground))
        .when(text.length > CUT, (el) => el.tooltip(text)).when(on && /^name$/i.test(c.name), (el) => el.font_semibold()).child(text));
    }));
}

function body(self, t, res, rows, cols) {
  if (!ctx()) return v_flex().p(20).text_color(t.dim).child("No context selected: choose a cluster on the left.");
  if (self.error && current(self)) {
    return area(self, "res-error", v_flex().p(20).gap(8)
      .child(h_flex().gap(8).items_center().text_color(RED).child("●").child(div().child(self.error.message)))
      .when(Boolean(self.error.raw), (el) => el.child(h_flex().gap(6).items_center().text_size(SIZE.small).text_color(t.dim)
        .child(keyCap(t, "r")).child(self.showRaw ? "hide details" : "show details")))
      .when(Boolean(self.error.raw) && self.showRaw, (el) => el.child(div().text_size(SIZE.small).text_color(t.muted).child(self.error.raw)))
      .when(self.error.kind === "bad_filter" || (self.error.kind === "bad_request" && Boolean(parseFilter(self.q.filter).labels)),
        (el) => el.child(div().text_size(SIZE.small).text_color(t.dim).child("Esc clears the filter."))));
  }
  if (!self.table || !current(self)) return waitPage(t, "loading…", isTiny(self));
  if (!rows.length) {
    const where = res.namespaced && ns() ? ` in ${ns()}` : "";
    const f = parseFilter(self.q.filter);
    const text = self.q.faults && self.table.complete !== false ? `Nothing wrong${where}${f.filter || f.labels ? " in what the filter keeps" : ""}: ${self.table.hidden ?? 0} hidden, ctrl-z shows them`
      : f.filter ? `No results for "${f.filter}"`
      : self.table.complete === false ? "loading…"
        : f.labels ? `No ${res.kind}${where} with -l ${f.labels}` : `No ${res.kind}${where}`;
    return text === "loading…" ? waitPage(t, text, isTiny(self)) : v_flex().p(20).text_color(t.dim).child(text);
  }
  const list = v_virtual_list("res-rows", rows.length, ROW_H, (i) => rows[i]?.uid ?? String(i),
    (range) => rows.slice(range.start, range.end).map((r, j) => rowEl(self, t, cols, r, range.start + j)))
    .size_full()
    .track_scroll(self.vscroll)
    .on_item_click((uid, cx) => {
      const i = rows.findIndex((r) => r.uid === uid);
      if (i >= 0) { self.at = i; self.selUid = uid; }
      self.handle?.focus();
      cx.notify();
    });
  return div().id("res-list").relative().w_full().flex_1().min_h(0).child(list).child(Scrollbar.vertical("res-rows").absolute().inset_0());
}

/** A drain (a click shows it; once over, forgets it) or a debug pod (a click opens it in the pods). */
function noteLine(self, t, n) {
  const act = (cx) => {
    if (n.pod) {
      setNs(n.pod.ns);
      setShared("kommand.res", DEFAULT_RES);
      setShared("kommand.find", { res: DEFAULT_RES.id, name: n.pod.name, at: Date.now() });
      tick(self, cx);
    } else if (n.drain.state === "running") {
      const c = cluster(self);
      openOverlay(drainSpec({ ctx: n.drain.ctx, name: n.drain.node, strict: !c || isStrict(c), prod: isProd(c) }));
    } else {
      cx.spawn(async (cx) => {
        await call("DELETE", `/v1/drains/${n.drain.id}?${new URLSearchParams({ ctx: n.drain.ctx })}`);
        self.activityAt = -Infinity;
        cx.notify();
      });
    }
  };
  return link(h_flex().id(`note-${n.id}`).h(NOTE_H).flex_none().px(20).gap(8).items_center().text_size(SIZE.small).cursor_pointer().hover((s) => s.bg(t.hover))
    .child(div().flex_1().min_w(0).truncate().text_color(TONE[n.tone] ?? t.dim).child(n.text))
    .child(div().flex_none().text_color(MAUVE).child(n.pod ? "show the pod" : n.drain.state === "running" ? "follow" : "remove")), act);
}

function footer(self, t, rows) {
  const kc = keyContext(self, rows);
  const hint = (h) => {
    const a = actionFor(h.key, kc);
    const on = Boolean(a && !a.disabled);
    return h_flex().id(`hint-${h.key}`).gap(5).items_center().flex_none()
      .when(!on && Boolean(a?.disabled), (el) => el.tooltip(a.disabled))
      .child(keyCap(t, h.glyph, on))
      .child(div().text_color(on ? t.muted : t.dim).child(h.key === "w" && self.wide ? "narrow" : a?.label ?? labelOf(h.key)));
  };
  const total = self.table?.total ?? 0, off = self.q.offset;
  const count = self.table && !self.error && current(self) ? (total > rows.length || off ? `${off + 1}–${off + rows.length} / ${total}` : `${total}`) : "";
  const flash = self.flash;
  // no CPU and memory columns: why, where nothing more urgent is said
  const why = !flash && !self.error && current(self) ? self.table?.unread ?? self.table?.metrics : null;
  return v_flex().flex_none().border_t_1().border_color(t.border)
    .children(notesOf(self).map((n) => noteLine(self, t, n)))
    .child(h_flex().id("res-status").h(30).px(20).gap(8).items_center().text_size(SIZE.small)
      .child(div().flex_1().min_w(flash || why && why === self.table?.unread ? 320 : 0).truncate().text_color(flash ? TONE[flash.tone] ?? YELLOW : why && why === self.table?.unread ? YELLOW : t.dim)
        .when(Boolean(flash?.raw ?? why?.raw), (el) => el.tooltip(flash?.raw ?? why.raw))
        .child(flash?.text ?? why?.message ?? ""))
      .when(self.skip > 0 || self.colsLeft > 0, (el) => el.child(h_flex().id("res-more-cols").flex_none().gap(5).items_center().cursor_pointer().tooltip("Columns that don't fit here: ← → scrolls them")
        .on_click((_e, cx) => { self.skip = self.colsLeft ? self.skip + 1 : 0; cx.notify(); })
        .child(keyCap(t, "← →")).child(div().text_color(t.foreground).child([self.skip > 0 && `${self.skip} before`, self.colsLeft > 0 && `${self.colsLeft} after`].filter(Boolean).join(", ")))))
      .children(isTiny(self) ? [h_flex().flex_none().gap(5).items_center().child(keyCap(t, "?")).child("keys")] : [h_flex().id("res-table-hints").min_w(0).h(28).flex_wrap().justify_end().gap_x(8).gap_y(10).overflow_hidden().children([...TABLE_HINTS.map((h) => hint(h).h(28)), ...hintEl(self, t)])]) // as below: no room, out of sight
      .children(flash ? [] : closeEl(t).slice(0, self.width < 1100 && !isTiny(self) ? 1 : 2)) // a message needs the room more
      .child(div().flex_none().text_color(t.dim).child(count)))
    // one line of whole hints: those without room wrap out of sight, and `?` lists them all
    .when(!isTiny(self) && !zoomOf(self), (el) => el.child(h_flex().h(34).px(20).gap(14).items_center().text_size(SIZE.small)
      .child(h_flex().id("res-hints").flex_1().min_w(0).h(20).flex_wrap().gap_x(14).gap_y(10).overflow_hidden()
        .children(hintsOf(kc).filter((h) => !actionFor(h.key, kc)?.na).map(hint)))
      .child(h_flex().flex_none().gap(5).items_center().child(keyCap(t, "?")).child("keys"))));
}

/** What `space` enlarges: the rows, without the figures above them and the keys below. */
export const sections = (self) => (rowsOf(self).length ? [["rows", "the table"]] : []);

export function render(self) {
  const t = theme();
  takeRemoved(self); takeMany(self);
  const res = resource(), c = cluster(self);
  const rows = rowsOf(self);
  selected(self, rows);
  const cols = columnsOf(self);
  const zoom = Number(settings()?.zoom) || 1;
  const strip = !self.error && self.table && current(self) ? lookOf(res).strip?.(self, t, self.width, rows) : null;
  self.strip = strip && !zoomOf(self) && self.height - strip.h > 320 ? strip : null; // the rows first: a terminal under the table takes the strip's room
  return v_flex().id("k-res").size_full().bg(t.background).text_size(SIZE.body).text_color(t.foreground)
    .on_size_change((size, cx) => { self.width = size.width / zoom; self.height = size.height / zoom; cx.notify(); })
    .child(header(self, t, res))
    .when(Boolean(self.strip), (el) => el.child(self.strip.el))
    .when(!self.error && rows.length > 0, (el) => el.child(columnHeader(self, t, cols)))
    .child(v_flex().flex_1().min_h(0).overflow_hidden().child(body(self, t, res, rows, cols)))
    .child(footer(self, t, rows));
}
