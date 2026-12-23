// Seal values into a SealedSecret (props {view: "seal", ctx, prod, ns, name}): name, then key and value pairs
// (↵ adds one), then "Seal". kommandd hands them to kubeseal on its stdin and answers the YAML to put in git;
// nothing is sent to the cluster. Whoever holds the controller's key reads the values, and any namespace can hold a
// service that looks like it: the controller and its certificate show first, and are accepted here the first time
// and whenever they change (kommandd checks it again).
// The values live in this dialog only: masked, and dropped with it.
import { div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, EditorState } from "gpui-base";
import { props, closeOverlay, checking } from "herdr";
import { call } from "../api.js";
import { keyOf } from "../logic/keys.js";
import * as sealed from "./reader.js";
import { area, scrollKey, field as textField } from "./frame.js";
import { fit, MAUVE, PEACH, RED, YELLOW, SIZE, theme, accented } from "./look.js";
import { link, letter } from "./links.js";

export const sealSpec = (p) => ({ mod: "kommand", kind: "dialog", modal: true, width: 760, height: fit(580), props: { view: "seal", ...p } });
const SCOPES = [["strict", "this name, this namespace"], ["namespace-wide", "this namespace"], ["cluster-wide", "the whole cluster"]];

export function init(self, cx) {
  const p = props() ?? {};
  self.values = {}; self.scope = "strict"; self.busy = false; self.error = null; self.yaml = null; self.editor = null; self.closed = false; self.said = null; self.who = null; self.whoError = null; self.accepted = false; self.by = null;
  self.name = textField(self, InputState.new({ placeholder: "Secret name", value: p.name ?? "" }));
  self.key = textField(self, InputState.new({ placeholder: "key" }));
  self.value = textField(self, InputState.new({ placeholder: "value" }));
  sealed.init(self, () => self.editor);
  self.value.set_masked(true);
  self.name.on("submit", () => self.key.focus());
  self.key.on("submit", () => self.value.focus());
  self.value.on("submit", (_e, cx) => { add(self); cx.notify(); });
  if (checking()) return;
  cx.timer.after(0, () => self.key.focus());
  look(self, cx);
}

export function close(self) {
  self.closed = true; self.values = {};
  for (const s of [self.name, self.key, self.value, self.editor]) s?.release();
  sealed.close(self);
}

/** Who would read what is sealed: the controller found, and its certificate now. */
export function look(self, cx) {
  self.whoError = null; self.who = null; self.accepted = false;
  cx.spawn(async (cx) => {
    const r = await call("GET", `/v1/seal/controller?${new URLSearchParams({ ctx: props()?.ctx ?? "" })}`);
    if (self.closed) return;
    if (r.ok && r.data?.fingerprint) self.who = r.data;
    else self.whoError = { message: r.message ?? "Unexpected answer from kommandd", raw: r.raw };
    cx.notify();
  });
}
export const canSeal = (self) => !self.busy && Boolean(self.who) && (self.who.trusted || self.accepted);

/** The pair typed joins the list; false when there is none, or it has no key. */
export function add(self) {
  const k = self.key.value().trim(), v = self.value.value();
  self.error = null; self.leaving = false;
  if (!k && !v) return true;
  if (!k || !v) { self.error = { message: k ? "The value is missing." : "The key is missing." }; return false; }
  self.values[k] = v;
  self.key.set_value(""); self.value.set_value("");
  self.key.focus();
  return true;
}

export function seal(self, cx) {
  const p = props() ?? {};
  self.leaving = false;
  if (!self.busy && !canSeal(self)) self.error = { message: self.who ? "First accept the controller shown at the top (Esc, then gf)." : "The controller has not been found yet." };
  if (!canSeal(self) || !add(self)) { cx.notify(); return; } // a pair typed but not added counts
  const name = self.name.value().trim();
  if (!name || !Object.keys(self.values).length) { self.error = { message: name ? "Add at least one key and its value." : "Give the Secret's name." }; cx.notify(); return; }
  self.busy = true;
  cx.notify();
  cx.spawn(async (cx) => {
    const r = await call("POST", "/v1/seal", { ctx: p.ctx, ns: p.ns, name, values: self.values, scope: self.scope,
      accept: { controller: self.who.controller, fingerprint: self.who.fingerprint } });
    self.busy = false;
    if (self.closed) return;
    if (r.ok && typeof r.data?.yaml === "string") {
      self.yaml = r.data.yaml; self.by = r.data.by ?? null; self.values = {};
      self.editor = EditorState.new({ value: self.yaml, readonly: true });
      self.typing = null; self.handle?.focus();
    } else {
      // not the certificate shown any more: show the new one, to accept again
      if (r.status === 409 && r.data?.fingerprint) { self.who = r.data; self.accepted = false; }
      self.error = { message: r.message ?? "Unexpected answer from kommandd", raw: r.raw };
    }
    cx.notify();
  });
}

