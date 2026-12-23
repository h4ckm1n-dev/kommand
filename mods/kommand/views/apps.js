// Applications: the inventory of what runs on the chosen context, grouped the way it was deployed (Argo CD app,
// Helm release, labels, else namespace). On top, how the fleet is doing and how it stands against git; on the
// left every application, those needing a look first; on the right what the selected one is made of, drawn from
// its addresses to its storage, with its CPU and memory; the selected object's path stands out. One long poll
// on /v1/apps gives list and detail, with `app=` naming the detail wanted; /v1/incidents, asked again after
// each answer, says since when a problem lasts and which apps differ from git.
// On an app: l its logs, all pods together, ctrl-r restarts it all, ctrl-s syncs it with git (Argo CD), gd goes
// to the cause of its problem in Triage. ↑↓ choose an app, → its objects, ← or Esc back. On an object, the keys
// are Resources' own (logs, YAML, edit, replicas, restart…) and ↵ opens it there; ↵ on a problem opens Triage.
// / filters the list. The whole detail scrolls, the selected object's own lines stay under it. One source unread, and nothing here is called healthy.
import { div, PathBuilder } from "gpui-kit";
import { v_flex, h_flex, ScrollHandle, Input, InputState, v_virtual_list, VirtualListScrollHandle, Scrollbar } from "gpui-base";
import { checking, openOverlay, settings, setShared } from "herdr";
import { call, get, ctx, ns, setNs, clusterOf, isProd, isReadOnly, isStrict, DOWN, RETRY_MS } from "../api.js";
import { actionFor, coreKind, keyOf, labelOf, HINTS } from "../logic/keys.js";
import { linesOf, pathOf, originOf, readyOf, isIdle, appAction, restartOf, syncOf, APP_KEYS, rowsOf, reasonOf, incidentIndex, fleetOf, usageOf, amountText, gitOf, gitText, healthWord, causeIn, unreadIn, shownApps, twinsOf, placesOf, sinceOf, nextOf, mapOf } from "../logic/apps.js";
import { sourceLines } from "../logic/triage.js";
import { exactName } from "../logic/ops.js";
import { usageText, toneOf, fmtOf, pctOf } from "../logic/metrics.js";
import { fmtInt, gaugeText, percent } from "../logic/charts.js";
import { donut, limitBar, countdownBar, TONE } from "./charts.js";
import { MAUVE, RED, YELLOW, GREEN, CARD, SIZE, keyCap, primary, isShort, isTiny, theme } from "./look.js";
import { confirmSpec } from "./confirm.js";
import { logsSpec } from "./logs.js";
import { actOn, say } from "./resources.js";
import { hasCustom, readCustom } from "./custom.js";
import { openIn, showIncident } from "./triage.js";
import * as nav from "./nav.js";
import { split, sizeOf, zoomOf, hintEl } from "./split.js";
import { area, isReading, scrollKey, spot, toTop, closeEl } from "./frame.js";
import { moveTo } from "../logic/vim.js";

export const WAIT_S = 20;
const MIN_GAP_MS = 1000;
const CLUSTERS_MS = 8000;
const LEVEL = { critical: { get color() { return RED; }, glyph: "✕", word: "Critical" }, warning: { get color() { return YELLOW; }, glyph: "▲", word: "To watch" }, ok: { get color() { return GREEN; }, glyph: "●", word: "Healthy" } };
/** How an app is shown: its trouble, else unverified while a source is unread, else Argo CD's own word when it isn't Healthy, else healthy. */
function levelOf(self, a, t, git = a?.git) {
  if (a.level !== "ok") return LEVEL[a.level] ?? LEVEL.warning;
  if (unread(self)) return { color: t.dim, glyph: "?", word: "Not checked" };
  const word = healthWord(git);
  return word ? { color: t.muted, glyph: "◌", word: "No incident" } : LEVEL.ok;
}
const unread = (self) => unreadIn(self.data?.sources);
const rowH = (self) => (r) => (isTiny(self) ? 28 : r.head ? 34 : r.app.level !== "ok" ? 54 : 32);
const rowsIn = (self, apps) => rowsOf(apps, unread(self)).filter((r) => !(r.head && isTiny(self))); // no room for titles there: the marks say the state

const place = () => JSON.stringify([ctx(), ns()]);
const viewKey = (self) => JSON.stringify([ctx(), ns(), self.appId]);

export function init(self, cx) {
  self.data = null; self.error = null; self.rev = null; self.place = null; self.key = null;
  self.detail = null; self.detailId = null;
  self.inflight = null; self.next = 0; self.closed = false;
  self.clusters = null; self.clustersAt = -Infinity; self.clustersBusy = false;
  self.appId = ""; self.inside = false; self.objKey = null; self.showRaw = false; self.flash = null;
  self.index = null; self.incidentsBusy = null; self.width = 1200; self.query = ""; self.filtering = false; self.showIdle = false;
  self.input = InputState.new({ placeholder: "filter applications" });
  self.input.on("change", (_e, cx) => { self.query = self.input.value(); cx.notify(); });
  self.input.on("submit", (_e, cx) => leaveFilter(self, cx));
  self.input.on("focus", (_e, cx) => { self.filtering = true; cx.notify(); });
  self.input.on("blur", (_e, cx) => { self.filtering = false; cx.notify(); });
  self.listScroll = VirtualListScrollHandle.new(); self.above = [0, 0]; self.area ??= ScrollHandle.new();
  if (checking()) return;
  cx.timer.after(0, () => self.handle?.focus());
  readCustom(cx);
  tick(self, cx);
  cx.timer.every(300, (cx) => tick(self, cx));
}

export function close(self) {
  self.closed = true;
  self.input?.release(); self.listScroll?.release();
}

function leaveFilter(self, cx) {
  self.input.blur(); self.filtering = false; self.handle?.focus(); cx.notify();
}

