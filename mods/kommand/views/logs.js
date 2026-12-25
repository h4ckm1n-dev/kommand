// Logs of a pod, a workload or a whole application, live: every container of every pod, pods that appear
// later too. kommandd follows them (POST /v1/logs opens a session, GET /v1/logs/<id> long-polls it with a
// cursor, DELETE ends it), searches, filters and counts; this view draws.
// The Logs page of the sidebar, {view: "logs"} alone, or a window over any page:
// props {view: "logs", ctx, res, kind, ns, name} or {…, app: its id, name}, prod, previous?, see logsSpec.
// Or {ctx, prod, wide: true, ns?}: every pod of the cluster, or of that namespace; `scope` then says which namespaces and pods, chosen in
// two panels (ctrl-n, ctrl-k). While `defer` names a panel, that choice is still to make, and nothing is read. Another scope is another session: read alone, a pod is read further back.
// One dialog can hold several of these, each a tab with its own session (views/logtabs.js): `self` is a tab, `self.p` its props.
// One colour per pod (never red, yellow, green, kept for state); a level has its colour, its sign and its word.
// It follows the end; going up pauses, and what comes waits aside, counted. Its keys are in L.KEYS (`?` lists them).
// What was not read, or is hidden, is always said: no "0 errors" on lines kommandd doesn't have.
// Out of sight the session is only kept alive; if kommandd forgot it, the lines stay and another goes on.
// Nothing is written but by ⌘S or :w.
import { saveAs } from "./save.js";
import { div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, v_virtual_list, VirtualListScrollHandle, ScrollHandle, Scrollbar } from "gpui-base";
import { props, closeOverlay, checking, settings, window as hostWindow } from "herdr";
import { call, DOWN, RETRY_MS } from "../api.js";
import { keyOf } from "../logic/keys.js";
import * as L from "../logic/logs.js";
import { tokens, pieces } from "../logic/logline.js";
import { readable } from "../logic/contrast.js";
import { MAUVE, PEACH, RED, YELLOW, INK, SIZE, theme, keyCap, mono, accented } from "./look.js";
import { waitPage, waitLine } from "./emblem.js";
import * as nav from "./nav.js";
import { split, sizeOf, zoomOf, unzoom, onKey as sizeKey } from "./split.js";
import { link } from "./links.js";

/** Its keys are Vim's too, but `:` takes a time and `?` lists some thirty of them: see views/frame.js. */
export const own = true;
export const logsSpec = (p) => ({ mod: "kommand", kind: "dialog", width: 0.94, height: 0.92, props: { view: "logs", ...p } });

const WAIT_S = 20;
const KEEP_MS = 30000; // kommandd ends a session nobody asked for in 2 min
const PACE_MS = 200; // between two answers, however fast the lines come
const ROW_H = 20, CHART = { id: "chart", axis: "y", room: 700, at: 52, min: [52, 260] };
/** What `space` leaves: the lines, without the header and the chart. */
export const sections = (self) => (self.log && !self.defer ? [["lines", "the lines"]] : []);
const sized = (self, cx, k) => { const r = sizeKey(self, k); if (typeof r === "string") say(self, cx, r); };
const CHAR_W = 0.6 * SIZE.body; // the lines are in mono()
const W = { mark: 16, time: { time: 100, date: 148, ago: 112, none: 0 }, level: 72, pod: 174, ns: 120 };
const HUE = ["#89b4fa", "#f5c2e7", "#94e2d5", "#b4befe", "#f2cdcd", "#74c7ec"];
const LEVEL = { get e() { return ["✕", "ERROR", RED]; }, get w() { return ["▲", "WARN", YELLOW]; }, i: ["•", "info", null], d: ["·", "debug", null] };
/** Inside a line, quietly: only a bad status takes a colour of state. */
const KIND = { time: "dim", key: "muted", str: "#c6d0f5", method: "bold", ip: "#89dceb", url: "#89dceb", id: "#b4befe", dur: "#b4befe", ok: "bold", get warn() { return YELLOW; }, get bad() { return RED; } };
/** What the field is for, by the key that opened it: [label, placeholder]. */
const FIELD = {
  find: ["search", "text, or /regex/"], keep: ["keep", "the lines with this text, or /regex/"], drop: ["hide", "the lines with this text, or /regex/"],
  namespaces: ["namespaces", "name of a namespace"], pods: ["pods", "name of a pod or a workload"],
  fuzzy: ["fuzzy", "a few letters: tmout, conn ref…"], sources: ["pods", "name of a pod or container"], values: ["value", "field or value of the line"], command: [":", "17:32 · -10m · 17:30-17:40 · w · q"],
};
const PANELS = new Set(["fuzzy", "sources", "values"]);
const SCOPES = new Set(["namespaces", "pods"]);
const AWAY_MS = 1000; // between two answers for a tab not shown
const CHECK = "kommand_logs_check";
const aim = (self) => self.p ?? props() ?? {};
/** The window goes; the page stays. */
const leave = (self) => { const id = aim(self).overlay; if (id) closeOverlay(id); };
const periods = (self) => (self.scope ? L.WIDE_PERIODS : L.PERIODS);

export function init(self, cx) {
  const p = aim(self);
  self.scope = p.wide ? { namespaces: p.ns ? [p.ns] : [], pods: [] } : null; self.choice = null; self.closed = false;
  self.away = false; self.unseen = 0; // errors come while another tab is shown
  self.period = p.wide ? 300 : 900; self.withInit = false; self.previous = Boolean(p.previous); self.deep = false;
  self.level = L.LEVELS[0]; self.query = null; self.around = null; self.filters = p.only ? [{ on: "container", v: p.only }] : [];
  self.log = L.emptyLog(); self.last = null; self.out = null; self.error = null; self.showRaw = false; self.flash = null;
  self.id = null; self.cursor = null; self.rev = null; self.run = 0; self.closed = false;
  self.follow = true; self.sel = null; self.anchor = null; self.marks = new Map(); self.landing = null; self.backTo = null;
  self.times = "time"; self.utc = false; self.wrap = false; self.fold = true; self.open = new Set();
  self.mode = null; self.panel = null; self.pending = ""; self.saving = false; self.submitted = 0;
  self.width = 1000; self.listH = 400; self.off = 0; self.content = 0;
  self.vscroll = VirtualListScrollHandle.new();
  self.pscroll = ScrollHandle.new();
  self.input = InputState.new({}) /* one field, several uses: what to type is written beside it */;
  self.input.on("change", (_e, cx) => {
    if (!self.mode) return;
    const v = self.input.value(), asked = self.typed = {};
    if (self.panel) { self.panel.q = v; self.panel.at = self.panel.picks && !v ? 1 : 0; cx.notify(); }
    const wait = { find: 250, fuzzy: 80 }[self.mode];
    if (wait) cx.timer.after(wait, (cx) => { if (self.typed === asked && !self.closed && self.mode) typing(self, cx, v); });
  });
  self.input.on("submit", (e, cx) => submit(self, cx, self.input.value(), e ?? {}));
  self.input.on("focus", (_e, cx) => { if (!self.mode) enter(self, cx, "find", false); });
  self.input.on("blur", (_e, cx) => { if (self.mode && !self.panel) { self.mode = null; showQuery(self); cx.notify(); } });
  // the host closes a dialog on Esc before its keys are seen: only a binding of our own comes first
  if (!self.tabs?.length) cx.bind_keys?.([{ keystroke: "escape", action: "kommand_logs_back", context: "KommandLogs" }, { keystroke: "tab", action: CHECK, context: "KommandLogs > Input" },
    ...COMMANDS.map(([k, id]) => ({ keystroke: k, action: `kommand_logs_${id}`, context: "KommandLogs" }))]);
  if (checking()) return;
  if (!self.defer) { /* else nothing is read before a choice is made */ cx.timer.after(0, () => self.handle?.focus()); start(self, cx, true); }
  self.timers = [cx.timer.every(200, (cx) => { if (!self.closed && !self.away && watchScroll(self)) cx.notify(); }), cx.timer.every(5000, (cx) => { if (!self.closed && self.times === "ago" && hostWindow()?.visible !== false) cx.notify(); })];
}

export async function close(self) {
  self.closed = true;
  for (const t of self.timers ?? []) t?.cancel?.();
  self.input?.release();
  self.vscroll?.release();
  self.pscroll?.release();
  if (self.id) await call("DELETE", `/v1/logs/${self.id}`); // else kommandd ends it by itself
}

// ---- the session -------------------------------------------------------------------------------

/** The one container kept, if one is: read alone, it can be read further back. */
const onlyContainer = (self) => {
  const c = self.filters.filter((f) => f.on === "container" && !f.not);
  return c.length === 1 ? c[0].v : "";
};

/** The POST that opens a session for what is asked now. */
export const openBody = (self, p) => ({
  ctx: p.ctx, ...(self.scope ? { scope: self.scope } : p.app ? { app: p.app } : { res: p.res, ns: p.ns ?? "", name: p.name }),
  seconds: self.period, container: self.deep ? onlyContainer(self) : "", init: self.withInit, previous: self.previous, deep: self.deep,
});

const asked = (self) => {
  const q = new URLSearchParams();
  if (self.level.levels) q.set("levels", self.level.levels);
  if (self.filters.length) q.set("filters", JSON.stringify(self.filters));
  return q;
};

export function readPath(self) {
  const q = new URLSearchParams({ wait: String(WAIT_S), tail: String(L.HELD) });
  if (self.cursor != null) q.set("cursor", String(self.cursor));
  if (self.rev != null) q.set("rev", String(self.rev));
  if (self.query) {
    q.set("q", self.query.q); q.set("re", String(self.query.re)); q.set("only", String(self.around != null));
    if (self.around) {
      q.set("around", String(self.around));
      const last = self.log.waiting.at(-1) ?? self.log.lines.at(-1);
      if (self.cursor != null && last) q.set("given", String(Math.max(0, Math.floor(last.seq) - (self.log.base?.seq ?? 0))));
    }
  }
  const more = asked(self).toString();
  return `/v1/logs/${self.id}?${q}${more && `&${more}`}`;
}

