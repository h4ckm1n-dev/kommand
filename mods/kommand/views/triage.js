// Triage: what is wrong right now on the chosen context, why, and what to do next. Incidents from
// /v1/incidents (long poll on rev while the Triage tab is on screen), read as problems: those
// of one cause or symptom together, with what they bring down, the most pressing first (logic/triage.js). On top how the cluster is
// doing, then the problems, each with its time on one shared axis: what began together is seen, not read. Under them the
// selected one: its cause and the next step on the left; on the right what changed before it began (/v1/history), and its chain from what
// is broken to git, each link opening in Resources. In a low window the list goes to the left, without the axis. With nothing
// wrong, it says so and what was checked.
// Keys as everywhere: ↵ open, d describe, y YAML, l logs, p previous logs, s shell (on the incident's pod), h the change
// before it in Timeline, r the raw status; gd goes to the cause (the Secret or ConfigMap at fault),
// ← → choose among what one problem holds; c gathers all that is known of the problem as a prompt to copy (/v1/brief).
import { stamp } from "../logic/text.js";
import { div } from "gpui-kit";
import { v_flex, h_flex, ScrollHandle, v_virtual_list, VirtualListScrollHandle, Scrollbar } from "gpui-base";
import { shared, setShared, openOverlay, checking, settings } from "herdr";
import { call, get, poll, ctx, ns, setNs, clusterOf, isProd, isReadOnly, DOWN, RETRY_MS } from "../api.js";
import { keyOf } from "../logic/keys.js";
import { fmtInt, percent, timeScale } from "../logic/charts.js";
import { byText, whenText } from "../logic/history.js";
import { ago, ageOf, triageAction, TRIAGE_HINTS, sourceNotes, sourceLines, problemsOf, titleOf, placesOf, impactOf, lasting, seenOnly, causeParts, nextStep, chainOf, podShares, podsRead, checkedOf, blamed, sameCause, effectsOf, beganAt, changesQuery, changesBefore, beforeText, noneBefore, unread, briefQuery } from "../logic/triage.js";
import { emblem, arrive, wantsStill } from "./emblem.js";
import { shareBar, sparkline, TONE } from "./charts.js";
import { fmtOf, toneOf } from "../logic/metrics.js";
import { MAUVE, RED, YELLOW, GREEN, SIZE, keyCap, isShort, isTiny, theme, heading, primary, mono } from "./look.js";
import { detailSpec } from "./detail.js";
import { textSpec } from "./text.js";
import { terminal, say } from "./resources.js";
import * as nav from "./nav.js";
import { area, isReading, scrollKey, toTop, closeEl } from "./frame.js";
import { split, sizeOf, zoomOf, hintEl } from "./split.js";
import { HANDLE } from "../logic/split.js";
import { moveTo } from "../logic/vim.js";
import { link } from "./links.js";

export const WAIT_S = 20;
const MIN_GAP_MS = 1000;
const CLUSTERS_MS = 8000;
const CHANGES_MS = 30_000, PAST_MS = 300_000; // what came before a known start hardly changes
const rowH = (self) => (isTiny(self) ? 32 : 48);
/** The list beside the detail rather than over it: a low window. */
const isSide = (self) => self.height < 560;
/** The divider between the list and the detail, on the side in a low window. */
const LIST = (self, high = 0) => (isSide(self) ? { id: "side", axis: "x", room: self.width, at: Math.max(280, Math.min(500, self.width * 0.4)), min: [240, 320] }
  : { id: "list", axis: "y", room: (self.height ?? 800) - 96, at: Math.min(high, Math.max(3 * rowH(self), Math.round((self.height ?? 800) * 0.46))), min: [rowH(self), 160] });
/** Whether the cause and what changed stand side by side. */
const isWide = (self) => (isSide(self) ? self.width - sizeOf(self, LIST(self)) : self.width) >= 820;
/** What `space` enlarges. */
export const sections = (self) => (!problemsIn(self).length || !selected(self) ? [] : [...(isWide(self) ? [["cause", "Cause"], ["changes", "What changed"]] : [["detail", "Detail"]]), ["list", "Problems"]]);
const CHIPS = 6; // more than that: a list
const SEV = {
  critical: { get color() { return RED; }, glyph: "✕", word: "Critical", tone: "bad" },
  warning: { get color() { return YELLOW; }, glyph: "▲", word: "Warning", tone: "warn" },
};
const sevOf = (x) => SEV[x?.severity] ?? SEV.warning;

const keyOfView = () => JSON.stringify([ctx(), ns()]);

export function init(self, cx) {
  self.data = null; self.error = null; self.rev = null; self.key = null;
  self.inflight = null; self.next = 0; self.closed = false;
  self.clusters = null; self.clustersAt = -Infinity; self.clustersBusy = false;
  self.selId = null; self.groupId = null; self.at = 0; self.showRaw = false; self.flash = null;
  self.vitals = {}; poll(self.vitals, cx, 30000, () => (ctx() ? call("GET", `/v1/pulse?${new URLSearchParams({ ctx: ctx() })}`) : { ok: true, data: null }), { isVisible: () => nav.onScreen("triage"), key: () => ctx() ?? "" });
  self.width = 1100; self.height = 700; self.bloom = false; self.awake = true; self.still = false; self.changes = new Map(); self.changesBusy = false; self.vscroll = VirtualListScrollHandle.new(); self.mscroll = VirtualListScrollHandle.new(); self.cscroll = ScrollHandle.new(); self.area ??= ScrollHandle.new();
  if (checking()) return;
  cx.timer.after(0, () => self.handle?.focus());
  wantsStill().then((still) => { self.still = still; });
  tick(self, cx);
  cx.timer.every(300, (cx) => tick(self, cx));
}

export function close(self) { self.closed = true; self.vscroll?.release(); self.mscroll?.release(); self.cscroll?.release(); }

