// Timeline: what changed, and when. One lane per application, a time cursor that goes from change to
// change, and what that change was. One long poll on /v1/history gives the lanes and the chosen lane's
// entries; the diff comes from /v1/history/change. Shaded time was not recorded: what shows there was rebuilt
// from the cluster and git.
// ↑↓ choose a lane, ← → an older or newer change. = marks a moment: the net changes from it to the cursor
// show instead of the diff. z goes back to before the change, through the editor's diff (views/edit.js).
// D lists what differs from git.
import { div } from "gpui-kit";
import { v_flex, h_flex, ScrollHandle } from "gpui-base";
import { checking, openOverlay, shared } from "herdr";
import { call, get, ctx, ns, clusterOf, isProd, isStrict, isReadOnly, DOWN, RETRY_MS } from "../api.js";
import { keyOf } from "../logic/keys.js";
import { moveTo as rowTo } from "../logic/vim.js";
import { diffLines } from "../logic/ops.js";
import { PERIODS, periodText, timeText, whenText, place, gaps, inGap, byText, sumMarks, join, atCursor, driftText, comparedText, recordText, kindsText } from "../logic/history.js";
import { MAUVE, PEACH, RED, YELLOW, GREEN, SIZE, theme, keyCap, mono } from "./look.js";
import { say } from "./resources.js";
import { openIn } from "./triage.js";
import { editSpec } from "./edit.js";
import * as nav from "./nav.js";
import { split, hintEl } from "./split.js";

export const WAIT_S = 20;
const MIN_GAP_MS = 1000;
const CLUSTERS_MS = 8000;
const BUCKETS = 120;
const LANES_MAX = 300; // drawn
const LINES_MAX = 1500; // of a diff, drawn
const LABEL_W = 190;

const where = () => JSON.stringify([ctx(), ns()]);
const viewKey = (self) => JSON.stringify([ctx(), ns(), self.lane, self.hours]);

export function init(self, cx) {
  self.data = null; self.error = null; self.rev = null; self.where = null; self.key = null;
  self.inflight = null; self.next = 0; self.closed = false;
  self.clusters = null; self.clustersAt = -Infinity; self.clustersBusy = false;
  self.lane = ""; self.hours = 24; self.older = []; self.olderNext = undefined; self.olderBusy = false;
  self.sel = null; self.at = null; // the cursor: an entry, and its time, kept from lane to lane
  self.mark = null; // the moment compared from (Unix s)
  self.detail = null; self.detailKey = null; // what the right side shows, and of what
  self.drift = null; self.driftAt = 0; // {items} while the list of differences with git is open
  self.showRaw = false; self.flash = null;
  self.laneScroll = ScrollHandle.new(); self.listScroll = ScrollHandle.new(); self.diffScroll = ScrollHandle.new(); self.driftScroll = ScrollHandle.new();
  if (checking()) return;
  cx.timer.after(0, () => self.handle?.focus());
  tick(self, cx);
  cx.timer.every(300, (cx) => tick(self, cx));
}

export function close(self) {
  self.closed = true;
  for (const s of [self.laneScroll, self.listScroll, self.diffScroll, self.driftScroll]) s?.release();
}

function reconcile(self) {
  if (where() !== self.where) {
    self.where = where(); self.data = null; self.error = null; self.lane = ""; self.sel = null; self.at = null; self.want = null;
    self.mark = null; self.drift = null; self.showRaw = false;
  }
  const go = shared("kommand.change"); // one that Triage shows: its application, a period that holds it, the cursor on it
  if (go && go.when !== self.goneTo && Date.now() - go.when < 60_000) {
    self.goneTo = go.when; self.lane = go.app; self.sel = go.id; self.at = go.at; self.mark = null; self.drift = null; self.want = { id: go.id, pages: 0 };
    self.hours = PERIODS.find((h) => h * 3600 > Date.now() / 1000 - go.at + 600) ?? PERIODS.at(-1);
  }
  if (viewKey(self) !== self.key) {
    self.key = viewKey(self); self.rev = null; self.next = 0; self.older = []; self.olderNext = undefined;
    self.detail = null; self.detailKey = null;
  }
}

