// Nodes: how full each is, in requests (what the scheduler counts) and in use, what presses it, what differs between
// them. A few nodes: a card each, from `describe`. Many: how they spread, and the table.
import { div } from "gpui-kit";
import { h_flex, v_flex } from "gpui-base";
import { setShared } from "herdr";
import { call, setNs } from "../../api.js";
import { fmtInt } from "../../logic/charts.js";
import { fmtOf, fmtMem, marksOf, toneOf } from "../../logic/metrics.js";
import { exactName } from "../../logic/ops.js";
import { cellAt } from "../../logic/tables/pods.js";
import { factsOf, pressuresOf, nodeOf, tenths, median, imbalance } from "../../logic/tables/nodes.js";
import { donut, limitBar, sparkline, TONE } from "../charts.js";
import { MAUVE, SIZE } from "../look.js";
import { arrange, whole, filterBy, stateWord, usageCell, block, line, stripBox, GLYPH } from "./parts.js";
import { tallyPods } from "./pods.js";
import { link } from "../links.js";

const RES = "v1/nodes", FEW = 4, CARD_W = 300, CARD_H = 224, TOP_H = 126, TALL = 740, STRIP_H = 104, FACTS_MS = 60_000, PRESSURES_MS = 30_000;
const GAP = 24; // on each side of the line between two nodes
const COLS = { name: { w: 170 }, status: { w: 190 }, roles: { w: 110 }, pods: { w: 76 }, cpu: { w: 182 }, mem: { w: 182 }, version: { w: 120 }, age: { w: 44 } };
const NARROW = { name: { w: 130 }, status: { w: 190 }, cpu: { w: 92 }, mem: { w: 92 }, pods: { w: 76 }, roles: { w: 110 }, age: { w: 44 }, version: { w: 120 } };
const LABEL = { cpu: "CPU", mem: "Memory" };

/** Every node read, or null. */
const listOf = (self) => self.look?.list?.value ?? null;
const about = (self, columns, row, usage) => nodeOf(columns, row, usage, { tally: self.look?.tally?.value, facts: self.look?.facts?.get(row.name) ?? null, pressures: self.look?.pressures });

/** describe of each node, every FACTS_MS, one after the other; one that fails is unknown. */
function readFacts(self, cx, ctx, names) {
  const look = self.look, key = names.join();
  if (look.factsBusy || (key === look.factsKey && Date.now() - look.factsAt < FACTS_MS)) return;
  look.factsBusy = true; look.factsKey = key; look.factsAt = Date.now();
  cx.spawn(async (cx) => {
    const out = new Map();
    for (const name of names) {
      const r = await call("GET", `/v1/describe?${new URLSearchParams({ ctx, res: RES, ns: "", name })}`);
      if (self.closed || self.look !== look) return;
      if (r.ok && typeof r.data?.text === "string") out.set(name, factsOf(r.data.text));
    }
    look.facts = out; look.factsBusy = false;
    cx.notify();
  });
}
function readPressures(self, cx, ctx) {
  const look = self.look;
  if (Date.now() - (look.pressuresAt ?? -Infinity) < PRESSURES_MS) return;
  look.pressuresAt = Date.now();
  cx.spawn(async (cx) => {
    const r = await call("GET", `/v1/incidents?${new URLSearchParams({ ctx, ns: "" })}`);
    if (self.closed || self.look !== look) return;
    look.pressures = pressuresOf(r.ok ? r.data : null);
    if (!look.pressures) look.pressuresAt += 5000 - PRESSURES_MS; // not read yet: again in 5 s
    cx.notify();
  });
}