/** Another context or namespace drops everything; another app only asks again (its detail comes at once). */
function reconcile(self) {
  if (place() !== self.place) {
    self.place = place(); self.data = null; self.error = null; self.detail = null; self.detailId = null;
    self.appId = ""; self.inside = false; self.objKey = null; self.showRaw = false; self.next = 0; self.index = null;
  }
  if (viewKey(self) !== self.key) { self.key = viewKey(self); self.rev = null; self.next = 0; }
}

/** The poll loop's step: one /v1/apps at a time for this view, long-polled on rev, only while on screen. */
export function tick(self, cx, isShown = () => nav.onScreen("apps")) {
  if (self.closed || checking()) return;
  reconcile(self);
  if (!isShown()) return;
  refreshClusters(self, cx);
  const k = self.key, app = self.appId;
  if (!ctx() || self.inflight === k || Date.now() < self.next) return;
  self.inflight = k;
  const started = Date.now();
  const q = new URLSearchParams({ ctx: ctx(), ns: ns(), app });
  if (self.rev != null) { q.set("since", String(self.rev)); q.set("wait", String(WAIT_S)); }
  cx.spawn(async (cx) => {
    const r = await call("GET", `/v1/apps?${q}`);
    if (self.inflight === k) self.inflight = null;
    if (self.closed) return;
    if (viewKey(self) !== k) { tick(self, cx, isShown); return; } // switched meanwhile: not ours
    if (r?.ok && Array.isArray(r.data?.apps)) {
      self.data = r.data; self.rev = r.data.rev ?? null; self.error = null;
      self.detail = r.data.detail ?? null; self.detailId = app;
      self.next = started + MIN_GAP_MS;
      // none chosen yet: the first. One that is gone leaves none, so that no key restarts its neighbour
      if (self.data.complete !== false && (!app || !self.data.apps.length)) pick(self, (self.data.apps.find((a) => !isIdle(a)) ?? self.data.apps[0])?.id ?? "");
      refreshIncidents(self, cx);
    } else {
      self.error = r?.ok ? { message: "Unexpected answer from kommandd", raw: JSON.stringify(r.data) } : { message: r?.message ?? DOWN, raw: r?.raw ?? null };
      self.rev = null;
      self.next = Date.now() + RETRY_MS;
    }
    cx.notify();
    tick(self, cx, isShown);
  });
}

/** Dates the problems, and says for an older kommandd which apps differ from git. Unread: nothing known, never the last good answer. */
function refreshIncidents(self, cx) {
  const at = place();
  if (self.incidentsBusy === at) return;
  self.incidentsBusy = at;
  cx.spawn(async (cx) => {
    const r = await call("GET", `/v1/incidents?${new URLSearchParams({ ctx: ctx(), ns: ns() })}`);
    if (self.incidentsBusy === at) self.incidentsBusy = null;
    if (self.closed || place() !== at) return;
    self.index = r?.ok && r.data?.complete !== false && Array.isArray(r.data?.incidents) ? incidentIndex(r.data.incidents) : null;
    cx.notify();
  });
}

function refreshClusters(self, cx) {
  if (self.clustersBusy || Date.now() - self.clustersAt < CLUSTERS_MS) return;
  self.clustersBusy = true; self.clustersAt = Date.now();
  cx.spawn(async (cx) => {
    const c = await get("/v1/clusters", CLUSTERS_MS);
    self.clustersBusy = false;
    if (!self.closed && c?.ok && Array.isArray(c.data)) { self.clusters = c.data; cx.notify(); }
  });
}

function pick(self, id) {
  if (id === self.appId) return;
  self.appId = id; self.inside = false; self.objKey = null; toTop(self);
}

/** The apps shown: none while an error shows or for another context or namespace. */
export const appsOf = (self) => (!self.error && self.place === place() && Array.isArray(self.data?.apps) ? self.data.apps : []);
/** The selected app's detail, never another's. */
export const detailOf = (self) => (appsOf(self).length && self.detailId === self.appId ? self.detail : null);
/** Those the list shows: the selection and the figures don't depend on it. */
const listed = (self) => shownApps(appsOf(self), { idle: self.showIdle, query: self.query, id: self.appId });
/** The selected app's lines and drawing, worked out once per answer and width. */
function drawing(self) {
  const d = detailOf(self), width = Math.max(280, self.width - listWidth(self) - 48);
  if (self.drawn?.d !== d || self.drawn.width !== width) {
    const lines = linesOf(d, Date.now(), unreadIn((self.data?.sources ?? []).filter((x) => x.kind === "Service")));
    self.drawn = { d, width, lines, map: mapOf(lines, width) };
  }
  return self.drawn;
}
/** What hangs together with the selected object, worked out once per selection. */
function pathIn(self) {
  const d = drawing(self);
  if (!self.inside || !self.objKey) return null;
  if (d.pathKey !== self.objKey) { d.pathKey = self.objKey; d.path = pathOf(d.lines, self.objKey); }
  return d.path;
}
const LIST = (self) => ({ id: "list", axis: "x", room: self.width, at: Math.max(260, Math.min(380, self.width * 0.32)), min: [220, 340] });
/** What `space` enlarges. */
export const sections = (self) => (appsOf(self).length ? [["app", "Application"], ["list", "Applications"]] : []);
/** The room the list takes, on the left of the application. */
const listWidth = (self) => { const zoom = zoomOf(self); return zoom === "app" ? 0 : zoom === "list" ? self.width : sizeOf(self, LIST(self)); };
const PROBLEMS = 4; // listed here; all of them are in Triage
/** What ↑↓ go through in the detail: the problems shown, then its objects, column after column. */
const objectsOf = (self) => { const { lines, map } = drawing(self); return [...lines.filter((l) => l.incident).slice(0, PROBLEMS), ...map.nodes.map((n) => n.line)]; };

/** The detail's selected line, or null while the list has the keys (or the object is gone). */
export function currentLine(self, lines = objectsOf(self)) {
  return self.inside ? lines.find((l) => l.key === self.objKey) ?? null : null;
}