/** Reads from the start again: another search or filter (`reopen`: another session too). What shows stays until the answer. */
export function start(self, cx, reopen = false) {
  if (self.defer) return; // what to read is still to choose
  const mine = ++self.run;
  const alive = () => !self.closed && self.run === mine;
  const sleep = (cx, ms) => new Promise((done) => cx.timer.after(ms, done));
  self.cursor = null; self.rev = null;
  self.rejoined = false; // read afresh: the lines of before were not asked for this way
  if (!self.landing) self.follow = true; // nowhere to go back to: the end
  if (reopen) {
    if (self.id) call("DELETE", `/v1/logs/${self.id}`);
    self.id = null; self.last = null; self.out = null; self.log = L.emptyLog(); self.marks.clear(); self.sel = null; self.anchor = null; self.backTo = null;
    self.open.clear();
  }
  const lost = () => { L.rejoin(self.log); self.rejoined ||= self.cursor != null; self.id = null; self.cursor = null; self.rev = null; };
  cx.spawn(async (cx) => {
    let hidden = 0; // ms since the session was last asked for
    while (alive()) {
      if (hostWindow()?.visible === false || (aim(self).page && !nav.onScreen("logs"))) {
        await sleep(cx, 1000);
        hidden += 1000;
        if (self.id && hidden >= KEEP_MS) {
          hidden = 0;
          const r = await call("POST", `/v1/logs/${self.id}/keep`);
          if (alive() && r.status === 404) lost();
        }
        continue;
      }
      hidden = 0;
      if (!self.id) {
        const r = await call("POST", "/v1/logs", openBody(self, aim(self)));
        if (!alive()) { if (r.ok && r.data?.id) call("DELETE", `/v1/logs/${r.data.id}`); return; }
        if (!r.ok || !r.data?.id) {
          fail(self, r); cx.notify();
          if (r.status >= 400 && r.status < 500 && r.status !== 429) return; // asking again changes nothing
          await sleep(cx, RETRY_MS);
          continue;
        }
        self.id = r.data.id;
      }
      const r = await call("GET", readPath(self));
      if (!alive()) return;
      if (r.ok && Array.isArray(r.data?.lines)) {
        receive(self, r.data, cx);
        cx.notify();
        if (!r.data.more) await sleep(cx, self.away ? AWAY_MS : PACE_MS);
      } else if (r.status === 404) { // forgotten while the window was hidden, or kommandd restarted
        lost();
        cx.notify();
      } else {
        fail(self, r); cx.notify();
        if (r.status === 400) return; // a bad regex: the next search starts again
        await sleep(cx, RETRY_MS);
      }
    }
  });
}

function fail(self, r) {
  self.error = r.ok ? { message: "Unexpected answer from kommandd", raw: JSON.stringify(r.data) } : { message: r.message ?? DOWN, raw: r.raw ?? null };
}

/** An answer: into the lines, then where the reader should be. */
export function receive(self, d, cx) {
  self.error = null;
  if (self.cursor != null) {
    watchScroll(self); // before the lines move: did the reader go up?
    self.out = L.leftOut(self.out, d);
    if (self.away) self.unseen += d.lines.filter((l) => l[3] === "e" && !(l[4] & 4)).length;
  } else { // the first of a new reading, or of the session that takes over
    if (!self.rejoined) self.log = { ...L.emptyLog(self.log.base && { ...self.log.base, seen: null, joining: null }), version: self.log.version + 1 };
    self.out = L.leftOut(null, d);
  }
  if (d.cursor != null) self.rejoined = false;
  self.cursor = d.cursor ?? self.cursor;
  self.rev = d.loading ? null : d.rev ?? null;
  self.last = d;
  const landing = self.landing;
  L.take(self.log, d, self.follow || Boolean(landing));
  if (d.more || d.loading) return;
  self.landing = null;
  const lines = self.log.lines;
  if (landing === "hit") {
    const i = L.seek(lines, -1, -1, (l) => l.hit);
    if (i >= 0) go(self, lines[i].seq); else end(self);
  } else if (landing === "stay") {
    const i = Math.min(L.indexOf(lines, self.sel), lines.length - 1);
    if (i >= 0) go(self, lines[i].seq); else end(self);
  } else if (landing?.at != null) goTime(self, cx, landing.at);
  else if (self.follow) self.vscroll.scroll_to_bottom();
}

/** Reads again with what is asked now, and stays on the line selected. */
function again(self, cx) {
  self.landing = self.sel == null ? null : "stay";
  if (self.id) start(self, cx);
  else self.rejoined = false; // for the next session, the same
  cx.notify();
}

export function search(self, cx, v) {
  const q = L.parseSearch(v.trim());
  if (q?.q === self.query?.q && q?.re === self.query?.re) return;
  self.query = q;
  if (!q) self.around = null;
  self.landing = q ? "hit" : self.follow ? null : "stay";
  start(self, cx, !self.id);
  cx.notify();
}

function filter(self, cx, f) {
  self.filters = L.toggleFilter(self.filters, f);
  again(self, cx);
}

/** Its tab is on screen again: it was read meanwhile, not drawn. */
export function shownAgain(self, cx) {
  if (self.defer) enter(self, cx, self.defer);
  else if (self.follow) self.vscroll.scroll_to_bottom();
}

// ---- rows and moving ---------------------------------------------------------------------------

const units = (self) => {
  const src = self.log.sources;
  if (self.unitsOf !== src) {
    const pods = new Set(src.map((s) => `${s.ns}/${s.pod}`)), containers = new Set(src.map((s) => s.container));
    const of = pods.size > 1 ? (s) => `${s.ns}/${s.pod}` : (s) => s.container;
    const names = [...new Set(src.map(of))];
    const base = self.scope || aim(self).app ? null : aim(self).name;
    self.unitsOf = src;
    self.units = { of, hue: L.hues(names), names, ns: Boolean(self.scope) && new Set(src.map((s) => s.ns)).size > 1, many: src.length > 1 && (pods.size > 1 || containers.size > 1 || src.some((s) => s.previous)), label: (s) => (pods.size > 1 ? L.sourceLabel(s, base, containers.size > 1) : `${s?.container ?? ""}${s?.previous ? " (prev.)" : ""}`) };
  }
  return self.units;
};
const hueOf = (self, s) => { const t = theme(); return readable(HUE[units(self).hue.get(units(self).of(s)) ?? 0], t.background, t.foreground); };
const fixedWidth = (self) => 14 + W.mark + 14 + W.level + (self.times === "none" ? 0 : W.time[self.times] + 8) + (units(self).many ? W.pod + 8 : 0) + (units(self).ns ? W.ns + 8 : 0) + 36;

/** The rows drawn now, brought up to date. */
export function rowsOf(self) {
  const cols = Math.max(20, Math.floor((self.width - fixedWidth(self)) / CHAR_W));
  const thin = self.filters.length > 0 || Boolean(self.level.levels) || self.around != null;
  const key = `${self.wrap || self.open.size ? cols : ""}|${self.wrap}|${self.fold}|${self.utc}|${thin}|${self.around}|${[...self.open].join()}`;
  let v = self.made; // not `view`: main.js keeps this module there
  if (!v || v.key !== key || v.sources !== self.log.seen) { // `seen` is the log's own, for as long as it lives
    v = self.made = { ...L.emptyRows({ cols, wrap: self.wrap, fold: self.fold, open: new Set(self.open), utc: self.utc, silence: !thin, around: Boolean(self.around) }), key, sources: self.log.seen, version: -1 };
  }
  if (v.version !== self.log.version) {
    v.version = self.log.version;
    if (self.log.lines.length) L.trimRows(v, self.log.lines[0].seq);
    L.addRows(v, self.log.lines);
  }
  return v.rows;
}

/** Pauses when the reader went up since the last look, resumes when back at the end. True: changed. */
export function watchScroll(self) {
  if (self.panel || self.mode === "help") return false;
  const off = self.vscroll.offset?.()?.y ?? 0, content = self.vscroll.content_size?.()?.height ?? 0, view = self.vscroll.viewport_size?.()?.height ?? 0;
  const up = off < self.off - 1 && content >= self.content - 1, down = off > self.off + 1;
  self.off = off; self.content = content;
  if (!(view > 0)) return false;
  const atEnd = off + view >= content - 1;
  if (self.follow && up && !atEnd) { self.follow = false; return true; }
  // a line chosen near the end stays chosen
  if (!self.follow && down && atEnd && self.sel == null) { end(self); return true; }
  return false;
}

/** To the end, and follow it. */
export function end(self) {
  self.follow = true; self.sel = null; self.anchor = null; self.backTo = null;
  L.resume(self.log);
  self.vscroll.scroll_to_bottom();
}

/** Selects line `seq`, unfolding what hides it, and brings it on screen: in the middle, or `near` the edge it came from. */
export function go(self, seq, near = false) {
  let rows = rowsOf(self), i = L.rowOf(rows, seq);
  if (i < 0) return;
  for (let deep = 0; deep < 2 && rows[i].line.seq !== seq && !rows[i].sep; deep++) { // in a trace, itself in a repeat
    self.open.add(rows[i].line.seq);
    rows = rowsOf(self); i = L.rowOf(rows, seq);
  }
  self.follow = false;
  self.sel = seq;
  const off = self.vscroll.offset?.()?.y ?? 0, view = self.vscroll.viewport_size?.()?.height ?? 0;
  if (i * ROW_H < off) self.vscroll.scroll_to_item(i, near ? "top" : "center");
  else if ((i + 1) * ROW_H > off + view) self.vscroll.scroll_to_item(near ? Math.max(0, i + 1 - Math.floor(view / ROW_H)) : i, near ? "top" : "center");
}

/** The line chosen stays on screen when the list gets shorter. */
export function keepInView(self, view) {
  const i = L.rowOf(rowsOf(self), self.sel), off = self.vscroll.offset?.()?.y ?? 0;
  if (i * ROW_H < off + view + 3 * ROW_H && (i + 1) * ROW_H > off + view) self.vscroll.scroll_to_item(Math.max(0, i + 1 - Math.floor(view / ROW_H)), "top");
}

