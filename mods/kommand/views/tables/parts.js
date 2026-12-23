// What the kinds' tables share: reading a whole list for its figures, and the small elements their cells and strips
// are made of.
import { div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { setShared } from "herdr";
import { call } from "../../api.js";
import { tableQuery } from "../../logic/table.js";
import { fmtOf, toneOf, sharesOf } from "../../logic/metrics.js";
import { limitBar, sparkline, TONE } from "../charts.js";
import { SIZE } from "../look.js";
import { link } from "../links.js";

const PAGE = 500; // kommandd's own maximum
/** Under the 60 s after which kommandd forgets a list nobody reads: it would have to list it all again. */
const paceOf = (total) => (total > 1000 ? 45_000 : 15_000);

/** The rows shown are the whole list: no filter, not only what is wrong, one page. */
const covers = (self) => Boolean(self.table) && !self.error && !self.q.filter && !self.q.faults && self.q.offset === 0 && self.table.complete !== false && self.table.rows.length >= self.table.total;

/**
 * self.look[name] = {value, why}: `add(value, page)` over every page of `q`'s list, from the table's own rows when they
 * are the whole list (`own`), else read apart. All or nothing: `value` is null, and `why` says so, while a page misses.
 */
export function whole(self, cx, name, q, make, add, own = true) {
  // another kind's list waits half a second: a table only passed through asks for nothing more
  const look = self.look, s = look[name] ??= { value: null, why: "still reading", next: own ? 0 : Date.now() + 500, busy: false, from: null };
  if (own && covers(self)) {
    if (s.from !== self.table) Object.assign(s, { from: self.table, value: add(make(), self.table), why: null, next: Date.now() + paceOf(self.table.total) });
    return;
  }
  if (s.busy || Date.now() < s.next) return;
  s.busy = true;
  cx.spawn(async (cx) => {
    let value = make(), why = null, total = 0, offset = 0, rev = null, again = true;
    do {
      const r = await call("GET", `/v1/table?${tableQuery({ ...q, filter: "", faults: false, sort: null, offset, limit: PAGE })}`), d = r.data;
      if (self.closed || self.look !== look) return;
      if (!r.ok || d?.error || !Array.isArray(d?.rows)) why = d?.error?.message ?? r.message ?? "unexpected answer from kommandd";
      else if (d.complete === false) why = "still reading";
      else if (offset && d.rev !== rev && again) { again = false; value = make(); offset = 0; total = 1; } // the list moved between two pages: one may have slipped through
      else { rev = d.rev; value = add(value, d); total = d.total; offset += PAGE; }
    } while (!why && offset < total);
    Object.assign(s, { busy: false, from: null, value: why ? null : value, why, next: Date.now() + (why ? 5000 : paceOf(total)) });
    cx.notify();
  });
}

/** Filters the table shown, as if typed in its field (reconcile picks it up); the same again clears it. */
export const filterBy = (self, res, filter, cx) => {
  setShared("kommand.find", { res, filter: self.q.filter === filter ? "" : filter, at: Date.now() });
  cx.notify();
};

/** The server's columns in the order and with the settings of `cols` ({name: {w, …}}), then those it doesn't name; each keeps its cell's index. */
export const arrange = (columns, cols) => {
  const order = Object.keys(cols), at = (c) => { const i = order.indexOf(c.name.toLowerCase()); return i < 0 ? order.length : i; };
  return columns.map((c, index) => ({ index, ...c })).sort((a, b) => at(a) - at(b)).map((c) => ({ ...c, ...cols[c.name.toLowerCase()] }));
};

export const GLYPH = { bad: "✕", warn: "▲", ok: "✓", done: "■", unknown: "?" };
/** A state: its glyph in its colour, its word plain when all is well. */
export const stateWord = (t, tone, text) => h_flex().gap(6).items_center().min_w(0)
  .child(div().w(12).flex_none().text_size(SIZE.micro).text_color(TONE[tone] ?? t.dim).child(GLYPH[tone]))
  .child(div().min_w(0).truncate().text_color(tone === "bad" || tone === "warn" ? TONE[tone] : t.muted).child(text));

/** CPU or memory: the figure, its share of what caps it, the bar (request: a tick), or the trend when nothing caps it; no drawing with `width` 0. `a` as kommandd sends it. */
export function usageCell(t, id, kind, a, { width = 44, request = a?.request, extra = [] } = {}) {
  if (!a) return div().text_color(t.dim).child("–");
  const cap = a.limit ?? a.allocatable, pct = a.pct_limit ?? a.pct_allocatable, color = TONE[toneOf(a, kind)], fmt = fmtOf[kind];
  const text = [...sharesOf(kind, a), ...extra].join("\n");
  return h_flex().id(id).gap(6).items_center().tooltip(text)
    .child(div().w(46).flex_none().text_color(color ?? t.foreground).child(fmt(a.now)))
    .child(div().w(34).flex_none().text_size(SIZE.small).text_color(color ?? t.muted).child(pct == null ? "" : `${pct}%`))
    .when(width > 0, (el) => el.child(cap != null ? limitBar(`${id}-b`, { used: a.now, request, limit: cap }, { width, height: 5, fmt, text, kind })
      : sparkline(`${id}-t`, a.spark, { width, height: 13, color: color ?? t.dim, fmt })));
}

/** A block of a strip: a figure or a sentence, and a line under it. */
export const block = (id, ...kids) => v_flex().id(id).flex_1().min_w(0).gap(5).justify_center().children(kids.filter(Boolean));
/** A line of a strip; `on_pick` makes it a filter. */
export function line(t, id, text, { color = t.muted, strong = false, on_pick = null, tip = null, active = false } = {}) {
  return div().id(id).min_w(0).truncate().text_color(color).text_size(strong ? SIZE.body : SIZE.small).child(text).tooltip(tip ?? (on_pick ? `${text}: filter (again: all)` : text))
    .when(strong, (el) => el.font_semibold())
    .when(Boolean(on_pick), (el) => link(el.px(4).ml(-4).rounded(4).cursor_pointer().hover((s) => s.bg(t.hover)), on_pick))
    .when(active, (el) => el.bg(t.selected));
}
export const stripBox = (t, h) => h_flex().id("res-strip").h(h).flex_none().px(20).gap(28).items_center().border_b_1().border_color(t.border);