/** One /v1/history at a time, long-polled on rev, only while on screen. */
export function tick(self, cx, isShown = () => nav.onScreen("history")) {
  if (self.closed || checking()) return;
  reconcile(self);
  if (!isShown()) return;
  refreshClusters(self, cx);
  const k = self.key, lane = self.lane;
  if (!ctx() || self.inflight === k || Date.now() < self.next) return;
  self.inflight = k;
  const started = Date.now();
  const q = params(self);
  if (self.rev != null) { q.set("since", String(self.rev)); q.set("wait", String(WAIT_S)); }
  cx.spawn(async (cx) => {
    const r = await call("GET", `/v1/history?${q}`);
    if (self.inflight === k) self.inflight = null;
    if (self.closed) return;
    if (viewKey(self) !== k) { tick(self, cx, isShown); return; } // switched meanwhile: not ours
    if (r?.ok && Array.isArray(r.data?.entries)) {
      keep(self, r.data);
      self.data = { ...r.data, lane }; self.rev = r.data.rev ?? null; self.error = null;
      self.next = started + MIN_GAP_MS;
      show(self, cx);
      seek(self, cx);
    } else {
      self.error = r?.ok ? { message: "Unexpected answer from kommandd", raw: JSON.stringify(r.data) } : { message: r?.message ?? DOWN, raw: r?.raw ?? null };
      self.rev = null;
      self.next = Date.now() + RETRY_MS;
    }
    cx.notify();
    tick(self, cx, isShown);
  });
}

const params = (self) => new URLSearchParams({ ctx: ctx(), ns: ns(), app: self.lane, hours: String(self.hours), buckets: String(BUCKETS) });

function refreshClusters(self, cx) {
  if (self.clustersBusy || Date.now() - self.clustersAt < CLUSTERS_MS) return;
  self.clustersBusy = true; self.clustersAt = Date.now();
  cx.spawn(async (cx) => {
    const c = await get("/v1/clusters", CLUSTERS_MS);
    self.clustersBusy = false;
    if (!self.closed && c?.ok && Array.isArray(c.data)) { self.clusters = c.data; cx.notify(); }
  });
}

const dataOf = (self) => (!self.error && self.where === where() ? self.data : null);
const lanesOf = (self) => dataOf(self)?.lanes ?? [];
/** The chosen lane's entries read so far, never another lane's. */
export const entriesOf = (self) => (dataOf(self)?.lane === self.lane && self.key === viewKey(self) ? join(self.data.entries, self.older) : []);
/** The entry under the cursor; none while one asked for by another screen isn't found: never its neighbour. */
export const current = (self, entries = entriesOf(self)) => (self.want ? null : atCursor(entries, self.sel, self.at));

const SEEK_PAGES = 10; // of 1000
/** Reads on until the change asked for is there, or says that it isn't. */
export function seek(self, cx) {
  const w = self.want;
  if (!w || w.missing) return;
  const entries = entriesOf(self), i = entries.findIndex((e) => e.id === w.id);
  if (i >= 0) { self.want = null; self.listScroll.scroll_to_item(i); show(self, cx); return; }
  const more = self.olderNext === undefined ? self.data?.next : self.olderNext;
  if (!more || w.pages++ >= SEEK_PAGES) { w.missing = true; return; }
  readOlder(self, cx, "1000");
}

/** What newer changes push off the first page stays in the list, or the cursor would slide to a neighbour. */
export function keep(self, d) {
  const had = entriesOf(self), last = d.entries.at(-1);
  if (!had.length || !d.next || !last) return;
  if (self.olderNext === undefined) self.olderNext = self.data.next ?? null;
  self.older = had.filter((e) => e.at <= last.at);
}