const lineAt = (self) => {
  if (self.sel == null) return null;
  const l = self.log.lines[L.indexOf(self.log.lines, self.sel)];
  return l?.seq === self.sel && !l.sep ? l : null;
};

/** `n` rows further; past the last one, follows again. */
function move(self, n) {
  const rows = rowsOf(self);
  if (!rows.length) return;
  const from = self.sel == null ? rows.length : L.rowOf(rows, self.sel);
  if (self.sel == null && n > 0) return;
  const to = L.step(rows, from, n);
  if (n > 0 && to <= from) { if (self.anchor == null) end(self); return; }
  go(self, rows[to].line.seq, true);
}
const page = (self) => Math.max(1, Math.floor((self.vscroll.viewport_size?.()?.height ?? 300) / ROW_H) - 1);

function jump(self, cx, dir, ok, none) {
  const lines = self.log.lines, at = self.sel == null ? -1 : L.indexOf(lines, self.sel);
  const i = L.seek(lines, at, at < 0 ? -1 : dir, ok); // from the end, the latest one
  if (i < 0) { say(self, cx, none); return; }
  if (at >= 0 && (i - at) * dir <= 0) say(self, cx, dir > 0 ? "Wrapped to the start" : "Wrapped to the end", theme().muted);
  go(self, lines[i].seq);
}

/** To the first line shown since `at`; a time before the period makes it longer. */
export function goTime(self, cx, at, now = Date.now()) {
  if (at < now - self.period * 1000 - 1000) {
    self.period = Math.min(30 * 86400, Math.ceil((now - at) / 1000) + 60);
    self.deep = false; self.landing = { at };
    start(self, cx, true);
    return;
  }
  const lines = self.log.lines, i = lines.findIndex((l) => !l.sep && l.ts >= at);
  if (self.last?.from && at < self.last.from) say(self, cx, `Lines before ${L.moment(self.last.from, self.utc)} not read (< loads earlier ones)`);
  else if (i < 0) say(self, cx, `No line shown since ${L.clock(at, false, self.utc).slice(0, 8)}`);
  if (i >= 0) go(self, lines[i].seq); else end(self);
}

/** A bar: goes to its first line; chosen again, keeps its lines only. */
export function bar(self, cx, b) {
  if (self.bar === b.from) {
    self.bar = null;
    filter(self, cx, { on: "time", v: String(b.from), k: String(b.to) });
    return;
  }
  const l = self.log.lines.find((l) => !l.sep && l.ts >= b.from && l.ts < b.to);
  if (!l) { say(self, cx, "No line shown in this bar"); return; }
  self.bar = b.from;
  go(self, l.seq);
}
function nextBar(self, cx, dir) {
  const list = barsOf(self).filter((b) => b.total > 0), l = lineAt(self);
  const at = l ? l.ts : Infinity;
  const b = dir > 0 ? list.find((b) => b.from > at) : list.findLast((b) => b.to <= at);
  if (!b) { say(self, cx, dir > 0 ? "Last bar" : "First bar"); return; }
  self.bar = null;
  bar(self, cx, b);
}
function barsOf(self) {
  const now = Math.floor(Date.now() / 10000), key = `${self.log.version}|${self.period}|${now}|${self.last?.from}`;
  if (self.barKey !== key || self.barLog !== self.log.steps) { self.barKey = key; self.barLog = self.log.steps; self.bars = L.bars(self.log, self.period, self.last?.from); }
  return self.bars;
}

// ---- the field ---------------------------------------------------------------------------------

const showQuery = (self) => self.input.set_value(self.query ? (self.query.re ? `/${self.query.q}/` : self.query.q) : "");

/** The field takes the keyboard for `mode`; `values`: for what ↵ does with the value picked. */
export function enter(self, cx, mode, focus = true, does = "keep") {
  self.mode = mode; self.panel = null; self.typed = null;
  if (mode === "values") {
    const line = lineAt(self);
    if (!line) { self.mode = null; say(self, cx, "Select a line first (k or a click)"); return; }
    self.panel = { items: L.valuesOf(line, self.log.sources[line.src]), at: 0, q: "", does };
  } else if (mode === "sources") self.panel = { items: L.units(self.last?.sources ?? []), at: 0, q: "" };
  else if (mode === "fuzzy") self.panel = { items: null, at: 0, q: "" };
  else if (SCOPES.has(mode)) {
    self.panel = { items: null, at: 0, q: "", picks: new Set(self.scope[mode]), changed: false };
    offer(self);
    if (!checking()) cx.spawn((cx) => askChoice(self, cx));
  }
  if (mode === "find") showQuery(self); else self.input.set_value("");
  if (focus) self.input.focus();
  cx.notify();
}

/** The pods one can choose from, as they are now: those of the last time meanwhile. */
async function askChoice(self, cx) {
  const r = await call("GET", `/v1/logs/pods?${new URLSearchParams({ ctx: aim(self).ctx ?? "", ns: self.scope.namespaces.join(",") })}`);
  if (self.closed) return;
  if (r.ok && Array.isArray(r.data?.pods)) self.choice = r.data.pods;
  if (SCOPES.has(self.mode)) {
    const p = self.panel, down = !r.ok && (r.message ?? DOWN) === DOWN;
    p.error = r.ok ? null : r.message ?? DOWN; p.typed = !r.ok && !down && self.mode === "namespaces"; // refused: a name can still be read
    if (down) cx.timer.after(RETRY_MS, (cx) => { if (self.panel === p) cx.spawn((cx) => askChoice(self, cx)); });
  }
  if (SCOPES.has(self.mode)) offer(self);
  cx.notify();
}
function offer(self) {
  const p = self.panel;
  if (!self.choice) return;
  if (!p.items && !p.q) p.at = 1; // not on "All": ↵ alone never reads everything
  const items = L.choices(self.choice, self.mode, self.scope.namespaces), pods = self.choice.filter((x) => self.mode !== "pods" || !self.scope.namespaces.length || self.scope.namespaces.includes(x.ns));
  p.items = [{ name: `All ${self.mode}`, all: true, note: self.mode === "pods" ? String(pods.length) : L.plural(pods.length, "pod") }, ...items]; p.shownFor = null;
}
/** Checks a line of a scope's panel, or unchecks it. */
export function check(self, item) {
  const p = self.panel;
  if (!item || !p?.picks) return;
  p.all = Boolean(item.all); p.changed = true;
  p.picks = item.all ? new Set() : L.togglePick(p.picks, item, p.items ?? []);
}
/** Reads what is chosen: pods outside the namespaces chosen go. A whole cluster only when `all` says so: else which namespaces is asked, and what is read stays. */
export function setScope(self, cx, more, all = false) {
  const s = { ...self.scope, ...more }, inside = (v) => !s.namespaces.length || s.namespaces.includes(v.split("/")[0]);
  s.pods = s.pods.filter(inside);
  if (!self.defer && JSON.stringify(s) === JSON.stringify(self.scope)) return;
  if (!all && !s.namespaces.length && !s.pods.length) {
    enter(self, cx, "namespaces");
    self.panel.picks = new Set(); self.panel.changed = true;
    return false;
  }
  self.scope = s; self.deep = false; self.defer = null;
  self.landing = null; start(self, cx, true);
  cx.notify();
}

function leaveField(self, cx) {
  self.mode = null; self.panel = null;
  showQuery(self);
  self.input.blur();
  self.handle?.focus();
  if (self.defer) self.host?.shut(self, cx); // left without a choice
  cx.notify();
}

async function askFuzzy(self, cx, v) {
  const panel = self.panel, q = asked(self);
  q.set("q", v);
  const r = v.trim() && self.id ? await call("GET", `/v1/logs/${self.id}/find?${q}`) : null;
  if (self.panel !== panel || panel.q !== v) return; // more was typed
  panel.items = r?.ok ? r.data.items.map(([seq, ts, src, level, text, at]) => ({ seq: seq + (self.log.base?.seq ?? 0), ts, src: src + (self.log.base?.sources.length ?? 0), level, name: text, at })) : null;
  panel.found = r?.ok ? r.data : null; panel.error = r && !r.ok ? r.message : null;
  cx.notify();
}

function typing(self, cx, v) {
  if (self.mode === "find") search(self, cx, v);
  else if (self.mode === "fuzzy") cx.spawn((cx) => askFuzzy(self, cx, v));
}

/** What a panel lists for what is typed. */
export const listed = (self) => {
  const p = self.panel;
  if (p?.typed && !p.items) return p.q.trim() ? [{ name: p.q.trim(), v: p.q.trim(), note: "as typed", at: [] }] : []; // no right to list them
  if (!p?.items) return [];
  if (self.mode === "fuzzy") return p.items;
  if (p.shownFor !== p.q) { p.shownFor = p.q; p.shown = L.pick(p.q ? p.items.filter((x) => !x.all) : p.items, p.q); }
  return p.shown;
};

/** ↵ in the field; `e.shift` and `e.secondary` (⌘) change what is done with a value. */
export function submit(self, cx, v, e = {}) {
  const mode = self.mode, does = self.panel?.does, item = listed(self)[self.panel?.at ?? 0];
  if (PANELS.has(mode) && !item) return;
  if (SCOPES.has(mode)) {
    if (!self.panel.changed || (!self.panel.picks.size && !self.panel.all && (self.defer || mode === "namespaces"))) { // ↵ alone takes the line it is on
      if (!item) return;
      if (!L.isPicked(self.panel.picks, item)) check(self, item);
    }
    if (setScope(self, cx, { [mode]: [...self.panel.picks] }, self.panel.all) === false) return;
  }
  self.submitted = Date.now();
  leaveField(self, cx);
  if (mode === "find") search(self, cx, v);
  else if (mode === "keep" || mode === "drop") { const f = L.textFilter(v, mode === "drop"); if (f) filter(self, cx, f); }
  else if (mode === "command") typedCommand(self, cx, v);
  else if (item && PANELS.has(mode)) picked(self, cx, mode, item, e.shift ? "drop" : e.secondary ? "find" : does);
}

