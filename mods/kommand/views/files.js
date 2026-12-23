// Objects from YAML (props {view: "files", ctx, ns, prod, strict, readOnly}): written here, or a file, a folder or a kustomization of
// this Mac. Two steps: the text or the path; then what the server says would change (kommandd's dry run), object by object.
// ↵ asks for the confirmation (views/confirm.js), ctrl-d for that of deleting these same objects. kommandd reads the files again and
// refuses when they are no longer those shown.
import { div } from "gpui-kit";
import { v_flex, h_flex, EditorState, InputState, Input } from "gpui-base";
import { props, openOverlay, closeOverlay, checking } from "herdr";
import { call } from "../api.js";
import { keyOf } from "../logic/keys.js";
import { diffLines } from "../logic/ops.js";
import * as reader from "./reader.js";
import { area, scrollKey, field, toTop } from "./frame.js";
import { diffEls } from "./text.js";
import { confirmSpec } from "./confirm.js";
import { PEACH, RED, YELLOW, SIZE, theme, mono, accented, yamlLook, keyCap } from "./look.js";

export const filesSpec = (p) => ({ mod: "kommand", kind: "dialog", modal: true, width: 0.86, height: 0.86, props: { view: "files", ...p } });

export function init(self, cx) {
  self.step = "edit"; self.busy = false; self.error = null; self.note = null; self.plan = null; self.lines = []; self.closed = false;
  self.path = field(self, InputState.new({ placeholder: "~/infra/app.yaml, a folder, or a kustomization; empty: the YAML below" }));
  self.path.on("submit", (_e, cx) => check(self, cx));
  self.editor = field(self, EditorState.new({ ...yamlLook(), value: props()?.yaml ?? "", soft_wrap: false }));
  reader.init(self, () => (self.step === "edit" ? self.editor : null), { edits: true });
  if (!checking()) cx.timer.after(0, () => self.path.focus());
}
export function close(self) { self.closed = true; self.editor?.release(); self.path?.release(); reader.close(self); }

const asked = (self) => { const path = String(self.path.value() ?? "").trim(); return path ? { path } : { yaml: self.editor.value() }; };

/** ⌘S, :w, or ↵ in the path: what it would do. */
export function check(self, cx) {
  if (self.busy || self.step !== "edit") return;
  const p = props() ?? {}, from = asked(self);
  if (!from.path && !from.yaml.trim()) { self.note = "Type a path, or YAML below (i)."; cx.notify(); return; }
  self.busy = true; self.error = null; self.note = null;
  cx.notify();
  cx.spawn(async (cx) => {
    const r = await call("POST", "/v1/files", { ctx: p.ctx, ns: p.ns ?? "", ...from, dry_run: true });
    if (self.closed) return;
    self.busy = false;
    if (!r.ok || !Array.isArray(r.data?.objects)) self.error = { message: r.message ?? "Unexpected answer from kommandd", raw: r.raw };
    else {
      self.plan = { ...r.data, from }; self.lines = r.data.diff?.trim() ? diffLines(r.data.diff) : [];
      self.step = "plan"; toTop(self); self.path.blur?.(); self.typing = null; self.handle?.focus();
    }
    cx.notify();
  });
}

const nameOf = (o, ns) => `${o.kind} ${o.ns ?? ns}/${o.name}`;
/** The dialog that asks, for the plan shown. */
export function ask(self, remove) {
  const p = props() ?? {}, { objects, digest, expect, from, ns } = self.plan;
  const at = [...new Set(objects.map((o) => o.ns ?? ns))], place = at.length > 1 ? `${at.length} namespaces: ${at.join(", ")}` : at[0];
  openOverlay(confirmSpec({ ctx: p.ctx, prod: p.prod, strict: p.strict, ns, place, kind: "", name: expect, action: remove ? "remove-files" : "apply-files",
    words: remove ? { verb: "Delete", button: "Delete", sending: "Deleting…", note: "The objects these files describe, with what they made." } : { verb: "Apply", button: "Apply", sending: "Applying…" },
    lines: objects.map((o) => ({ text: nameOf(o, ns), warn: remove })),
    send: { path: "/v1/files", body: { ...from, digest, delete: remove } } }));
  closeOverlay(p.overlay);
}