/** The incident to read: the selected object's, else the app's. */
const causeOf = (self) => { const l = currentLine(self); return l?.incident ?? causeIn(detailOf(self), l?.ref); };

function revealApp(self, apps) {
  const rows = rowsIn(self, apps), i = rows.findIndex((r) => r.app?.id === self.appId);
  if (i >= 0) self.listScroll.scroll_to_item(i <= 1 ? 0 : i); // only as far as needed; the first app brings its title back
}

/** Brings the selected object into view: its place in the drawing, or the problems above it (detail(): the area's third and second child). */
function revealObject(self) {
  self.area.scroll_to_item(placeOf(self) ? 3 : 2);
}
const placeOf = (self) => (self.inside ? drawing(self).map.nodes.find((n) => n.line.key === self.objKey) ?? null : null);

export function onKey(self, e, cx) {
  reconcile(self); // a context switched since the last tick: no key may act on the old one's object
  const k = keyOf(e);
  if (self.filtering) { // the field has the keyboard: only Esc is ours
    if (k === "escape") { cx.stop_propagation(); leaveFilter(self, cx); }
    return;
  }
  const apps = listed(self), lines = objectsOf(self), line = currentLine(self, lines);
  const list = self.inside ? lines.map((l) => l.key) : apps.map((a) => a.id);
  const at = list.indexOf(self.inside ? self.objKey : self.appId);
  const i = moveTo(k, at, list.length);
  if ((self.error || (!self.inside && isReading(self, k))) && scrollKey(self, k, cx)) { // the error's own text, or the enlarged application
  } else if (i !== undefined) {
    if (!list.length) return false;
    if (self.inside) { self.objKey = list[i]; revealObject(self); }
    else { pick(self, list[i]); revealApp(self, apps); tick(self, cx); }
  } else if (!self.inside && (k === "right" || k === "enter")) {
    if (lines.length) { self.inside = true; self.objKey = (lines.find((l) => l.ref) ?? lines[0]).key; revealObject(self); }
  } else if (self.inside && (k === "left" || k === "escape")) {
    self.inside = false; self.objKey = null;
  } else if (k === "r" && self.error?.raw) {
    self.showRaw = !self.showRaw;
  } else if (k === "/") {
    self.filtering = true; self.zoom = null; self.input.focus(); // an enlarged application hides the field
  } else if (k === "escape" && self.query) {
    self.query = ""; self.input.set_value("");
  } else if (!self.inside && k === "z" && appsOf(self).some(isIdle)) {
    self.showIdle = !self.showIdle;
  } else if (k === "gd") {
    const i = causeOf(self);
    if (i) showIncident(i.id);
    else say(self, cx, "No problem on this application");
  } else if (line?.incident) {
    if (k !== "enter") return false;
    showIncident(line.incident.id);
  } else if (line?.more) {
    if (k !== "enter") return false;
    openAll(line.more);
  } else if (!self.inside) {
    const app = appsOf(self).find((a) => a.id === self.appId);
    if (!app) return false;
    const a = appAction(k, app, detailOf(self), isReadOnly(clusterOf(self.clusters)));
    if (!a) return false;
    if (a.disabled) say(self, cx, a.disabled);
    else onApp(self, a.cmd, app, cx);
  } else {
    const a = lineAction(self, k, line);
    if (!a) return false;
    if (a.disabled) say(self, cx, a.disabled);
    else perform(self, a, line, cx);
  }
  cx.stop_propagation();
  cx.notify();
  return true;
}

/** What the keys act on, for ⌘K. */
export function subject(self) {
  const o = currentLine(self)?.ref, app = appsOf(self).find((a) => a.id === self.appId);
  return self.inside ? (o ? { ctx: ctx(), res: o.res, kind: o.kind, ns: o.namespace ?? "", name: o.name } : null) : app ? { ctx: ctx(), kind: "Application", ns: "", name: app.name, app } : null;
}

/** What the page cuts: the object chosen, or the application with each problem's cause. */
function inFull(self) {
  const l = currentLine(self), i = l?.incident, name = (o) => [o.kind, [o.namespace, o.name].filter(Boolean).join("/")].join(" ");
  if (i) return [i.title, i.cause];
  if (l) return [l.ref && name(l.ref), l.text, ...(l.hosts ?? []), ...(l.usage ? ["cpu", "mem"].map((k) => `${k === "cpu" ? "CPU" : "Memory"}: ${gaugeText({ used: l.usage[k].now, request: l.usage[k].request, limit: l.usage[k].limit }, fmtOf[k])}`) : [])];
  return [subject(self)?.name, ...(detailOf(self)?.incidents ?? []).map((x) => `${x.title}. ${x.cause}`)];
}
export { inFull as about };
const idleText = (self) => { const n = appsOf(self).filter(isIdle).length; return `${self.showIdle ? "hide" : "show"} the ${n === 1 ? "one" : fmtInt(n)} with nothing running`; };
/** `?`: what the keys do where the selection is. */
export function keys(self) {
  const line = currentLine(self), app = appsOf(self).find((a) => a.id === self.appId), row = (h, a) => a && { glyph: h.glyph, label: h.label ?? labelOf(h.key), why: a.disabled };
  const own = line?.incident ? [{ glyph: "↵", label: "see it in Triage" }] : line?.more ? [{ glyph: "↵", label: "see them all in their table" }]
    : self.inside ? OBJECT_HINTS.map((h) => row(h.key === "enter" ? { ...h, label: "open in Resources" } : h, lineAction(self, h.key, line)))
      : app ? APP_KEYS.map((h) => row(h, appAction(h.key, app, detailOf(self), isReadOnly(clusterOf(self.clusters))))) : [];
  return [...own, { glyph: "gd", label: "go to the cause, in Triage" }, self.inside ? { glyph: "←", label: "back to the applications" } : { glyph: "→", label: "go into its objects" },
    { glyph: "/", label: "filter the applications" }, !self.inside && appsOf(self).some(isIdle) && { glyph: "z", label: idleText(self) }, self.error?.raw && { glyph: "r", label: "see the raw error" }].filter(Boolean);
}

