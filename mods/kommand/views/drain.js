// Emptying a node (props {view: "drain", ctx, name, strict, prod}): first what will happen (/v1/nodes/drain-plan:
// who leaves, what is lost or can't start elsewhere, what a PodDisruptionBudget holds), then, once confirmed, how it goes.
// kommandd does the work: closing this dialog stops nothing; ctrl-o on the node, or the line under the
// table, shows it again. Pods gone for good, or that won't start on another node, must be accepted (space)
// before the button is on; kommandd refuses if the cluster has changed since the plan shown.
import { div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input } from "gpui-base";
import { props, closeOverlay, checking } from "herdr";
import { call, poll } from "../api.js";
import { keyOf } from "../logic/keys.js";
import { hardOf, acceptOf, planLines, planSummary, acceptText, roomLines, stayText, progressLines, progressText, parseDrain, drainText } from "../logic/nodes.js";
import { fit, MAUVE, PEACH, RED, YELLOW, GREEN, SIZE, theme, TONE, keyCap, accented } from "./look.js";
import { area, scrollKey, field } from "./frame.js";

export const drainSpec = (p) => ({ mod: "kommand", kind: "dialog", modal: true, width: 820, height: fit(640), props: { view: "drain", ctx: p.ctx, name: p.name, strict: p.strict, prod: p.prod } });
export const READ_MS = 700; // a ↵ typed before the plan could be read starts nothing

export function init(self, cx) {
  const p = props() ?? {};
  self.strict = Boolean(p.strict); self.typed = ""; self.accepted = false; self.sending = false; self.closed = false;
  self.plan = null; self.planAt = 0; self.problem = null; self.followed = null; self.seen = null; self.missed = 0; self.lost = false;
  self.how = {}; self.howInput = field(self, InputState.new({ placeholder: "grace=30 timeout=60" }));
  self.howInput.on("change", (_e, cx) => { self.how = parseDrain(self.howInput.value()); cx.notify(); });
  self.howInput.on("submit", (_e, cx) => { self.howInput.blur(); self.handle?.focus(); cx.notify(); });
  self.input = field(self, InputState.new({ placeholder: p.name ?? "" }));
  self.input.on("change", (_e, cx) => { self.typed = self.input.value().trim(); cx.notify(); });
  self.input.on("submit", (_e, cx) => start(self, cx));
  self.poller = poll(self, cx, 1000, async () => {
    const r = await call("GET", `/v1/nodes/activity?${new URLSearchParams({ ctx: p.ctx ?? "" })}`);
    if (r.ok) watch(self, r.data, cx);
    return r;
  });
  if (checking()) return;
  cx.timer.after(0, () => (self.strict ? self.input.focus() : self.handle?.focus()));
  loadPlan(self, cx);
}

export function close(self) { self.closed = true; self.input?.release(); self.howInput?.release(); }
export function command(self, c) { if (c === "focus" && self.strict && !drainOf(self)) self.input.focus(); }

/**
 * The drain followed here is no longer listed: kommandd restarted (then nothing goes on), or it was over and
 * removed. Back to a new plan, nothing kept: ↵ must not start again what it was about to close.
 */
export function watch(self, data, cx) {
  const p = props() ?? {};
  const d = (data?.drains ?? []).find((d) => d.ctx === p.ctx && d.node === p.name);
  if (d?.state === "running") self.followed = d.id;
  if (d && d.id === self.followed) { self.seen = d.state; self.missed = 0; return; }
  // just asked: it may not be listed yet
  if (self.followed === null || (self.seen === null && ++self.missed < 3)) return;
  self.lost = self.seen === null || self.seen === "running";
  self.followed = null; self.seen = null; self.missed = 0; self.problem = null;
  forget(self);
  loadPlan(self, cx);
}

/** What was accepted and typed was for one drain. */
function forget(self) {
  self.plan = null; self.accepted = false; self.typed = "";
  self.input.set_value("");
}

function loadPlan(self, cx) {
  const p = props() ?? {};
  self.plan = null; self.accepted = false;
  cx.spawn(async (cx) => {
    const r = await call("GET", `/v1/nodes/drain-plan?${new URLSearchParams({ ctx: p.ctx ?? "", name: p.name ?? "" })}`);
    if (self.closed) return;
    if (r.ok && Array.isArray(r.data?.leaving)) { self.plan = r.data; self.planAt = Date.now(); }
    else self.problem = { message: r.message ?? "Unexpected answer from kommandd", raw: r.raw };
    cx.notify();
  });
}

