// A text kommandd gives (props {view: "text", title, ctx, prod, path, query, diff, reveal, copy, empty}), read-only: a
// Helm manifest, values or diff, an Argo CD app's differences. `diff`: coloured lines. `reveal`: kommandd
// masks the values, `x` shows them and hides them again. `copy`: a text to take away, `c` copies all of it and says so. `r` the raw error, `/` searches (views/reader.js).
import { div } from "gpui-kit";
import { v_flex, h_flex, EditorState } from "gpui-base";
import { props, checking } from "herdr";
import { call, DOWN } from "../api.js";
import { keyOf } from "../logic/keys.js";
import { diffLines } from "../logic/ops.js";
import * as reader from "./reader.js";
import { area, scrollKey, toTop } from "./frame.js";
import { MAUVE, PEACH, RED, YELLOW, GREEN, SIZE, theme, keyCap, mono } from "./look.js";
import { waitPage } from "./emblem.js";

export const textSpec = (p) => ({ mod: "kommand", kind: "dialog", width: 0.86, height: 0.86, props: { view: "text", ...p } });
export const MAX_LINES = 2000; // drawn: a longer diff says how much is not shown
const TONE = { get add() { return GREEN; }, get del() { return RED; }, get at() { return MAUVE; }, get warn() { return YELLOW; } };

export const pathOf = (p, reveal) => `${p.path}?${new URLSearchParams({ ctx: p.ctx ?? "", ...p.query, ...(reveal && { reveal: "true" }) })}`;

/** Coloured lines of a diff, or a line saying how many are left out. */
export function diffEls(t, lines) {
  const els = lines.slice(0, MAX_LINES).map((l) => div().flex_none().text_color(TONE[l.tone] ?? t.muted).when(l.tone === "head", (el) => el.pt(8).text_color(t.foreground).font_semibold()).child(l.text || " "));
  if (lines.length > MAX_LINES) els.push(div().flex_none().text_color(YELLOW).child(`… ${lines.length - MAX_LINES} more lines, not shown`));
  return els;
}

export function init(self, cx) {
  self.revealed = false; self.showRaw = false; self.closed = false; self.warnings = [];
  reader.init(self, () => self.editor, { plain: Boolean(props()?.copy) });
  if (checking()) return;
  cx.timer.after(0, () => self.handle?.focus());
  load(self, cx);
}

export function close(self) { self.closed = true; self.editor?.release(); reader.close(self); }

export function load(self, cx) {
  const p = props() ?? {}, mine = self.asked = {};
  self.editor?.release();
  self.editor = null; self.lines = null; self.error = null; self.copied = false;
  reader.forget(self); toTop(self);
  cx.spawn(async (cx) => {
    const r = await call("GET", pathOf(p, self.revealed));
    if (self.closed || self.asked !== mine) return; // hidden again, or gone, meanwhile
    const text = r.data?.text;
    if (!r.ok || typeof text !== "string") self.error = { message: r.message ?? (r.ok ? "Unexpected answer from kommandd" : DOWN), raw: r.raw };
    else {
      self.warnings = Array.isArray(r.data.warnings) ? r.data.warnings : [];
      if (p.diff || !text.trim()) self.lines = text.trim() ? diffLines(text) : [];
      else self.editor = EditorState.new({ value: text, readonly: true });
    }
    cx.notify();
  });
}

export function onKey(self, e, cx) {
  const p = props() ?? {}, k = keyOf(e);
  if (self.typing) return false;
  if (k === "c" && p.copy && self.editor && self.reader.anchor === null) copyAll(self, cx);
  else if (k === "x" && p.reveal) { self.revealed = !self.revealed; load(self, cx); }
  else if (k === "r" && self.error?.raw) self.showRaw = !self.showRaw;
  else if (!reader.onKey(self, e, cx) && !scrollKey(self, k, cx)) return false;
  cx.stop_propagation();
  cx.notify();
  return true;
}
function copyAll(self, cx) { cx.write_to_clipboard(self.editor.value()); self.copied = true; }
export const reading = true;
export const keys = (self) => [props()?.copy && self.editor && { glyph: "c", label: "copy it all, or the lines taken" }, props()?.reveal && { glyph: "x", label: "show or hide values" }, self.error?.raw && { glyph: "r", label: "error details" }, ...(self.editor ? reader.keys(self).filter((h) => h.glyph !== "c" || !props()?.copy) : [])].filter(Boolean);

export function render(self) {
  const t = theme(), p = props() ?? {};
  const cap = (text) => keyCap(t, text);
  const body = self.error
    ? area(self, "tx-error", v_flex().p(20).gap(8)
      .child(div().text_color(RED).child(self.error.message))
      .when(Boolean(self.error.raw), (el) => el.child(h_flex().gap(6).items_center().text_size(SIZE.small).text_color(t.dim).child(cap("r")).child(self.showRaw ? "hide details" : "show details")))
      .when(Boolean(self.error.raw) && self.showRaw, (el) => el.child(div().text_size(SIZE.small).text_color(t.muted).child(self.error.raw))))
    : self.editor ? reader.render(self, t, self.editor)
      : self.lines?.length ? area(self, "tx-lines", v_flex().px(20).py(14).font_family(mono()).line_height(1.5).children(diffEls(t, self.lines)))
        : self.lines ? div().p(20).text_color(t.dim).child(p.empty ?? "Nothing to show.") : waitPage(t);
  return v_flex().id("k-text").size_full().bg(t.popover).text_size(SIZE.body).text_color(t.foreground)
    .child(h_flex().h(52).flex_none().pl(20).pr(48).gap(10).items_center().border_b_1().border_color(t.border)
      .child(div().id("tx-title").min_w(0).truncate().text_size(SIZE.title).font_semibold().tooltip(p.title ?? "").child(p.title ?? ""))
      .child(div().flex_none().text_size(SIZE.small).text_color(p.prod ? PEACH : t.muted).child(p.ctx ?? ""))
      .child(div().flex_1())
      .when(Boolean(p.reveal), (el) => el.child(h_flex().id("tx-reveal").h(28).px(10).gap(8).items_center().rounded(6).cursor_pointer()
        .hover((s) => s.bg(t.hover)).on_click((_e, cx) => { self.revealed = !self.revealed; load(self, cx); cx.notify(); })
        .child(cap("x")).child(div().text_color(self.revealed ? PEACH : t.muted).child(self.revealed ? "hide values" : "reveal values"))))
      .when(Boolean(p.copy && self.editor), (el) => el.child(h_flex().id("tx-copy").h(28).px(10).gap(8).items_center().rounded(6).cursor_pointer()
        .hover((s) => s.bg(t.hover)).on_click((_e, cx) => { copyAll(self, cx); self.handle?.focus(); cx.notify(); })
        .child(cap("c")).child(div().text_color(self.copied ? GREEN : t.foreground).child(self.copied ? p.copy : "copy it all"))))
      .child(div().flex_none().text_size(SIZE.small).text_color(t.dim).child("? keys")))
    .children(self.warnings.map((w, i) => div().id(`tx-warn-${i}`).flex_none().px(20).pt(6).text_color(YELLOW).child(w)))
    .child(v_flex().flex_1().min_h(0).overflow_hidden().child(body));
}