/** The objects the drawing leaves out: their kind's table, in their namespace. */
function openAll(ref) {
  if (ref.namespace && ns() && ns() !== ref.namespace) setNs(ref.namespace);
  setShared("kommand.res", { id: ref.res, kind: ref.kind, namespaced: true });
  setShared("kommand.find", { res: ref.res, filter: exactName(ref.namespace), at: Date.now() });
  nav.show("resources");
}

// ↵ opens the object here, so YAML has only its own key
const OBJECT_HINTS = [HINTS[0], { key: "y", glyph: "y" }, ...HINTS.slice(1)];
const OBJECT_KEYS = new Set(OBJECT_HINTS.map((h) => h.key));

/** What `key` does on the detail's line: as in Resources, but ↵ opens the object there. */
export function lineAction(self, key, line) {
  if (!line?.ref || !OBJECT_KEYS.has(key)) return null;
  if (!line.ref.res) return { disabled: `${line.ref.kind}: no known API` };
  if (key === "enter") return { cmd: "open" };
  const a = actionFor(key, { kind: coreKind({ id: line.ref.res, kind: line.ref.kind }), res: line.ref.res, custom: hasCustom(line.ref.kind), hasRow: true, readOnly: isReadOnly(clusterOf(self.clusters)), ctx: ctx() });
  return a?.na ? null : a;
}

function perform(self, a, line, cx) {
  const o = line.ref;
  if (a.cmd === "open") { openIn(self, cx, o); return; }
  const w = detailOf(self)?.workloads?.find((w) => w.kind === o.kind && w.name === o.name && w.namespace === o.namespace);
  actOn(self, a.cmd, { ctx: ctx(), res: o.res, kind: o.kind, ns: o.namespace ?? "", name: o.name }, clusterOf(self.clusters), cx, w?.desired ?? null);
  if (a.cmd === "events") nav.show("resources");
}

/** logs, app-restart or app-sync, on the whole app. */
export function onApp(self, cmd, app, cx, d = detailOf(self)) {
  const c = clusterOf(self.clusters);
  if (cmd !== "logs") {
    openOverlay(confirmSpec({
      action: cmd, app: app.id, ctx: ctx(), kind: "Application", name: app.name, ns: (app.namespaces ?? []).join(", "),
      strict: !c || isStrict(c), prod: isProd(c), ...(cmd === "app-sync" ? { lines: syncOf(d) } : restartOf(d)),
    }));
    return;
  }
  openOverlay(logsSpec({ ctx: ctx(), app: app.id, name: app.name, prod: isProd(c) }));
}

// ---- drawing -----------------------------------------------------------------------------------

const plural = (n, one, many = `${one}s`) => `${fmtInt(n)} ${n === 1 ? one : many}`;
const small = (color, text) => div().text_size(SIZE.small).text_color(color).child(text);
const press = (self, key, cx) => {
  if (self.filtering) leaveFilter(self, cx); // the click is for the button, not for the field
  const [mod, k] = key.startsWith("ctrl-") ? [{ control: true }, key.slice(5)] : [{}, key];
  onKey(self, { key: k, keystroke: key, key_char: key.length === 1 ? key : undefined, modifiers: mod }, cx);
  self.handle?.focus();
};
/** A key and what it does, clickable; dimmed with the reason when it can't be done. */
const keyHint = (self, t, key, glyph, label, why = null) => h_flex().id(`app-hint-${key}`).h(24).px(4).gap(6).items_center().flex_none().rounded(4)
  .when(Boolean(why), (el) => el.tooltip(why))
  .when(!why, (el) => el.cursor_pointer().hover((st) => st.bg(t.hover)).on_click((_e, cx) => press(self, key, cx)))
  .child(keyCap(t, glyph, !why)).child(small(why ? t.dim : t.muted, label));

/** The fleet at a glance: how much there is, its health, how it stands against git. */
function fleet(self, t, apps) {
  const f = fleetOf(apps, self.index?.sync ?? null), bad = f.health[0].n, blind = unread(self), noArgo = unreadIn((self.data.sources ?? []).filter((x) => x.kind === "Application"));
  const legend = (parts) => v_flex().gap(1).line_height(1.25).children(parts.filter((p) => p.n).map((p) => h_flex().gap(6).items_center()
    .child(div().size(7).rounded(2).flex_none().bg(TONE[p.tone] ?? t.dim)).child(small(t.muted, `${fmtInt(p.n)} ${p.label}`))));
  // from an old or refused reading, no share: a grey ring and a dash
  const share = (id, title, known, figure, lost) => { const parts = lost ? [] : known; return h_flex().gap(14).items_center().flex_none()
    .child(donut(id, parts, { size: 72, width: 8, center: div().text_size(SIZE.body).font_semibold().child(lost ? "–" : figure), ...(lost && { text: "not read" }) }))
    .child(v_flex().gap(3).child(small(t.dim, title).line_height(1.25)).child(lost ? small(YELLOW, "not read") : legend(parts))); };
  const git = f.git ?? { parts: [], same: 0, total: 0, unknown: 0 };
  const tone = f.hurt ? (bad ? RED : YELLOW) : blind ? YELLOW : t.foreground, head = `${plural(f.live, "application")}${f.idle ? `, ${fmtInt(f.idle)} more with nothing running` : ""}`;
  const state = f.hurt ? `${fmtInt(f.hurt)} to look at${blind ? ", incomplete reading" : ""}` : blind ? "Incomplete reading: state not checked" : "Nothing to look at";
  const running = [blind ? plural(f.workloads, "known workload", "known workloads") : `${fmtInt(f.ready)} of ${plural(f.workloads, "workload")} ready`, f.hosts && plural(f.hosts, "address", "addresses")].filter(Boolean).join(" · ");
  if (isShort(self)) return h_flex().id("app-fleet").h(32).flex_none().px(20).gap(16).items_center().border_b_1().border_color(t.border)
    .child(div().flex_none().font_semibold().child(head)).child(div().flex_none().text_color(tone).child(state)).child(div().flex_1().min_w(0).truncate().text_color(t.muted).child(running));
  return h_flex().id("app-fleet").h(116).flex_none().px(20).gap(36).items_center().border_b_1().border_color(t.border)
    .child(v_flex().flex_1().min_w(0).gap(4)
      .child(div().text_size(SIZE.head).font_semibold().truncate().child(head))
      .child(div().truncate().text_color(tone).child(state))
      .child(div().truncate().text_color(t.muted).child(running)))
    .when(self.width >= 760, (el) => el.child(share("app-health", "Health", f.health, percent(f.ok, f.live), blind)))
    .when(self.width >= 960 && (Boolean(f.git) || noArgo), (el) => el.child(share("app-git", "In sync with git", git.parts, git.unknown && !git.same ? "–" : percent(git.same, git.total), noArgo)));
}

