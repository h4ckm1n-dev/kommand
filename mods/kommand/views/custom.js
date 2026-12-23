// The actions of kommandd.toml that suit an object (props {view: "custom", ctx, res, kind, ns, name, strict,
// prod}): ↑↓ and ↵. One tagged `read` opens its terminal at once; the others go through the confirm
// dialog, as every change. kommandd checks the tag again. A command that isn't given the cluster says so: the
// policy checked is this cluster's, and it may act on another. What an action asks for is typed here first. This file also has the
// rest of what kommandd.toml adds: the tables with a name (aliases) and the keys, ⌥ and a letter, of both.
import { div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input } from "gpui-base";
import { props, closeOverlay, openOverlay, shared, setShared, checking, notify } from "herdr";
import { call, get, ctx, setNs, clusterOf, isProd, isStrict } from "../api.js";
import { keyOf } from "../logic/keys.js";
import { moveTo } from "../logic/vim.js";
import { setThresholds } from "../logic/metrics.js";
import { WORKLOADS } from "../logic/table.js";
import { field } from "./frame.js";
import { confirmSpec } from "./confirm.js";
import { fit, MAUVE, RED, YELLOW, SIZE, theme, keyCap } from "./look.js";
import * as nav from "./nav.js";

export const customSpec = (p) => ({ mod: "kommand", kind: "dialog", width: 520, height: fit(340), props: { view: "custom", ...p } });
const TAGS = { read: "reads", write: "changes", danger: "danger" };

export const NO_CLUSTER = "This command is not given the cluster: nothing guarantees it acts on the one shown.";
/** What kommandd.toml adds: {actions, aliases, jumps, thresholds, themes} (/v1/custom). */
export const added = () => shared("kommand.custom") ?? {};
const all = () => (Array.isArray(shared("kommand.actions")) ? shared("kommand.actions") : []);
const forKind = (kind) => all().filter((a) => !a.kinds?.length || a.kinds.includes(kind));
export const hasCustom = (kind) => forKind(kind).length > 0;

/** Reads them again, at most every ten seconds: kommandd takes a new kommandd.toml when it restarts. */
export async function readOwn() {
  const r = await get("/v1/custom", 10000);
  if (!r.ok || !Array.isArray(r.data?.actions)) return false;
  setThresholds(r.data.thresholds);
  if (JSON.stringify(r.data) !== JSON.stringify(added())) { setShared("kommand.custom", r.data); setShared("kommand.actions", r.data.actions); }
  return true;
}
export function readCustom(cx) {
  cx.spawn(async (cx) => { if (await readOwn()) cx.notify(); });
}

/** Your own table: `[[aliases]]`. The kind's name is the cluster's. */
export async function openAlias(a) {
  const r = await get(`/v1/resources?${new URLSearchParams({ ctx: ctx() ?? "" })}`, 60000);
  const res = a.res === WORKLOADS.id ? WORKLOADS : (Array.isArray(r.data) ? r.data : []).find((k) => k.id === a.res);
  if (!res) { notify({ level: "warning", title: "Kommand", body: r.ok ? `${a.name}: this cluster has no ${a.res}` : r.message }); return; }
  if (a.ns != null) setNs(a.ns);
  nav.openRes({ id: res.id, kind: res.kind, namespaced: Boolean(res.namespaced) });
  setShared("kommand.find", { res: res.id, filter: a.filter ?? "", faults: Boolean(a.faults), at: Date.now() }); // after it: it asks for the kind without a filter
}

/** ⌥ and a letter: the alias or the action of that key, on `target`. Null when none has it, else why it can't run, or "". */
export function press(key, target, cells, cx) {
  const alias = added().aliases?.find((a) => a.key === key), action = all().find((a) => a.key === key);
  if (alias) { cx.spawn(() => openAlias(alias)); return ""; }
  if (!action) return null;
  if (!target?.name || !target.res) return `${action.name}: select an object first`;
  if (action.kinds?.length && !action.kinds.includes(target.kind)) return `${action.name}: only for ${action.kinds.join(", ")}`;
  cx.spawn(async () => {
    const r = await get("/v1/clusters", 8000), c = clusterOf(r.data, target.ctx);
    openOverlay(customSpec({ ...target, cells, strict: !c || isStrict(c), prod: isProd(c), pick: action.name }));
  });
  return "";
}

export function init(self, cx) {
  self.at = 0; self.error = null; self.asking = null; self.running = false;
  self.input = field(self, InputState.new({ placeholder: "" }));
  self.input.on("submit", (_e, cx) => answered(self, self.input.value().trim(), cx));
  if (checking()) return;
  const p = props() ?? {}, list = forKind(p.kind), i = p.pick ? list.findIndex((a) => a.name === p.pick) : -1;
  if (i >= 0) self.at = i;
  cx.timer.after(0, (cx) => { self.handle?.focus(); if (i >= 0) choose(self, list[i], cx, p); });
}
export function close(self) { self.input?.release?.(); }
/** Esc in the field: the action is not run. */
export function leftField(self) { self.asking = null; }

/** One value after the other, in the order of `ask`. */
export function answered(self, text, cx) {
  const q = self.asking;
  if (!q || !text) return;
  q.values[q.a.ask[q.i]] = text; q.i++;
  if (q.i < q.a.ask.length) { self.input.set_value(""); self.input.focus(); cx.notify(); return; }
  self.asking = null; self.input.blur?.();
  choose(self, q.a, cx, q.p, q.values);
}

