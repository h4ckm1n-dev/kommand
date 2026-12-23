// The options of a tool's action (views/tool.js), before its confirmation. props {view: "choose", tool, action, target, strict, prod}.
// j k go through the switches and the lists, x ticks, a takes all or none of a long list, ↵ goes on. Nothing is sent from here.
import { div } from "gpui-kit";
import { v_flex, h_flex, ScrollHandle } from "gpui-base";
import { props, closeOverlay, openOverlay } from "herdr";
import { keyOf } from "../logic/keys.js";
import { moveTo } from "../logic/vim.js";
import { startOf, missing, sentOf } from "../logic/tool.js";
import { MAUVE, PEACH, RED, SIZE, theme, primary, keyCap, fit } from "./look.js";
import { ask } from "./tool.js";

export const chooseSpec = (p) => ({ mod: "kommand", kind: "dialog", modal: true, width: 640, height: fit(p.action.options.some((o) => o.pick) ? 560 : 340), props: { view: "choose", ...p } });

export function init(self, cx) {
  self.chosen = startOf(props()?.action ?? {}); self.at = 0; self.error = null; self.asking = false; self.scroll = ScrollHandle.new();
  cx.timer.after(0, () => self.handle?.focus());
}
export function close(self) { self.scroll?.release(); }

/** What one can tick, in order: {o: the option, item: its text, null for a switch}. */
export const rowsOf = (action) => (action.options ?? []).flatMap((o) => (o.pick ? o.items.map((item) => ({ o, item })) : [{ o, item: null }]));
const isOn = (self, { o, item }) => (item === null ? self.chosen[o.name] : o.many ? self.chosen[o.name].includes(item) : self.chosen[o.name] === item);

export function tickRow(self, row) {
  const { o, item } = row, was = self.chosen[o.name];
  self.chosen[o.name] = item === null ? !was : !o.many ? item : was.includes(item) ? was.filter((x) => x !== item) : o.items.filter((x) => x === item || was.includes(x));
  self.error = null;
}
function next(self, cx) {
  const p = props(), why = missing(p.action, self.chosen);
  if (why) { self.error = why; return; }
  if (self.asking) return;
  self.asking = true;
  cx.spawn(async (cx) => {
    const r = await ask(p, sentOf(p.action, self.chosen));
    self.asking = false;
    if (r.ok) { closeOverlay(p.overlay); openOverlay(r.spec); } else self.error = [r.message, r.raw].filter(Boolean).join("\n");
    cx.notify();
  });
}

export function onKey(self, e, cx) {
  const k = keyOf(e), { action } = props(), rows = rowsOf(action), row = rows[self.at], to = moveTo(k, self.at, rows.length);
  if (to !== undefined) { self.at = to; self.scroll?.scroll_to_item(self.lines?.[to] ?? 0); }
  else if (k === "x" || k === "space") { if (row) tickRow(self, row); }
  else if (k === "a" && row?.o.many) self.chosen[row.o.name] = self.chosen[row.o.name].length ? [] : [...row.o.items];
  else if (k === "enter") { if (!e.is_held) { if (row?.item && !row.o.many && !self.chosen[row.o.name]) tickRow(self, row); next(self, cx); } }
  else return false;
  cx.stop_propagation(); cx.notify();
  return true;
}
export const keys = () => [{ glyph: "x", label: "tick, or untick" }, { glyph: "a", label: "all of the list, or none" }, { glyph: "↵", label: "go on" }];

export function render(self) {
  const t = theme(), p = props(), { action, target } = p, rows = rowsOf(action), els = [];
  self.lines = [];
  let last = null;
  for (const [i, r] of rows.entries()) {
    if (r.item !== null && r.o !== last) els.push(h_flex().flex_none().pt(10).pb(2).gap(8).child(div().text_color(t.muted).child(r.o.label)).when(r.o.many, (el) => el.child(div().text_color(t.dim).child(`${self.chosen[r.o.name].length} of ${r.o.items.length}`))));
    last = r.o;
    const on = isOn(self, r);
    self.lines.push(els.length);
    els.push(h_flex().id(`ch-${i}`).h(28).flex_none().px(8).gap(10).items_center().rounded(6).cursor_pointer().when(i === self.at, (el) => el.bg(t.selected)).when(i !== self.at, (el) => el.hover((s) => s.bg(t.hover)))
      .on_click((_e, cx) => { self.at = i; tickRow(self, r); self.handle?.focus(); cx.notify(); })
      .child(div().w(14).flex_none().text_color(on ? MAUVE : t.dim).child(r.item !== null && !r.o.many ? (on ? "●" : "○") : on ? "☑" : "☐"))
      .child(div().id(`ch-t-${i}`).flex_1().min_w(0).truncate().tooltip(r.item ?? r.o.label).child(r.item ?? r.o.label)));
  }
  return v_flex().id("k-choose").size_full().p(20).gap(12).bg(t.popover).text_size(SIZE.body).text_color(t.foreground)
    .child(div().flex_none().pr(30).truncate().text_size(SIZE.title).font_semibold().child(`${action.name}: ${target.kind} ${target.name}`))
    .child(h_flex().flex_none().gap(8).text_color(t.muted).child(div().text_color(p.prod ? PEACH : t.muted).child(`${target.ctx}${p.prod ? " · prod" : ""}`)).when(Boolean(target.ns), (el) => el.child(`· ${target.ns}`)))
    .child(div().flex_none().text_color(t.muted).child(action.does))
    .child(v_flex().id("ch-list").flex_1().min_h(0).overflow_y_scrollbar().track_scroll(self.scroll).children(els))
    .when(Boolean(self.error), (el) => el.child(div().flex_none().text_color(RED).child(self.error)))
    .child(h_flex().flex_none().gap(12).items_center().child(keyCap(t, "x")).child(div().text_size(SIZE.small).text_color(t.dim).child("tick")).child(div().flex_1())
      .child(primary("ch-next", self.asking ? "Checking…" : "Continue", "↵", (_e, cx) => { next(self, cx); cx.notify(); })));
}