/** One mark per workload, the missing ones in the state's colour; the figure beside says it too. */
function pips(t, a) {
  const n = Math.min(a.workloads, 12), out = a.workloads - a.ready, off = out > 0 ? Math.max(1, Math.round((out / a.workloads) * n)) : 0;
  return h_flex().w(70).flex_none().gap(2).justify_end().children(Array.from({ length: n }, (_, i) => div().w(4).h(12).rounded(1).flex_none()
    .bg(i >= n - off ? (a.level === "critical" ? RED : YELLOW) : t.dim)));
}

// no handler in here: a virtual list refuses them, on_item_click answers for the row
function row(self, t, r, twins) {
  if (r.head) return h_flex().w_full().h(34).px(12).pt(10).items_center().child(small(t.muted, `${r.head} (${fmtInt(r.n)})`));
  const a = r.app, on = a.id === self.appId, lv = levelOf(self, a, t), git = { drift: ["≠ git", YELLOW], failed: ["sync failed", RED] }[gitOf(a, self.index?.sync)], word = a.level === "ok" ? healthWord(a.git) : null, idle = isIdle(a) && lv === LEVEL.ok;
  const tags = [twins.has(a.id) && [twins.get(a.id), t.muted], word && [{ unknown: "health unknown" }[word] ?? word, t.muted], a.level === "ok" && git].filter(Boolean);
  return h_flex().id(`app-${a.id}`).w_full().h(rowH(self)(r) - 2).px(12).gap(8).items_center().cursor_pointer().rounded(4)
    .when(on, (el) => el.bg(t.selected)).when(!on, (el) => el.hover((s) => s.bg(t.hover)))
    .tooltip([`${a.name} (grouped by ${originOf(a)})`, placesOf(a) && `in ${placesOf(a)}`, a.reason, word && `Health according to Argo CD: ${word}`, (a.hosts ?? []).join("\n")].filter(Boolean).join("\n"))
    .child(div().w(12).flex_none().text_color(idle ? t.dim : lv.color).child(idle ? "○" : lv.glyph))
    .child(v_flex().flex_1().min_w(0).gap(2)
      .child(h_flex().gap(8).items_center().min_w(0)
        .child(div().flex_1().min_w(0).truncate().when(on, (el) => el.font_semibold()).text_color(isIdle(a) ? t.muted : t.foreground).child(a.name))
        .children(tags.map(([text, color]) => div().max_w(130).text_ellipsis_middle().text_size(SIZE.small).text_color(color).child(text)))
        .when(a.workloads > 0, (el) => el.when(!tags.length || listWidth(self) > 320, (e) => e.child(pips(t, a))).child(div().w(42).flex_none().flex().justify_end()
          .child(small(a.ready < a.workloads ? (lv.color === GREEN ? YELLOW : lv.color) : t.muted, readyOf(a))))))
      .when(a.level !== "ok" && !isTiny(self), (el) => el.child(div().truncate().text_size(SIZE.small).text_color(t.dim).child(reasonOf(a)))));
}

function list(self, t, apps) {
  const kept = listed(self), rows = rowsIn(self, kept), twins = twinsOf(apps), on = self.filtering || Boolean(self.query);
  return v_flex().id("app-list").size_full()
    .child(h_flex().id("app-filter").h(32).flex_none().mx(8).mt(8).px(8).gap(6).items_center().rounded(8).bg(CARD).border_1().border_color(on ? MAUVE : t.border)
      .child(keyCap(t, "/")).child(Input.new(self.input).flex_1().h_full().text_color(t.foreground))
      .when(on, (el) => el.child(small(t.dim, `${fmtInt(kept.length)} / ${fmtInt(apps.length)}`))))
    .when(!rows.length, (el) => el.child(div().p(20).text_color(t.dim).child(self.query ? "No application matches. Esc clears the filter." : "Nothing is running here.")))
    .child(div().relative().flex_1().min_h(0).p(8)
      .child(v_virtual_list("app-rows", rows.length, rows.map(rowH(self)), (i) => rows[i]?.app?.id ?? `head-${rows[i]?.head}`, (range) => rows.slice(range.start, range.end).map((r) => row(self, t, r, twins)))
        .size_full().track_scroll(self.listScroll)
        .on_item_click((id, cx) => {
          if (!apps.some((a) => a.id === id)) return; // a title
          pick(self, id); self.inside = false; self.objKey = null; self.handle?.focus(); tick(self, cx); cx.notify();
        }))
      .child(Scrollbar.vertical("app-rows").absolute().inset_0()))
    .when(!self.query && apps.some(isIdle), (el) => el.child(h_flex().h(32).flex_none().px(12).items_center().border_t_1().border_color(t.border).child(keyHint(self, t, "z", "z", idleText(self)))));
}

