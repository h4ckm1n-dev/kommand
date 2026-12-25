// Edit an object's YAML (props {view: "edit", ctx, res, kind, ns, name, strict, prod}; with {proposed, base}, a text already changed (logic/language.js: image, env, limits…)
// instead of the live one, straight to its diff), in two steps:
// 1. the editor; ⌘S, or `:w` once Esc has left the field (i goes back in), sends it to kommandd as a server-side dry run (nothing changes);
// 2. the diff the cluster would make, with Argo CD's warning; ↵ applies exactly the text checked. On a strict
//    cluster the object's name is typed here first (kommandd checks it again).
// Esc goes back a step and asks twice before dropping an edit; q, ✕, ⌘W and `:q` refuse to, `:q!` does. A change made meanwhile by someone
// else comes back as a 409 with its diff: the edit stays, "Reload" starts again from the live object.
// With `restore` (a change of the Timeline), the editor starts from the live object put back as it was before
// that change, and goes straight to the diff.
import { div } from "gpui-kit";
import { v_flex, h_flex, EditorState, InputState, Input } from "gpui-base";
import { props, closeOverlay, notify, checking } from "herdr";
import { call } from "../api.js";
import { diffLines } from "../logic/ops.js";
import { visible } from "../logic/text.js";
import { pathOf } from "./detail.js";
import { keyOf } from "../logic/keys.js";
import * as reader from "./reader.js";
import { area, scrollKey, field, toTop, waitFirst } from "./frame.js";
import { MAUVE, PEACH, RED, YELLOW, GREEN, SIZE, theme, mono, accented, yamlLook } from "./look.js";
import { waitPage } from "./emblem.js";
import { letter } from "./links.js";

export const editSpec = (p) => ({ mod: "kommand", kind: "dialog", modal: true, width: 0.86, height: 0.86, props: { view: "edit", ...p } });
export const MAX_LINES = 2000; // drawn, not applied: a bigger diff says how much is not shown

export function init(self, cx) {
  const p = props() ?? {};
  self.step = "loading"; // "loading" | "edit" | "diff"
  self.strict = Boolean(p.strict);
  self.editor = null; self.base = null; self.checked = null; self.diff = null; self.warning = null;
  self.busy = false; self.error = null; self.note = null; self.leaving = false; self.typed = "";
  self.input = field(self, InputState.new({ placeholder: p.name ?? "" }));
  reader.init(self, () => (self.step === "edit" ? self.editor : null), { edits: true });
  self.input.on("change", (_e, cx) => { self.typed = self.input.value(); cx.notify(); });
  self.input.on("submit", (_e, cx) => apply(self, cx));
  if (checking()) return;
  cx.timer.after(0, () => self.handle?.focus());
  load(self, cx);
}

export function close(self) {
  if (self.step === "diff" && self.busy) notify({ level: "warning", title: "Kommand", body: `Closed before the answer: the request may have gone through. Check the state of ${props()?.kind ?? ""} ${props()?.name ?? ""} before trying again.` });
  self.closed = true;
  self.editor?.release();
  self.input?.release();
  reader.close(self);
}

function focusStep(self) {
  if (self.step === "diff" && self.strict) self.input.focus();
  else self.handle?.focus();
}
export function command(self, c) { if (c === "focus") focusStep(self); }

/** The live object into the editor (again: what was typed is dropped). */
export function load(self, cx) {
  self.step = "loading"; self.error = null; self.note = null; self.leaving = false;
  const p = props() ?? {}, proposed = !self.proposedSeen && p.proposed; // once: "Reload" starts from the live object
  self.proposedSeen = true;
  cx.spawn(async (cx) => {
    const r = proposed ? { ok: true, data: { yaml: p.base, warning: p.note } }
      : await call("GET", p.restore ? `/v1/history/restore?${new URLSearchParams({ ctx: p.ctx, id: p.restore })}` : pathOf("yaml", p));
    if (self.closed) return;
    if (r.ok && typeof r.data?.yaml === "string") {
      self.base = r.data.base ?? r.data.yaml;
      self.ofBack = r.data.warning ?? null; // of going back, or of a proposed change: shown with the diff
      self.editor?.release();
      self.typing = null; reader.forget(self);
      self.editor = field(self, EditorState.new({ ...yamlLook(), value: proposed || r.data.yaml, soft_wrap: false }));
      self.editor.on("change", (_e, cx) => { self.leaving = false; self.note = null; cx.notify(); });
      self.step = "edit";
      focusStep(self);
      if (proposed || p.restore) check(self, cx);
    } else self.error = { message: r.message ?? "Unexpected answer from kommandd", raw: r.raw ?? null };
    cx.notify();
  });
}

const body = (p, yaml, base, extra) => ({ ctx: p.ctx, res: p.res, ns: p.ns ?? "", name: p.name, yaml, base, ...extra });