/** The page after the last entry read. */
function readOlder(self, cx, limit = null) {
  const cursor = self.olderNext === undefined ? self.data?.next : self.olderNext;
  if (!cursor || self.olderBusy) return;
  self.olderBusy = true;
  const k = self.key, q = params(self);
  q.set("cursor", cursor);
  if (limit) q.set("limit", limit);
  cx.spawn(async (cx) => {
    const r = await call("GET", `/v1/history?${q}`);
    self.olderBusy = false;
    if (self.closed || viewKey(self) !== k) return;
    if (!r?.ok) { if (self.want) { self.want.pages--; self.want.error = r?.message ?? DOWN; cx.notify(); } return; } // tried again at the next answer
    if (self.want) self.want.error = null;
    self.older = join(self.older, r.data.entries ?? []); self.olderNext = r.data.next ?? null;
    seek(self, cx);
    cx.notify();
  });
}

/** Reads what the right side should show for the cursor: a change's diff, or the net changes since the mark. */
export function show(self, cx) {
  const e = current(self);
  const want = !e || !ctx() ? null
    : self.mark != null ? `/v1/history/compare?${new URLSearchParams({ ctx: ctx(), ns: ns(), app: self.lane, from: String(self.mark), to: String(e.at) })}`
      : `/v1/history/change?${new URLSearchParams({ ctx: ctx(), id: e.id })}`;
  if (want === self.detailKey) return;
  self.detailKey = want; self.detail = null;
  if (!want) return;
  cx.timer.after(120, (cx) => { // going fast through the changes asks only for the last one
    if (self.detailKey !== want || self.closed) return;
    cx.spawn(async (cx) => {
      const r = await call("GET", want);
      if (self.closed || self.detailKey !== want) return;
      self.detail = r?.ok ? { ...r.data, lines: r.data.objects ? compareLines(r.data) : changeLines(r.data) } : { error: r?.message ?? DOWN, raw: r?.raw };
      self.diffScroll.scroll_to_item(0);
      cx.notify();
    });
  });
}

const changeLines = (d) => (d.diff ? diffLines(d.diff) : []);
function compareLines(d) {
  const out = [];
  for (const o of d.objects) out.push({ text: `${o.kind} ${o.name}${o.ns ? ` (${o.ns})` : ""}: ${o.summary}`, tone: "head" }, ...diffLines(o.diff), { text: "", tone: null });
  if (d.more) out.push({ text: `… and ${d.more} more objects: choose an application or closer times`, tone: "head" });
  return out;
}

function moveTo(self, cx, e, entries = entriesOf(self)) {
  if (!e) return;
  self.want = null; self.sel = e.id; self.at = e.at;
  const i = entries.indexOf(e);
  self.listScroll.scroll_to_item(i);
  if (i >= entries.length - 20) readOlder(self, cx);
  show(self, cx);
}

function chooseLane(self, cx, id) {
  if (id === self.lane) return;
  self.at ??= current(self)?.at ?? null;
  self.lane = id; self.sel = null; self.want = null;
  reconcile(self); tick(self, cx);
}

function period(self, cx, step) {
  const max = Math.max(1, (self.data?.days ?? 14) * 24);
  const list = PERIODS.filter((h) => h <= max), i = Math.max(0, Math.min(list.length - 1, list.indexOf(self.hours) + step));
  if (list[i] === self.hours) return;
  self.hours = list[i]; self.want = null;
  reconcile(self); tick(self, cx);
}

function toggleDrift(self, cx) {
  if (self.drift) { self.drift = null; return; }
  self.drift = { items: null }; self.driftAt = 0;
  const w = self.where, d = self.drift;
  cx.spawn(async (cx) => {
    const r = await call("GET", `/v1/history/drift?${new URLSearchParams({ ctx: ctx(), ns: ns() })}`);
    if (self.closed || self.where !== w || self.drift !== d) return;
    self.drift = r?.ok ? { items: r.data.items ?? [], argo: r.data.argo } : { items: [], error: r?.message ?? DOWN };
    cx.notify();
  });
}