const share = (v) => (v === null ? "–" : `${v}%`);
/** One resource of a card: use as the bar, requests as its tick, against what the node can give. */
function gaugeOf(t, n, kind, usage, w) {
  const x = n[kind], fmt = fmtOf[kind], tone = toneOf({ pct_allocatable: x.usedPct }, kind), asked = x.requestPct >= 90 ? "warn" : null;
  const say = (label, v, color) => h_flex().gap(5).child(div().text_color(t.dim).child(label)).child(div().text_color(color ?? t.foreground).child(v));
  return v_flex().gap(5)
    .child(h_flex().items_center().gap(8).child(div().w(62).flex_none().text_color(t.muted).child(LABEL[kind]))
      .child(div().font_semibold().text_color(tone ? TONE[tone] : t.foreground).child(x.used === null ? "–" : fmt(x.used)))
      .child(div().text_size(SIZE.small).text_color(t.dim).child(`of ${x.allocatable === null ? "–" : fmt(x.allocatable)}`))
      .child(div().flex_1()).child(sparkline(`${n.uid}-${kind}-t`, usage?.[kind]?.spark, { width: 72, height: 16, color: tone ? TONE[tone] : t.muted, fmt })))
    .child(limitBar(`${n.uid}-${kind}-b`, { used: x.used, request: x.request, limit: x.allocatable }, { width: w, height: 8, fmt, kind, text: `used ${share(x.usedPct)}, requested ${share(x.requestPct)} (the line) of what the node can allocate` }))
    .child(h_flex().gap(14).text_size(SIZE.small).child(say("used", share(x.usedPct), tone && TONE[tone])).child(say("requested", `${x.atLeast ? "≥ " : ""}${share(x.requestPct)}`, asked && TONE[asked]))
      .when(x.limitsPct !== null, (el) => el.child(say("limits", share(x.limitsPct)))));
}

/** Opens a pod in this same table. */
function showPod(p, cx) {
  setNs(p.ns);
  setShared("kommand.res", { id: "v1/pods", kind: "Pod", namespaced: true });
  setShared("kommand.find", { res: "v1/pods", name: p.name, at: Date.now() });
  cx.notify();
}
/** The pods that use most of the node's memory: what to look at, or move, when it is full. */
function biggest(t, n) {
  const max = n.biggest?.[0]?.mem ?? 0;
  return v_flex().flex_none().gap(2).pt(8).border_t_1().border_color(t.border)
    .child(div().text_size(SIZE.small).text_color(t.dim).child(n.biggest?.length ? "Using the most memory" : n.pods === 0 ? "No pod" : n.biggest ? "Pods not measured" : "Pods not read"))
    .children((n.biggest ?? []).map((p) => link(h_flex().id(`big-${p.ns}-${p.name}`).h(20).px(4).mx(-4).gap(10).items_center().rounded(4).text_size(SIZE.small).cursor_pointer()
      .hover((s) => s.bg(t.hover)).tooltip(`${p.ns}/${p.name}: show this pod`)
      .child(div().w(46).flex_none().child(fmtMem(p.mem))).child(div().w(64).flex_none().child(div().h(5).rounded(2).bg(t.dim).w(Math.max(2, Math.round((p.mem / max) * 64)))))
      .child(div().flex_1().min_w(0).truncate().text_color(t.muted).child(p.name)), (cx) => { cx.stop_propagation?.(); showPod(p, cx); })));
}

function nodeEl(self, t, n, usage, w, tall, rows) {
  const on = rows[self.at]?.uid === n.uid, full = n.pods !== null && n.room ? n.pods / n.room : 0;
  return v_flex().id(`node-${n.name}`).w(w).h(CARD_H + (tall ? TOP_H : 0)).flex_none().py(8).gap(12).cursor_pointer()
    .on_click((_e, cx) => { if (rows.some((r) => r.uid === n.uid)) self.selUid = n.uid; self.handle?.focus(); cx.notify(); })
    .child(h_flex().gap(8).items_center().child(div().max_w(w / 2).truncate().font_semibold().text_size(SIZE.title).text_color(on ? MAUVE : t.foreground).child(n.name)).child(div().id(`node-${n.name}-state`).flex_1().min_w(0).text_size(SIZE.small).tooltip(n.text).child(stateWord(t, n.tone, n.text.replace(/^Ready, /, ""))))
      .child(div().flex_none().text_size(SIZE.small).text_color(full >= 0.9 ? TONE.warn : t.muted).child(n.room ? `${n.pods ?? "–"} of ${n.room} pods` : `${n.pods ?? "–"} pods, limit unknown`)))
    .child(gaugeOf(t, n, "cpu", usage, w)).child(gaugeOf(t, n, "mem", usage, w))
    .child(div().flex_none().child(line(t, `node-${n.name}-taints`, [n.roles, n.taints === null ? "taints unknown" : n.taints.length ? `taints: ${n.taints.join(", ")}` : "no taint"].filter(Boolean).join(" · "), { color: n.taints?.length ? t.foreground : t.dim })))
    .when(tall, (el) => el.child(biggest(t, n)));
}