/** The sealed YAML only: a clear value never goes to the clipboard. */
export function copy(self, cx) { cx.write_to_clipboard(self.yaml); self.said = "Copied."; self.leaving = false; }

/** q, ✕, Esc, `:q`: values typed, or a YAML not copied, are asked about once. */
export function quit(self, cx, force) {
  const lost = self.yaml ? !self.said : Object.keys(self.values).length > 0 || Boolean(self.key.value() || self.value.value());
  if (force || self.leaving || !lost) return false;
  self.leaving = true;
  cx.notify();
  return true;
}

export function onKey(self, e, cx) {
  const k = keyOf(e);
  if (self.typing) return false;
  if (k === "escape") return sealed.onKey(self, e, cx) || quit(self, cx);
  if (self.yaml && k === "c") copy(self, cx);
  else if (!self.yaml && k === "i") self.key.focus();
  else if (!sealed.onKey(self, e, cx) && !scrollKey(self, k, cx)) return false;
  cx.stop_propagation();
  cx.notify();
  return true;
}
export const reading = true; // out of the fields
export const keys = (self) => (self.yaml ? [{ glyph: "c", label: "copy" }, ...sealed.keys(self).filter((h) => !["c", "V"].includes(h.glyph))] : [{ glyph: "i", label: "type a key" }, { glyph: ":w", label: "seal (or ⌘S): nothing is sent to the cluster" }]);
/** `:w` and ⌘S: sealing changes nothing in the cluster. */
export function save(self, cx) { if (!self.yaml) seal(self, cx); }