/** Why the change under the cursor can't be gone back on, or null. */
export function whyNot(self) {
  const e = current(self);
  if (!e) return "No change selected";
  if (self.mark != null) return "Leave the comparison first (Esc)";
  if (isReadOnly(clusterOf(self.clusters))) return `Read-only on ${ctx()}`;
  if (!self.detail) return "Still reading the change";
  return self.detail.restorable ? null : self.detail.why ?? self.detail.error ?? "Not possible for this change";
}

function goBack(self, cx) {
  const why = whyNot(self), e = current(self), c = clusterOf(self.clusters);
  if (why) { say(self, cx, why); return; }
  openOverlay(editSpec({ ctx: ctx(), res: e.res, kind: e.kind, ns: e.ns, name: e.name, restore: e.id, strict: !c || isStrict(c), prod: isProd(c) }));
}

const refOf = (o) => ({ kind: o.kind, res: o.res, namespace: o.ns || null, name: o.name });

export function onKey(self, e, cx) {
  reconcile(self);
  const k = keyOf(e), entries = entriesOf(self), cur = current(self, entries);
  const i = cur ? entries.indexOf(cur) : -1;
  const lanes = ["", ...lanesOf(self).map((l) => l.id)];
  const items = self.drift?.items ?? [];
  const step = { up: -1, down: 1 }[k];
  const row = self.drift ? rowTo(k, self.driftAt, items.length) : undefined;
  if (row !== undefined) { self.driftAt = Math.max(0, row); self.driftScroll?.scroll_to_item(self.driftAt + (self.drift.error ? 2 : 1)); }
  else if (step) {
    const to = Math.max(0, Math.min(lanes.length - 1, lanes.indexOf(self.lane) + step));
    self.laneScroll.scroll_to_item(to);
    chooseLane(self, cx, lanes[to]);
  } else if (k === "left" || k === "right") moveTo(self, cx, entries[Math.max(0, i + (k === "left" ? 1 : -1))], entries);
  else if (k === "home" || k === "end") moveTo(self, cx, entries[k === "end" ? 0 : entries.length - 1], entries);
  else if (k === "pagedown" || k === "pageup") {
    self.line = Math.max(0, Math.min((self.detail?.lines?.length ?? 1) - 1, (self.detailKey === self.lineOf ? self.line ?? 0 : 0) + (k === "pagedown" ? 20 : -20)));
    self.lineOf = self.detailKey;
    self.diffScroll.scroll_to_item(self.line);
  } else if (k === "+" || k === "-") period(self, cx, k === "+" ? -1 : 1);
  else if (k === "=") {
    if (self.mark != null) self.mark = null;
    else if (cur) self.mark = cur.at;
    show(self, cx);
  } else if (k === "escape" && (self.drift || self.mark != null)) {
    if (self.drift) self.drift = null; else { self.mark = null; show(self, cx); }
  } else if (k === "z" && !self.drift) goBack(self, cx);
  else if (k === "shift-d") toggleDrift(self, cx);
  else if (k === "enter") {
    const o = self.drift ? items[self.driftAt] : cur;
    if (o) openIn(self, cx, refOf(o));
  } else if (k === "r" && self.error?.raw) self.showRaw = !self.showRaw;
  else return false;
  cx.stop_propagation();
  cx.notify();
  return true;
}
/** What the keys act on, for ⌘K. */
export function subject(self) {
  const o = self.drift ? self.drift.items?.[self.driftAt] : current(self);
  return o ? { ctx: ctx(), res: o.res, kind: o.kind, ns: o.ns ?? "", name: o.name } : null;
}
/** The change chosen, in full: its lines cut the summary. */
export const about = (self) => { const e = self.drift ? null : current(self); return e ? [`${e.kind} ${e.ns ? `${e.ns}/` : ""}${e.name}`, e.summary, [whenText(e), byText(e)].filter(Boolean).join(" · ")] : [subject(self)?.name]; };
export const keys = (self) => hints(self).map(([glyph, label, why]) => ({ glyph, label, why }));

