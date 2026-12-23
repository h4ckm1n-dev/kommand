// Text only read (YAML, describe, history; the edited YAML once its field is left): Vim's moves, line by line, `/` to
// search, n and N to the next match, V takes lines, c copies them. We draw it in colours (logic/yamlpaint.js); its
// editor only holds it, and shows in its place while one types (`type`).
import { div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, Editor, v_virtual_list, VirtualListScrollHandle, Scrollbar } from "gpui-base";
import { settings } from "herdr";
import { keyOf } from "../logic/keys.js";
import { moveTo, matchesOf } from "../logic/vim.js";
import { paint, wrap, prose, wrapWords, marked } from "../logic/yamlpaint.js";
import { MAUVE, YELLOW, SIZE, mono, codeInk } from "./look.js";
import { field, leaveField } from "./frame.js";

const LINE_H = 21, CHAR_W = 0.6 * SIZE.body, GUTTER = 48; // the text is in mono()

/** `edits`: a click on a line types there. `plain`: a text to read, not YAML. */
export function init(self, editorOf, { edits = false, plain = false } = {}) {
  self.reader = { editorOf, edits, plain, hunt: null, open: false, at: 0, rows: 24, cols: 100, anchor: null, unfolded: new Set(), scroll: VirtualListScrollHandle.new() };
  const input = self.reader.input = field(self, InputState.new({ placeholder: "search…" }));
  input.on("change", (_e, cx) => { hunt(self, input.value()); cx.notify(); });
  input.on("submit", (_e, cx) => { leaveField(self); cx.notify(); });
}
export const close = (self) => self.reader?.input.release();
/** Another text: what was searched is not in it. */
export const forget = (self) => { if (self.reader) { if (self.typing && self.typing === self.reader.input) leaveField(self); Object.assign(self.reader, { hunt: null, open: false, at: 0, anchor: null, unfolded: new Set(), drawn: null, copied: 0 }); } };

/** The line of offset `at`, from 0; the lines' bounds. */
const linesOf = (all) => { let from = 0; return all.split("\n").map((l) => { const r = [from, from + l.length]; from += l.length + 1; return r; }); };
const lineAt = (lines, at) => { const i = lines.findIndex(([, end]) => at <= end); return i < 0 ? lines.length - 1 : i; };
function goTo(r, ed, [start, end]) {
  ed.set_selected_range({ start, end });
  r.at = lineAt(linesOf(ed.value()), start);
  if (drawnOf(r, ed.value()).rows.some((x) => x.line === r.at && x.more && start >= x.from + x.cut)) unfold(r, r.at); // a match in what is folded
  const row = drawnOf(r, ed.value()).rows.findIndex((x) => x.line === r.at && start < x.from + x.cut);
  r.scroll.scroll_to_item(row < 0 ? drawnOf(r, ed.value()).rows.findLastIndex((x) => x.line === r.at) : row, "center");
}

const LONG = 4; // rows: a longer line (the object kubectl keeps in an annotation) shows its first one
function unfold(r, line) { if (!r.unfolded.delete(line)) r.unfolded.add(line); r.drawn = null; }
/** The rows of a painted text: its lines, the long ones over several rows. Made once for a text and a width. */
function drawnOf(r, text) {
  if (r.drawn?.text === text && r.drawn.cols === r.cols) return r.drawn;
  const lines = linesOf(text), rows = [];
  (r.plain ? prose : paint)(text).forEach((pieces, line) => {
    let from = lines[line][0];
    const all = (r.plain ? wrapWords : wrap)(pieces, r.cols), more = !r.plain && all.length > LONG && !r.unfolded.has(line) ? all.length - 1 : 0;
    (more ? all.slice(0, 1) : all).forEach((cut, part) => { const n = cut.reduce((all, [, s]) => all + s.length, 0); rows.push({ line, part, from, cut: n, pieces: cut, more, long: all.length > LONG }); from += n; });
  });
  return (r.drawn = { text, cols: r.cols, rows, indents: lines.map(([a, b]) => /^ */.exec(text.slice(a, b))[0].length) });
}
/** The lines taken: from `V` to where one is, else that line alone. */
const taken = (r) => (r.anchor === null ? [r.at, r.at] : [Math.min(r.anchor, r.at), Math.max(r.anchor, r.at)]);