/** One object of the drawing. */
function node(self, t, n, on, near) {
  const l = n.line, tone = TONE[l.tone], kind = l.ref?.kind;
  const box = () => v_flex().id(`obj-${l.key}`).absolute().left(n.x).top(n.y).w(n.w).h(n.h).px(12).gap(4).justify_center().rounded(8).cursor_pointer()
    .border_1().border_color(on ? MAUVE : l.tone && l.tone !== "ok" ? TONE[l.tone] : t.border).bg(on ? t.selected : CARD)
    .when(!near, (el) => el.opacity(0.4)).when(!on, (el) => el.hover((s) => s.bg(t.hover)))
    .on_click((_e, cx) => { self.inside = true; self.objKey = l.key; self.handle?.focus(); cx.notify(); });
  if (l.more) return box().child(div().truncate().text_size(SIZE.small).text_color(tone ?? t.muted).child(l.text));
  const name = (text, bold = true) => div().flex_1().min_w(0).truncate().when(bold, (el) => el.font_medium()).child(text);
  // the share of what caps it (the figures are in the tooltip and under the map), or the figure without a cap
  const amount = (k) => {
    const a = l.usage[k], p = pctOf(a);
    return v_flex().flex_1().min_w(0).gap(4).text_size(SIZE.micro).text_color(TONE[toneOf(a, k)] ?? t.muted)
      .child(h_flex().justify_between().child(div().flex_none().text_color(t.dim).child(k === "cpu" ? "CPU" : "mem")).child(div().min_w(0).truncate().child(p == null ? fmtOf[k](a.now) : `${p}%`)))
      .when(a.limit != null, (el) => el.child(limitBar(`app-${k}-${l.key}`, { used: a.now, request: a.request, limit: a.limit }, { width: Math.floor((n.w - 24 - 14) / 2), height: 5, fmt: fmtOf[k], kind: k })));
  };
  const line = (...e) => h_flex().w_full().gap(6).items_center().children(e);
  const tail = (text) => div().flex_1().min_w(0).text_ellipsis_middle().child(text); // names here differ by their end
  const sub = (text, color = t.dim) => div().min_w(0).truncate().text_size(SIZE.small).text_color(color).child(text);
  const rows = {
    "Entry points": () => [line(name(l.hosts?.length ? l.hosts[0] + (l.hosts.length > 1 ? ` +${l.hosts.length - 1}` : "") : "all addresses")), sub(l.tone || l.text.startsWith("to ") || l.text.startsWith("service") ? l.text.split(" · ")[0] : `${kind} ${l.ref.name}`, tone)],
    Certificates: () => [line(name(l.ref.name)), l.until && l.tone !== "bad" ? countdownBar(`app-until-${l.key}`, l.until, { width: 28, height: 4 }) : sub(l.text, tone)],
    Workloads: () => [line(name(l.ref.name), div().flex_none().text_size(SIZE.small).text_color(l.tone === "warn" ? YELLOW : t.muted).child(l.desired == null || l.desired === 0 ? "" : `${l.ready ?? 0}/${l.desired}`)),
      sub(l.desired == null || l.desired === 0 ? `${kind} · ${l.text}` : kind, l.desired == null && l.tone ? YELLOW : t.dim), ...(l.usage ? [line(amount("cpu"), amount("mem")).gap(12)] : [])],
    Services: () => (l.tone ? [line(name(l.ref.name)), sub(l.text, tone)] : [line(name(l.ref.name, false), div().flex_none().child(sub(l.text)))]),
    Configuration: () => [line(tail(l.ref.name), div().flex_none().child(sub(`${kind === "ConfigMap" ? "Config" : kind} ×${l.users}`)))],
    Storage: () => [line(tail(l.ref.name), div().flex_none().child(sub(l.text.split(" · ")[l.tone === "ok" ? 1 : 0] ?? "", l.tone === "ok" ? t.dim : tone)))],
  }[n.head]();
  return box().tooltip([`${kind} ${[l.ref.namespace, l.ref.name].filter(Boolean).join("/")}`, l.text, ...(l.hosts ?? []).slice(1), ...(l.images ?? [])].filter(Boolean).join("\n")).children(rows);
}

/** Lines from one column to the next, all in one path. */
function wires(edges, color, width) {
  const p = PathBuilder.stroke(width);
  for (const { side, d: [x1, y1, x2, y2] } of edges) {
    const mid = side ? x1 + 22 * side : (x1 + x2) / 2;
    p.move_to(x1, y1).cubic_bezier_to(x2, y2, mid, y1, mid, y2);
  }
  return window.paint_path(p.build(), color).absolute().top(0).left(0).size_full();
}

function map(self, t) {
  const { map: m } = drawing(self);
  const path = pathIn(self);
  const lit = path ? m.edges.filter((e) => path.has(e.from) && path.has(e.to)) : [];
  const faint = m.edges.filter((e) => !e.quiet && !lit.includes(e));
  const none = () => div().absolute().size(0);
  return div().id("app-map").relative().flex_none().h(m.height).mx(20).mt(12).mb(20)
    .child(faint.length ? wires(faint, t.input, 1) : none())
    .child(lit.length ? wires(lit, MAUVE, 2) : none())
    .children(m.nodes.map((n) => node(self, t, n, self.inside && n.line.key === self.objKey, !path || path.has(n.line.key))))
    .children(m.heads.map((h) => div().absolute().left(h.x).top(h.y).child(small(t.muted, `${h.text} (${h.n})`))));
}