/** The application and the change chosen stay in view. */
export function resized(self) {
  const entries = entriesOf(self), i = entries.indexOf(current(self, entries));
  self.laneScroll.scroll_to_item(Math.max(0, ["", ...lanesOf(self).map((l) => l.id)].indexOf(self.lane)));
  if (i >= 0) self.listScroll.scroll_to_item(i);
}
/** What `space` enlarges. */
export const sections = (self) => (!dataOf(self) || self.drift ? [] : [...(entriesOf(self).length ? [["change", "Change"], ["list", "Changes"]] : []), ["lanes", "Applications"]]);

// ---- drawing -----------------------------------------------------------------------------------

// yellow is what broke, green a deployment, white a change made by hand; the rest stays in the background
const toneColor = (t, tone) => ({ warn: YELLOW, person: t.foreground, sync: GREEN }[tone] ?? t.dim);
const toneOpacity = (tone) => (tone === "change" ? 0.5 : 1);
const GAP_OPACITY = 0.35;

function header(self, t, d) {
  const rec = !d ? null : d.record === "off" ? ["recording off", t.dim] : d.recording ? ["● recording", GREEN] : ["● not recording yet", YELLOW];
  return h_flex().id("his-head").h(48).flex_none().px(20).gap(12).items_center().border_b_1().border_color(t.border)
    .child(div().text_size(SIZE.head).font_semibold().child("Timeline"))
    .child(div().text_color(t.muted).child(`last ${periodText(self.hours)}`))
    .child(div().flex_1())
    .when(Boolean(d?.rebuilding), (el) => el.child(div().text_size(SIZE.small).text_color(t.dim).child("reading Argo CD and git…")))
    .when(Boolean(rec), (el) => el.child(div().id("his-rec").text_size(SIZE.small).text_color(rec[1]).tooltip([recordText(d), kindsText(d.kinds)].filter(Boolean).join("\n\n")).child(rec[0])));
}

/** A lane's track: shaded where nobody recorded, a mark per slice with a change, the cursor and the mark. */
function track(t, d, marks, at, mark) {
  const line = (x, color, w) => div().absolute().top(0).h_full().left(`${place(x, d.from, d.to)}%`).w(w).bg(color);
  return div().relative().flex_1().h_full().overflow_hidden()
    .children(gaps(d.ranges, d.from, d.to).map(([a, b]) => div().absolute().top(0).h_full().left(`${place(a, d.from, d.to)}%`)
      .w(`${Math.max(0.2, place(b, d.from, d.to) - place(a, d.from, d.to))}%`).bg(t.border).opacity(GAP_OPACITY)))
    .children(marks.map(([b, n, tone]) => div().absolute().top(n > 5 ? 4 : 7).h(n > 5 ? 18 : 12).left(`${(b / d.buckets) * 100}%`).w(4).rounded(2).bg(toneColor(t, tone)).opacity(toneOpacity(tone))))
    .when(mark != null && mark >= d.from, (el) => el.child(line(mark, PEACH, 2)))
    .when(at != null, (el) => el.child(line(at, MAUVE, 1)));
}