function picked(self, cx, mode, item, does) {
  if (mode === "fuzzy") {
    const l = self.log.lines.concat(self.log.waiting).find((l) => l.seq === item.seq);
    if (!l) { say(self, cx, "This line has just been dropped"); return; }
    self.backTo = { sel: self.sel, follow: self.follow, row: Math.round((self.vscroll.offset?.()?.y ?? 0) / ROW_H) };
    L.resume(self.log);
    go(self, item.seq);
  } else if (mode === "values" && does === "find") {
    self.query = null; search(self, cx, item.v);
    showQuery(self);
  } else filter(self, cx, { ...item.filter, ...(does === "drop" && { not: true }) });
}

function typedCommand(self, cx, v) {
  const c = L.typed(v, Date.now(), self.utc);
  if (c.error) say(self, cx, c.error);
  else if (c.do === "quit") leave(self);
  else if (c.do === "save") save(self, cx);
  else if (c.do === "last") end(self);
  else if (c.do === "first") DO.first(self, cx);
  else if (c.do === "goto") goTime(self, cx, c.at);
  else {
    self.filters = L.toggleFilter(self.filters.filter((f) => f.on !== "time"), { on: "time", v: String(c.from), k: String(c.to) });
    if (c.from < Date.now() - self.period * 1000) goTime(self, cx, c.from); else again(self, cx);
  }
}

// ---- actions -----------------------------------------------------------------------------------

export function say(self, cx, text, tone = YELLOW, raw = null) {
  const f = self.flash = { text, tone, raw };
  cx?.timer.after(6000, (cx) => { if (self.flash === f) { self.flash = null; cx.notify(); } });
  cx?.notify();
}

/** Esc: a key begun, the keys' list, the field, the lines selected, a line come to from a loose search, the search; then closes. */
export function back(self, cx) {
  if (self.pending) self.pending = "";
  else if (self.mode === "help") self.mode = null;
  else if (self.mode) { leaveField(self, cx); return; }
  else if (self.anchor != null) self.anchor = null;
  else if (unzoom(self)) { /* everything shows again */ }
  else if (self.backTo) {
    const b = self.backTo;
    self.backTo = null;
    if (b.follow) end(self);
    else { self.sel = b.sel; self.vscroll.scroll_to_item(Math.max(0, b.row), "top"); }
  } else if (self.query) { search(self, cx, ""); showQuery(self); }
  else { leave(self); return; }
  cx.notify();
}

/** The lines selected, or the one line with the trace folded under it. */
export function chosen(self) {
  const line = lineAt(self), lines = self.log.lines;
  if (!line) return [];
  if (self.anchor != null) {
    const [a, b] = [self.anchor, self.sel].sort((x, y) => x - y), rows = rowsOf(self);
    const last = rows[L.rowOf(rows, b)];
    const until = Math.max(b, last?.rest?.at(-1)?.seq ?? 0, last?.same?.at(-1)?.seq ?? 0);
    return lines.slice(L.indexOf(lines, a), L.indexOf(lines, until + 0.1)).filter((l) => !l.sep);
  }
  const rows = rowsOf(self), row = rows[L.rowOf(rows, self.sel)];
  return [line, ...(row?.line === line ? row.rest ?? [] : [])];
}

export function copy(self, cx) {
  const lines = chosen(self);
  if (!lines.length) { say(self, cx, "Select a line first (k or a click)"); return; }
  cx.write_to_clipboard(lines.map((l) => l.text).join("\n"));
  self.anchor = null;
  say(self, cx, lines.length > 1 ? `${L.plural(lines.length, "line")} copied` : "Line copied", theme().muted);
}

/** The lines shown, in a file chosen in the system's panel. */
export function save(self, cx) {
  if (self.saving) return;
  const lines = L.everything(self.log);
  if (!lines.length) { say(self, cx, "Nothing to save"); return; }
  const text = L.fileText(lines, self.log.sources, L.fileHead(aim(self), self));
  self.saving = true;
  cx.spawn(async (cx) => {
    try {
      const path = await saveAs("Save the logs shown", L.fileName(self.scope ? { name: L.tabName({}, self.scope) } : aim(self)), text);
      if (path) say(self, cx, `${L.plural(lines.filter((l) => !l.sep).length, "line")} in ${path}`, theme().muted); // else: cancelled
    } catch (e) {
      say(self, cx, "Could not save: try another name or folder", RED, String(e?.message ?? e));
    }
    self.saving = false;
    cx.notify();
  });
}

/** The same lines through kubectl: followed in a terminal, or `page`, the whole period in nvim. */
function terminal(self, cx, page = false) {
  if (!self.id) return;
  cx.spawn(async (cx) => {
    const r = await call("POST", `/v1/logs/${self.id}/terminal${page ? "?page=true" : ""}`);
    if (!r.ok || !Array.isArray(r.data?.argv)) { say(self, cx, r.message ?? "Unexpected answer from kommandd", RED, r.raw); return; }
    leave(self);
    nav.openTerminal(r.data.argv, `${page ? "nvim · " : ""}${r.data.title ?? "Logs"}`); // an editor, not logs that `q` closes
  });
}

function setPeriod(self, cx, dir) {
  const all = periods(self), p = dir > 0 ? all.find((p) => p > self.period) : all.findLast((p) => p < self.period);
  if (!p) { say(self, cx, dir < 0 ? "1 min is the shortest period" : "Further back: :-3d"); return; }
  self.period = p; self.deep = false; start(self, cx, true);
}

const isError = (l) => l.level === "e", isHit = (l) => l.hit === true;
/** No error among the lines shown: is there one elsewhere, and how to reach it? */
function noError(self) {
  const read = L.barsSummary(barsOf(self), self.last, self.utc), here = "0 errors among the lines shown";
  if (self.log.waiting.some(isError)) return `${here}: there are some in the new ones (G)`;
  if (!read.error) return [read.text, read.more].filter(Boolean).join(" · ");
  const thin = self.filters.length || self.level.levels || self.around != null;
  return thin ? `${here}, ${read.error} among the lines read: X removes the filters` : `${here}, ${read.error} among the lines read: ctrl-l opens the whole period in nvim`;
}
/** The view stays where it is while its rows change. */
function redrawn(self) {
  if (self.follow) { self.vscroll.scroll_to_bottom(); return; }
  if (self.sel != null) self.vscroll.scroll_to_item(Math.max(0, L.rowOf(rowsOf(self), self.sel)), "center");
}

/** What each of L.KEYS does. */
const DO = {
  down: (s) => move(s, 1), up: (s) => move(s, -1), last: (s) => end(s),
  halfDown: (s) => move(s, Math.ceil(page(s) / 2)), halfUp: (s) => move(s, -Math.ceil(page(s) / 2)), pageDown: (s) => move(s, page(s)), pageUp: (s) => move(s, -page(s)),
  first: (s) => { const rows = rowsOf(s); if (rows.length) go(s, rows[L.step(rows, -1, 1)].line.seq, true); },
  nextError: (s, cx) => jump(s, cx, 1, isError, noError(s)), prevError: (s, cx) => jump(s, cx, -1, isError, noError(s)),
  nextBar: (s, cx) => nextBar(s, cx, 1), prevBar: (s, cx) => nextBar(s, cx, -1),
  mark: (s, cx, c) => { const l = lineAt(s); if (!l) say(s, cx, "Select a line first (k or a click)"); else if (s.marks.get(c) === l.seq) s.marks.delete(c); else s.marks.set(c, l.seq); },
  toMark: (s, cx, c) => { const q = s.marks.get(c); if (q != null && s.log.lines[L.indexOf(s.log.lines, q)]?.seq === q) go(s, q); else say(s, cx, q == null ? `No mark ${c} (m${c} sets it)` : `The line marked ${c} is not shown`); },
  find: (s, cx) => enter(s, cx, "find"), fuzzy: (s, cx) => enter(s, cx, "fuzzy"), keep: (s, cx) => enter(s, cx, "keep"), drop: (s, cx) => enter(s, cx, "drop"), command: (s, cx) => enter(s, cx, "command"),
  sources: (s, cx) => enter(s, cx, s.scope ? "pods" : "sources"), namespaces: (s, cx) => { if (s.scope) enter(s, cx, "namespaces"); else say(s, cx, "These logs are those of one target: ⌘T follows others"); },
  newTab: (s, cx) => s.host?.add(cx), closeTab: (s, cx) => (s.host ? s.host.shut(s, cx) : closeOverlay(aim(s).overlay)), nextTab: (s, cx) => s.host?.turn(1, cx), prevTab: (s, cx) => s.host?.turn(-1, cx),
  values: (s, cx) => enter(s, cx, "values"), word: (s, cx) => enter(s, cx, "values", true, "find"),
  next: (s, cx) => jump(s, cx, 1, isHit, "No match"), prev: (s, cx) => jump(s, cx, -1, isHit, "No match"),
  only: (s, cx) => { if (!s.query) say(s, cx, "Search first (/)"); else { s.around = L.cycle(L.AROUND, s.around); again(s, cx); } },
  level: (s, cx) => { s.level = L.cycle(L.LEVELS, s.level); again(s, cx); },
  unfilter: (s, cx) => { // the lines' filters, then the pods chosen, then the namespaces
    if (s.filters.length) { s.filters = s.filters.slice(0, -1); again(s, cx); }
    else for (const k of ["pods", "namespaces"]) if (s.scope?.[k].length) { setScope(s, cx, { [k]: s.scope[k].slice(0, -1) }); return; }
  },
  clear: (s, cx) => { s.filters = []; s.level = L.LEVELS[0]; s.around = null; again(s, cx); },
  open: (s, cx) => {
    const rows = rowsOf(s), row = s.sel == null ? null : rows[L.rowOf(rows, s.sel)];
    if (!row || row.sep) { say(s, cx, "Select a line first (k or a click)"); return; }
    if (s.open.delete(row.line.seq)) return;
    s.open.add(row.line.seq);
    const more = rowsOf(s).length - rows.length;
    if (!more) { say(s, cx, "Nothing more to show on this line", theme().muted); return; }
    // what opens below is brought on screen
    const at = L.rowOf(rowsOf(s), row.line.seq), view = Math.floor((s.vscroll.viewport_size?.()?.height ?? 0) / ROW_H);
    s.follow = false; s.sel = row.line.seq;
    if ((at + more + 1) * ROW_H > (s.vscroll.offset?.()?.y ?? 0) + view * ROW_H) s.vscroll.scroll_to_item(Math.max(0, Math.min(at, at + more + 1 - view)), "top");
  },
  fold: (s, cx) => { s.fold = !s.fold; redrawn(s); say(s, cx, s.fold ? "Traces and repeats folded" : "All lines unfolded", theme().muted); },
  zoom: (s, cx) => sized(s, cx, "space"), taller: (s, cx) => sized(s, cx, "alt-down"), lower: (s, cx) => sized(s, cx, "alt-up"), usual: (s, cx) => sized(s, cx, "alt-backspace"),
  wrap: (s) => { s.wrap = !s.wrap; redrawn(s); },
  times: (s) => { s.times = L.cycle(L.TIMES, s.times); }, utc: (s) => { s.utc = !s.utc; if (s.times === "none" || s.times === "ago") s.times = "time"; },
  longer: (s, cx) => setPeriod(s, cx, 1), shorter: (s, cx) => setPeriod(s, cx, -1),
  earlier: (s, cx) => {
    if (!s.last?.sources.some((x) => x.cut)) say(s, cx, s.last?.from ? "Only what was logged before a restart is missing: p" : "The whole period is already read");
    else if (s.deep) say(s, cx, s.scope ? "No further here: choose fewer pods (ctrl-k)" : "No further here: keep a single container (ctrl-k), or ctrl-l opens the whole period in nvim");
    else { s.deep = true; start(s, cx, true); }
  },
  previous: (s, cx) => { s.previous = !s.previous; start(s, cx, true); }, init: (s, cx) => { s.withInit = !s.withInit; start(s, cx, true); },
  select: (s, cx) => { if (s.anchor != null) s.anchor = null; else if (lineAt(s)) s.anchor = s.sel; else say(s, cx, "Select a line first (k or a click)"); },
  copy, save, terminal: (s, cx) => terminal(s, cx), nvim: (s, cx) => terminal(s, cx, true),
  raw: (s) => { s.showRaw = !s.showRaw; }, help: (s) => { s.mode = "help"; s.helpAt = 0; s.pscroll.scroll_to_item(0); }, quit: (s) => closeOverlay(aim(s).overlay),
};
/** Those with ⌘ or ⇥ are bound, as the field and the app would take them first. */
const COMMANDS = Object.entries(L.KEYS).flatMap(([id, [keys]]) => keys.filter((k) => k.startsWith("cmd-") || k.endsWith("-tab")).map((k) => [k, id]));
const BEFORE = new Set(["newTab", "closeTab", "nextTab", "prevTab", "quit"]); // all there is to do before the first choice
const act = (self, id, cx, arg) => { if (self.defer && !BEFORE.has(id)) return; DO[id](self, cx, arg); cx.notify(); };