/** The keyboard to the editor, its cursor at `at`, else where one is: never a selection, the first key would replace it. */
export function type(self, at = null) {
  const r = self.reader, ed = r.editorOf();
  if (!ed) return;
  const start = at ?? ed.selected_range().start;
  ed.set_selected_range({ start, end: start });
  r.anchor = null; self.typing = ed; // at once: the editor must be drawn to keep the keyboard
  ed.focus();
}

/** Searches `text` from where one is. */
export function hunt(self, text) {
  const r = self.reader, ed = r.editorOf();
  if (!text || !ed) { r.hunt = null; return; }
  const from = ed.selected_range().start, list = matchesOf(ed.value(), text), i = list.findIndex(([s]) => s >= from);
  r.hunt = { text, list, i: i < 0 ? 0 : i };
  if (list.length) goTo(r, ed, list[r.hunt.i]);
}

/** Moves and search; false when `e` is none of them. `n` belongs to the view until something is searched. */
export function onKey(self, e, cx) {
  const r = self.reader, ed = r?.editorOf(), k = keyOf(e), h = r?.hunt;
  if (!ed) return false;
  if (k === "/") { r.open = true; r.input.focus(); return true; }
  if (k === "escape" && r.open) { r.open = false; r.hunt = null; r.input.set_value(""); return true; }
  if (h && (k === "n" || k === "shift-n")) {
    if (h.list.length) { h.i = (h.i + (k === "n" ? 1 : h.list.length - 1)) % h.list.length; goTo(r, ed, h.list[h.i]); }
    return true;
  }
  if (k === "enter" && drawnOf(r, ed.value()).rows.some((x) => x.line === r.at && x.long)) { unfold(r, r.at); return true; }
  if (k === "shift-v") { r.anchor = r.anchor === null ? r.at : null; return true; }
  if (k === "escape" && r.anchor !== null) { r.anchor = null; return true; }
  if (k === "c") {
    const [a, b] = taken(r);
    cx.write_to_clipboard(ed.value().split("\n").slice(a, b + 1).join("\n"));
    r.anchor = null; r.copied = b - a + 1;
    return true;
  }
  r.copied = 0;
  const lines = linesOf(ed.value()), at = lineAt(lines, ed.selected_range().start), half = Math.max(1, Math.floor(r.rows / 2));
  const to = k === "halfdown" ? Math.min(lines.length - 1, at + half) : k === "halfup" ? Math.max(0, at - half) : moveTo(k, at, lines.length, Math.max(1, r.rows - 2));
  if (to === undefined) return false;
  goTo(r, ed, lines[to]);
  return true;
}

export const keys = (self) => [{ glyph: "c", label: "copy the line, or the lines taken" }, { glyph: "V", label: "take several lines" }, { glyph: "↵", label: "unfold or fold a very long line" }, { glyph: "/", label: "search in the text" }, { glyph: "n N", label: self.reader?.hunt ? "next, previous match" : "next, previous match (after a search)" }];

