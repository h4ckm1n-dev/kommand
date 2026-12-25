// An object's YAML (/v1/object) or describe text (/v1/describe), read-only, scrollable, selectable.
// props {view: "detail", mode: "yaml" | "describe" | "history" (/v1/rollout), ctx, res, kind, ns, name}; opened as a dialog by the
// Resources view (↵ / y, d). Same keys here: y YAML, d describe, h rollout history; n opens the text in nvim, or goes
// to the next match once something is searched (views/reader.js). An error shows in plain
// words; `r` shows the raw detail. kommandd masks a Secret's values; `x` shows them, and hides them again (a
// view opened or switched to always starts masked).
import { div } from "gpui-kit";
import { v_flex, h_flex, EditorState } from "gpui-base";
import { props, closeOverlay, checking, notify } from "herdr";
import { call, DOWN } from "../api.js";
import { PEACH, RED, SIZE, theme, keyCap } from "./look.js";
import { waitPage } from "./emblem.js";
import { keyOf, coreKind, ROLLABLE } from "../logic/keys.js";
import * as reader from "./reader.js";
import * as nav from "./nav.js";
import { area, scrollKey } from "./frame.js";

export const detailSpec = (p) => ({ mod: "kommand", kind: "dialog", width: 0.86, height: 0.86, props: { view: "detail", ...p } });

const MODES = { yaml: { label: "YAML", key: "y" }, describe: { label: "describe", key: "d" }, history: { label: "history", key: "h" } };
const PATHS = { yaml: "/v1/object", describe: "/v1/describe", history: "/v1/rollout" };
const isSecret = (p) => p.res === "v1/secrets";
const rollable = (p) => ROLLABLE.has(coreKind({ id: p.res, kind: p.kind }));

/** The GET for `mode`. */
export function pathOf(mode, p, reveal = false, managed = false) {
  const q = new URLSearchParams({ ctx: p.ctx ?? "", res: p.res ?? "", ns: p.ns ?? "", name: p.name ?? "" });
  if (reveal) q.set("reveal", "true");
  if (managed) q.set("managed", "true");
  return `${PATHS[mode] ?? PATHS.yaml}?${q}`;
}

/** The text in kommandd's answer for `mode`, or null. */
export const textOf = (mode, data) => (mode === "yaml" ? data?.yaml : data?.text) ?? null;

export function init(self, cx) {
  const p = props() ?? {};
  self.mode = MODES[p.mode] ? p.mode : "yaml";
  self.state = {}; // mode → {editor} | {error} | {loading}
  self.showRaw = false; self.revealed = false; self.managed = false; self.closed = false;
  reader.init(self, () => self.state[self.mode]?.editor ?? null);
  if (checking()) return;
  cx.timer.after(0, () => self.handle?.focus());
  load(self, cx, self.mode);
}

export function close(self) {
  self.closed = true;
  reader.close(self);
  for (const s of Object.values(self.state ?? {})) s.editor?.release();
}

function load(self, cx, mode) {
  if (self.state[mode] && !self.state[mode].error) return;
  const mine = self.state[mode] = { loading: true };
  const p = props() ?? {}, reveal = mode === "yaml" && self.revealed;
  cx.spawn(async (cx) => {
    const r = await call("GET", pathOf(mode, p, reveal, mode === "yaml" && self.managed));
    if (self.closed || self.state[mode] !== mine) return; // hidden again, or gone, meanwhile
    const text = r.ok ? textOf(mode, r.data) : null;
    if (typeof text === "string") {
      self.state[mode] = {
        editor: EditorState.new({ value: text, readonly: true }),
      };
    } else {
      self.state[mode] = { error: r.ok ? { message: "Unexpected answer from kommandd", raw: JSON.stringify(r.data) } : { message: r.message ?? DOWN, raw: r.raw } };
    }
    cx.notify();
  });
}

/** A Secret's values shown or hidden: read again, the other text is dropped. */
export function toggleReveal(self, cx, on = !self.revealed) {
  if (on === self.revealed) return;
  self.revealed = on;
  again(self, cx);
}
/** managedFields, who last wrote each field: left out until `m`. */
export function toggleManaged(self, cx) { self.managed = !self.managed; again(self, cx); }
function again(self, cx) {
  reader.forget(self);
  self.handle?.focus();
  self.state.yaml?.editor?.release();
  self.state.yaml = null;
  if (self.mode === "yaml") load(self, cx, "yaml");
  cx.notify();
}

function switchTo(self, cx, mode) {
  if (mode !== "yaml") toggleReveal(self, cx, false);
  self.mode = mode; self.showRaw = false;
  reader.forget(self);
  load(self, cx, mode);
  self.handle?.focus(); // a click may have left it in the text of before
  cx.notify();
}

/** This text in the user's editor, in a terminal (a Secret's values stay masked there). */
function inEditor(self, cx) {
  const p = props() ?? {}, what = self.mode;
  cx.spawn(async (cx) => {
    const r = await call("POST", "/v1/actions/editor", { ctx: p.ctx, res: p.res, ns: p.ns ?? "", name: p.name, what });
    if (r.ok && Array.isArray(r.data?.argv)) {
      closeOverlay(p.overlay);
      nav.openTerminal(r.data.argv, r.data.title ?? undefined);
    } else notify({ level: "error", title: "Kommand", body: r.message ?? DOWN });
    cx.notify();
  });
}

