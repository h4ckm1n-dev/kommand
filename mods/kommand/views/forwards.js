// The port-forwards kommandd keeps (props {view: "forwards"}), on every cluster: ↵ opens one in the
// browser, ctrl-d stops it. They outlive the pane that asked for them, not kommandd. A stopped one stays
// listed with its reason until removed. Opened from the top bar's count or the palette; `f` makes one.
import { div } from "gpui-kit";
import { v_flex, h_flex, ScrollHandle } from "gpui-base";
import { exec, checking } from "herdr";
import { call, poll } from "../api.js";
import { keyOf } from "../logic/keys.js";
import { moveTo } from "../logic/vim.js";
import { fit, MAUVE, RED, GREEN, SIZE, theme } from "./look.js";
import { waitPage } from "./emblem.js";

export const forwardsSpec = () => ({ mod: "kommand", kind: "dialog", width: 680, height: fit(380), props: { view: "forwards" } });
export const urlOf = (f) => `http://127.0.0.1:${f.local}`;
export const listOf = (self) => (Array.isArray(self.data) ? self.data : []);

export function init(self, cx) {
  self.at = 0; self.flash = null; self.area ??= ScrollHandle.new();
  self.poller = poll(self, cx, 2000, () => call("GET", "/v1/forwards"));
  if (!checking()) cx.timer.after(0, () => self.handle?.focus());
}

export function open(self, f, cx) {
  if (f.stopped) { self.flash = "Port forward stopped: nothing to open."; return; }
  cx.spawn(async (cx) => {
    const r = await exec("/usr/bin/open", [urlOf(f)]).catch((e) => ({ code: 1, stderr: e?.message ?? String(e) }));
    if (r.code !== 0) { self.flash = `Browser: ${r.stderr || "failed"}`; cx.notify(); }
  });
}

export function stop(self, f, cx) {
  cx.spawn(async (cx) => {
    const r = await call("DELETE", `/v1/forwards/${f.id}`);
    if (r.ok || r.status === 404) self.data = listOf(self).filter((x) => x.id !== f.id);
    else self.flash = r.message;
    self.poller.refresh();
    cx.notify();
  });
}

export function onKey(self, e, cx) {
  const k = keyOf(e), list = listOf(self), f = list[self.at];
  const to = moveTo(k, self.at, list.length, 8);
  if (to !== undefined) { self.at = to; self.area.scroll_to_item(to); }
  else if (k === "enter" && f) open(self, f, cx);
  else if (k === "ctrl-d" && f && !e.is_held) stop(self, f, cx);
  else return false;
  cx.stop_propagation();
  cx.notify();
  return true;
}
export const keys = () => [{ glyph: "↵", label: "open in the browser" }, { glyph: "ctrl-d", label: "stop the port forward, or remove it" }];

export function render(self) {
  const t = theme(), list = listOf(self);
  self.at = Math.max(0, Math.min(self.at, list.length - 1));
  const action = (id, text, onClick) => div().id(id).flex_none().px(8).rounded(6).cursor_pointer().text_color(MAUVE).hover((s) => s.bg(t.hover)).on_click(onClick).child(text);
  const row = (f, i) => h_flex().id(`fw-${f.id}`).min_h(32).flex_none().px(10).gap(10).items_center().rounded(6)
    .when(i === self.at, (el) => el.bg(t.selected))
    .on_click((_e, cx) => { self.at = i; cx.notify(); })
    .child(div().flex_none().text_color(f.stopped ? RED : GREEN).child("●"))
    .child(div().flex_none().font_semibold().child(`127.0.0.1:${f.local}`))
    .child(div().flex_1().min_w(0).truncate().text_color(t.muted).tooltip([`${f.ns}/${f.name}:${f.remote}`, f.ctx, f.stopped].filter(Boolean).join("\n"))
      .child(`→ ${f.kind === "service" ? "Service" : "Pod"} ${f.ns}/${f.name}:${f.remote} · ${f.stopped ?? f.ctx}`))
    .when(!f.stopped, (el) => el.child(action(`fw-open-${f.id}`, "open", (_e, cx) => open(self, f, cx))))
    .child(action(`fw-stop-${f.id}`, f.stopped ? "remove" : "stop", (_e, cx) => stop(self, f, cx)));
  const empty = self.error ? div().text_color(RED).child(self.error.message)
    : self.data ? div().text_color(t.dim).child("No port forward. In Resources, f on a pod or a service opens one.") : waitPage(t);
  return v_flex().id("k-forwards").size_full().p(20).gap(10).bg(t.popover).text_size(SIZE.body).text_color(t.foreground)
    .child(div().flex_none().text_size(SIZE.title).font_semibold().child("Port forwards"))
    .child(v_flex().id("fw-list").flex_1().min_h(0).gap(2).overflow_y_scrollbar().track_scroll(self.area)
      .children(list.length && !self.error ? list.map(row) : [empty]))
    .child(h_flex().flex_none().text_size(SIZE.small).text_color(t.dim)
      .child(self.flash ?? "j k choose · ↵ open in the browser · ctrl-d stop · q close · ? keys"));
}