/** `gh`: the line selected, and where it comes from. */
export const about = (self) => { const l = lineAt(self); return l ? [`${L.moment(l.ts, self.utc)}`, l.text] : []; };

/** Its keys, for ⌘K, the moves last; none while a field or a panel has the keyboard. */
export const keys = (self) => (self.mode ? [] : Object.values(L.KEYS).filter(([[k]]) => !/^.[*]$/.test(k)).sort((a, b) => (a[2] === "Move") - (b[2] === "Move")).map(([[key], label]) => ({ key, glyph: L.glyph(key), label })));

export function onKey(self, e, cx) {
  const k = keyOf(e);
  if (self.mode === "help") {
    const dir = { j: 1, down: 1, "ctrl-d": 1, "ctrl-f": 1, "shift-g": 9, k: -1, up: -1, "ctrl-u": -1, "ctrl-b": -1, g: -9 }[k];
    if (dir) { self.helpAt = Math.max(0, Math.min(HELP.length - 1, self.helpAt + dir)); self.pscroll.scroll_to_item(self.helpAt); }
    else if (k === "?" || k === "q") self.mode = null;
  } else if (self.mode) { // the field has the keyboard, but for a panel's arrows
    const n = self.panel ? listed(self).length : 0, dir = { down: 1, up: -1 }[e.key];
    if (!n || !dir) return;
    self.panel.at = (self.panel.at + dir + n) % n;
    self.pscroll.scroll_to_item(self.panel.at);
  } else {
    if (k === "enter" && Date.now() - self.submitted < 100) return; // the same ↵, after the field took it
    if (k === "enter" && self.defer) { enter(self, cx, self.defer); cx.stop_propagation(); cx.notify(); return; }
    const c = L.command(self.pending, k);
    if (!c && !self.pending) return;
    self.pending = c?.pending ?? "";
    if (c?.id) DO[c.id](self, cx, c.arg);
  }
  cx.stop_propagation();
  cx.notify();
}

// ---- drawing -----------------------------------------------------------------------------------

const cap = (id) => L.glyph(L.KEYS[id][0][0]);

/** A setting that a key or a click changes: its key, its value. */
function chip(self, t, id, value, on, tip = L.KEYS[id][1], keys = cap(id)) {
  return h_flex().id(`lg-${id}`).h(28).px(6).gap(6).items_center().flex_none().rounded(6).cursor_pointer()
    .hover((s) => s.bg(t.hover)).tooltip(tip)
    .on_click((_e, cx) => act(self, id, cx))
    .child(keyCap(t, keys))
    .child(div().max_w(200).truncate().text_color(on ? t.foreground : t.muted).when(on, (el) => el.font_semibold()).child(value));
}

function header(self, t, p) {
  const next = periods(self).find((x) => x > self.period);
  return h_flex().h(48).flex_none().pl(20).pr(10).gap(10).items_center().border_b_1().border_color(t.border)
    .child(div().flex_none().text_size(SIZE.title).font_semibold().child("Logs"))
    .child(div().min_w(0).truncate().child(self.scope ? "" : `${p.app ? "Application" : p.kind ?? ""} ${p.name ?? ""}`))
    .child(div().min_w(0).truncate().text_color(t.dim).child(self.scope ? "" : p.ns ?? ""))
    .child(div().flex_none().text_size(SIZE.small).text_color(p.prod ? PEACH : t.muted).child(p.prod ? `${p.ctx} · prod` : p.ctx ?? ""))
    .child(div().flex_1())
    .when(!self.defer, (el) => el.child(chip(self, t, next ? "longer" : "shorter", L.span(self.period), true, "Period: + makes it longer, − shorter, :-3h for any other", "− +"))
    .child(chip(self, t, "previous", self.previous ? "with previous" : "previous", self.previous))
    .child(chip(self, t, "init", self.withInit ? "with init" : "init", self.withInit, undefined, "⇧I"))
    .child(chip(self, t, "newTab", "new tab", false))
    .child(chip(self, t, "help", "keys", false)))
    .when(Boolean(p.overlay), (el) => el.child(div().id("lg-quit").size(26).flex_none().flex().items_center().justify_center().rounded(4).cursor_pointer().text_size(SIZE.title).text_color(t.muted)
      .hover((s) => s.bg(t.hover)).tooltip("Close (q, :q or Esc)").on_click((_e, cx) => act(self, "quit", cx)).child("✕")));
}

/** Lines over time by level, errors at the bottom; the same figures in words beside, and on each bar. */
function histogram(self, t) {
  const read = self.last && !self.last.loading && !self.error; // else nothing is known yet
  const list = barsOf(self), s = read ? L.barsSummary(list, self.last, self.utc) : { text: self.error ? "nothing read" : "reading…", more: "" }, most = Math.max(1, ...list.map((b) => b.total));
  const high = sizeOf(self, CHART) - 18, h = (n, least) => (n ? Math.max(least, Math.round((n / most) * (high - 6))) : 0);
  const line = lineAt(self), first = list.findIndex((b) => !b.unread || b.total), blank = read && first > 0 ? first : 0;
  return h_flex().size_full().px(20).gap(14).items_center()
    .child(v_flex().id("lg-sum").flex_none().w(420).text_size(SIZE.small).tooltip([s.text, s.more].filter(Boolean).join("\n") || "Nothing has been read")
      .child(div().truncate().text_color(s.error ? RED : s.warn ? YELLOW : t.muted).child(s.text))
      .child(div().truncate().text_color(s.partial ? YELLOW : t.dim).child(s.more)))
    .child(h_flex().id("lg-bars").flex_1().min_w(0).h(high + 2).gap(1).items_end()
      .when(blank > 0, (el) => el.child(h_flex().flex_grow(blank).flex_basis(0).min_w(0).h_full().items_center().justify_center().overflow_hidden().border_b_1().border_color(t.border)
        .text_size(SIZE.small).text_color(t.dim).child(blank > 6 ? "not read" : "")))
      .children(list.slice(blank).map((b, i) => v_flex().id(`lg-bar-${i}`).flex_1().h_full().justify_end().tooltip(`${L.barText(b, self.utc)}${b.total ? "\na click goes there, a second one keeps only it" : ""}`)
        .when(Boolean(line) && line.ts >= b.from && line.ts < b.to, (el) => el.bg(t.selected))
        .hover((st) => st.bg(t.hover))
        .when(b.total > 0, (el) => el.cursor_pointer().on_click((_e, cx) => { bar(self, cx, b); self.handle?.focus(); cx.notify(); }))
        .child(div().w_full().h(h(b.info + b.debug + b.other, 1)).bg(t.ansi8))
        .child(div().w_full().h(h(b.warn, 3)).bg(YELLOW))
        .child(div().w_full().h(h(b.error, 4)).bg(RED)))));
}

const held = (self) => { // where the search looks, in time
  const l = self.log.lines.find((l) => !l.sep), z = self.log.waiting.findLast((l) => !l.sep) ?? self.log.lines.findLast((l) => !l.sep);
  return l && z ? `${L.moment(l.ts, self.utc)}–${L.moment(z.ts, self.utc)}` : "";
};
/** The lines counted once for each version of the log. */
function facts(self) {
  if (self.factsOf !== self.log.lines) {
    self.factsOf = self.log.lines;
    let shown = 0; const hits = [];
    for (const l of self.log.lines) if (!l.sep) { shown++; if (l.hit) hits.push(l); }
    self.facts = { shown, hits };
  }
  return self.facts;
}