export const reading = true;
export function onKey(self, e, cx) {
  const p = props() ?? {}, k = keyOf(e), st = self.state?.[self.mode];
  const mode = k === "y" ? "yaml" : k === "d" ? "describe" : k === "h" && rollable(p) ? "history" : null;
  if (reader.onKey(self, e, cx)) { // moves, search
  } else if (mode) switchTo(self, cx, mode);
  else if (k === "x" && isSecret(p) && self.mode === "yaml") toggleReveal(self, cx);
  else if (k === "m" && self.mode === "yaml") toggleManaged(self, cx);
  else if (k === "n") inEditor(self, cx);
  else if (k === "r" && st?.error?.raw) self.showRaw = !self.showRaw;
  else if (!st?.error || !scrollKey(self, k, cx)) return false;
  cx.stop_propagation(); cx.notify();
  return true;
}
export function keys(self) {
  const p = props() ?? {};
  return [...Object.entries(MODES).filter(([m]) => m !== "history" || rollable(p)).map(([, m]) => ({ glyph: m.key, label: m.label })), ...reader.keys(self),
    !self.reader?.hunt && { glyph: "n", label: "open in nvim" }, isSecret(p) && self.mode === "yaml" && { glyph: "x", label: self.revealed ? "hide values" : "reveal values" },
    self.mode === "yaml" && { glyph: "m", label: self.managed ? "hide managedFields" : "who wrote each field" },
    self.state?.[self.mode]?.error?.raw && { glyph: "r", label: "show the raw error" }].filter(Boolean);
}

export function render(self) {
  const t = theme(), p = props() ?? {};
  const st = self.state?.[self.mode] ?? { loading: true };
  const tab = (mode) => {
    const m = MODES[mode], on = self.mode === mode;
    return h_flex().id(`dt-${mode}`).flex_none().h(28).px(10).gap(8).items_center().rounded(6).cursor_pointer()
      .when(on, (el) => el.bg(t.selected))
      .hover((s) => s.bg(t.hover))
      .on_click((_e, cx) => switchTo(self, cx, mode))
      .child(keyCap(t, m.key))
      .child(div().text_color(on ? t.foreground : t.muted).when(on, (el) => el.font_semibold()).child(m.label));
  };

  const body = st.error
    ? area(self, "dt-error", v_flex().p(20).gap(8)
      .child(h_flex().gap(8).items_center().text_color(RED).child("●").child(div().child(st.error.message)))
      .when(Boolean(st.error.raw), (el) => el.child(h_flex().gap(6).items_center().text_size(SIZE.small).text_color(t.dim)
        .child(keyCap(t, "r"))
        .child(self.showRaw ? "hide details" : "show details")))
      .when(Boolean(st.error.raw) && self.showRaw, (el) => el.child(div().text_size(SIZE.small).text_color(t.muted).child(st.error.raw))))
    : st.editor
      ? reader.render(self, t, st.editor)
      : waitPage(t);

  return v_flex().id("k-detail").size_full().bg(t.popover).text_size(SIZE.body).text_color(t.foreground)
    .child(h_flex().h(52).flex_none().pl(20).pr(48).gap(10).items_center().border_b_1().border_color(t.border)
      .child(div().id("dt-title").text_size(SIZE.title).font_semibold().min_w(0).truncate().tooltip([`${p.kind ?? ""} ${p.name ?? ""}`, p.ns, p.ctx].filter(Boolean).join("\n")).child(`${p.kind ?? ""} ${p.name ?? ""}`))
      .child(div().flex_none().max_w(140).truncate().text_color(t.dim).child(p.ns ?? ""))
      .child(div().flex_none().max_w(140).truncate().text_size(SIZE.small).text_color(p.prod ? PEACH : t.muted).child(p.ctx ?? ""))
      .child(div().flex_1())
      .when(isSecret(p) && self.mode === "yaml", (el) => el.child(h_flex().id("dt-reveal").flex_none().h(28).px(10).gap(8).items_center().rounded(6).cursor_pointer()
        .hover((s) => s.bg(t.hover)).on_click((_e, cx) => toggleReveal(self, cx))
        .child(keyCap(t, "x"))
        .child(div().text_color(self.revealed ? PEACH : t.muted).child(self.revealed ? "hide values" : "reveal values"))))
      .child(tab("yaml"))
      .child(tab("describe"))
      .when(rollable(p), (el) => el.child(tab("history")))
      .when(!self.reader?.hunt, (el) => el.child(h_flex().id("dt-nvim").h(28).px(10).gap(8).items_center().rounded(6).flex_none().cursor_pointer().text_color(t.muted).hover((s) => s.bg(t.hover)).on_click((_e, cx) => inEditor(self, cx)).child(keyCap(t, "n")).child("nvim"))))
    .child(v_flex().flex_1().min_h(0).overflow_hidden().child(body));
}