/** One row of a painted text; no handler in it, a virtual list refuses them. */
function rowEl(t, ink, r, row, wide) {
  const [a, b] = taken(r), on = row.line >= a && row.line <= b, h = r.hunt, end = row.from + row.cut;
  const near = h?.list.length ? h.list.filter(([x, y]) => x < end && y > row.from) : [];
  return h_flex().id(`rd-${row.line}-${row.part}`).relative().h(LINE_H).w_full().overflow_hidden().whitespace_nowrap().when(on, (el) => el.bg(t.selected))
    .children(row.part ? [] : Array.from({ length: Math.min(12, Math.floor((wide - 1) / 2)) }, (_, i) => div().absolute().top(0).left(GUTTER + (i + 1) * 2 * CHAR_W).w(1).h_full().bg(t.border)))
    .child(div().w(GUTTER - 14).mr(14).flex_none().flex().justify_end().text_size(SIZE.small).text_color(on ? t.foreground : t.dim).child(row.part ? "" : String(row.line + 1)))
    .children(marked(row.pieces, row.from, near, h?.list[h.i]).map(([kind, s, hit]) => div().flex_none().text_color(ink[kind]).when(Boolean(hit), (el) => el.bg(`${YELLOW}${hit === 2 ? "66" : "2b"}`)).child(s)))
    .when(row.more > 0, (el) => el.child(div().absolute().right(20).top(2).h(LINE_H - 4).px(8).rounded(4).bg(t.popover).text_size(SIZE.small).text_color(MAUVE).child(`↵ ${row.more} more rows`)));
}

function painted(self, t, r, text) {
  const { rows, indents } = drawnOf(r, text), ink = codeInk();
  return div().relative().size_full()
    .child(v_virtual_list("rd-rows", rows.length, LINE_H, (i) => (rows[i] ? `${rows[i].line}:${rows[i].part}` : String(i)), (range) => rows.slice(range.start, range.end).map((x) => rowEl(t, ink, r, x, indents[x.line])))
      .size_full().track_scroll(r.scroll)
      .on_item_click((key, cx) => { const row = rows.find((x) => `${x.line}:${x.part}` === key); r.at = Number.parseInt(key, 10); r.copied = 0; const [start, end] = linesOf(text)[r.at]; r.editorOf()?.set_selected_range({ start, end });
        if (row && row.more) unfold(r, r.at); if (r.edits && !row?.more) type(self, end); else self.handle?.focus(); cx.notify(); }))
    .child(Scrollbar.vertical("rd-rows").absolute().inset_0());
}

/** The text, and what is searched under it. */
export function render(self, t, editor) {
  const r = self.reader ?? {}, h = r.hunt, all = r.open || r.at ? editor.value().split("\n") : [];
  const found = !h ? "" : h.list.length ? `${h.i + 1} / ${h.list.length}: ${all[r.at]?.trim() ?? ""}` : "not found";
  return v_flex().flex_1().min_h(0)
    .child(v_flex().id("rd-text").font_family(mono()).flex_1().min_h(0).text_size(SIZE.body).on_size_change((s, cx) => {
      const zoom = settings()?.zoom || 1, cols = Math.max(20, Math.floor((s.width / zoom - GUTTER - 20) / CHAR_W));
      r.rows = Math.max(4, Math.floor(s.height / zoom / LINE_H));
      if (cols !== r.cols) { r.cols = cols; cx?.notify(); }
    }).child(self.typing !== editor ? painted(self, t, r, editor.value()) : Editor.new(editor).size_full()))
    .child(h_flex().id("rd-bar").h(30).flex_none().px(20).gap(10).items_center().border_t_1().border_color(self.typing && self.typing === r.input ? MAUVE : t.border).text_size(SIZE.small)
      .when(Boolean(r.open), (el) => el.child(div().flex_none().text_color(MAUVE).font_bold().child("/")).child(Input.new(r.input).w(180).flex_none().h_full().text_color(t.foreground)))
      .child(div().id("rd-found").flex_1().min_w(0).truncate().tooltip(found).text_color(h && !h.list.length ? YELLOW : t.foreground).child(found))
      .child(div().flex_none().text_color(t.dim).child(self.typing === editor ? "" : r.copied ? `${r.copied} line${r.copied > 1 ? "s" : ""} copied` : r.anchor != null ? "c copy · Esc cancel" : !r.open ? "c copy · V several lines · / search" : self.typing === r.input ? "↵ keep" : "n N next, previous · Esc finish"))
      .when(Boolean(r.at), (el) => el.child(div().flex_none().text_color(t.muted).child(`line ${r.at + 1} / ${all.length}`))));
}
