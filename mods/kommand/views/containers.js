// The containers of a pod (props {view: "containers", ctx, ns, name, prod, readOnly}), one a line: state, restarts, CPU and memory,
// image, ports. The keys act on the one chosen as they do on a pod: ↵ or l its logs, p the previous ones, s a shell, a its main
// process, f a port of it. The changes go through the same doors as the table's (views/confirm.js, views/term.js).
import { div } from "gpui-kit";
import { v_flex, h_flex, ScrollHandle } from "gpui-base";
import { props, openOverlay, checking } from "herdr";
import { call, poll } from "../api.js";
import { keyOf } from "../logic/keys.js";
import { moveTo } from "../logic/vim.js";
import { fmtOf } from "../logic/metrics.js";
import { fit, PEACH, RED, SIZE, TONE, YELLOW, keyCap, theme } from "./look.js";
import { waitPage } from "./emblem.js";
import { logsSpec } from "./logs.js";
import { confirmSpec } from "./confirm.js";
import { openShell } from "./term.js";

export const containersSpec = (p) => ({ mod: "kommand", kind: "dialog", width: 940, height: fit(420), props: { view: "containers", ...p } });
export const listOf = (self) => self.data?.containers ?? [];

export function init(self, cx) {
  const p = props() ?? {};
  self.at = 0; self.flash = null; self.area ??= ScrollHandle.new();
  self.poller = poll(self, cx, 3000, () => call("GET", `/v1/containers?${new URLSearchParams({ ctx: p.ctx ?? "", ns: p.ns ?? "", name: p.name ?? "" })}`));
  if (!checking()) cx.timer.after(0, () => self.handle?.focus());
}

/** "12m of 100m": what it uses, of what caps it, else of what it asked for. */
export function amount(kind, a) {
  const of = a?.limit ?? a?.request, say = fmtOf[kind];
  return a?.now == null ? (of == null ? "–" : `– of ${say(of)}`) : of == null ? `${say(a.now)}, no limit` : `${say(a.now)} of ${say(of)}`;
}

/** Why a key can't act on `c`, or null. */
export function whyNot(k, c, p) {
  if (!c) return "No container";
  if (["s", "a", "f"].includes(k) && p.readOnly) return `Read-only on ${p.ctx}`;
  if ((k === "s" || k === "a") && !c.running) return `${c.name} is not running`;
  if (k === "a" && !c.stdin) return `The main process of ${c.name} reads nothing: its logs show all it says`;
  if (k === "p" && !c.last) return `${c.name} has not restarted: no previous logs`;
  return null;
}

function act(self, k, cx) {
  const p = props() ?? {}, c = listOf(self)[self.at], why = whyNot(k, c, p);
  if (why) { self.flash = why; return; }
  const pod = { ctx: p.ctx, res: "v1/pods", kind: "Pod", ns: p.ns, name: p.name };
  if (k === "s" || k === "a") cx.spawn(() => openShell({ ...pod, container: c.name, attach: k === "a" }));
  else if (k === "f") openOverlay(confirmSpec({ ...pod, action: "forward", prod: p.prod, strict: p.strict, value: c.ports[0]?.port ?? "" }));
  else openOverlay(logsSpec({ ...pod, prod: p.prod, only: c.name, ...(k === "p" && { previous: true }) }));
}

export function onKey(self, e, cx) {
  const k = keyOf(e), list = listOf(self), to = moveTo(k, self.at, list.length, 8);
  self.flash = null;
  if (to !== undefined) { self.at = to; self.area.scroll_to_item(to); }
  else if (["enter", "l", "p", "s", "a", "f"].includes(k)) { if (!e.is_held) act(self, k === "enter" ? "l" : k, cx); }
  else return false;
  cx.stop_propagation(); cx.notify();
  return true;
}
export function keys(self) {
  const p = props() ?? {}, c = listOf(self)[self.at];
  return [["↵", "l", "logs"], ["p", "p", "prev. logs"], ["s", "s", "shell"], ["a", "a", "attach"], ["f", "f", "forward"]].map(([glyph, k, label]) => ({ glyph, label, why: whyNot(k, c, p) ?? undefined }));
}
export const subject = (self) => { const p = props() ?? {}; return { ctx: p.ctx, res: "v1/pods", kind: "Pod", ns: p.ns, name: p.name, container: listOf(self)[self.at]?.name }; };
export const about = (self) => { const c = listOf(self)[self.at]; return c ? [c.name, c.image, c.state, c.message, c.last && `Last run: ${c.last.reason} (code ${c.last.code}), ended ${c.last.at}`] : []; };