/** This node's drain: the running one, or the one followed here once it is over (an older one is history). */
export function drainOf(self) {
  const p = props() ?? {};
  const d = (self.data?.drains ?? []).find((d) => d.ctx === p.ctx && d.node === p.name);
  if (d?.state === "running") self.followed = d.id;
  return d && d.id === self.followed ? d : null;
}

export const canStart = (self, p) => Boolean(self.plan) && !self.sending && !drainOf(self) && Date.now() - self.planAt >= READ_MS
  && !self.how.error && (!hardOf(self.plan).length || self.accepted) && (!self.strict || self.typed === p.name);

export function start(self, cx) {
  const p = props() ?? {};
  if (!canStart(self, p)) return;
  self.sending = true; self.problem = null; self.lost = false;
  cx.notify();
  const body = { ctx: p.ctx, name: p.name, accept: acceptOf(self.plan), ...self.how, confirm: { confirmed: true, typed: self.strict ? self.typed : null } };
  cx.spawn(async (cx) => {
    const r = await call("POST", "/v1/actions/drain", body);
    self.sending = false;
    if (self.closed) return;
    if (r.ok) { self.followed = r.data?.id ?? null; self.seen = null; self.missed = 0; forget(self); self.handle?.focus(); }
    else {
      self.problem = { message: r.message ?? "Refused by kommandd", raw: r.raw };
      if (r.status === 412 && r.data?.expect) { self.strict = true; self.input.focus(); }
      if (r.data?.error === "plan_changed") loadPlan(self, cx); // another pod or loss since
    }
    self.poller.refresh();
    cx.notify();
  });
}

export function stop(self, cx) {
  const d = drainOf(self);
  if (d?.state !== "running") return;
  cx.spawn(async (cx) => {
    const r = await call("DELETE", `/v1/drains/${d.id}?${new URLSearchParams({ ctx: d.ctx })}`);
    if (!r.ok) self.problem = { message: r.message, raw: r.raw };
    self.poller.refresh();
    cx.notify();
  });
}

function accept(self, cx) {
  if (hardOf(self.plan).length) self.accepted = !self.accepted;
  cx.notify();
}

export function onKey(self, e, cx) {
  const k = keyOf(e), d = drainOf(self);
  if (k === "enter" && !e.is_held) { if (d) { if (d.state !== "running") closeOverlay(props()?.overlay); } else start(self, cx); }
  else if (k === "space" && !d && !e.is_held) accept(self, cx);
  else if (k === "ctrl-d" && d && !e.is_held) stop(self, cx);
  else if (k === "o" && !d && !self.typing) self.howInput.focus();
  else if (k === "i" && self.strict && !d && !self.typing) self.input.focus();
  else if (self.typing || !scrollKey(self, k, cx)) return false;
  cx.stop_propagation();
  return true;
}
export function keys(self) {
  const d = drainOf(self);
  if (d) return d.state === "running" ? [{ glyph: "ctrl-d", label: "stop the drain" }] : [{ glyph: "↵", label: "close" }];
  return [{ glyph: "↵", label: "drain the node" }, hardOf(self.plan).length && { glyph: "space", label: "accept the losses listed" }, { glyph: "o", label: "time given to each pod, and before giving up" }, self.strict && { glyph: "i", label: "back to the field" }].filter(Boolean);
}

