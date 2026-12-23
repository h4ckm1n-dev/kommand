// Pods: what is broken, what is about to be killed for its memory, what restarts and since when, where it all runs.
import { div } from "gpui-kit";
import { h_flex, v_flex } from "gpui-base";
import { age } from "../../logic/table.js";
import { fmtInt } from "../../logic/charts.js";
import { exactName } from "../../logic/ops.js";
import { toneOf } from "../../logic/metrics.js";
import { cellAt, podState, restartsOf, newTally, addPods, recentOf, namesFilter, failingFilter } from "../../logic/tables/pods.js";
import { donut, TONE } from "../charts.js";
import { SIZE } from "../look.js";
import { arrange, whole, filterBy, stateWord, usageCell, block, line, stripBox, GLYPH } from "./parts.js";
import { link } from "../links.js";

const RES = "v1/pods";
const COLS = { name: { w: 280 }, ready: { w: 64 }, status: { w: 160 }, restarts: { w: 88 }, cpu: { w: 136 }, mem: { w: 136 }, node: { w: 96, priority: 0 }, age: { w: 44 } };
/** Little room: what matters first, figures without their drawing. */
const NARROW = { name: { w: 250 }, status: { w: 150 }, restarts: { w: 70 }, mem: { w: 90 }, ready: { w: 64 }, age: { w: 44 }, cpu: { w: 90 }, node: { w: 96, priority: 0 } };
const H = 104;

/** The tally of `q`'s pods in self.look[name]. */
export function tallyPods(self, cx, name, q, own) {
  whole(self, cx, name, q, newTally, (v, page) => addPods(v, page), own);
}

function restarts(self, t, r) {
  const { n, ago } = restartsOf(cellAt(self.table.columns, r, "restarts"));
  const s = ago === null ? null : ago + (Date.now() - (self.datedAt ?? Date.now())) / 1000; // the text is as of the table's answer
  return h_flex().gap(6).items_center().child(div().text_color(n ? t.foreground : t.dim).child(String(n)))
    .when(s !== null, (el) => el.child(div().id(`res-rs-${r.uid}`).text_size(SIZE.small).text_color(s < 3600 ? TONE.warn : t.dim).tooltip(`last restart ${age(s)} ago`).child(age(s))));
}

/** One mark a container, the missing ones in the pod's colour. */
function ready(t, s, text) {
  return h_flex().gap(6).items_center()
    .when(s.wanted !== null && s.wanted <= 4, (el) => el.child(h_flex().gap(2).flex_none().children(Array.from({ length: s.wanted }, (_, i) =>
      i < s.ready ? div().w(5).h(10).rounded(1).bg(t.dim) : div().w(5).h(10).rounded(1).border_1().border_color(TONE[s.tone] ?? t.dim)))))
    .child(div().text_size(SIZE.small).text_color(s.tone === "bad" || s.tone === "warn" ? TONE[s.tone] : t.muted).child(text));
}