/** How many nodes at each tenth of a resource; those over its thresholds in their colour. */
function spread(self, t, nodes, kind, drawn) {
  const [warn, bad] = marksOf(kind), values = nodes.map((n) => n[kind].usedPct), bars = tenths(values), max = Math.max(...bars, 1), known = values.filter((v) => v !== null).length, hot = nodes.filter((n) => n[kind].usedPct >= warn).sort((a, b) => b[kind].usedPct - a[kind].usedPct);
  if (!known) return block(`nodes-${kind}`, line(t, `nodes-${kind}-t`, `${LABEL[kind]} not measured`, { strong: true }));
  const text = bars.map((n, i) => (n ? `${n} between ${i * 10} and ${i === 9 ? "100" : i * 10 + 10}%` : null)).filter(Boolean).join(", ");
  return h_flex().flex_1().min_w(0).gap(12).items_center()
    .when(drawn, (el) => el.child(v_flex().flex_none().gap(2)
      .child(h_flex().id(`nodes-${kind}-h`).h(40).gap(2).items_end().tooltip(text).accessibility_label(text)
        .children(bars.map((n, i) => div().w(9).h(n ? Math.max(3, Math.round((n / max) * 40)) : 1).rounded(1).bg(!n ? t.border : i * 10 >= bad ? TONE.bad : i * 10 >= warn ? TONE.warn : t.muted))))
      .child(h_flex().w(108).justify_between().text_size(SIZE.micro).text_color(t.dim).child("0").child("100%"))))
    .child(block(`nodes-${kind}`, line(t, `nodes-${kind}-t`, `${LABEL[kind]}: median ${median(values)}%`, { strong: true, color: t.foreground }),
      hot.length ? line(t, `nodes-${kind}-hot`, `${fmtInt(hot.length)} at ${warn}% or more`, { color: TONE[hot[0][kind].usedPct >= bad ? "bad" : "warn"] }) : line(t, `nodes-${kind}-hot`, `none at ${warn}%`),
      hot.length > 0 && line(t, `nodes-${kind}-top`, `${hot[0][kind].usedPct}% ${hot[0].name}`, { on_pick: (cx) => filterBy(self, RES, exactName(hot[0].name), cx) }),
      known < nodes.length && line(t, `nodes-${kind}-no`, `${nodes.length - known} not measured`, { color: t.dim })));
}