function lanes(self, t, d, cur) {
  const at = cur?.at ?? self.at;
  const row = (id, name, n, marks) => {
    const on = id === self.lane;
    return h_flex().id(`lane-${id || "all"}`).h(26).flex_none().px(12).items_center().rounded(6).cursor_pointer()
      .when(on, (el) => el.bg(t.selected)).when(!on, (el) => el.hover((s) => s.bg(t.hover)))
      .on_click((_e, cx) => { chooseLane(self, cx, id); self.handle?.focus(); cx.notify(); })
      .child(div().w(LABEL_W).flex_none().pr(8).truncate().text_color(on ? t.foreground : t.muted).when(on, (el) => el.font_semibold()).child(name))
      .child(track(t, d, marks, at, self.mark))
      .child(div().w(44).flex_none().flex().justify_end().text_size(SIZE.small).text_color(t.dim).child(String(n)));
  };
  const all = d.lanes, ticks = [0, 0.2, 0.4, 0.6, 0.8];
  const legend = (tone, text) => h_flex().gap(5).items_center().child(div().w(4).h(10).rounded(2).bg(toneColor(t, tone)).opacity(toneOpacity(tone))).child(text);
  return v_flex().size_full()
    .child(h_flex().h(30).flex_none().px(20).gap(16).items_center().text_size(SIZE.small).text_color(t.dim)
      .child(legend("warn", "failure")).child(legend("person", "by hand")).child(legend("sync", "deployment")).child(legend("change", "other"))
      .child(h_flex().gap(5).items_center().child(div().w(14).h(10).bg(t.border).opacity(GAP_OPACITY)).child("not recorded: rebuilt afterwards")))
    .child(h_flex().h(18).flex_none().px(20).text_size(SIZE.micro).text_color(t.dim).child(div().w(LABEL_W).flex_none())
      .child(div().relative().flex_1().h_full().children(ticks.map((f) => div().absolute().left(`${f * 100}%`).child(timeText(d.from + f * (d.to - d.from)))))).child(div().w(44).flex_none()))
    .child(v_flex().id("his-lanes").flex_1().min_h(0).px(8).pb(6).overflow_y_scrollbar().track_scroll(self.laneScroll)
      .child(row("", "All", all.reduce((n, l) => n + l.n, 0), sumMarks(all)))
      .children(all.slice(0, LANES_MAX).map((l) => row(l.id, l.name, l.n, l.marks)))
      .when(all.length > LANES_MAX, (el) => el.child(div().px(8).text_color(YELLOW).child(`… ${all.length - LANES_MAX} more: choose a namespace`))));
}

function entryRow(self, t, e, on) {
  return v_flex().id(`his-${e.id}`).flex_none().px(12).py(6).gap(2).rounded(6).cursor_pointer()
    .when(on, (el) => el.bg(t.selected)).when(!on, (el) => el.hover((s) => s.bg(t.hover)))
    .tooltip(`${e.kind} ${e.ns ? `${e.ns}/` : ""}${e.name}\n${e.summary}`)
    .on_click((_e, cx) => { moveTo(self, cx, e); self.handle?.focus(); cx.notify(); })
    .child(h_flex().gap(8).items_center()
      .child(div().w(4).h(10).flex_none().rounded(2).bg(toneColor(t, e.tone)).opacity(toneOpacity(e.tone)))
      .child(div().flex_none().text_size(SIZE.small).text_color(e.after ? YELLOW : t.dim).child(whenText(e)))
      .child(div().flex_none().max_w(200).truncate().when(on, (el) => el.font_semibold()).child(e.name))
      .child(div().flex_1().min_w(0).truncate().text_size(SIZE.small).text_color(t.dim).child(e.kind))
      .when(e.what === "event" && e.n > 1, (el) => el.child(div().flex_none().text_size(SIZE.small).text_color(t.dim).child(`×${e.n}`))))
    .child(div().pl(12).truncate().text_size(SIZE.small).text_color(t.muted).child(e.summary));
}

const LINE = { get add() { return GREEN; }, get del() { return RED; }, get at() { return MAUVE; } };

