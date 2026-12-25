// One object's CPU and memory (props {view: "metrics", ctx, res, kind, ns, name}): now, against its limit,
// request or the node's allocatable, and the curve: what kommandd has kept (20 min), or Prometheus' when the
// cluster has one in kommandd.toml (←→ change the period). No metrics-server: a sentence says so.
import { stamp } from "../logic/text.js";
import { div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { props, checking } from "herdr";
import { call, poll } from "../api.js";
import { keyOf } from "../logic/keys.js";
import { columnsOf, fmtOf, sharesOf, toneOf } from "../logic/metrics.js";
import { fit, MAUVE, RED, YELLOW, SIZE, theme } from "./look.js";
import { waitPage } from "./emblem.js";
import { area, scrollKey } from "./frame.js";

export const metricsSpec = (p) => ({ mod: "kommand", kind: "dialog", width: 720, height: fit(480), props: { view: "metrics", ...p } });
export const SPANS = [{ label: "recent" }, { label: "1 h", s: 3600 }, { label: "6 h", s: 21600 }, { label: "24 h", s: 86400 }];
const CHART_H = 96;

export function init(self, cx) {
  const p = props() ?? {};
  self.at = 0; self.showRaw = false;
  self.poller = poll(self, cx, 10000, () => {
    const q = new URLSearchParams({ ctx: p.ctx ?? "", res: p.res ?? "", ns: p.ns ?? "", name: p.name ?? "" });
    const s = SPANS[self.at].s;
    if (s) q.set("span", String(s));
    return call("GET", `/v1/metrics?${q}`);
  }, { key: () => String(self.at) });
  if (!checking()) cx.timer.after(0, () => self.handle?.focus());
}

export const reading = true;
export function onKey(self, e, cx) {
  const k = keyOf(e);
  if ((k === "left" || k === "right") && self.prometheus) self.at = Math.max(0, Math.min(SPANS.length - 1, self.at + (k === "right" ? 1 : -1)));
  else if (k === "r") self.showRaw = !self.showRaw;
  else if (!scrollKey(self, k, cx)) return false;
  cx.stop_propagation();
  cx.notify();
  return true;
}
export const keys = (self) => [self.prometheus && { glyph: "← →", label: "period" }, { glyph: "r", label: "show the raw error, if any" }].filter(Boolean);

const hour = (t) => stamp(t * 1000).slice(11);

/** `full`: what the top of the chart stands for; else its highest point (a node: all it can allocate). */
function chart(t, kind, label, a, points, full) {
  const cols = columnsOf(points, kind === "cpu" ? 1 : 2), max = Math.max(...cols, 0), top = Math.max(max, full ?? 0);
  const tone = { bad: RED, warn: YELLOW }[toneOf(a, kind)];
  return v_flex().flex_none().gap(6)
    .child(h_flex().gap(10).items_center()
      .child(div().w(70).flex_none().text_color(t.muted).child(label))
      .child(div().flex_none().font_semibold().text_size(SIZE.title).text_color(tone ?? t.foreground).child(a ? fmtOf[kind](a.now) : "—"))
      .child(div().flex_1().min_w(0).truncate().text_color(t.dim).child(a ? sharesOf(kind, a).join(" · ") : "no measurement right now")))
    .when(cols.length > 1, (el) => el
      .child(h_flex().h(CHART_H).items_end().gap(2).border_b_1().when(full > 0, (x) => x.border_t_1()).border_color(t.border)
        .children(cols.map((v) => div().flex_1().min_w(0).h(top > 0 ? Math.max(1, (v / top) * CHART_H) : 1).rounded_t(2).bg(`${tone ?? MAUVE}66`))))
      .child(h_flex().text_size(SIZE.small).text_color(t.dim)
        .child(div().flex_1().child(hour(points[0][0])))
        .child(div().flex_1().child(`highest: ${fmtOf[kind](max)}`))
        .child(div().flex_none().child(hour(points.at(-1)[0])))));
}

export function render(self) {
  const t = theme(), p = props() ?? {}, d = self.data;
  if (d) self.prometheus = Boolean(d.prometheus);
  const problem = self.error ?? d?.error ?? null;
  const points = Array.isArray(d?.points) ? d.points : [];
  const none = d && !d.usage && !points.length && !d.error;
  const waiting = d?.note?.state === "ok" ? "No measurement for this object yet." : "Measuring…";
  const raw = problem?.raw ?? (none ? d.note?.raw : null);
  return v_flex().id("k-metrics").size_full().p(20).gap(16).bg(t.popover).text_size(SIZE.body).text_color(t.foreground)
    .child(h_flex().flex_none().pr(30).gap(10).items_center()
      .child(div().id("mx-title").min_w(0).truncate().tooltip([p.name, p.ns, p.ctx].filter(Boolean).join("\n")).text_size(SIZE.title).font_semibold().child(`${p.kind ?? ""} ${p.name ?? ""}`))
      .child(div().flex_1().min_w(0).truncate().text_color(t.dim).child([p.ns, p.ctx].filter(Boolean).join(" · ")))
      .when(Boolean(self.prometheus), (el) => el.children(SPANS.map((s, i) => div().id(`mx-${i}`).flex_none().px(8).rounded(6).cursor_pointer()
        .when(i === self.at, (x) => x.bg(t.selected).font_semibold()).hover((x) => x.bg(t.hover))
        .on_click((_e, cx) => { self.at = i; cx.notify(); }).child(s.label)))))
    .child(area(self, "mx-body", v_flex().gap(14)
    .when(Boolean(problem), (el) => el.child(div().flex_none().text_color(RED).child(problem.message)))
    .when(!d && !problem, (el) => el.child(waitPage(t)))
    .when(Boolean(none), (el) => el.child(div().text_color(t.muted).child(d.note?.message ?? waiting)))
    .when(Boolean(raw), (el) => el.child(div().flex_none().text_size(SIZE.small).text_color(t.dim).child(self.showRaw ? raw : "r: show details")))
    .when(Boolean(d) && !none, (el) => el.child(chart(t, "cpu", "CPU", d.usage?.cpu, points, p.kind === "Node" ? d.usage?.cpu?.allocatable : null)).child(chart(t, "mem", "Memory", d.usage?.mem, points, p.kind === "Node" ? d.usage?.mem?.allocatable : null)))))
    .child(div().flex_none().text_size(SIZE.small).text_color(t.dim)
      .child(self.prometheus ? "← → period · q close · ? keys" : "last 20 minutes at most; longer with `prometheus` in kommandd.toml · q close"));
}