/** A choice that can be taken back; `n`: the lines it hides. */
const tag = (t, id, label, n, off, bad = false) => h_flex().id(id).h(22).pl(8).pr(4).gap(6).items_center().flex_none().rounded(4).border_1().border_color(MAUVE).text_size(SIZE.small)
    .child(div().max_w(260).truncate().text_color(bad ? YELLOW : t.foreground).child(label))
    .when(n > 0, (el) => el.child(div().text_color(t.dim).child(`−${n.toLocaleString("en-US")}`)))
    .child(link(div().id(`${id}-x`).px(3).rounded(3).cursor_pointer().text_color(t.muted).hover((s) => s.bg(t.hover)).tooltip("Remove").child("✕"), (cx) => { off(cx); cx.notify(); }));

/** The field, then everything that hides lines, each removable, and how many they hide. */
function searchBar(self, t) {
  const mode = self.mode && self.mode !== "help" ? self.mode : "find", editing = mode === self.mode;
  const { hits } = facts(self), nth = self.sel == null ? 0 : L.indexOf(hits, self.sel) + (lineAt(self)?.hit ? 1 : 0);
  const since = self.last?.held_from ? ` since ${L.moment(self.last.held_from, self.utc)}` : "";
  const text = !self.query || self.cursor == null ? "" : `${nth ? `${nth} / ` : ""}${L.plural(hits.length, "match", "matches")}${since}`;
  return h_flex().flex_none().flex_wrap().max_h(86).overflow_hidden().px(20).py(8).gap(8).items_center().border_b_1().border_color(t.border)
    .child(h_flex().w(330).flex_none().h(30).px(8).gap(6).items_center().rounded(6).border_1().border_color(editing || self.query ? MAUVE : t.input).bg(t.background)
      .child(editing ? div().flex_none().text_size(SIZE.small).font_semibold().text_color(MAUVE).child(FIELD[mode][0]) : keyCap(t, "/"))
      .child(Input.new(self.input).flex_1().h_full().text_color(t.foreground))
      .when(!editing && !self.query, (el) => el.child(div().flex_none().text_size(SIZE.small).text_color(t.dim).child(FIELD.find[1])))
      .when(!editing && Boolean(text), (el) => el.child(div().flex_none().text_size(SIZE.small).text_color(hits.length ? t.muted : YELLOW).child(text))))
    .when(editing, (el) => el.child(div().text_size(SIZE.small).text_color(t.dim).child(FIELD[mode][1])))
    .when(!editing && Boolean(self.query), (el) => el.child(chip(self, t, "only", self.around == null ? "all lines" : self.around ? `found ± ${self.around}` : "found only", self.around != null)))
    .when(!self.defer, (el) => el.child(chip(self, t, "level", `level: ${self.level.label}`, Boolean(self.level.levels))))
    .when(!self.filters.length && !editing, (el) => el.child(chip(self, t, "keep", "keep…", false)).child(chip(self, t, "drop", "hide…", false)).child(chip(self, t, "fuzzy", "fuzzy", false)))
    .children(self.filters.map((f, i) => tag(t, `lg-f-${i}`, L.filterText(f, self.utc), self.out?.filters[i] ?? 0, (cx) => filter(self, cx, f), f.not)));
}

/** Whose logs these are: the namespaces, the pods, each choice removable; at the right, what of it is followed. */
function scopeBar(self, t) {
  const { namespaces, pods } = self.scope, st = self.last?.streams, all = new Set(self.log.sources.map((s) => `${s.ns}/${s.pod}/${s.container}`)).size;
  const part = (id, mode, list, name, none) => [chip(self, t, id, list.length ? `${mode}:` : none, false, L.KEYS[id][1], cap(id)),
    ...list.slice(0, 12).map((v) => tag(t, `lg-${mode}-${v}`, name(v), 0, (cx) => setScope(self, cx, { [mode]: list.filter((x) => x !== v) }))),
    ...(list.length > 12 ? [div().flex_none().text_size(SIZE.small).text_color(t.dim).child(`and ${list.length - 12} more`)] : [])];
  return h_flex().h(40).flex_none().px(14).gap(6).items_center().border_b_1().border_color(t.border)
    .child(h_flex().id("lg-scope").flex_1().min_w(0).gap(6).items_center().overflow_x_scroll()
      .children(part("namespaces", "namespaces", namespaces, (v) => v, "all namespaces"))
      .child(div().w(1).h(16).flex_none().mx(4).bg(t.border))
      .children(part("sources", "pods", pods, L.podOf, self.last ? `all ${L.plural(self.last.pods, "pod")}` : "all pods")))
    .children(st && all ? [div().id("lg-limit").flex_none().text_size(SIZE.small).text_color(st.queued ? YELLOW : t.dim)
      .tooltip(st.queued ? "Choose fewer namespaces or pods to follow the others" : "Containers followed now, and how many can be at a time")
      .child(st.queued ? `▲ ${st.open} of ${all} containers followed, ${st.max} at most` : `${L.plural(all, "container")} · ${st.max} at most`)] : []);
}

/** Whose colour is whose; a click keeps that one only. */
function legend(self, t) {
  const u = units(self), first = new Map(), on = (f) => self.filters.some((x) => !x.not && x.on === f.on && x.v === f.v);
  for (const s of self.log.sources) if (!first.has(u.of(s))) first.set(u.of(s), s);
  const pods = u.names[0]?.includes("/");
  return h_flex().h(30).flex_none().px(16).gap(4).items_center().text_size(SIZE.small)
    .when(!self.scope, (el) => el.child(chip(self, t, "sources", L.plural(u.names.length, pods ? "pod" : "container"), false)))
    .child(h_flex().id("lg-legend").flex_1().min_w(0).gap(4).items_center().overflow_x_scroll()
      .children([...first].slice(0, 40).map(([name, s], i) => {
        const f = pods ? { on: "pod", v: name } : { on: "container", v: name };
        return link(h_flex().id(`lg-u-${i}`).h(20).px(6).gap(5).items_center().flex_none().rounded(4).cursor_pointer().hover((x) => x.bg(t.hover))
          .when(on(f), (el) => el.bg(t.selected)).tooltip(`${s.pod}/${s.container}${s.note ? `: ${s.note}` : ""}\na click keeps only this one, or removes it`)
          .child(div().size(8).rounded(4).flex_none().bg(hueOf(self, s)))
          .child(div().max_w(180).truncate().text_color(s.status === "open" ? t.muted : t.dim).child(pods ? L.sourceLabel(s, self.scope || aim(self).app ? null : aim(self).name, false) : name)), (cx) => { filter(self, cx, f); cx.notify(); });
      })));
}

/** What is missing from what shows, all of it: wraps, and scrolls past three lines. */
function noteBar(self, t, notes) {
  return h_flex().id("lg-note").flex_none().flex_wrap().max_h(66).overflow_y_scroll().px(14).py(3).gap_x(16).gap_y(2).items_center().text_size(SIZE.small)
    .children(notes.map((n, i) => h_flex().id(`lg-n-${i}`).gap(6).items_center().max_w_full().text_color(n.bad ? YELLOW : t.muted).tooltip(n.raw ?? n.text)
      .child(div().min_w(0).truncate().child(`${n.bad ? "▲ " : ""}${n.text}`))
      .when(n.key === "earlier" && !self.deep, (el) => el.child(chip(self, t, "earlier", "load earlier", true, "Read up to 50,000 lines further back")))
      .when(n.key === "previous" && !self.previous, (el) => el.child(chip(self, t, "previous", "read them", true)))));
}

const colour = (t, c) => (c === "dim" ? t.dim : c === "muted" ? t.muted : c === "bold" || !c ? t.foreground : readable(c, t.background, t.foreground));
/** The application's own colour, by theme; black would not be read. */
const ansi = (t, n) => (n % 8 === 0 ? t.dim : t[`ansi${n}`]);

/** A line with what is known of its inside, kept with it: only lines shown are looked into. */
function inside(l) {
  if (!l.inside) {
    const text = L.shownText(l.text), shift = text.length === l.text.length ? (x) => x : (x) => L.shownText(l.text.slice(0, x)).length;
    l.inside = { text, toks: tokens(text), styles: l.styles.map(([a, b, s]) => [shift(a), shift(b), s]), marks: l.marks.map(([a, b]) => [shift(a), shift(b)]) };
  }
  return l.inside;
}

const lettersOn = (t, text, at, on) => { // `text` with the letters at `at` standing out
  const set = new Set(at), out = [];
  for (let i = 0, from = 0; i <= text.length; i++) if (i === text.length || set.has(i) !== set.has(from)) { if (i > from) out.push([text.slice(from, i), set.has(from)]); from = i; }
  return out.map(([x, hit]) => div().flex_none().text_color(hit ? MAUVE : on ? t.foreground : t.muted).when(hit, (el) => el.font_semibold()).child(x));
};