function detail(self, t, d, e) {
  if (!e) return div().id("his-want").flex_1().p(20).text_color(t.muted).child(!self.want ? "" : self.want.error ? `History not read: ${self.want.error}` : self.want.missing ? "The change asked for isn't in the history read here." : "looking for the change…");
  const x = self.detail, comparing = self.mark != null;
  const compared = comparing && x?.objects && e.at !== self.mark ? comparedText(x) : null;
  const lines = x?.lines ?? [];
  const title = comparing ? `From ${timeText(Math.min(self.mark, e.at))} to ${timeText(Math.max(self.mark, e.at))}` : `${e.kind} ${e.name}`;
  const sub = comparing ? (e.at === self.mark ? "← → to the time to compare with" : `Everything that differs${self.lane ? "" : ", in all applications"}`)
    : [whenText(e), byText(e), e.rebuilt ? "rebuilt afterwards" : inGap(d.ranges, d.from, d.to, e.at) ? "made while not recording" : null].filter(Boolean).join(" · ");
  const note = (text, color = t.dim) => div().flex_none().text_size(SIZE.small).text_color(color).child(text);
  return v_flex().id("his-detail").size_full().min_w(0)
    .child(v_flex().flex_none().px(20).pt(16).pb(4).gap(6)
      .child(div().text_size(SIZE.title).font_semibold().truncate().child(title))
      .child(note(sub, t.muted))
      .when(!comparing, (el) => el.child(div().text_color(e.tone === "warn" ? YELLOW : t.foreground).line_height(1.5).child(e.summary)))
      .when(Boolean(compared), (el) => el.child(note(compared.note, x.sure_from && x.sure_to ? t.dim : YELLOW))))
    .child(v_flex().id("his-diff").flex_1().min_h(0).px(20).py(12).overflow_y_scrollbar().track_scroll(self.diffScroll)
      .when(!x, (el) => el.child(note("loading…")))
      .when(Boolean(x?.error), (el) => el.child(note(x.error, RED)))
      .children((x?.commits ?? []).map((c) => h_flex().flex_none().gap(8)
        .child(div().flex_none().text_color(MAUVE).child(c.sha.slice(0, 7))).child(div().flex_1().min_w(0).child(c.subject)).child(note(`${c.author} · ${timeText(c.at)}`))))
      .children(lines.slice(0, LINES_MAX).map((l) => div().flex_none().font_family(mono()).text_size(SIZE.small).when(l.tone === "head", (el) => el.font_semibold().text_color(t.foreground))
        .when(l.tone !== "head", (el) => el.text_color(LINE[l.tone] ?? t.muted)).child(l.text || " ")))
      .when(lines.length > LINES_MAX, (el) => el.child(note(`… ${lines.length - LINES_MAX} more lines, not shown`, YELLOW)))
      .when(Boolean(compared?.none) && !lines.length, (el) => el.child(note(compared.none))));
}

function driftList(self, t) {
  const { items, error, argo } = self.drift;
  const line = (text, color = t.dim) => div().p(14).text_color(color).child(text);
  return v_flex().id("his-drift").size_full().p(8).gap(2).overflow_y_scrollbar().track_scroll(self.driftScroll)
    .child(div().px(8).pb(6).font_semibold().child("Differences from git"))
    .when(Boolean(error), (el) => el.child(line(error, RED)))
    .when(!items, (el) => el.child(line("loading…")))
    .when(items?.length === 0 && !error, (el) => el.child(line(argo === false ? "No readable Argo CD on this cluster: nothing to compare with the repository." : "No known difference, neither from Argo CD nor among the objects recorded.")))
    .children((items ?? []).map((d, i) => h_flex().id(`drift-${i}`).flex_none().min_h(26).px(8).gap(10).items_center().rounded(4).cursor_pointer()
      .when(i === self.driftAt, (el) => el.bg(t.selected)).when(i !== self.driftAt, (el) => el.hover((s) => s.bg(t.hover)))
      .on_click((_e, cx) => { self.driftAt = i; self.handle?.focus(); cx.notify(); })
      .child(div().w(160).flex_none().truncate().text_color(t.muted).child(d.app_name))
      .child(div().w(130).flex_none().truncate().text_size(SIZE.small).text_color(t.dim).child(d.kind))
      .child(div().flex_none().max_w(240).truncate().child(d.name))
      .child(div().flex_1().min_w(0).truncate().text_size(SIZE.small).text_color(YELLOW).child(driftText(d)))));
}