/** ⌘S: the dry run; its diff is the next step. */
export function check(self, cx) {
  if (self.step !== "edit" || self.busy) return;
  const yaml = self.editor.value();
  self.error = null; self.leaving = false;
  if (yaml === self.base) { self.note = "No change."; cx.notify(); return; }
  self.busy = true; self.note = null;
  cx.notify();
  cx.spawn(async (cx) => {
    const r = await call("POST", "/v1/actions/apply", body(props() ?? {}, yaml, self.base, { dry_run: true }));
    if (self.closed) return;
    self.busy = false;
    if (!r.ok) self.error = { message: r.message, raw: r.raw, conflict: r.status === 409 };
    else if (self.editor.value() !== yaml) self.note = "The YAML changed during the check: ⌘S again.";
    else if (!r.data?.changed) self.note = "No change: the cluster gets the same object.";
    else {
      self.checked = yaml; self.diff = diffLines(r.data.diff); self.warning = [self.ofBack, r.data.warning].filter(Boolean).join(" ") || null;
      toTop(self);
      self.step = "diff"; self.diffAt = Date.now(); self.typed = ""; self.input.set_value("");
      focusStep(self);
    }
    cx.notify();
  });
}

export const canApply = (self, p) => self.step === "diff" && !self.busy && (!self.strict || self.typed === p.name);

/** ↵ on the diff: the replace, with the very text the diff was made from. */
export function apply(self, cx) {
  const p = props() ?? {};
  if (!canApply(self, p)) return;
  self.busy = true; self.error = null; self.note = null;
  cx.notify();
  cx.spawn(async (cx) => {
    const r = await call("POST", "/v1/actions/apply", body(p, self.checked, self.base, { confirm: { confirmed: true, typed: self.strict ? self.typed : null } }));
    self.busy = false;
    if (r.ok) {
      notify({ level: "success", title: "Kommand", body: r.data?.message ?? `Changed: ${p.kind} ${p.name}` });
      closeOverlay(p.overlay);
      return;
    }
    self.error = { message: r.message, raw: r.raw, conflict: r.status === 409 };
    if (r.status === 412 && r.data?.expect) self.strict = true;
    focusStep(self);
    cx.notify();
  });
}

/** ↵ applies, but not a ↵ meant for the editor that lands as the diff replaces it. */
export const READ_MS = 700;
export function onKey(self, e, cx) {
  const k = keyOf(e);
  if (e.key === "enter" && self.step === "diff") {
    if (!e.is_held && Date.now() - self.diffAt >= READ_MS) apply(self, cx);
  } else if (self.typing) return false;
  else if (reader.onKey(self, e, cx)) { // moves, search
  } else if (k === "escape") back(self, cx);
  else if (k === "i") self.step === "edit" ? reader.type(self) : focusStep(self);
  else if (self.step !== "diff" || !scrollKey(self, k, cx)) return false;
  cx.stop_propagation(); cx.notify();
  return true;
}
export const reading = true; // out of the field
export const keys = (self) => (self.step === "diff" ? [{ glyph: "↵", label: "apply" }, self.strict && { glyph: "i", label: "back to the field" }].filter(Boolean)
  : [{ glyph: "i", label: "type (Esc leaves the field)" }, { glyph: ":w", label: "check and show the diff (or ⌘S)" }, ...reader.keys(self)]);

/** `:w` and ⌘S. */
export function save(self, cx) {
  if (self.step === "diff") self.note = self.busy ? null : "Nothing has changed yet: ↵ applies this diff.";
  else check(self, cx);
  cx.notify();
}
/** q, ✕, ⌘W, `:q`; an edit is dropped only by `:q!`. */
export function quit(self, cx, force) {
  if (self.step === "diff" && self.busy) return waitFirst(self, cx, force);
  if (!force && self.step === "diff") { back(self, cx); return true; }
  else if (!force && self.step === "edit" && self.editor.value() !== self.base) {
    self.note = "Edit not applied: :w checks it, :q! drops it.";
    cx.notify();
    return true;
  }
  return false; // the frame closes
}

/** Esc: diff → editor; editor → closes, asking once more when something was typed. */
export function back(self, cx) {
  if (self.step === "diff") {
    if (self.busy) { waitFirst(self, cx); return; } // its answer decides
    self.step = "edit"; self.error = null; self.note = null;
    focusStep(self);
  } else if (self.step === "edit" && !self.leaving && self.editor.value() !== self.base) {
    self.leaving = true;
  } else closeOverlay(props()?.overlay);
  cx.notify();
}

const TONE = { get add() { return GREEN; }, get del() { return RED; }, get at() { return MAUVE; } };