/** The app's CPU and memory, all measured workloads together, or why there are none. */
function usage(self, t, d) {
  const u = usageOf(d), why = self.data?.metrics;
  if (!u) return null;
  if (!u.measured) return div().id("app-metrics").max_w(260).text_size(SIZE.small).text_color(t.dim).when(Boolean(why?.raw), (el) => el.tooltip(why.raw)).child(why?.message ?? "CPU and memory not measured");
  return v_flex().id("app-metrics").flex_none().gap(8).children(["cpu", "mem"].map((k) => { const text = amountText(u[k], fmtOf[k]); return h_flex().gap(10).items_center()
    .child(div().w(30).child(small(t.dim, k === "cpu" ? "CPU" : "mem"))).when(u[k].limit !== null, (el) => el.child(limitBar(`app-all-${k}`, u[k], { width: 150, height: 8, fmt: fmtOf[k], text, kind: k }))).child(small(t.muted, text)); }))
    .when(u.measured < u.of, (el) => el.child(small(YELLOW, `${fmtInt(u.measured)} of ${plural(u.of, "workload")} measured`)));
}

function about(self, t, app) {
  const d = detailOf(self), g = d?.git, lv = levelOf(self, app, t, g ?? app.git), idle = isIdle(app) && lv === LEVEL.ok, word = healthWord(g), ro = isReadOnly(clusterOf(self.clusters));
  const next = nextOf(app, d, ro), drift = gitText(d), wide = self.width - listWidth(self) > 640, since = sinceOf(d, self.index?.byId), bars = usage(self, t, d);
  const from = g ? ["Argo CD", g.branch && `${g.branch}${g.revision ? ` @ ${g.revision.slice(0, 7)}` : ""}`, [String(g.repo ?? "").replace(/^(https?:\/\/|ssh:\/\/)?(git@)?[^/:]+[:/]/, "").replace(/\.git$/, ""), g.path].filter(Boolean).join(" › ")].filter(Boolean).join(" · ")
    : `Grouped by ${originOf(app)}, no Argo CD application`;
  const others = APP_KEYS.map((h) => [h, appAction(h.key, app, d, ro)]).filter(([h, a]) => a && h.key !== next?.key);
  return v_flex().id("app-about").flex_none().px(20).pt(16).pb(12).gap(12).border_b_1().border_color(t.border)
    .child(h_flex().gap(24).items_start()
      .child(v_flex().flex_1().min_w(0).gap(5)
        .child(h_flex().gap(8).items_center().min_w(0).child(div().text_size(SIZE.head).font_semibold().truncate().child(app.name))
          .when(Boolean(placesOf(app)), (el) => el.child(div().flex_none().max_w(260).truncate().text_color(t.muted).child(`in ${placesOf(app)}`))))
        .child(h_flex().gap(8).items_center().min_w(0)
          .child(div().flex_none().text_color(idle ? t.muted : lv.color).child(idle ? "Nothing running" : app.level === "ok" ? lv.word : `${lv.glyph} ${lv.word}`))
          .when(app.level !== "ok", (el) => el.child(div().min_w(0).truncate().child([d?.incidents?.length ? "" : reasonOf(app), since].filter(Boolean).join(" · ")))))
        .child(div().truncate().text_size(SIZE.small).text_color(t.muted).child(from))
        .when(Boolean(word), (el) => el.child(div().truncate().text_size(SIZE.small).text_color(g.health === "Degraded" ? RED : YELLOW).child(`Health according to Argo CD: ${word}`)))
        .when(Boolean(drift), (el) => el.child(div().truncate().text_size(SIZE.small).text_color(TONE[drift.tone] ?? t.muted).child(drift.text))))
      .when(Boolean(bars) && wide, (el) => el.child(bars)))
    .when(Boolean(bars) && !wide, (el) => el.child(bars))
    .child(h_flex().flex_wrap().gap(12).items_center()
      .when(Boolean(next), (el) => el.child(primary("app-next", next.label, next.glyph, (_e, cx) => { self.inside = false; self.objKey = null; press(self, next.key, cx); })))
      .when(!self.inside, (el) => el.children(others.map(([h, a]) => keyHint(self, t, h.key, h.glyph, h.label, a.disabled)))));
}

/** The selected object in full, and its keys. */
function inspector(self, t) {
  const l = currentLine(self);
  if (!l) return null;
  const hints = l.incident ? [["enter", "↵", "show in Triage"]] : l.more ? [["enter", "↵", `show them in the ${l.more.kind} table`]] : OBJECT_HINTS.map((h) => [h.key, h.glyph, h.key === "enter" ? "open" : labelOf(h.key), lineAction(self, h.key, l)]).filter(([, , , a]) => a);
  // each figure in its own state's colour, never one for all
  const tone = (x) => (x === "warn" || x === "bad" ? TONE[x] : t.muted), u = l.usage;
  const more = l.incident ? [[l.incident.cause, t.muted]] : l.more ? [] : [[l.text, tone(l.tone)], ...(u ? ["cpu", "mem"].map((k) => [usageText(u).split(" · ")[k === "cpu" ? 0 : 1], tone(toneOf(u[k], k))]) : []), [(l.images ?? []).join(", "), t.muted]].filter(([x]) => x);
  // bounded: what it says of the object must leave the object itself in view
  return v_flex().id("app-object").flex_none().max_h(Math.min(190, Math.round((self.height ?? 500) * 0.38))).overflow_y_scrollbar().px(20).py(10).gap(6).border_t_1().border_color(t.border)
    .child(h_flex().flex_none().gap(8).min_w(0).child(div().id("app-object-name").min_w(0).truncate().font_semibold().tooltip(l.incident?.title ?? l.text).child(l.incident ? l.incident.title : l.more ? l.text : `${l.ref.kind} ${[l.ref.namespace, l.ref.name].filter(Boolean).join("/")}`)))
    .child(h_flex().flex_none().gap(14).min_w(0).overflow_hidden().text_size(SIZE.small).children(more.map(([x, color]) => div().min_w(0).when(!l.incident, (el) => el.truncate()).line_height(1.5).text_color(color).child(x))))
    .child(h_flex().flex_none().flex_wrap().gap(6).ml(-4).children(hints.map(([k, g, label, a]) => keyHint(self, t, k, g, label, a?.disabled))));
}