function body(self, t, d, entries, cur) {
  if (!ctx()) return v_flex().p(20).text_color(t.dim).child("No context selected: choose a cluster on the left.");
  if (self.error) {
    return v_flex().id("his-error").p(20).gap(8)
      .child(h_flex().gap(8).items_center().text_color(RED).child("●").child(div().child(self.error.message)))
      .when(Boolean(self.error.raw), (el) => el.child(h_flex().gap(6).items_center().text_size(SIZE.small).text_color(t.dim)
        .child(keyCap(t, "r")).child(self.showRaw ? "hide details" : "show details")))
      .when(Boolean(self.error.raw) && self.showRaw, (el) => el.child(div().text_size(SIZE.small).text_color(t.muted).child(self.error.raw)));
  }
  if (!d) return v_flex().p(20).text_color(t.dim).child("loading…");
  if (self.drift) return driftList(self, t);
  const none = d.lane !== self.lane ? "loading…" : `No known change in the last ${periodText(self.hours)}: - widens the period.`;
  return v_flex().size_full().min_h(0)
    .child(split(self, t, { id: "lanes", axis: "y", room: 700, at: 0.42, min: [100, 120] }, { ids: ["lanes"], el: () => lanes(self, t, d, cur) },
      !entries.length ? { ids: ["none"], el: () => div().p(20).text_color(t.dim).child(none) }
        : { ids: ["change", "list"], el: () => split(self, t, { id: "list", axis: "x", room: 1100, at: 0.4, min: [220, 260] },
          { ids: ["list"], el: () => v_flex().id("his-list").size_full().p(8).gap(2).overflow_y_scrollbar().track_scroll(self.listScroll).children(entries.map((e) => entryRow(self, t, e, e === cur))) },
          { ids: ["change"], el: () => detail(self, t, d, cur) }) }));
}

/** The keys that do something now: [key cap, label, why not]. */
export function hints(self) {
  if (self.drift) return [["↑↓", "choose"], ["↵", "open"], ["D", "back to the changes"]];
  if (self.mark != null) return [["← →", "the other time"], ["↑↓", "application"], ["=", "leave the comparison"]];
  return [["↑↓", "application"], ["← →", "before / after"], ["z", "go back to before", whyNot(self)], ["=", "compare from here"], ["↵", "open"], ["D", "differences from git"], ["- +", "period"]];
}

function footer(self, t, d) {
  const flash = self.flash;
  return v_flex().flex_none().border_t_1().border_color(t.border)
    .children((d?.notes ?? []).slice(0, 3).map((n, i) => div().id(`his-note-${i}`).px(20).pt(4).truncate().text_size(SIZE.small).text_color(YELLOW).tooltip(n).child(n)))
    .when(Boolean(flash), (el) => el.child(div().id("his-flash").px(20).pt(4).text_size(SIZE.small).text_color(flash.tone === "bad" ? RED : YELLOW).child(flash.text)))
    .child(h_flex().id("his-hints").h(38).py(5).px(20).gap_x(16).gap_y(12).flex_wrap().text_size(SIZE.small).overflow_hidden()
      .children(hintEl(self, t))
      .children(hints(self).map(([glyph, label, off]) => h_flex().id(`his-hint-${glyph}`).h(28).gap(5).items_center().flex_none()
        .when(Boolean(off), (el) => el.tooltip(off))
        .child(keyCap(t, glyph, !off)).child(div().text_color(off ? t.dim : t.muted).child(label)))));
}

export function render(self) {
  const t = theme(), d = dataOf(self), entries = entriesOf(self), cur = current(self, entries);
  return v_flex().id("k-history").size_full().bg(t.background).text_size(SIZE.body).text_color(t.foreground)
    .child(header(self, t, d))
    .child(v_flex().flex_1().min_h(0).overflow_hidden().child(body(self, t, d, entries, cur)))
    .child(footer(self, t, d));
}