export function choose(self, a, cx, p = props() ?? {}, values = null) {
  if (!a || self.running) return;
  if (a.ask?.length && !values) {
    self.asking = { a, i: 0, values: {}, p };
    self.input.set_value(""); self.input.focus(); cx.notify();
    return;
  }
  const more = { ...(values && { values }), ...(p.cells && { cells: p.cells }), ...(p.container && { container: p.container }) };
  if (a.tag !== "read") {
    if (p.overlay) closeOverlay(p.overlay);
    const said = a.argv.map((x) => values?.[x.slice(1, -1)] ?? x).join(" ");
    openOverlay(confirmSpec({ action: "custom", custom: a.name, more, what: `${a.name}: ${said}${a.cluster ? "" : `. ${NO_CLUSTER}`}`, ctx: p.ctx, res: p.res, kind: p.kind, ns: p.ns, name: p.name, strict: p.strict, prod: p.prod }));
    return;
  }
  self.running = true;
  cx.spawn(async (cx) => {
    const r = await call("POST", "/v1/actions/custom", { action: a.name, ctx: p.ctx, res: p.res, ns: p.ns ?? "", name: p.name, ...more });
    self.running = false;
    if (r.ok && Array.isArray(r.data?.argv)) {
      if (p.overlay) closeOverlay(p.overlay);
      nav.openTerminal(r.data.argv, r.data.title ?? undefined);
    } else if (r.ok && r.data?.message) { // in the background: its last lines
      if (p.overlay) closeOverlay(p.overlay);
      notify({ level: "success", title: "Kommand", body: r.data.message });
    } else self.error = r.message ?? "Unexpected answer from kommandd";
    cx.notify();
  });
}

export function onKey(self, e, cx) {
  if (self.typing) return false;
  const list = forKind(props()?.kind), k = keyOf(e), to = moveTo(k, self.at, list.length);
  if (to !== undefined) { self.at = to; self.area?.scroll_to_item(to); }
  else if (k === "enter") choose(self, list[self.at], cx);
  else return false;
  cx.stop_propagation();
  cx.notify();
  return true;
}
export const keys = () => [{ glyph: "↵", label: "run" }];

export function render(self) {
  const t = theme(), p = props() ?? {}, list = forKind(p.kind);
  return v_flex().id("k-custom").size_full().bg(t.popover).text_size(SIZE.body).text_color(t.foreground)
    .child(h_flex().h(52).flex_none().pl(20).pr(48).items_center().border_b_1().border_color(t.border).child(div().min_w(0).truncate().text_size(SIZE.title).font_semibold().child(`Actions on ${p.kind ?? ""} ${p.name ?? ""}`)))
    .child(v_flex().id("cu-list").flex_1().min_h(0).p(8).gap(2).overflow_y_scrollbar().track_scroll(self.area)
      .when(!list.length, (el) => el.child(div().p(12).text_color(t.dim).child("No custom action for this kind of object.")))
      .children(list.map((a, i) => h_flex().id(`cu-${i}`)
      .h(32).flex_none().px(12).gap(10).items_center().rounded(6).cursor_pointer()
      .when(i === self.at, (el) => el.bg(t.selected)).when(i !== self.at, (el) => el.hover((s) => s.bg(t.hover)))
      .tooltip(a.argv.join(" "))
      .on_click((_e, cx) => { self.at = i; choose(self, a, cx); cx.notify(); })
      .child(div().flex_1().min_w(0).truncate().child(a.name))
      .when(Boolean(a.key), (el) => el.child(keyCap(t, a.key.replace("alt-", "⌥").toUpperCase())))
      .child(div().flex_none().text_size(SIZE.small).text_color(a.tag === "danger" ? RED : a.tag === "write" ? YELLOW : t.dim).child(TAGS[a.tag] ?? a.tag)))))
    .when(Boolean(self.asking), (el) => el.child(v_flex().flex_none().px(20).py(12).gap(6).border_t_1().border_color(t.border)
      .child(div().text_color(t.muted).child(`${self.asking.a.name} needs: ${self.asking.a.ask[self.asking.i]}${self.asking.a.ask.length > 1 ? ` (${self.asking.i + 1} of ${self.asking.a.ask.length})` : ""}`))
      .child(div().truncate().text_size(SIZE.small).text_color(t.dim).child(self.asking.a.argv.join(" ")))
      .child(h_flex().h(34).px(12).items_center().rounded(6).border_1().border_color(self.typing ? MAUVE : t.input).bg(t.background).child(Input.new(self.input).flex_1().h_full().text_color(t.foreground)))))
    .when(Boolean(list[self.at]) && !list[self.at].cluster, (el) => el.child(div().flex_none().px(20).pb(6).text_size(SIZE.small).text_color(YELLOW).child(NO_CLUSTER)))
    .child(h_flex().h(40).flex_none().px(20).gap(16).items_center().border_t_1().border_color(t.border).text_size(SIZE.small).text_color(t.muted)
      .children(self.running ? [div().child("Running…")] : self.error ? [div().min_w(0).truncate().text_color(RED).child(self.error)] : (self.asking ? [["↵", self.asking.i + 1 < self.asking.a.ask.length ? "next" : "run"], ["Esc", "leave the field"]] : [["j k", "choose"], ["↵", "run"], ["q", "close"]]).map(([k, label]) => h_flex().gap(6).items_center().child(keyCap(t, k)).child(label))));
}