export function render(self) {
  const t = theme(), p = props() ?? {};
  const button = (id, text, on, onClick, primary = false) => h_flex().id(id).h(32).px(14).items_center().rounded(6).flex_none().font_semibold()
    .when(primary && on, (el) => accented(el))
    .when(primary && !on, (el) => el.bg(t.raised).text_color(t.dim))
    .when(!primary, (el) => el.border_1().border_color(t.border).hover((s) => s.bg(t.hover)))
    .when(on, (el) => el.cursor_pointer().on_click(onClick))
    .child(text);
  const diff = self.step === "diff";
  const hint = self.leaving ? "Edit not applied: Esc again to drop it."
    : self.note ?? (self.busy && diff ? "Sent to the cluster, waiting for its answer." : diff ? "Nothing has changed yet: this is what the cluster will change." : p.res === "v1/secrets" ? "Values hidden: left as they are, they don't change. New value: in plain text, under stringData. ⌘S shows the diff."
      : self.typing ? "⌘S shows the diff before anything changes. Esc leaves the field." : "i or a click to type · :w or ⌘S shows the diff · :q closes · ? keys");

  const main = diff
    ? area(self, "ed-diff", v_flex().px(20).py(14).font_family(mono()).line_height(1.5)
      .children(self.diff.slice(0, MAX_LINES).map((l) => div().text_color(TONE[l.tone] ?? t.muted).child(l.text || " ")))
      .when(self.diff.length > MAX_LINES, (el) => el.child(div().text_color(YELLOW).child(`… ${self.diff.length - MAX_LINES} more lines, not shown`))))
    : self.step === "edit"
      ? reader.render(self, t, self.editor)
      : div().flex_1().min_h(0).when(!self.error, (el) => el.child(waitPage(t)));

  return v_flex().id("k-edit").size_full().bg(t.popover).text_size(SIZE.body).text_color(t.foreground)
    .child(h_flex().h(52).flex_none().pl(20).pr(48).gap(10).items_center().border_b_1().border_color(t.border)
      .child(div().id("ed-title").text_size(SIZE.title).font_semibold().min_w(0).truncate().tooltip(p.name ?? "").child(`${p.restore ? "Go back to before:" : diff ? "Apply to" : "Edit"} ${p.kind ?? ""} ${p.name ?? ""}`))
      .child(div().flex_none().max_w(180).truncate().text_color(t.dim).child(p.ns ?? ""))
      .child(div().flex_none().text_color(p.prod ? PEACH : t.muted).child(p.prod ? `${p.ctx} · prod` : p.ctx ?? "")))
    .child(main)
    .when(Boolean(self.error), (el) => el.child(v_flex().id("ed-error").flex_none().max_h(180).px(20).py(10).gap(4).border_t_1().border_color(t.border).overflow_y_scrollbar()
      .child(div().text_color(RED).child(visible(self.error.message)))
      .when(Boolean(self.error.raw) && self.error.raw !== self.error.message, (el) => el.child(div().text_size(SIZE.small).text_color(t.muted).child(visible(self.error.raw, true))))))
    .when(diff && Boolean(self.warning), (el) => el.child(div().id("ed-warning").flex_none().max_h(96).overflow_y_scrollbar().px(20).py(10).border_t_1().border_color(t.border).text_color(YELLOW).child(visible(self.warning))))
    .when(diff && self.strict, (el) => el.child(h_flex().flex_none().px(20).py(10).gap(10).items_center().border_t_1().border_color(t.border)
      .child(div().id("ed-type").min_w(0).max_w(420).truncate().tooltip(p.name ?? "").text_color(t.muted).child(`Type "${p.name}" to confirm:`))
      .child(h_flex().flex_1().min_w(200).h(30).px(10).items_center().rounded(6).border_1().border_color(self.typed === p.name ? MAUVE : t.input).bg(t.background)
        .child(Input.new(self.input).flex_1().h_full().text_color(t.foreground)))))
    .child(h_flex().h(54).flex_none().px(20).gap(10).items_center().border_t_1().border_color(t.border)
      .child(div().id("ed-hint").flex_1().min_w(0).truncate().tooltip(hint).text_size(SIZE.small).text_color(self.leaving || self.note ? YELLOW : t.dim).child(hint))
      .when(Boolean(self.error) && (self.error.conflict || self.step === "loading"), (el) => el.child(letter(button("ed-reload", self.step === "loading" ? "Retry" : "Reload (drops the edit)", true, (_e, cx) => load(self, cx)), (cx) => load(self, cx))))
      .child(button("ed-back", diff ? "Back · q" : self.typing ? "Close" : "Close · q", !(diff && self.busy), (_e, cx) => back(self, cx)))
      .when(diff, (el) => el.child(button("ed-apply", self.busy ? "Applying…" : "Apply · ↵", canApply(self, p), (_e, cx) => apply(self, cx), true)))
      .when(self.step === "edit", (el) => el.child(button("ed-check", self.busy ? "Checking…" : "Show the diff · ⌘S", !self.busy, (_e, cx) => check(self, cx), true))));
}