export function render(self) {
  const t = theme(), p = props() ?? {}, d = drainOf(self);
  const hard = hardOf(self.plan), room = roomLines(self.plan), lines = d ? progressLines(d) : planLines(self.plan);
  const button = (id, text, primary, on, onClick) => h_flex().id(id).h(32).px(14).items_center().rounded(6).flex_none()
    .when(primary && on, (el) => accented(el).cursor_pointer())
    .when(primary && !on, (el) => el.bg(t.raised).text_color(t.dim))
    .when(!primary, (el) => el.border_1().border_color(t.border).cursor_pointer().hover((s) => s.bg(t.hover)))
    .when(on, (el) => el.on_click(onClick))
    .child(div().font_semibold().child(text));
  const row = (l, i) => h_flex().id(`dr-${i}`).min_h(22).flex_none().gap(10).items_start()
    .child(div().w(300).flex_none().truncate().tooltip(l.name).child(l.name))
    .child(div().flex_1().min_w(0).text_size(SIZE.small).text_color(TONE[l.tone] ?? t.dim).child(l.text));
  const over = d && d.state !== "running";
  const head = d ? [progressText(d), d.message].filter(Boolean).join(" · ") : self.plan ? planSummary(self.plan) : self.problem ? "" : self.followed !== null ? "Drain started…" : "Reading the node's pods…";
  return v_flex().id("k-drain").size_full().p(20).gap(10).bg(t.popover).text_size(SIZE.body).text_color(t.foreground)
    .child(h_flex().flex_none().pr(30).gap(10).items_center()
      .child(div().id("dr-title").min_w(0).truncate().tooltip(p.name ?? "").text_size(SIZE.title).font_semibold().child(d ? `Draining node ${p.name}` : `Drain node ${p.name}?`))
      .child(div().flex_none().text_color(p.prod ? PEACH : t.muted).font_semibold().child(p.prod ? `${p.ctx} · prod` : p.ctx ?? "")))
    .child(div().flex_none().text_color(over ? (d.state === "done" ? GREEN : YELLOW) : t.foreground).child(head))
    .when(!d && Boolean(self.plan), (el) => el.child(div().flex_none().text_size(SIZE.small).text_color(t.dim)
      .child(["The node is cordoned first, and stays so afterwards: o in Nodes uncordons it.", stayText(self.plan)].filter(Boolean).join(" "))))
    .when(!d && self.lost, (el) => el.child(div().flex_none().text_color(YELLOW)
      .child(`Drain interrupted: kommandd restarted${self.plan ? (self.plan.cordoned ? ", node still cordoned" : ", node open") : ""}. Here is the new plan.`)))
    .when(!d, (el) => el.children(room.map((l) => div().flex_none().text_color(TONE[l.tone] ?? t.muted).child(l.text))))
    .when(!d && Boolean(self.plan?.budgets_unknown), (el) => el.child(div().flex_none().text_color(YELLOW).tooltip(self.plan.budgets_unknown)
      .child("PodDisruptionBudgets can't be read: they will be respected, but there is no telling which ones will block.")))
    .child(area(self, "dr-list", v_flex().p(8).gap(2).children(lines.map(row))).rounded(6).border_1().border_color(t.border).bg(t.background))
    .when(!d && hard.length > 0, (el) => el.child(h_flex().id("dr-accept").flex_none().gap(8).items_center().cursor_pointer()
      .on_click((_e, cx) => accept(self, cx))
      .child(keyCap(t, "space"))
      .child(div().text_color(self.accepted ? RED : t.foreground).id("dr-accepts").flex_1().min_w(0).max_h(66).overflow_y_scrollbar().child(`${self.accepted ? "☑" : "☐"} I accept: ${acceptText(self.plan)}`))))
    .when(!d, (el) => el.child(h_flex().flex_none().gap(10).items_center()
      .child(keyCap(t, "o"))
      .child(h_flex().w(200).h(30).px(10).items_center().rounded(6).border_1().border_color(self.how.error ? RED : t.input).bg(t.background).child(Input.new(self.howInput).flex_1().h_full().text_color(t.foreground)))
      .child(div().flex_1().min_w(0).truncate().text_size(SIZE.small).text_color(self.how.error ? RED : t.dim).child(self.how.error ?? drainText(self.how)))))
    .when(!d && self.strict, (el) => el.child(h_flex().flex_none().gap(10).items_center()
      .child(div().id("dr-type").min_w(0).max_w(360).truncate().tooltip(p.name ?? "").text_color(t.muted).child(`Type "${p.name}":`))
      .child(h_flex().flex_1().h(32).px(10).items_center().rounded(6).border_1().border_color(self.typed === p.name ? MAUVE : t.input).bg(t.background)
        .child(Input.new(self.input).flex_1().h_full().text_color(t.foreground)))))
    .when(Boolean(self.problem ?? self.error), (el) => el.child(div().id("dr-problem").flex_none().text_color(RED)
      .when(Boolean((self.problem ?? self.error).raw), (x) => x.tooltip((self.problem ?? self.error).raw)).child((self.problem ?? self.error).message)))
    .child(h_flex().flex_none().gap(10).items_center()
      .child(div().flex_1().text_size(SIZE.small).text_color(t.dim).child(d && !over ? "The drain goes on if you close this window." : ""))
      .child(button("dr-close", over ? "Close · ↵" : d ? "Close · q" : self.typing ? "Cancel" : "Cancel · q", false, true, () => closeOverlay(p.overlay)))
      .when(Boolean(d) && !over, (el) => el.child(button("dr-stop", "Stop · ctrl-d", true, true, (_e, cx) => stop(self, cx))))
      .when(!d, (el) => el.child(button("dr-start", self.sending ? "Starting…" : "Drain · ↵", true, Boolean(self.plan) && !self.sending && (!hard.length || self.accepted) && (!self.strict || self.typed === p.name), (_e, cx) => start(self, cx)))));
}