export const nodes = {
  tick(self, cx, q) {
    whole(self, cx, "list", q, () => ({ columns: [], rows: [], items: {} }), (v, p) => ({ columns: p.columns, rows: [...v.rows, ...p.rows], items: { ...v.items, ...p.metrics?.items } }));
    const l = listOf(self);
    if (!l) return;
    tallyPods(self, cx, "tally", { ctx: q.ctx, res: { id: "v1/pods", namespaced: true }, ns: "" }, false);
    if (l.rows.length <= FEW) readFacts(self, cx, q.ctx, l.rows.map((r) => r.name));
    readPressures(self, cx, q.ctx); // also for a node whose describe is refused
  },

  columns: (cols, width) => arrange([...cols.map((c, index) => ({ index, ...c })), { name: "Pods", type: "string", priority: 0, index: -2 }], width < 950 ? NARROW : COLS),

  cell(self, t, c, r) {
    const usage = self.table.metrics?.items?.[r.uid], n = about(self, self.table.columns, r, usage);
    if (c.type === "cpu" || c.type === "mem") {
      const x = n[c.type];
      return usageCell(t, `res-${c.type}-${r.uid}`, c.type, usage?.[c.type], { width: c.w < 100 ? 0 : 88, request: x.request, extra: [`requested by pods: ${x.atLeast ? "at least " : ""}${share(x.requestPct)} (the line)`] });
    }
    switch (c.name.toLowerCase()) {
      case "status": return div().id(`res-st-${r.uid}`).min_w(0).tooltip(n.text).child(stateWord(t, n.tone, n.text));
      case "roles": return div().truncate().text_color(t.muted).child(n.roles || "–");
      case "pods": return div().text_color(n.pods === null ? t.dim : t.foreground).child(n.pods === null ? "–" : `${n.pods}${n.room ? ` / ${n.room}` : ""}`);
      case "version": case "age": return div().truncate().text_color(t.muted).child(cellAt(self.table.columns, r, c.name.toLowerCase()));
    }
    return null;
  },

  strip(self, t, width, rows) {
    const l = listOf(self);
    if (!l) return { h: STRIP_H, el: stripBox(t, STRIP_H).child(donut("nodes-ring", [], { size: 68, width: 8, text: "count unknown" })).child(line(t, "nodes-why", `Nodes not counted: ${self.look?.list?.why ?? "still reading"}`)) };
    const all = l.rows.map((r) => about(self, l.columns, r, l.items[r.uid])), apart = imbalance(all), k = all.length, w = Math.floor((width - 40 - (2 * GAP + 1) * (k - 1)) / Math.max(1, k));
    if (k <= FEW && w >= CARD_W) {
      const tall = self.height > TALL, h = CARD_H + (tall ? TOP_H : 0) + 24 + (apart ? 22 : 0);
      return { h, el: v_flex().id("res-strip").h(h).flex_none().px(20).py(12).gap(6).border_b_1().border_color(t.border)
        .child(h_flex().gap(GAP).children(all.flatMap((n, i) => [i > 0 && div().w(1).h_full().flex_none().bg(t.border), nodeEl(self, t, n, l.items[n.uid], w, tall, rows)].filter(Boolean))))
        .when(Boolean(apart), (el) => el.child(line(t, "nodes-apart", `Uneven spread. ${apart}`, { color: t.foreground }))) };
    }
    const n = (f) => all.filter(f).length, parts = [
      { tone: "bad", n: n((x) => x.tone === "bad"), label: "not ready", f: "^NotReady" },
      { tone: "warn", n: n((x) => x.ready && x.pressed), label: "under pressure", f: null },
      { tone: "warn", n: n((x) => x.ready && !x.pressed && x.closed), label: "cordoned", f: "^Ready,SchedulingDisabled$" },
      { tone: "ok", n: n((x) => x.tone === "ok"), label: "ready", f: null },
      { color: t.dim, tone: "unknown", n: n((x) => x.tone === "unknown"), label: "ready, pressures unknown", f: null }];
    const versions = new Map();
    for (const r of l.rows) { const v = cellAt(l.columns, r, "version"); versions.set(v, (versions.get(v) ?? 0) + 1); }
    const old = [...versions].sort((a, b) => b[1] - a[1]);
    return { h: STRIP_H, el: stripBox(t, STRIP_H)
      .child(h_flex().gap(14).items_center().flex_none().child(donut("nodes-ring", parts, { size: 68, width: 8, center: div().font_semibold().child(fmtInt(k)) }))
        .child(v_flex().gap(1).children(parts.filter((p) => p.n).map((p) => line(t, `nodes-${p.label}`, `${GLYPH[p.tone]} ${fmtInt(p.n)} ${p.label}`, { color: TONE[p.tone] ?? t.muted, ...(p.f && { on_pick: (cx) => filterBy(self, RES, p.f, cx), active: self.q.filter === p.f }) })))))
      .child(spread(self, t, all, "cpu", width >= 900)).child(spread(self, t, all, "mem", width >= 900))
      .when(width >= 900, (el) => el.child(block("nodes-more", line(t, "nodes-versions", old.length > 1 ? `${old.length} versions of Kubernetes` : `Kubernetes ${old[0][0]}`, { strong: true, color: t.foreground }),
        old.length > 1 && line(t, "nodes-old", `${old.at(-1)[1]} on ${old.at(-1)[0]}`, { on_pick: (cx) => filterBy(self, RES, exactName(old.at(-1)[0]), cx) }), ...(apart ? apart.split(": ").map((x, i) => line(t, `nodes-apart-${i}`, i ? x : `gap in ${x}`)) : [])))) };
  },
};