/** One row of the list; exported for the tests (the list draws it only in a window). */
export function rowEl(self, t, r, i) {
  const l = r.line, row = h_flex().id(`lg-row-${i}`).h(ROW_H).w_full().overflow_hidden().whitespace_nowrap();
  if (r.sep) return row.px(14).gap(10).items_center().text_size(SIZE.small).text_color(r.quiet ? t.dim : YELLOW).child(div().w(W.mark).h(1).flex_none().bg(t.border)).child(div().flex_none().child(r.sep)).child(div().flex_1().h(1).bg(t.border));
  if (r.field) {
    return row.pl(fixedWidth(self)).gap(8).items_center().cursor_pointer().bg(t.hover)
      .child(div().w(150).flex_none().truncate().text_color(t.muted).child(r.part ? "" : r.field.k ?? "value"))
      .child(div().flex_1().min_w(0).truncate().text_color(t.foreground).child(r.shown));
  }
  const first = r.part === 0, s = self.log.sources[l.src], [lo, hi] = self.anchor == null ? [self.sel, self.sel] : [Math.min(self.anchor, self.sel), Math.max(self.anchor, self.sel)];
  const on = self.sel != null && l.seq >= lo && l.seq <= hi;
  const [sign, word, color] = LEVEL[l.level] ?? ["", "", null];
  const x = inside(l), mark = self.marks.size ? [...self.marks].find(([, q]) => q === l.seq)?.[0] : null;
  const until = r.times > 1 && r.until - l.ts >= 1000 ? ` until ${L.clock(r.until, false, self.utc).slice(0, 8)}` : "";
  const more = first ? [r.times > 1 && `×${r.times}${until}`, r.rest?.length && `${r.open ? "▾" : "▸"} ${r.rest.length}`].filter(Boolean).join(" ") : "";
  return row.pl(12).pr(20).gap(8).items_center()
    .when(on, (el) => el.bg(t.selected)).when(!on, (el) => el.hover((st) => st.bg(t.hover)))
    .child(div().w(W.mark).flex_none().text_color(MAUVE).font_semibold().child(first && mark ? mark : on && l.seq === self.sel && first ? "›" : ""))
    .when(self.times !== "none", (el) => el.child(div().w(W.time[self.times]).flex_none().text_color(t.dim).child(first ? L.timeText(l.ts, self.times, self.utc) : "")))
    .when(units(self).ns, (el) => el.child(div().w(W.ns).flex_none().truncate().text_color(t.dim).child(first && s ? L.middle(s.ns, 14) : "")))
    .when(units(self).many, (el) => el.child(div().w(W.pod).flex_none().truncate().text_color(s ? hueOf(self, s) : t.dim).child(first && s ? L.middle(units(self).label(s), 20) : "")))
    .child(h_flex().w(W.level).gap(5).flex_none().text_size(SIZE.small).text_color(color ?? t.dim).when(l.level === "e" || l.level === "w", (el) => el.font_semibold()).child(div().w(10).flex_none().child(first ? sign : "")).child(first ? word : ""))
    .when(Boolean(more), (el) => el.child(div().flex_none().px(5).h(16).rounded(4).bg(t.hover).text_size(SIZE.small).text_color(MAUVE).font_semibold().child(more)))
    .child(h_flex().flex_1().min_w(0).overflow_hidden().when(Boolean(r.child), (el) => el.pl(12))
      .children(pieces(x.text, r.from, r.to, x.toks, x.styles, x.marks).map((p) => {
        const bold = p.style !== null ? p.style >= 32 : p.kind === "method" || p.kind === "ok" || p.kind === "bad";
        return div().flex_none().text_color(p.on ? INK : p.style !== null ? (p.style % 32 === 16 ? t.foreground : ansi(t, p.style % 32)) : colour(t, KIND[p.kind]))
          .when(bold, (el) => el.font_semibold()).when(p.on, (el) => el.bg(MAUVE)).child(p.text);
      })))
    .when(l.hit && first, (el) => el.child(div().flex_none().text_color(MAUVE).child("◂")));
}

/** A click on a row: selects its line; on a value of an open line, filters on it (`not`: hides it). */
export function clicked(self, key, cx, not = false) {
  const [seq, , nth] = key.split(":").map(Number), rows = rowsOf(self);
  const row = rows.find((r) => r.line.seq === seq && (nth >= 0 ? r.nth === nth : !r.sep));
  self.handle?.focus();
  if (!row) return;
  if (row.field && nth >= 0) { filter(self, cx, L.valueFilter(row.field, not)); return; }
  if (self.mode) leaveField(self, cx);
  self.follow = false; self.sel = seq;
  if (not) enter(self, cx, "values");
  cx.notify();
}

function panel(self, t) {
  const p = self.panel, list = listed(self), mode = self.mode, f = p.found;
  p.at = Math.max(0, Math.min(p.at, list.length - 1));
  const how = { fuzzy: "↑↓ choose · ↵ go to the line · Esc back", sources: "↵ keep · ⇧↵ hide · click: several · Esc", values: p.does === "find" ? "↵ search · Esc" : "↵ keep · ⇧↵ hide · ⌘↵ search · Esc" }[mode];
  const what = mode === "fuzzy" ? (p.error ?? (f ? `${L.plural(f.total, "line")} of ${f.read.toLocaleString("en-US")} read${f.from ? `, from ${L.moment(f.from, self.utc)} to ${L.moment(f.to, self.utc)}` : ""}${f.total > list.length ? ` · the best ${list.length}` : ""}` : `Fuzzy search in the lines read${held(self) ? ` (${held(self)})` : ""}, with the current filters`)) : `${list.length} of ${p.items.length}${mode === "values" && lineAt(self) ? ` · ${lineAt(self).text.slice(0, 200)}` : ""}`;
  const active = (x) => x.filter && self.filters.find((y) => y.on === x.filter.on && y.v === x.filter.v && (y.k ?? "") === (x.filter.k ?? ""));
  return v_flex().id("lg-panel").size_full()
    .child(h_flex().h(28).flex_none().px(14).gap(10).items_center().text_size(SIZE.small).text_color(t.muted).child(div().flex_1().min_w(0).truncate().text_color(p.error ? RED : t.muted).child(what)).child(div().flex_none().text_color(t.dim).child(how)))
    .child(v_flex().id("lg-found").font_family(mono()).flex_1().min_h(0).overflow_y_scrollbar().track_scroll(self.pscroll).px(8)
      .children(list.slice(0, 300).map((x, i) => {
        const on = i === p.at, s = mode === "fuzzy" ? self.log.sources[x.src] : null, is = active(x);
        return h_flex().id(`lg-p-${i}`).h(24).flex_none().px(8).gap(10).items_center().rounded(4).cursor_pointer().overflow_hidden().whitespace_nowrap()
          .when(on, (el) => el.bg(t.selected)).hover((st) => st.bg(t.hover))
          .on_click((_e, cx) => { if (mode === "sources") { filter(self, cx, x.filter); return; } p.at = i; submit(self, cx, p.q); })
          .child(div().w(10).flex_none().text_color(MAUVE).child(is ? (is.not ? "−" : "●") : on ? "›" : ""))
          .when(mode === "fuzzy", (el) => el.child(div().w(W.time[self.times] || W.time.time).flex_none().text_color(t.dim).child(L.timeText(x.ts, self.times === "none" ? "time" : self.times, self.utc)))
            .when(units(self).ns, (el) => el.child(div().w(W.ns).flex_none().truncate().text_color(t.dim).child(s ? L.middle(s.ns, 14) : "")))
            .when(units(self).many, (el) => el.child(div().w(W.pod).flex_none().truncate().text_color(s ? hueOf(self, s) : t.dim).child(L.middle(units(self).label(s), 20))))
            .child(div().w(12).flex_none().text_color(LEVEL[x.level]?.[2] ?? t.dim).child(LEVEL[x.level]?.[0] ?? "")))
          .child(h_flex().min_w(0).overflow_hidden().children(lettersOn(t, L.shownText(x.name) === x.name ? x.name : x.name.replaceAll("\t", " "), x.at ?? [], on)))
          .when(Boolean(x.note), (el) => el.child(div().flex_1().min_w(0).truncate().text_size(SIZE.small).text_color(x.bad ? YELLOW : t.dim).child(x.note)));
      })));
}

/** Namespaces, or pods, to check: what is checked is read once ↵ says so. */
function scopePanel(self, t) {
  const p = self.panel, list = listed(self), noun = self.mode === "pods" ? "pod" : "namespace";
  p.at = Math.max(0, Math.min(p.at, list.length - 1));
  const word = (key, text) => h_flex().gap(5).flex_none().items_center().child(keyCap(t, key)).child(div().text_color(t.dim).child(text));
  return v_flex().id("lg-panel").size_full()
    .child(h_flex().h(40).flex_none().px(14).gap(14).items_center().text_size(SIZE.small)
      .child(div().flex_1().min_w(0).truncate().text_color(p.error ? RED : t.muted).child((p.typed ? `${p.error}: type its name` : p.error) ?? (p.picks.size ? `${p.picks.size} chosen: ${[...p.picks].map((v) => (noun === "pod" ? L.podOf(v) : v)).join(", ")}` : !p.all && (self.defer || (p.changed && noun === "namespace")) ? `Follow which ${noun}s? One, several, or all` : `None chosen: every ${noun} is followed`)))
      .when(p.picks.size > 0, (el) => el.child(div().id("lg-none").flex_none().px(6).py(3).rounded(4).cursor_pointer().text_color(t.muted).hover((s) => s.bg(t.hover)).on_click((_e, cx) => { p.picks = new Set(); p.changed = true; cx.notify(); }).child("choose none")))
      .child(word("⇥", "check")).child(word("Esc", "cancel"))
      .child(accented(h_flex().id("lg-apply").h(26).px(10).gap(8).flex_none().items_center().rounded(6).cursor_pointer()).on_click((_e, cx) => { if (!p.changed && !self.defer) leaveField(self, cx); else submit(self, cx, p.q); })
        .child("Show these logs").child(div().text_color(MAUVE).child("↵"))))
    .child(v_flex().id("lg-found").font_family(mono()).flex_1().min_h(0).overflow_y_scrollbar().track_scroll(self.pscroll).px(8)
      .when(!list.length && !p.error, (el) => el.child(p.items ? div().p(12).text_color(t.dim).child(`No ${noun} by that name`) : waitLine(t).p(12)))
      .children(list.slice(0, 300).map((x, i) => {
        const on = i === p.at, is = x.all ? !p.picks.size && (p.all || !(p.changed || self.defer)) : L.isPicked(p.picks, x);
        return h_flex().id(`lg-p-${i}`).h(24).flex_none().px(8).gap(10).items_center().rounded(4).cursor_pointer().overflow_hidden().whitespace_nowrap()
          .when(on, (el) => el.bg(t.selected)).hover((st) => st.bg(t.hover)).on_click((_e, cx) => { p.at = i; check(self, x); self.input.focus(); cx.notify(); })
          .child(h_flex().size(14).flex_none().items_center().justify_center().rounded(3).border_1().border_color(is ? MAUVE : t.dim).text_size(SIZE.micro).when(is, (el) => el.bg(MAUVE).text_color(INK).child("✓")))
          .child(h_flex().min_w(0).overflow_hidden().when(Boolean(x.in) && !p.q, (el) => el.pl(16)).children(lettersOn(t, x.name, x.at ?? [], on || is)))
          .child(div().flex_1().min_w(0).truncate().text_size(SIZE.small).text_color(x.bad ? YELLOW : t.dim).child(x.note));
      }))
      .when(list.length > 300, (el) => el.child(div().p(12).text_color(t.dim).child(`and ${list.length - 300} more: type a name`))));
}