export function render(self) {
  const t = theme(), p = props() ?? {}, keys = Object.keys(self.values);
  const button = (id, text, onClick, primary) => h_flex().id(id).h(32).px(14).items_center().rounded(6).flex_none().font_semibold().cursor_pointer()
    .when(primary, (el) => accented(el)).when(!primary, (el) => el.border_1().border_color(t.border).hover((s) => s.bg(t.hover))).on_click(onClick).child(text);
  const field = (state, w) => h_flex().h(32).px(10).items_center().rounded(6).border_1().border_color(t.input).bg(t.background).when(Boolean(w), (el) => el.w(w).flex_none()).when(!w, (el) => el.flex_1())
    .child(Input.new(state).flex_1().h_full().text_color(t.foreground));
  const label = (text) => div().w(80).flex_none().text_color(t.dim).child(text);
  const who = self.by ?? self.who, ask = Boolean(who) && !self.by && !who.trusted;
  const reader = v_flex().id("sl-who").flex_none().px(20).py(10).gap(4).border_b_1().border_color(t.border)
    .child(h_flex().gap(10).items_center().child(label("Readable by"))
      .child(div().flex_1().min_w(0).truncate().font_semibold().text_color(self.whoError ? RED : ask ? YELLOW : t.foreground).child(who?.controller ?? self.whoError?.message ?? "looking for the controller…"))
      .when(ask, (el) => el.child(letter(button("sl-accept", self.accepted ? "Accepted" : "It's the right one, accept", (_e, cx) => { self.accepted = !self.accepted; cx.notify(); }, !self.accepted), (cx) => { self.accepted = !self.accepted; cx.notify(); })))
      .when(Boolean(self.whoError), (el) => el.child(letter(button("sl-again", "Retry", (_e, cx) => { look(self, cx); cx.notify(); }), (cx) => { look(self, cx); cx.notify(); }))))
    .when(Boolean(who), (el) => el.child(h_flex().gap(10).items_start().child(label("Fingerprint")).child(div().flex_1().min_w(0).text_size(SIZE.small).text_color(t.muted).child(who.fingerprint))))
    .when(ask, (el) => el.child(div().text_size(SIZE.small).text_color(YELLOW).child(who.previous
      ? `Not the one accepted before (${who.previous.controller}, ${who.previous.fingerprint.slice(0, 23)}…). Expected if sealed-secrets has renewed its key (every 30 days by default); otherwise, don't accept.`
      : "First time on this cluster: check that this service really is your controller. It alone will read these values.")));
  const form = v_flex().p(20).gap(12)
    .child(h_flex().gap(10).items_center().child(label("Secret")).child(field(self.name)))
    .child(h_flex().gap(10).items_center().child(label("Valid for")).children(SCOPES.map(([id, text]) => link(h_flex().id(`sl-${id}`).h(26).px(10).items_center().rounded(6).cursor_pointer()
      .when(self.scope === id, (el) => el.bg(t.selected).font_semibold()).when(self.scope !== id, (el) => el.hover((s) => s.bg(t.hover))).child(text), (cx) => { self.scope = id; cx.notify(); }))))
    .child(h_flex().gap(10).items_center().child(label("Add")).child(field(self.key, 180)).child(field(self.value)).child(button("sl-add", "Add · ↵", (_e, cx) => { add(self); cx.notify(); })))
    .children(keys.map((k) => h_flex().id(`sl-k-${k}`).gap(10).items_center().child(label("")).child(div().w(180).flex_none().truncate().font_semibold().child(k)).child(div().flex_1().text_color(t.dim).child("••••••"))
      .child(link(div().id(`sl-rm-${k}`).px(8).rounded(6).cursor_pointer().text_color(MAUVE).hover((s) => s.bg(t.hover)).child("remove"), (cx) => { delete self.values[k]; cx.notify(); }))));
  return v_flex().id("k-seal").size_full().bg(t.popover).text_size(SIZE.body).text_color(t.foreground)
    .child(h_flex().h(52).flex_none().pl(20).pr(48).gap(10).items_center().border_b_1().border_color(t.border)
      .child(div().text_size(SIZE.title).font_semibold().child("Seal a Secret"))
      .child(div().min_w(0).truncate().text_color(t.dim).child(p.ns ?? ""))
      .child(div().flex_none().text_color(p.prod ? PEACH : t.muted).child(p.ctx ?? "")))
    .child(reader)
    .child(div().id("sl-type").flex_none().px(20).pt(14).whitespace_normal().text_size(SIZE.small).text_color(t.muted)
      .child("The sealed Secret is of type Opaque. For a TLS certificate or registry credentials, change spec.template.type in the YAML you get."))
    .child(self.editor ? sealed.render(self, t, self.editor) : area(self, "sl-form", form))
    .when(Boolean(self.error), (el) => el.child(v_flex().id("sl-error").flex_none().max_h(120).px(20).py(10).gap(4).overflow_y_scrollbar()
      .child(div().text_color(RED).child(self.error.message))
      .when(Boolean(self.error.raw), (x) => x.child(div().text_size(SIZE.small).text_color(t.muted).child(self.error.raw)))))
    .child(h_flex().h(54).flex_none().px(20).gap(10).items_center().border_t_1().border_color(t.border)
      .child(div().flex_1().min_w(0).truncate().text_size(SIZE.small).text_color(self.leaving ? YELLOW : t.dim)
        .child(self.leaving ? (self.yaml ? "YAML not copied yet (c): q again to close." : "Values typed but not sealed yet: q again to drop them.") : self.said ?? (self.yaml ? "To put in git: only the cluster's controller can open it. It holds only the keys given here." : "Nothing is sent to the cluster: you get a YAML to put in git.")))
      .child(button("sl-close", self.typing ? "Close" : "Close · q", (_e, cx) => { if (!quit(self, cx)) closeOverlay(p.overlay); }))
      .child(self.yaml ? button("sl-copy", "Copy · c", (_e, cx) => { copy(self, cx); cx.notify(); }, true) : button("sl-seal", self.busy ? "Encrypting…" : "Seal", (_e, cx) => seal(self, cx), canSeal(self))));
}