/** The poll loop's step: one /v1/incidents at a time, long-polled on rev, only while on screen. */
export function tick(self, cx, isShown = () => nav.onScreen("triage")) {
  if (self.closed || checking()) return;
  const k = keyOfView();
  if (k !== self.key) { self.key = k; self.data = null; self.error = null; self.rev = null; self.next = 0; self.showRaw = false; self.selId = null; self.at = 0; }
  if (!isShown()) return;
  const calmNow = Boolean(self.data) && !self.error && self.data.complete !== false && !problemsIn(self).length;
  if (calmNow !== self.bloom) { self.bloom = calmNow; cx.notify(); } // drawn hidden once, then it comes in
  const awake = globalThis.window?.is_window_active?.() !== false;
  if (awake !== self.awake) { self.awake = awake; if (calmNow) cx.notify(); } // behind another window, nobody looks: the logo rests
  refreshClusters(self, cx);
  readChanges(self, cx);
  if (!ctx() || self.inflight === k || Date.now() < self.next) return;
  self.inflight = k;
  const started = Date.now();
  const q = new URLSearchParams({ ctx: ctx(), ns: ns() });
  if (self.rev != null) { q.set("since", String(self.rev)); q.set("wait", String(WAIT_S)); }
  cx.spawn(async (cx) => {
    const r = await call("GET", `/v1/incidents?${q}`);
    if (self.inflight === k) self.inflight = null;
    if (self.closed) return;
    if (keyOfView() !== k) { tick(self, cx, isShown); return; } // switched meanwhile: not ours
    if (r?.ok && Array.isArray(r.data?.incidents)) {
      self.data = r.data; self.rev = r.data.rev ?? null; self.error = null;
      self.next = started + MIN_GAP_MS;
    } else {
      self.error = r?.ok ? { message: "Unexpected answer from kommandd", raw: JSON.stringify(r.data) } : { message: r?.message ?? DOWN, raw: r?.raw ?? null };
      self.rev = null;
      self.next = Date.now() + RETRY_MS;
    }
    cx.notify();
    tick(self, cx, isShown);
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

const changesKey = (inc) => (inc ? `${ctx()}|${inc.id}|${beganAt(inc)}` : keyOfView());
const isCalm = (self) => Boolean(self.data) && !self.error && self.data.complete !== false && !problemsIn(self).length;
/** What changed before the selected incident, or lately when nothing is wrong; read again now and then: one request at a time, for what is on screen only. */
function readChanges(self, cx) {
  if (!ctx() || self.changesBusy) return;
  const inc = selected(self);
  if (!inc && !isCalm(self)) return;
  const k = changesKey(inc), had = self.changes.get(k);
  const began = beganAt(inc), settled = began !== null && Date.now() / 1000 - began > 600 && had?.list.length && !had.error && !had.data?.rebuilding;
  if (had && Date.now() - had.read < (settled ? PAST_MS : CHANGES_MS)) return;
  self.changesBusy = true;
  cx.spawn(async (cx) => {
    const r = await call("GET", `/v1/history?${new URLSearchParams({ ctx: ctx(), ...(inc ? changesQuery(inc) : { ns: ns(), made: "true", hours: "24", limit: "6", buckets: "10" }) })}`);
    self.changesBusy = false;
    if (self.closed) return;
    if (self.changes.size > 100) self.changes.clear();
    self.changes.set(k, r?.ok && Array.isArray(r.data?.entries) ? { read: Date.now(), list: changesBefore(r.data.entries, inc), data: (({ record, ranges, from, to, rebuilding, notes }) => ({ record, ranges, from, to, rebuilding, notes }))(r.data) }
      : { read: Date.now(), list: had?.list ?? [], data: had?.data, error: r?.message ?? DOWN });
    cx.notify();
  });
}
/** Why there is no change to show: not read is never "none". */
const whyNone = (got, inc) => (!got ? "Still reading the history" : got.error ? `History not read: ${got.error}` : noneBefore(got.data, inc));
/** That line, or what the list above it may lack; nothing when all was read. */
function doubt(t, got, inc) {
  const text = !got?.list.length || got.error ? whyNone(got, inc) : unread(got.data, inc);
  return text && div().text_size(got?.list.length ? SIZE.small : SIZE.body).text_color(got?.error ? YELLOW : t.dim).child(text);
}
const changesOf = (self, inc) => self.changes.get(changesKey(inc)) ?? null;

/** Shows a change in Timeline: its diff, who made it, and how to go back on it. */
function openChange(e) {
  setShared("kommand.change", { id: e.id, at: e.at, app: e.app ?? "", when: Date.now() });
  nav.show("history");
}

/** The incidents shown (none while an error shows or for another context). */
export const incidentsOf = (self) => (!self.error && self.key === keyOfView() && Array.isArray(self.data?.incidents) ? self.data.incidents : []);

/** Those incidents as problems, worked out once per answer. */
export function problemsIn(self) {
  const list = incidentsOf(self);
  if (self.problemsOf !== list) { self.problemsOf = list; self.problems = problemsOf(list); }
  return self.problems;
}

/** All a problem holds, in the order ← → goes through: what it hits, then what that degrades. */
const partsOf = (p) => [...p.members, ...p.effects];

/** The incident another screen asked for (showIncident), until it is found or the person does something else. */
function asked(self) {
  const go = shared("kommand.incident");
  return go && go.at !== self.goneTo && Date.now() - go.at < 60_000 ? go : null;
}
/** The person chose or pressed something: an incident asked for and not there yet must not take the selection later. */
function moved(self) { const go = asked(self); if (go) { self.goneTo = go.at; if (self.selId === go.id) self.selId = ""; } }

/**
 * The selected problem: the one holding the incident picked, wherever it is now; null once that one is gone, so
 * that no key acts on a neighbour. The first is picked at the start, and again after a calm moment.
 */
export function selectedProblem(self) {
  const list = problemsIn(self), go = asked(self);
  if (!list.length) {
    if (self.data && !self.error && self.data.complete !== false) self.selId = null;
    return null;
  }
  if (go) {
    const p = list.find((p) => partsOf(p).some((x) => x.id === go.id));
    if (p) { self.goneTo = go.at; pick(self, { id: go.id }, p); } else self.selId = go.id; // none, not the first: it may still come
  }
  if (self.selId === null) self.selId = list[0].lead.id;
  const holds = (p) => partsOf(p).some((x) => x.id === self.selId);
  const mine = list.findIndex((p) => p.id === self.groupId && holds(p)), i = mine >= 0 ? mine : list.findIndex(holds);
  self.at = i >= 0 ? i : Math.max(0, Math.min(list.length - 1, self.at));
  return list[i] ?? null;
}

/** The selected incident, or null when it is gone. */
export function selected(self) {
  const p = selectedProblem(self);
  return p ? partsOf(p).find((x) => x.id === self.selId) : null;
}

function pick(self, inc, p) { moved(self); self.selId = inc.id; self.groupId = p.id; self.showRaw = false; toTop(self); self.cscroll?.scroll_to_item(0); }

/** Shows incident `id` in Triage. */
export function showIncident(id) {
  setShared("kommand.incident", { id, at: Date.now() });
  nav.show("triage");
}

/** Opens an object of a chain in Resources, filtered to its name. */
export function openIn(self, cx, ref) {
  if (!ref?.res) { say(self, cx, `${ref?.kind ?? "Object"}: no known API`); return; }
  setShared("kommand.res", { id: ref.res, kind: ref.kind, namespaced: ref.namespace != null });
  if (ref.namespace && ns() && ns() !== ref.namespace) setNs(ref.namespace);
  setShared("kommand.find", { res: ref.res, name: ref.name, at: Date.now() });
  nav.show("resources");
}

export function perform(self, a, inc, cx) {
  const c = clusterOf(self.clusters);
  const s = inc?.subject; // none on the calm page, where : still works
  switch (a.cmd) {
    case "open": openIn(self, cx, s); break;
    case "yaml": case "describe":
      openOverlay(detailSpec({ ctx: ctx(), res: s.res, kind: s.kind, ns: s.namespace ?? "", name: s.name, mode: a.cmd, prod: isProd(c) }));
      break;
    case "logs": case "previous": case "shell": {
      const p = inc.target;
      terminal(self, a.cmd, { ctx: ctx(), res: "v1/pods", kind: "Pod", ns: p.namespace ?? "", name: p.name }, c, cx);
      break;
    }
    case "blamed": openIn(self, cx, blamed(inc)); break;
    case "brief": {
      const p = selectedProblem(self);
      openOverlay(textSpec({ ctx: ctx(), prod: isProd(c), title: `Prompt to fix it · ${titleOf(p)}`, path: "/v1/brief", query: briefQuery(p, inc), copy: "Copied: paste it in Claude Code or Codex" }));
      break;
    }
    case "resources": nav.show("resources"); break;
  }
}

/** What a key, or a click on its button, does on the selected incident. False: nothing, the key goes on. */
function press(self, k, cx) {
  const inc = selected(self);
  if (k === "r") { self.showRaw = !self.showRaw; return true; }
  if (k === "h") {
    const got = inc || isCalm(self) ? changesOf(self, inc) : null, e = got?.list[0]?.e;
    if (e) openChange(e); else say(self, cx, inc || isCalm(self) ? whyNone(got, inc) : "No problem selected");
    return true;
  }
  const a = triageAction(k, inc, isReadOnly(clusterOf(self.clusters)), ctx());
  if (!a) return false;
  if (a.disabled) say(self, cx, a.disabled);
  else perform(self, a, inc, cx);
  return true;
}

/** Scrolls the list only as far as the selected row needs: what the host's scroll_to_item does by itself. */
const reveal = (self) => self.vscroll?.scroll_to_item(self.at);
export const resized = reveal;

export function onKey(self, e, cx) {
  const k = keyOf(e);
  const list = problemsIn(self), p = selectedProblem(self);
  moved(self);
  const to = moveTo(k, self.at - (!p && k === "down" ? 1 : 0), list.length, 8);
  if ((self.error || isReading(self, k)) && scrollKey(self, k, cx)) { // the error's own text, or the enlarged section
  } else if (to !== undefined) {
    if (!list.length) return false;
    self.at = to;
    pick(self, list[self.at].lead, list[self.at]);
    reveal(self);
  } else if (k === "left" || k === "right") {
    const all = p ? partsOf(p) : [];
    if (all.length < 2) return false;
    const i = Math.max(0, Math.min(all.length - 1, all.indexOf(selected(self)) + (k === "right" ? 1 : -1)));
    pick(self, all[i], p);
    if (p.members.length > CHIPS && i < p.members.length) self.mscroll?.scroll_to_item(i, "center");
  } else if (!press(self, k, cx)) return false;
  cx.stop_propagation();
  cx.notify();
  return true;
}

/** `gh`: the incident in full. */
export const about = (self) => { const i = selected(self); return i ? [i.title, i.cause, i.subject && [i.subject.kind, i.subject.namespace, i.subject.name].filter(Boolean).join(" · ")] : []; };

/** What the keys act on, for ⌘K. */
export function subject(self) {
  const s = selected(self)?.subject;
  return s ? { ctx: ctx(), res: s.res, kind: s.kind, ns: s.namespace ?? "", name: s.name } : null;
}

/** `?`: what the keys do on the selected incident. */
export function keys(self) {
  const inc = selected(self), ro = isReadOnly(clusterOf(self.clusters));
  if (!inc) return self.error?.raw ? [{ glyph: "r", label: "see the raw error" }] : isCalm(self) ? [{ glyph: "h", label: "the last change, in Timeline" }] : [];
  return [...TRIAGE_HINTS.filter((h) => h.key !== "r" || inc.raw).map((h) => ({ glyph: h.glyph, label: h.label, why: triageAction(h.key, inc, ro, ctx())?.disabled })),
    { glyph: "gd", label: "go to the cause", why: triageAction("gd", inc, ro, ctx())?.disabled }, { glyph: "h", label: "the change before it, in Timeline", why: changesOf(self, inc)?.list.length ? null : whyNone(changesOf(self, inc), inc) }, { glyph: "← →", label: "choose among what the problem hits" }];
}

// ---- drawing -----------------------------------------------------------------------------------

const plural = (n, word) => `${fmtInt(n)} ${word}${n > 1 ? "s" : ""}`;
/** A key and what it does, clickable; dimmed with the reason when it can't be done. */
const keyHint = (self, t, key, glyph, label, why = null) => h_flex().id(`tri-hint-${key}`).h(24).px(4).gap(6).items_center().flex_none().rounded(4)
  .when(Boolean(why), (el) => el.tooltip(why))
  .when(!why, (el) => el.cursor_pointer().hover((st) => st.bg(t.hover)).on_click((_e, cx) => { press(self, key, cx); self.handle?.focus(); cx.notify(); }))
  .child(keyCap(t, glyph, !why)).child(div().text_size(SIZE.small).text_color(why ? t.dim : t.muted).child(label));
/** A digest is 64 characters nobody reads: its first ones, the whole text on hover. */
export const shortDigests = (text) => String(text ?? "").replace(/(sha256:[0-9a-f]{8})[0-9a-f]{8,}/g, "$1…");
/** A part of the detail: flat, its title over it. */
const part = (id, ...kids) => v_flex().id(id).gap(10).children(kids.filter(Boolean));
const label = (t, text) => div().text_size(SIZE.small).text_color(t.dim).child(text);

/** How the cluster is doing: how many problems, and the pods' shares. */
function pulse(self, t, list) {
  const c = self.data.counts ?? {}, pods = podShares(self.data), read = podsRead(self.data), n = incidentsOf(self).length;
  const hurt = pods.parts.filter((x) => x.n && x.tone !== "ok").map((x) => `${fmtInt(x.n)} ${x.label}`), known = read && pods.total !== null;
  const count = (k, word) => c[k] > 0 && h_flex().gap(5).items_center().flex_none().child(div().text_size(SIZE.small).text_color(SEV[k].color).child(SEV[k].glyph)).child(`${fmtInt(c[k])} ${word}`);
  const running = read ? (known ? [`${fmtInt(pods.ok)} of ${fmtInt(pods.total)} pods with no incident`, ...hurt].join(", ") : `at least ${fmtInt(pods.ok ?? 0)} pods with no incident`) : self.data.complete === false ? "pods not read: reading the cluster…" : "pods not read";
  const low = isSide(self);
  return h_flex().id("tri-pulse").h(isShort(self) ? 32 : low ? 44 : 60).flex_none().px(20).gap(18).items_center().border_b_1().border_color(t.border)
    .child(div().flex_none().text_size(low ? SIZE.body : SIZE.head).font_semibold().child(`${plural(list.length, "problem")} to fix`))
    .child(h_flex().gap(14).items_center().flex_none().text_color(t.muted).tooltip(`${plural(n, "incident")}: those of one cause are one problem`)
      .children([count("critical", "critical"), count("warning", c.warning > 1 ? "warnings" : "warning")].filter(Boolean)))
    .child(div().flex_1())
    .child(div().min_w(0).truncate().text_size(SIZE.small).text_color(t.muted).child(running))
    .when(self.width >= 700 && !isShort(self), (el) => el.child(h_flex().id("tri-pods").gap(10).items_center().flex_none()
      .child(shareBar("tri-pods-bar", known ? pods.parts : [], { width: 140, ...(!known && { text: read ? "share of healthy pods unknown" : "pods not read" }) }))
      .child(div().font_semibold().child(known ? percent(pods.ok, pods.total) : "–"))));
}

/** The whole cluster under it, whatever the namespace: nodes, what is used and asked for of what there is, warnings of the hour. */
export function vitals(self, t) {
  const v = self.vitals?.data;
  if (!v || isShort(self) || isSide(self) || self.width < 760) return null;
  const { nodes: n, cpu, mem, warnings: w } = v, kinds = [["CPU", "cpu", cpu], ["memory", "mem", mem]];
  const share = (x, of) => (x == null || !of ? null : Math.round((x / of) * 100));
  const seen = w.slices?.reduce((a, b) => a + b, 0);
  const one = (id, tip, ...kids) => h_flex().id(id).gap(6).items_center().flex_none().tooltip(tip).children(kids.filter(Boolean));
  return h_flex().id("tri-vitals").h(32).flex_none().px(20).gap(24).items_center().border_b_1().border_color(t.border).text_size(SIZE.small).text_color(t.muted)
    .child(div().flex_none().text_color(t.dim).child("Whole cluster"))
    .child(one("tri-nodes", n.cordoned ? `${n.cordoned} cordoned` : "Every node takes new pods",
      div().text_color(n.ready < n.total ? RED : t.muted).child(`${n.ready} of ${plural(n.total, "node")} ready${n.cordoned ? `, ${n.cordoned} cordoned` : ""}`)))
    .children(kinds.map(([label, k, a]) => {
      const used = share(a.now, a.allocatable), asked = share(a.requested, a.allocatable);
      return one(`tri-${k}`, [a.now == null ? v.metrics?.message ?? "No figures of use" : `Used: ${fmtOf[k](a.now)}`, `Requested by the pods: ${a.requested == null ? "nothing" : fmtOf[k](a.requested)}`, a.allocatable != null && `The nodes can give: ${fmtOf[k](a.allocatable)}`].filter(Boolean).join("\n"),
        div().text_color(TONE[toneOf({ pct_allocatable: used ?? asked }, k)] ?? t.muted).child(used == null ? `${label} ${asked ?? 0}% requested` : `${label} ${used}% used, ${asked ?? 0}% requested`),
        a.spark?.length > 1 && sparkline(`tri-${k}-spark`, a.spark, { width: 60, height: 14, fmt: fmtOf[k] }));
    }))
    .child(one("tri-warnings", w.error ?? "Kubernetes' warning events of the last hour, each at the time it was last seen, five minutes a step",
      div().child(w.error ? "warnings not read" : `${w.more ? "at least " : ""}${plural(seen, "warning event")} in the last hour`),
      !w.error && seen > 0 && sparkline("tri-warnings-spark", w.slices, { width: 72, height: 14 })));
}

/** The time column: its width (0: no room), and its scale, that of the oldest problem. */
function axisOf(self, list) {
  if (isSide(self) || self.width < 760) return null;
  const w = Math.round(Math.min(720, self.width * 0.42)), s = Date.now() / 1000;
  return { w, ...timeScale(list.reduce((m, p) => Math.max(m, p.since ? s - p.since : 0), 0), w - 8) };
}
const AGE_W = 76;

/** The names of the axis' ticks, over the list. */
function axisHead(t, axis) {
  const last = axis.ticks.length - 1;
  return h_flex().h(26).flex_none().px(20).gap(14).items_center().text_size(SIZE.micro).text_color(t.dim)
    .child(div().flex_1().min_w(0).truncate().child("Most pressing first"))
    .child(div().relative().w(axis.w).h_full().flex_none().children(axis.ticks.filter((k) => k.label).map((k) => h_flex().absolute().top(0).h_full().w(60).items_center()
      .left(k === axis.ticks[last] ? axis.w - 60 : Math.max(0, k.x - 30)).when(k === axis.ticks[last], (el) => el.justify_end()).when(k !== axis.ticks[last] && k.x >= 30, (el) => el.justify_center()).child(k.label))))
    .child(h_flex().w(AGE_W).flex_none().justify_end().child("age"));
}

/** A problem's time: from when it began to now, over the axis' lines; the changes before it when it is the selected one (the host takes no click inside a row). */
function track(self, t, axis, p, on) {
  const sev = sevOf(p), sure = !seenOnly(p.lead), x = p.since ? Math.min(axis.x(p.since), axis.w - 14) : null;
  const inc = on ? selected(self) : null, near = inc ? (changesOf(self, inc)?.list ?? []).filter(({ e }) => e.at >= axis.from) : [];
  return div().relative().w(axis.w).h_full().flex_none()
    .children(axis.ticks.map((k) => div().absolute().top(0).left(k.x).w(1).h_full().bg(t.border)))
    .when(x !== null, (el) => el.child(div().absolute().left(x).right(7).top(rowH(self) / 2 - 5).h(10).rounded(5).bg(`${sev.color}${on ? "8c" : sure ? "4d" : "26"}`)))
    .when(x !== null && sure, (el) => el.child(div().absolute().left(x).top(rowH(self) / 2 - 5).size(10).rounded(5).bg(sev.color)))
    .children(near.map(({ e }, i) => div().id(`tri-mark-${i}`).absolute().left(axis.x(e.at) - 4).top(rowH(self) / 2 - 12).w(8).h(24).flex().justify_center()
      .tooltip(`${e.kind} ${e.name}: ${e.summary}\n${whenText(e)}`)
      .child(div().w(2).h_full().rounded(1).bg(t.foreground))));
}

function row(self, t, p, on, axis) {
  const sev = sevOf(p), places = placesOf(p);
  const where = places.length > 2 ? `${places.slice(0, 2).join(", ")} and ${places.length - 2} more` : places.join(", ");
  return h_flex().id(`tri-${p.id}`).w_full().h(rowH(self)).px(12).gap(14).items_center().cursor_pointer().rounded(6)
    .when(on, (el) => el.bg(t.selected)).when(!on, (el) => el.hover((st) => st.bg(t.hover)))
    .child(div().w(14).flex_none().text_color(sev.color).child(sev.glyph))
    .child(v_flex().flex_1().min_w(0).gap(1)
      .child(div().truncate().when(on, (el) => el.font_semibold()).child(titleOf(p)))
      .when(!isTiny(self), (el) => el.child(div().truncate().text_size(SIZE.small).text_color(t.dim).child([where, impactOf(p)].filter(Boolean).join(" · ")))))
    .when(Boolean(axis), (el) => el.child(track(self, t, axis, p, on)))
    .child(h_flex().when(Boolean(axis), (el) => el.w(AGE_W)).justify_end().flex_none().text_size(SIZE.small).text_color(t.muted)
      .tooltip(p.since ? `${seenOnly(p.lead) ? "seen by Kommand since" : "since"} ${stamp(p.since * 1000)}` : "start unknown")
      .child(ageOf(p.lead, p.since)));
}

/** What the problem hits, to choose from: a chip each, or a list when they are many. */
function members(self, t, p, inc) {
  const n = p.members.length, name = (m) => [m.subject?.namespace, m.subject?.name].filter(Boolean).join("/");
  const head = n < 2 ? "Cause" : `${sameCause(p) ? "Same cause" : "Same symptom"} for ${fmtInt(n)}`;
  const chip = (m) => h_flex().id(`tri-hit-${m.id}`).h(26).px(10).items_center().rounded(6).border_1().cursor_pointer()
    .when(m === inc, (el) => el.bg(t.selected).border_color(t.input)).when(m !== inc, (el) => el.border_color(t.border).text_color(t.muted).hover((st) => st.bg(t.hover)))
    .text_size(SIZE.small).tooltip(`${m.title}\n${lasting(m)}`).on_click((_e, cx) => { pick(self, m, p); self.handle?.focus(); cx.notify(); })
    .child(name(m));
  const line = (m) => h_flex().id(`tri-hit-${m.id}`).w_full().h(26).px(10).gap(8).items_center().rounded(4).cursor_pointer().text_size(SIZE.small)
    .when(m === inc, (el) => el.bg(t.selected)).when(m !== inc, (el) => el.text_color(t.muted).hover((st) => st.bg(t.hover)))
    .child(div().w(12).flex_none().text_color(sevOf(m).color).child(sevOf(m).glyph)).child(div().flex_1().min_w(0).truncate().child(name(m))).child(div().flex_none().child(ageOf(m)));
  return part("tri-members-box")
    .child(h_flex().gap(8).items_center().child(heading(t, head)).child(keyCap(t, "← →")))
    .when(n <= CHIPS, (el) => el.child(h_flex().flex_wrap().gap(6).children(p.members.map(chip))))
    .when(n > CHIPS, (el) => el.child(div().relative().h(170).rounded(6).border_1().border_color(t.border)
      .child(v_virtual_list("tri-members", n, 26, (i) => p.members[i]?.id ?? String(i), (range) => p.members.slice(range.start, range.end).map(line)).size_full().track_scroll(self.mscroll)
        .on_item_click((id, cx) => { const m = p.members.find((x) => x.id === id); if (m) pick(self, m, p); self.handle?.focus(); cx.notify(); }))
      .child(Scrollbar.vertical("tri-members").absolute().inset_0())));
}

/** What it degrades, in Argo CD's own words: folded under its cause, still there to read and to choose. */
function effects(self, t, p, inc, list) {
  return part("tri-effects")
    .child(h_flex().gap(8).items_center().child(heading(t, "What it degrades")).when(p.members.length < 2 && inc !== list[0], (el) => el.child(keyCap(t, "← →"))))
    .children(list.map((h) => v_flex().id(`tri-effect-${h.id}`).ml(-8).px(8).py(6).gap(3).rounded(6).cursor_pointer()
      .when(h === inc, (el) => el.bg(t.selected)).when(h !== inc, (el) => el.hover((st) => st.bg(t.hover)))
      .on_click((_e, cx) => { pick(self, h, p); self.handle?.focus(); cx.notify(); })
      .child(h_flex().gap(8).child(div().flex_none().text_color(sevOf(h).color).child(sevOf(h).glyph)).child(div().min_w(0).truncate().child(h.title)))
      .child(div().text_size(SIZE.small).line_height(1.5).text_color(t.muted).child(h.cause))));
}

/** The other incidents of an app whose culprit isn't known: where to look, not why. */
function near(self, t, list) {
  return part("tri-near").child(heading(t, "Other incidents of this application, no link established"))
    .children(list.slice(0, CHIPS).map((x) => link(h_flex().id(`tri-near-${x.id}`).h(28).ml(-8).px(8).gap(8).items_center().rounded(6).cursor_pointer().hover((st) => st.bg(t.hover))
      .child(div().flex_none().text_color(sevOf(x).color).child(sevOf(x).glyph)).child(div().min_w(0).truncate().child(x.title)), (cx) => { const p = problemsIn(self).find((p) => partsOf(p).includes(x)); if (p) { pick(self, x, p); selectedProblem(self); reveal(self); } self.handle?.focus(); cx.notify(); })))
    .when(list.length > CHIPS, (el) => el.child(label(t, `and ${list.length - CHIPS} more`)));
}

/** What changed before it began, the closest first: when, what, by whom. Never said to be the cause. */
function changes(self, t, inc) {
  const got = changesOf(self, inc), first = got?.list[0];
  return part("tri-changes").gap(4)
    .child(h_flex().gap(8).items_center().child(heading(t, beganAt(inc) === null ? "Latest changes" : "Changed before it began")).when(Boolean(first), (el) => el.child(keyCap(t, "h")).child(label(t, "in Timeline"))))
    .children((got?.list ?? []).map((c, i) => changeRow(t, c, i, beforeText(c.e, inc))))
    .children([doubt(t, got, inc)].filter(Boolean));
}
const changeRow = (t, { e, own, near }, i, when) => link(h_flex().id(`tri-change-${i}`).ml(-8).px(8).py(6).gap(12).items_start().rounded(6).cursor_pointer().hover((st) => st.bg(t.hover))
      .tooltip(`${whenText(e)}\nOpen in Timeline`)
      .child(div().w(2).h(32).mt(2).flex_none().rounded(1).bg(near ? t.foreground : t.input))
      .child(v_flex().flex_1().min_w(0).gap(2)
        .child(div().line_height(1.4).text_color(own || near ? t.foreground : t.muted).child(e.summary))
        .child(div().truncate().text_size(SIZE.small).text_color(t.dim).child([`${e.kind} ${e.name}`, byText(e)].filter(Boolean).join(" · "))))
      .child(div().flex_none().text_size(SIZE.small).text_color(near ? t.foreground : t.dim).child(when)), () => openChange(e));

/** The chain, drawn: a rail from what is broken to where it is described. */
function chain(self, t, p, inc, sev) {
  const links = chainOf(inc, p.effects);
  const step = (l, i) => {
    const color = l.blame ? sev.color : l.level ? SEV[l.level].color : null;
    const last = i === links.length - 1;
    return h_flex().id(`tri-link-${i}`).items_start().gap(12).min_w(0)
      .child(div().relative().w(12).h(l.note ? 44 : 30).flex_none()
        .when(!last, (el) => el.child(div().absolute().left(5).top(12).bottom(-4).w(2).bg(t.border)))
        .child(div().absolute().left(0).top(4).size(12).rounded(6).border_2().border_color(color ?? t.dim).bg(color ?? t.background)))
      .child(v_flex().flex_1().min_w(0).gap(2)
        .child(h_flex().gap(8).items_center().min_w(0)
          .child(div().w(96).flex_none().truncate().text_size(SIZE.small).text_color(t.dim).child(l.kind))
          .child(div().id(`tri-open-${i}`).min_w(0).truncate().when(l.blame, (el) => el.font_semibold())
            .child(l.name)
            .when(Boolean(l.res), (el) => link(el.cursor_pointer().hover((st) => st.text_color(MAUVE)).tooltip("Open in Resources"), (cx) => openIn(self, cx, l))))
          .when(Boolean(l.state), (el) => el.child(div().flex_none().text_size(SIZE.small).text_color(color).child(l.state))))
        .when(Boolean(l.note), (el) => el.child(div().pl(104).truncate().text_size(SIZE.small).text_color(l.blame ? color : t.dim).child(l.note))));
  };
  return v_flex().children(links.map(step));
}

function detail(self, t, p, inc) {
  const ro = isReadOnly(clusterOf(self.clusters)), next = nextStep(inc, ro, ctx()), [cause, more] = causeParts(inc.cause);
  const under = effectsOf(p, inc), raised = inc.severity !== "critical" && under.some((h) => h.severity === "critical");
  const sev = raised ? SEV.critical : sevOf(inc), degrades = under.length === 1 ? under[0].subject.name : `${under.length} applications`;
  // what can't apply here (logs of a node) is left out; what the policy forbids stays, with the reason
  const others = TRIAGE_HINTS.filter((h) => h.key !== next?.key && (h.key === "r" ? inc.raw : inc.target || !["l", "p", "s"].includes(h.key)));
  const wide = isWide(self), short = isShort(self);
  const left = v_flex().gap(short ? 12 : 20).min_w(0)
    .child(v_flex().gap(8)
      .child(h_flex().gap(8).items_center().text_size(SIZE.small)
        .child(div().flex_none().text_color(sev.color).font_semibold().child(`${sev.glyph} ${sev.word}${raised ? `, degrades ${degrades}` : ""}`))
        .child(div().min_w(0).truncate().text_color(t.dim).child([lasting(inc), inc.count > 1 && `${inc.count} pods affected`, inc.count > 1 && inc.target && `logs and shell: ${inc.target.name}`].filter(Boolean).join(" · "))))
      .child(div().id("tri-cause").text_size(SIZE.title).font_medium().line_height(1.45).when(shortDigests(cause) !== cause, (el) => el.tooltip(cause)).child(shortDigests(cause)))
      .when(Boolean(more), (el) => el.child(div().text_color(t.muted).line_height(1.5).child(shortDigests(more))))
      .child(v_flex().pt(6).gap(12).items_start()
        .when(Boolean(next), (el) => el.child(primary("tri-next", next.label, next.glyph, (_e, cx) => { press(self, next.key, cx); self.handle?.focus(); cx.notify(); })))
        .child(h_flex().flex_wrap().ml(-4).gap(8).children(others.map((h) => keyHint(self, t, h.key, h.glyph, h.key === "r" && self.showRaw ? "hide status" : h.label,
          h.key === "r" ? null : triageAction(h.key, inc, ro, ctx())?.disabled))))))
    .when(Boolean(inc.raw) && self.showRaw, (el) => el.child(div().id("tri-raw").flex_none().pl(12).border_l_2().border_color(t.input).font_family(mono()).line_height(1.5).text_size(SIZE.small).text_color(t.muted).child(inc.raw)))
    .when(p.members.length > 1 || p.effects.includes(inc), (el) => el.child(members(self, t, p, inc)))
    .when(under.length > 0 || p.effects.includes(inc), (el) => el.child(effects(self, t, p, inc, under.length ? under : p.effects)))
    .when(p.near?.length > 0, (el) => el.child(near(self, t, p.near)));
  const right = v_flex().gap(short ? 12 : 18).min_w(0).child(changes(self, t, inc))
    .when(Boolean(inc.chain?.length > 1), (el) => el.child(part("tri-chain").child(heading(t, inc.chain.at(-1).kind === "Git" ? "From the failure to git" : "From the failure to its origin")).child(chain(self, t, p, inc, sev))));
  const pad = (el) => el.px(20).py(short ? 10 : 18);
  const text = (id, ...els) => v_flex().id(id).size_full().min_h(0).child(area(self, `${id}-scroll`, ...els.map(pad)));
  const detail = { ids: ["detail"], el: () => text("tri-detail", v_flex().gap(short ? 12 : 20).child(left).child(right)) };
  if (!wide) return detail;
  // each scrolls on its own; the keys (isReading) reach only the enlarged one
  const own = () => (zoomOf(self) === "changes" ? text("tri-right", right) : v_flex().id("tri-right").size_full().overflow_y_scrollbar().track_scroll(self.cscroll).child(div().flex_none()).child(pad(right).flex_none()));
  return { ids: ["cause", "changes"], el: () => split(self, t, isSide(self) ? { id: "beside", axis: "x", room: self.width - sizeOf(self, LIST(self)) - HANDLE, at: 0.58, min: [320, 280] } // its own room: that of the other layout would squeeze it
    : { id: "cause", axis: "x", room: self.width, at: 0.58, min: [320, 280] },
    { ids: ["cause"], el: () => text("tri-detail", left) }, { ids: ["changes"], el: own }) };
}

/** Nothing wrong: how much runs, what was looked at to say so, and what changed lately. */
function calm(self, t) {
  const pods = podShares(self.data), seen = checkedOf(self.data.sources), read = podsRead(self.data), sure = read && !seen.failed.length && !seen.loading.length;
  const short = isShort(self), known = read && pods.ok !== null, got = changesOf(self, null), last = got?.list ?? [];
  const size = short ? 84 : Math.round(Math.max(132, Math.min(224, self.height * 0.27, self.width * 0.4)));
  let n = 0;
  const line = (id, text, color, big = SIZE.body) => arrive(div().max_w(620).text_center().line_height(1.5).text_size(big).text_color(color).child(text), `tri-calm-${id}`, self.bloom, n++, self.still);
  const words = v_flex().items_center().gap(4)
    .child(line("title", sure ? "All clear" : read ? (seen.failed.length ? "Nothing found, incomplete reading" : "Nothing found so far") : "State of the pods unknown", sure ? GREEN : t.foreground, short ? SIZE.head : SIZE.figure).font_semibold())
    .child(line("pods", known ? `${pods.total === null ? "at least " : ""}${plural(pods.ok, "pod")} with no incident on ${ctx()}, ${ns() ? `namespace ${ns()}` : "all namespaces"}` : `pods not read on ${ctx()}`, t.foreground, SIZE.title))
    .when(Boolean(asked(self)), (el) => el.child(line("asked", "The requested incident is no longer reported.", YELLOW)))
    .when(seen.loading.length > 0, (el) => el.child(line("loading", `Still reading: ${seen.loading.join(", ")}`, t.muted)))
    .when(seen.failed.length > 0, (el) => el.child(line("failed", `Not read: ${seen.failed.join(", ")}`, YELLOW)))
    .when(seen.read.length > 0, (el) => el.child(line("read", `Checked: ${seen.read.join(", ")}`, t.muted)))
    .when(seen.absent.length > 0, (el) => el.child(line("absent", `Not in this cluster: ${seen.absent.join(", ")}`, t.dim)));
  const page = v_flex().w_full().min_h(self.height - 2).items_center().justify_center().px(24).py(short ? 14 : 32).gap(short ? 10 : 24)
    .child(emblem("tri-calm-logo", { size, color: sure ? GREEN : seen.failed.length || !read ? YELLOW : t.dim, on: self.bloom, sure, turning: sure && self.awake, still: self.still, text: sure ? "Kommand is watching this cluster" : "Not everything has been read" }))
    .child(words)
    .when(Boolean(got), (el) => el.child(arrive(part("tri-latest").w(Math.min(600, self.width - 48)).gap(4).pt(short ? 8 : 20)
      .child(h_flex().gap(8).items_center().child(heading(t, "Latest changes")).when(last.length > 0, (x) => x.child(keyCap(t, "h")).child(label(t, "in Timeline"))))
      .children(last.map((c, i) => changeRow(t, { ...c, own: true }, i, `${ago(c.e.at)} ago`)))
      .children([doubt(t, got, null)].filter(Boolean)), "tri-calm-latest", self.bloom, n++, self.still)));
  return area(self, "tri-calm", page);
}

function body(self, t, list) {
  if (!ctx()) return v_flex().p(20).text_color(t.dim).child("No context selected: choose a cluster on the left.");
  if (self.error) {
    return area(self, "tri-error", v_flex().p(20).gap(10).items_start()
      .child(h_flex().gap(10).items_center().text_size(SIZE.title).child(div().text_color(RED).child("●")).child(div().child(self.error.message)))
      .child(label(t, "Kommand retries on its own"))
      .when(Boolean(self.error.raw), (el) => el.child(keyHint(self, t, "r", "r", self.showRaw ? "hide the details" : "see the details").ml(-4)))
      .when(Boolean(self.error.raw) && self.showRaw, (el) => el.child(div().text_size(SIZE.small).text_color(t.muted).child(self.error.raw))));
  }
  if (!self.data || (!list.length && self.data.complete === false)) return v_flex().p(20).text_color(t.dim).child("reading the cluster…");
  if (!list.length) return calm(self, t);
  const p = selectedProblem(self), inc = selected(self);
  const axis = axisOf(self, list), side = isSide(self), high = list.length * rowH(self);
  const rows = v_virtual_list("tri-rows", list.length, rowH(self), (i) => list[i]?.id ?? String(i), (range) => list.slice(range.start, range.end).map((x) => row(self, t, x, x === p, axis)))
    .size_full().track_scroll(self.vscroll)
    .on_item_click((id, cx) => {
      const hit = list.find((p) => p.id === id);
      if (hit) pick(self, hit.lead, hit);
      self.handle?.focus(); cx.notify();
    });
  const box = () => div().id("tri-list").relative().px(8).size_full().child(rows).child(Scrollbar.vertical("tri-rows").absolute().inset_0());
  const gone = () => v_flex().id("tri-gone").flex_1().p(24).gap(8).child(div().child(asked(self) ? "The requested incident is not in the list." : "The selected incident is no longer reported.")).child(h_flex().gap(8).items_center().child(keyCap(t, "↑ ↓")).child(label(t, "choose another one")));
  const zoom = zoomOf(self), head = !zoom || zoom === "list";
  return v_flex().size_full().min_h(0).when(!isTiny(self) && head, (el) => el.child(pulse(self, t, list)).children([vitals(self, t)].filter(Boolean)))
    .when(Boolean(axis) && head, (el) => el.child(axisHead(t, axis)))
    .child(div().flex_1().min_h(0).child(split(self, t, LIST(self, high), { ids: ["list"], el: box }, inc ? detail(self, t, p, inc) : { ids: ["gone"], el: gone })));
}

function footer(self, t, list) {
  const flash = self.flash;
  return v_flex().flex_none().border_t_1().border_color(t.border)
    .children(sourceLines(self.data?.sources, isShort(self)).map((n, i) => div().id(`tri-src-${i}`).px(20).pt(4).truncate().text_size(SIZE.small).text_color(YELLOW)
      .when(Boolean(n.raw), (el) => el.tooltip(n.raw)).child(n.message ?? n.kind)))
    .child(h_flex().id("tri-status").h(36).px(20).gap(8).items_center().text_size(SIZE.small).text_color(t.dim)
      .when(Boolean(flash), (el) => el.child(div().id("tri-flash").flex_1().min_w(0).truncate().text_color(flash.tone === "bad" ? RED : YELLOW)
        .when(Boolean(flash.raw), (e) => e.tooltip(flash.raw)).child(flash.text)))
      .when(!flash && list.length > 1, (el) => el.child(keyCap(t, "j k")).child("next problem"))
      .when(!flash, (el) => el.children(hintEl(self, t)).child(keyCap(t, "?")).child("keys").child(div().flex_1()).children(closeEl(t))));
}

export function render(self, cx) {
  const t = theme(), list = problemsIn(self);
  const calmNow = Boolean(ctx()) && !list.length;
  return v_flex().id("k-triage").size_full().bg(t.background).text_size(SIZE.body).text_color(t.foreground)
    .on_size_change((size, cx) => { const zoom = settings()?.zoom || 1; self.width = size.width / zoom; self.height = size.height / zoom; cx.notify(); })
    .child(v_flex().flex_1().min_h(0).overflow_hidden().child(body(self, t, list)))
    .when(!calmNow || Boolean(self.flash) || sourceNotes(self.data?.sources).length > 0, (el) => el.child(footer(self, t, list)));
}