/** The keys by what they are for: [[group, [[id, [keys, text]]]]]. */
const HELP = [...new Set(Object.values(L.KEYS).map((k) => k[2]))].map((g) => [g, Object.entries(L.KEYS).filter(([, k]) => k[2] === g)]);
function help(self, t) {
  return h_flex().id("lg-help").size_full().p(20).gap_x(40).gap_y(16).flex_wrap().items_start().overflow_y_scrollbar().track_scroll(self.pscroll)
    .children(HELP.map(([name, keys]) => v_flex().w(390).flex_none().gap(4)
      .child(div().font_semibold().text_color(t.muted).child(name))
      .children(keys.map(([id, [k, text]]) => h_flex().gap(8).items_center().child(h_flex().w(96).gap(4).flex_none().children(k.slice(0, 2).map((x) => keyCap(t, L.glyph(x))))).child(div().min_w(0).text_color(t.foreground).child(text))))));
}

function nothing(self, t) {
  const d = self.last, since = d.held_from ? `since ${L.moment(d.held_from, self.utc)}` : `in the last ${L.span(self.period)}`, why = L.silentSources(d), hidden = L.hiddenText(self.out);
  const text = self.query && self.around != null ? `No line found ${since}: Esc clears the search.`
    : hidden.total ? `Nothing to show ${since}: ${hidden.text}. X removes every filter.`
      : !d.pods ? "No pod for now: its lines will come as soon as there is one."
        : `No line ${since} (+ makes the period longer).`;
  return v_flex().id("lg-empty").size_full().overflow_y_scrollbar().p(20).gap(6).text_color(t.muted).child(text)
    .children(why.slice(0, 200).map((w, i) => h_flex().id(`lg-w-${i}`).gap(8).flex_none().text_color(w.bad ? YELLOW : t.muted).child(div().flex_none().child(w.bad ? "▲" : "·")).child(div().min_w(0).child(w.text))));
}

function body(self, t) {
  if (self.mode === "help") return help(self, t);
  if (self.panel) return SCOPES.has(self.mode) ? scopePanel(self, t) : panel(self, t);
  if (self.error) {
    return v_flex().id("lg-error").size_full().overflow_y_scrollbar().p(20).gap(8)
      .child(h_flex().gap(8).items_center().text_color(RED).child("●").child(div().child(self.error.message)))
      .when(Boolean(self.error.raw), (el) => el.child(h_flex().gap(6).items_center().text_size(SIZE.small).text_color(t.dim)
        .child(keyCap(t, "r")).child(self.showRaw ? "hide details" : "show details")))
      .when(Boolean(self.error.raw) && self.showRaw, (el) => el.child(div().text_size(SIZE.small).text_color(t.muted).child(self.error.raw)));
  }
  if (self.defer) return h_flex().id("lg-choose").p(20).gap(8).items_center().cursor_pointer().text_color(t.muted).on_click((_e, cx) => { enter(self, cx, self.defer); cx.notify(); }) // the page, left without a choice
    .child(keyCap(t, "↵")).child(`Choose the ${self.defer} to follow`);
  if (!self.last || self.last.loading) return waitPage(t);
  if (!self.log.lines.length) return nothing(self, t);
  const rows = rowsOf(self);
  const list = v_virtual_list("lg-rows", rows.length, ROW_H, (i) => (rows[i] ? `${rows[i].line.seq}:${rows[i].part}:${rows[i].field ? rows[i].nth : rows[i].sep ? -2 : -1}` : String(i)),
    (range) => rows.slice(range.start, range.end).map((r, j) => rowEl(self, t, r, range.start + j)))
    .size_full()
    .track_scroll(self.vscroll)
    .on_item_click((key, cx) => clicked(self, key, cx))
    .on_item_secondary_click((key, _e, cx) => clicked(self, key, cx, true));
  return div().id("lg-list").font_family(mono()).relative().w_full().h(self.listH).child(list).child(Scrollbar.vertical("lg-rows").absolute().inset_0());
}

function footer(self, t) {
  const hidden = L.hiddenText(self.out), f = self.flash, waiting = L.waitingCount(self.log), d = self.last;
  const count = d && !self.error ? `${L.plural(facts(self).shown, "line")}${held(self) ? ` · ${held(self)}` : ""} · ${L.zone(self.utc)}` : "";
  const hint = (id) => h_flex().id(`lg-h-${id}`).h(28).gap(5).items_center().flex_none().cursor_pointer().tooltip(L.KEYS[id][1])
    .on_click((_e, cx) => act(self, id, cx)).child(keyCap(t, cap(id))).child(div().child(id === "zoom" && zoomOf(self) ? "back" : HINT[id]));
  const hints = self.anchor != null ? ["copy", "select"] : [...(self.query ? ["next", "prev"] : []), "nextError", ...(self.sel != null ? ["open", "values", "copy"] : ["find"]), "zoom", "wrap", "times", "command", ...(self.scope ? [] : ["terminal", "nvim"]), "save", "help"];
  return v_flex().flex_none().border_t_1().border_color(t.border)
    .child(h_flex().h(30).px(20).gap(12).items_center().text_size(SIZE.small)
      .when(Boolean(zoomOf(self)), (el) => el.child(div().id("lg-whose").flex_none().max_w(360).truncate().text_color(self.p.prod ? PEACH : t.muted) // the header is hidden
        .child([self.scope ? "Logs" : [self.p.ns, self.p.name].filter(Boolean).join("/"), self.p.ctx, self.p.prod && "prod"].filter(Boolean).join(" · "))))
      .child(h_flex().id("lg-follow").flex_none().gap(6).items_center().cursor_pointer()
        .on_click((_e, cx) => { end(self); self.handle?.focus(); cx.notify(); })
        .when(self.follow && !self.error, (el) => el.text_color(d?.offline ? YELLOW : t.muted).child(d?.offline ? "offline" : "following the end"))
        .when(!self.follow, (el) => el.child(keyCap(t, "G")).child(div().text_color(waiting ? MAUVE : t.muted)
          .child(waiting ? `${L.plural(waiting, "new line")}` : "paused: go to the end"))))
      .when(Boolean(self.pending), (el) => el.child(div().text_color(MAUVE).font_semibold().child(`${self.pending}…`)))
      .when(self.anchor != null, (el) => el.child(div().text_color(MAUVE).child(`${L.plural(chosen(self).length, "line")} selected`)))
      .when(Boolean(self.backTo) && !f, (el) => el.child(div().text_color(t.muted).child("Esc goes back to where you were")))
      .child(div().id("lg-flash").flex_1().min_w(0).truncate().text_color(f?.tone ?? t.dim)
        .when(Boolean(f?.raw), (el) => el.tooltip(f.raw)).child(f?.text ?? ""))
      .when(hidden.total > 0 && !self.error, (el) => el.child(div().id("lg-hidden").min_w(0).truncate().text_color(t.muted).tooltip(hidden.text).child(hidden.text)))
      .child(div().flex_none().text_color(t.dim).child(count)))
    .child(h_flex().h(32).px(20).gap_x(16).flex_wrap().text_size(SIZE.small).overflow_hidden().children(hints.map(hint))); // those that don't fit go to a second row, not shown
}
const HINT = { next: "next", prev: "previous", nextError: "error", open: "unfold", values: "filter on…", copy: "copy", select: "cancel", find: "search", zoom: "enlarge", wrap: "wrap", times: "time", command: "go to", terminal: "terminal", nvim: "nvim", save: "save", help: "keys" };

/** `tabs`: what stands above, when there are several. */
export function render(self, tabs = null) {
  const t = theme(), p = aim(self), zoom = Number(settings()?.zoom) || 1;
  const notes = self.error ? [] : L.notesOf(self.last, self.utc);
  const lines = () => v_flex().size_full().min_h(0)
    .when(!zoomOf(self) || Boolean(self.mode || self.query || self.filters.length), (el) => el.child(searchBar(self, t)))
    .when(units(self).many, (el) => el.child(legend(self, t)))
    .when(notes.length > 0, (el) => el.child(noteBar(self, t, notes)))
    .child(v_flex().id("lg-body").flex_1().min_h(0).overflow_hidden()
      .on_size_change((size, cx) => { self.listH = Math.max(ROW_H, size.height / zoom); if (self.follow) self.vscroll.scroll_to_bottom(); else if (self.sel != null) keepInView(self, self.listH); cx.notify(); })
      .child(body(self, t)));
  const root = v_flex().id("k-logs").key_context("KommandLogs").size_full().when(!p.page, (el) => el.bg(t.popover)).text_size(SIZE.body).text_color(t.foreground)
    .on_size_change((size, cx) => { self.width = size.width / zoom; cx.notify(); })
    .on_action("kommand_logs_back", (_e, cx) => { if (!self.host?.cancel(cx)) back(self, cx); })
    .on_action(CHECK, (_e, cx) => { if (!self.panel?.picks) return; const list = listed(self); check(self, list[self.panel.at]); self.panel.at = Math.min(self.panel.at + 1, list.length - 1); self.pscroll.scroll_to_item(self.panel.at); cx.notify(); })
    .on_key_down((e, cx) => (self.host ? self.host.key(e, cx) : onKey(self, e, cx)));
  return COMMANDS.reduce((el, [, id]) => el.on_action(`kommand_logs_${id}`, (_e, cx) => act(self, id, cx)), root)
    .children(tabs ? [tabs] : [])
    .when(!zoomOf(self), (el) => el.child(header(self, t, p)).children(!self.defer && self.scope ? [scopeBar(self, t)] : []))
    .child(div().flex_1().min_h(0).child(self.defer ? lines() : split(self, t, CHART, { ids: ["chart"], el: () => histogram(self, t) }, { ids: ["lines"], el: lines })))
    .children(self.defer ? [] : [footer(self, t)]);
}