export const pods = {
  tick(self, cx, q) {
    if (self.dated !== self.table) { self.dated = self.table; self.datedAt = Date.now(); }
    tallyPods(self, cx, "tally", q);
  },

  columns: (cols, width) => arrange(cols, width < 760 ? NARROW : COLS),

  cell(self, t, c, r) {
    const columns = self.table.columns, text = String(r.cells?.[c.index] ?? "");
    if (c.type === "cpu" || c.type === "mem") {
      const a = self.table.metrics?.items?.[r.uid]?.[c.type];
      return usageCell(t, `res-${c.type}-${r.uid}`, c.type, a, { width: c.w < 100 ? 0 : 44, extra: a && a.limit == null ? ["no limit"] : [] });
    }
    const s = podState(cellAt(columns, r, "status"), cellAt(columns, r, "ready"));
    switch (c.index < 0 ? "" : c.name.toLowerCase()) {
      case "ready": return ready(t, s, text);
      case "status": return div().id(`res-st-${r.uid}`).min_w(0).tooltip(text).child(stateWord(t, s.tone, s.tone === "warn" && /^running$/i.test(text) ? "Running, not ready" : text));
      case "restarts": return restarts(self, t, r);
      case "node": case "age": return div().truncate().text_color(t.muted).child(text);
    }
    return null;
  },

  strip(self, t, width) {
    const { value: v, why } = self.look?.tally ?? {};
    const pick = (f) => (f ? { on_pick: (cx) => filterBy(self, RES, f, cx), active: self.q.filter === f } : {});
    if (!v) {
      return { h: H, el: stripBox(t, H).child(donut("pods-ring", [], { size: 68, width: 8, text: "count unknown" }))
        .child(line(t, "pods-why", !why || why === "still reading" ? "counting pods…" : `Pods not counted: ${why}`)) };
    }
    const parts = [["bad", "failed", failingFilter(v)], ["warn", "not ready", namesFilter(v.waiting)], ["ok", "ready", null], ["done", "completed", "^(Completed|Succeeded)$"]];
    const legend = parts.filter(([k]) => v[k]).map(([k, label, f]) => line(t, `pods-${k}`, `${GLYPH[k]} ${fmtInt(v[k])} ${label}`, { color: TONE[k] ?? t.muted, ...pick(f) }));
    const ring = donut("pods-ring", parts.map(([k, label]) => ({ n: v[k], label, ...(TONE[k] ? { tone: k } : { color: t.dim }) })),
      { size: 68, width: 8, center: div().text_size(SIZE.title).font_semibold().child(fmtInt(v.pods)) });

    const near = [...v.near].sort((a, b) => b.pct - a.pct), worst = toneOf({ pct_limit: near[0]?.pct }, "mem");
    const names = (l, more) => l.slice(0, more).map((x) => x.name).join(", ") + (l.length > more ? ` +${l.length - more}` : "");
    const memory = !v.measured ? block("pods-mem", line(t, "pods-near", v.metrics?.message ? "Memory not measured" : "Memory: measuring", { strong: true }), v.metrics?.message && line(t, "pods-nomem", v.metrics.message, { color: t.dim }))
      : block("pods-mem",
        near.length ? line(t, "pods-near", `${fmtInt(near.length)} near ${near.length > 1 ? "their" : "its"} memory limit`, { strong: true, color: TONE[worst], ...pick(namesFilter(near)) })
          : line(t, "pods-near", v.top ? "None near its memory limit" : "No memory limit to compare with", { strong: true, color: t.foreground }),
        v.top && line(t, "pods-top", `${v.top.pct}% ${v.top.name}`, pick(namesFilter([v.top]))),
        v.unlimited + v.unmeasured > 0 && line(t, "pods-nolimit", [v.unlimited && `${fmtInt(v.unlimited)} without a limit`, v.unmeasured && `${fmtInt(v.unmeasured)} not measured`].filter(Boolean).join(", "), { color: t.dim }));

    const recent = recentOf(v);
    const again = block("pods-again",
      recent.length ? line(t, "pods-recent", `${fmtInt(recent.length)} restarted in the last hour`, { strong: true, color: TONE.warn, ...pick(namesFilter(recent)) })
        : line(t, "pods-recent", "No restart in the last hour", { strong: true, color: t.foreground }),
      recent.length ? line(t, "pods-last", names(recent, 1)) : v.restarts.length > 0 && line(t, "pods-last", `last ${age((Date.now() - Math.max(...v.restarts.map((x) => x.at))) / 1000)} ago`));

    const on = [...v.nodes].map(([name, x]) => ({ name, n: x.all })).sort((a, b) => b.n - a.n), max = on[0]?.n ?? 0;
    const bar = (x) => link(h_flex().id(`pods-on-${x.name}`).gap(8).items_center().h(20).px(4).ml(-4).rounded(4).cursor_pointer().tooltip(`${x.name}: filter (again: all)`).hover((s) => s.bg(t.hover))
      .when(self.q.filter === exactName(x.name), (el) => el.bg(t.selected)).text_size(SIZE.small).text_color(t.muted)
      .child(div().w(72).flex_none().truncate().child(x.name)).child(div().h(6).w(Math.max(2, Math.round((x.n / max) * 96))).flex_none().rounded(2).bg(t.dim)).child(fmtInt(x.n)), (cx) => filterBy(self, RES, exactName(x.name), cx));
    const where = !on.length ? null : on.length <= 3 ? block("pods-where", ...on.map(bar))
      : block("pods-where", line(t, "pods-nodes", `On ${on.length} nodes`, { strong: true, color: t.foreground }), bar(on[0]), line(t, "pods-least", `at least ${fmtInt(on.at(-1).n)} on each`, { color: t.dim }));
    return { h: H, el: stripBox(t, H).child(h_flex().gap(14).items_center().flex_none().child(ring).child(v_flex().gap(2).children(legend)))
      .child(memory).child(again).when(width >= 900 && Boolean(where), (el) => el.child(where)) };
  },
};