function detail(self, t, app) {
  const d = detailOf(self);
  if (!app) return v_flex().id("app-gone").flex_1().p(24).gap(8).child("The selected application is no longer there.").child(h_flex().gap(8).items_center().child(keyCap(t, "↑ ↓")).child(small(t.dim, "choose another one")));
  const { lines, map: m } = drawing(self), trouble = lines.filter((l) => l.incident), at = placeOf(self), extra = d ? inspector(self, t) : null;
  const problem = (l) => h_flex().id(`obj-${l.key}`).h(30).px(8).gap(8).items_center().rounded(6).cursor_pointer()
    .when(self.inside && l.key === self.objKey, (e) => e.bg(t.selected)).hover((s) => s.bg(t.hover)).tooltip(`${l.incident.title}\n${l.text}`)
    .on_click((_e, cx) => { self.inside = true; self.objKey = l.key; self.handle?.focus(); cx.notify(); })
    .child(div().w(12).flex_none().text_color(TONE[l.tone]).child(l.tone === "bad" ? "✕" : "▲"))
    .child(div().flex_none().max_w(300).truncate().child(l.incident.title)).child(div().flex_1().min_w(0).truncate().text_size(SIZE.small).text_color(t.dim).child(l.text));
  const problems = v_flex().id("app-trouble").when(trouble.length > 0, (el) => el.px(12).pt(8).gap(2).children(trouble.slice(0, PROBLEMS).map(problem)))
    .when(trouble.length > PROBLEMS, (el) => el.child(div().px(28).child(small(t.dim, `and ${trouble.length - PROBLEMS} more, in Triage`))));
  // how tall what stands above the drawing is
  const measured = (el, i) => el.on_size_change((s, cx) => { self.above[i] = s.height / (settings()?.zoom || 1); cx.notify(); });
  const place = at ? spot(self.above[0] + self.above[1] + at.y, at.h + 24) : div().h(0); // the object's place in the drawing, with some room around it
  const objects = !d ? div().p(20).text_color(t.dim).child("loading…")
    : m.nodes.length ? map(self, t) : div().p(20).text_color(t.dim).child("No Deployment, StatefulSet, DaemonSet or CronJob here: configuration only, or pods run by an operator.");
  return v_flex().id("app-detail").size_full().min_w(0)
    .child(area(self, "app-scroll", measured(about(self, t, app), 0), measured(problems, 1), place, objects)) // one scroll for all: a short window squeezed the drawing to nothing
    .when(Boolean(extra), (el) => el.child(extra));
}

/** What is still being read: the apps show once all is, a half-read cluster would group wrongly. */
export function loadingText(data) {
  const left = (data?.sources ?? []).filter((s) => !s.settled).map((s) => s.kind);
  return left.length ? `reading the cluster… remaining: ${left.join(", ")}` : "loading…";
}

function body(self, t, apps) {
  if (!ctx()) return v_flex().p(20).text_color(t.dim).child("No context selected: choose a cluster on the left.");
  if (self.error) {
    return area(self, "app-error", v_flex().p(20).gap(10).items_start()
      .child(h_flex().gap(10).items_center().text_size(SIZE.title).child(div().text_color(RED).child("●")).child(div().child(self.error.message)))
      .child(small(t.dim, "Kommand retries on its own"))
      .when(Boolean(self.error.raw), (el) => el.child(keyHint(self, t, "r", "r", self.showRaw ? "hide the details" : "see the details").ml(-4)))
      .when(Boolean(self.error.raw) && self.showRaw, (el) => el.child(small(t.muted, self.error.raw))));
  }
  if (!self.data || (!apps.length && self.data.complete === false)) return v_flex().p(20).text_color(t.dim).child(loadingText(self.data));
  if (!apps.length) return v_flex().p(20).text_color(t.dim).child(`No application${unread(self) ? " read" : ""}${ns() ? ` in ${ns()}` : ""}`);
  return v_flex().size_full().min_h(0).when(!isTiny(self) && zoomOf(self) !== "app", (el) => el.child(fleet(self, t, apps)))
    .child(div().flex_1().min_h(0).child(split(self, t, LIST(self), { ids: ["list"], el: () => list(self, t, apps) }, { ids: ["app"], el: () => detail(self, t, apps.find((a) => a.id === self.appId)) })));
}

function footer(self, t) {
  const flash = self.flash, hint = (glyph, label) => h_flex().gap(6).items_center().flex_none().child(keyCap(t, glyph)).child(small(t.dim, label));
  return v_flex().flex_none().border_t_1().border_color(t.border)
    .children(sourceLines(self.data?.sources, isShort(self)).map((n, i) => div().id(`app-src-${i}`).px(20).pt(4).truncate().text_size(SIZE.small).text_color(YELLOW)
      .when(Boolean(n.raw), (el) => el.tooltip(n.raw)).child(n.message ?? n.kind)))
    .child(h_flex().id("app-hints").h(34).px(20).gap(16).items_center()
      .when(Boolean(flash), (el) => el.child(div().id("app-flash").flex_1().min_w(0).truncate().text_size(SIZE.small).text_color(flash.tone === "bad" ? RED : YELLOW)
        .when(Boolean(flash.raw), (e) => e.tooltip(flash.raw)).child(flash.text)))
      .when(!flash && appsOf(self).length > 0, (el) => el.children(self.inside ? [hint("j k", "next object"), hint("←", "back to the applications"), hint("?", "keys")] : [hint("j k", "next application"), hint("→", "go into its objects"), hint("/", "filter"), hint("?", "keys")]).children(hintEl(self, t)).child(div().flex_1()).children(closeEl(t))));
}

export function render(self) {
  const t = theme(), apps = appsOf(self);
  return v_flex().id("k-apps").size_full().bg(t.background).text_size(SIZE.body).text_color(t.foreground)
    .on_size_change((size, cx) => { const zoom = settings()?.zoom || 1; self.width = size.width / zoom; self.height = size.height / zoom; cx.notify(); })
    .child(v_flex().flex_1().min_h(0).overflow_hidden().child(body(self, t, apps)))
    .child(footer(self, t));
}