export function onKey(self, e, cx) {
  const k = keyOf(e), p = props() ?? {};
  if (self.typing) return false;
  if (self.step === "plan") {
    if (k === "escape") back(self);
    else if ((k === "enter" || k === "ctrl-d") && !e.is_held) { if (p.readOnly) self.note = `Read-only on ${p.ctx}`; else ask(self, k === "ctrl-d"); }
    else if (!scrollKey(self, k, cx)) return false;
  } else if (k === "o") self.path.focus();
  else if (k === "i") reader.type(self);
  else if (!reader.onKey(self, e, cx)) return false;
  cx.stop_propagation(); cx.notify();
  return true;
}
function back(self) { self.step = "edit"; self.note = null; self.plan = null; self.handle?.focus(); }
export const reading = (self) => self.step !== "plan"; // there ctrl-d deletes
export const save = (self, cx) => check(self, cx);
/** What was typed is dropped only by `:q!`. */
export function quit(self, cx, force) {
  if (force) return false;
  if (self.step === "plan") { back(self); cx.notify(); return true; }
  if (self.leaving || self.editor.value() === (props()?.yaml ?? "")) return false;
  self.leaving = true; self.note = "This YAML was not applied: q again drops it."; cx.notify();
  return true;
}
export const keys = (self) => (self.step === "plan" ? [{ glyph: "↵", label: "apply" }, { glyph: "ctrl-d", label: "delete these objects" }]
  : [{ glyph: "o", label: "the path" }, { glyph: "i", label: "write YAML (Esc leaves the field)" }, { glyph: ":w", label: "check what it would do (or ⌘S)" }]);

export function render(self) {
  const t = theme(), p = props() ?? {}, plan = self.step === "plan" ? self.plan : null;
  const button = (id, glyph, text, on, primary, go) => h_flex().id(id).h(32).px(14).gap(8).items_center().rounded(6).flex_none()
    .when(primary && on, (el) => accented(el)).when(!(primary && on), (el) => el.border_1().border_color(t.border).text_color(on ? t.foreground : t.dim))
    .when(on, (el) => el.cursor_pointer().on_click((_e, cx) => { go(cx); cx.notify(); })).child(keyCap(t, glyph, on)).child(text);
  const body = plan
    ? area(self, "fi-plan", v_flex().px(20).py(14).gap(4)
      .children(plan.objects.map((o) => div().flex_none().font_semibold().child(nameOf(o, plan.ns))))
      .when(Boolean(plan.warning), (el) => el.child(div().pt(8).text_color(YELLOW).child(plan.warning)).child(div().text_size(SIZE.small).text_color(t.muted).child(plan.raw ?? "")))
      .when(!plan.warning && !self.lines.length, (el) => el.child(div().pt(8).text_color(t.muted).child("Nothing would change: the cluster already has them so."))),
      v_flex().px(20).pb(14).font_family(mono()).line_height(1.5).children(diffEls(t, self.lines)))
    : v_flex().flex_1().min_h(0)
      .child(h_flex().flex_none().h(46).px(20).gap(10).items_center().border_b_1().border_color(t.border)
        .child(keyCap(t, "o")).child(div().flex_none().text_color(t.muted).child("On this Mac")).child(Input.new(self.path).flex_1().h_full().text_color(t.foreground)))
      .child(reader.render(self, t, self.editor));
  const can = !p.readOnly;
  return v_flex().id("k-files").size_full().bg(t.popover).text_size(SIZE.body).text_color(t.foreground)
    .child(h_flex().h(52).flex_none().pl(20).pr(48).gap(10).items_center().border_b_1().border_color(t.border)
      .child(div().text_size(SIZE.title).font_semibold().child(plan ? "What it would do" : "Create or change from YAML"))
      .child(div().flex_none().text_color(t.dim).child(p.ns || "default"))
      .child(div().flex_none().text_color(p.prod ? PEACH : t.muted).child(p.prod ? `${p.ctx} · prod` : p.ctx ?? "")))
    .child(v_flex().flex_1().min_h(0).overflow_hidden().child(body))
    .when(Boolean(self.error), (el) => el.child(v_flex().id("fi-error").flex_none().max_h(160).px(20).py(10).gap(4).border_t_1().border_color(t.border).overflow_y_scrollbar()
      .child(div().text_color(RED).child(self.error.message)).when(Boolean(self.error.raw) && self.error.raw !== self.error.message, (x) => x.child(div().text_size(SIZE.small).text_color(t.muted).child(self.error.raw)))))
    .child(h_flex().h(54).flex_none().px(20).gap(10).items_center().border_t_1().border_color(t.border)
      .child(div().flex_1().min_w(0).truncate().text_size(SIZE.small).text_color(self.note ? YELLOW : t.dim).child(self.note ?? (plan ? "Nothing has changed yet." : "i writes the YAML here, o names a file. An object that names no namespace goes in the one shown above.")))
      .when(Boolean(plan), (el) => el.child(button("fi-delete", "ctrl-d", "Delete these objects…", can, false, () => ask(self, true))).child(button("fi-apply", "↵", "Apply…", can, true, () => ask(self, false))))
      .when(!plan, (el) => el.child(button("fi-check", "⌘S", self.busy ? "Checking…" : "Check", !self.busy, true, (cx) => check(self, cx)))));
}