export function render(self) {
  const t = theme(), p = props() ?? {}, list = listOf(self);
  self.at = Math.max(0, Math.min(self.at, list.length - 1));
  const row = (c, i) => v_flex().id(`co-${c.name}`).flex_none().px(10).py(6).gap(2).rounded(6).cursor_pointer()
    .when(i === self.at, (el) => el.bg(t.selected)).when(i !== self.at, (el) => el.hover((s) => s.bg(t.hover)))
    .on_click((_e, cx) => { self.at = i; self.handle?.focus(); cx.notify(); })
    .child(h_flex().gap(10).items_center()
      .child(div().flex_none().text_color(TONE[c.tone] ?? t.dim).child("●"))
      .child(div().id(`co-n-${i}`).w(200).flex_none().truncate().tooltip(c.name).font_semibold().child(c.name))
      .child(div().id(`co-s-${i}`).flex_1().min_w(0).truncate().tooltip([c.kind, c.state].filter(Boolean).join(" · ")).text_color(TONE[c.tone] ?? t.muted).child([c.kind, c.state].filter(Boolean).join(" · ")))
      .child(div().w(80).flex_none().text_color(c.restarts ? YELLOW : t.dim).child(c.restarts === 1 ? "1 restart" : `${c.restarts} restarts`))
      .child(div().w(150).flex_none().text_color(t.muted).child(`CPU ${amount("cpu", c.cpu)}`))
      .child(div().w(170).flex_none().text_color(t.muted).child(`mem ${amount("mem", c.mem)}`)))
    .child(h_flex().pl(22).gap(10).text_size(SIZE.small).text_color(t.dim)
      .child(div().id(`co-i-${i}`).min_w(0).truncate().tooltip(c.image ?? "").child(c.image ?? ""))
      .when(c.ports.length > 0, (el) => el.child(div().flex_none().child(c.ports.map((x) => `${x.name ? `${x.name} ` : ""}${x.port}`).join(", ")))))
    .when(Boolean(c.message ?? c.last), (el) => el.child(div().id(`co-m-${i}`).pl(22).truncate().text_size(SIZE.small).text_color(t.muted).tooltip(c.message ?? "")
      .child(c.message ?? `Last run: ${c.last.reason ?? "ended"} (code ${c.last.code})`)));
  const empty = self.error ? div().text_color(RED).child(self.error.message) : waitPage(t);
  return v_flex().id("k-containers").size_full().p(20).gap(10).bg(t.popover).text_size(SIZE.body).text_color(t.foreground)
    .child(h_flex().flex_none().pr(30).gap(10).items_center()
      .child(div().id("co-title").min_w(0).truncate().tooltip(p.name ?? "").text_size(SIZE.title).font_semibold().child(`Containers of ${p.name}`))
      .child(div().flex_none().text_color(t.dim).child(p.ns ?? ""))
      .child(div().flex_none().text_color(p.prod ? PEACH : t.muted).child(p.prod ? `${p.ctx} · prod` : p.ctx ?? "")))
    .child(v_flex().id("co-list").flex_1().min_h(0).gap(2).overflow_y_scrollbar().track_scroll(self.area).children(list.length ? list.map(row) : [empty]))
    .child(h_flex().flex_none().gap(14).items_center().text_size(SIZE.small)
      .children(self.flash ? [div().text_color(YELLOW).child(self.flash)] : keys(self).map((k) => h_flex().id(`co-k-${k.glyph}`).gap(5).items_center().when(Boolean(k.why), (el) => el.tooltip(k.why))
        .child(keyCap(t, k.glyph, !k.why)).child(div().text_color(k.why ? t.dim : t.muted).child(k.label)))));
}
