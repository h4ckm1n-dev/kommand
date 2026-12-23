// The charts every screen shares, drawn from logic/charts.js with native paths and plain divs: a donut, a bar
// against request and limit, a trend, shares on a line, a countdown. A chart never stands alone: it carries
// its text as tooltip and accessibility label, and the screen writes the figure that matters next to it.
// Parts and dots take a `tone` ("ok", "warn", "bad": red, yellow and green are for state only) or a `color`
// of the caller's. Nothing here moves: a redraw of a mod redraws the whole window.
import { div, PathBuilder } from "gpui-kit";
import { h_flex } from "gpui-base";
import { INK, GREEN, SIZE, TONE, TRACK, theme } from "./look.js";
import { donutArcs, sharesText, gauge, gaugeText, sparkRuns, sparkText, shares, countdown } from "../logic/charts.js";
import { marksOf } from "../logic/metrics.js";

export { TONE };
/** In a ring of several parts, what is fine is softened: the eye goes to the rest. */
const shareOf = (t, p) => (p.tone === "ok" && !p.color ? `${GREEN}99` : colorOf(t, p));
const colorOf = (t, p) => p.color ?? TONE[p.tone] ?? t.dim;
const paint = (path, color) => window.paint_path(path, color).absolute().top(0).left(0).size_full();
const box = (id, w, h, text) => div().id(id).relative().w(w).h(h).flex_none().accessibility_label(text).tooltip(text);

/** Shares of a whole: `parts` [{n, tone | color, label}], `center` an element for the hole. */
export function donut(id, parts, { size = 72, width = 9, center = null, text = sharesText(parts) } = {}) {
  const t = theme();
  const arc = (a) => {
    const p = PathBuilder.stroke(width).move_to(...a.d[0]);
    for (const [x, y] of a.d.slice(1)) p.arc_to(a.r, a.r, 0, false, true, x, y);
    return p.build();
  };
  const arcs = donutArcs(parts, size, width);
  return box(id, size, size, text)
    // one part, or none: a plain ring, with no seam where an arc would meet itself
    .children(arcs.length > 1 ? arcs.map((a) => paint(arc(a), shareOf(t, a)))
      : [div().absolute().inset_0().rounded(size / 2).border(width).border_color(arcs.length ? colorOf(t, arcs[0]) : TRACK)])
    .when(Boolean(center), (el) => el.child(div().absolute().inset_0().flex().items_center().justify_center().child(center)));
}

/** Use (filled) against the request (a tick) and the limit (the end of the track, or a tick when passed). */
export function limitBar(id, { used, request, limit }, { width = 96, height = 6, fmt = String, text = null, kind = "cpu" } = {}) {
  const t = theme(), g = gauge({ used, request, limit }, marksOf(kind));
  const tick = (f, color) => div().absolute().top(-2).left(Math.min(width - 2, f * width)).w(2).h(height + 4).bg(color);
  return box(id, width, height, text ?? gaugeText({ used, request, limit }, fmt)).rounded(height / 2).bg(TRACK)
    .when(g.used > 0, (el) => el.child(div().absolute().top(0).left(0).h(height).w(Math.max(2, g.used * width)).rounded(height / 2)
      .bg(g.tone === "ok" ? t.muted : TONE[g.tone])))
    .when(g.request !== null, (el) => el.child(tick(g.request, g.request < g.used ? INK : t.foreground)))
    .when(g.limit !== null && g.limit < 1, (el) => el.child(tick(g.limit, g.limit < g.used ? INK : t.foreground)));
}

/** A trend, its last value marked. */
export function sparkline(id, values, { width = 96, height = 20, color = null, fmt = String } = {}) {
  const t = theme(), c = color ?? t.muted;
  const pad = 3, runs = sparkRuns(values, width - 2 * pad, height - 2 * pad).map((r) => r.map(([x, y]) => [x + pad, y + pad]));
  const line = (r) => {
    const p = PathBuilder.stroke(1.5).move_to(...r[0]);
    for (const [x, y] of r.slice(1)) p.line_to(x, y);
    return p.build();
  };
  const last = Array.isArray(values) && Number.isFinite(values.at(-1)) ? runs.at(-1)?.at(-1) : null;
  return box(id, width, height, sparkText(values, fmt))
    .children(runs.filter((r) => r.length > 1).map((r) => paint(line(r), c)))
    .when(Boolean(last), (el) => el.child(div().id(`${id}-last`).absolute().left(last[0] - 2).top(last[1] - 2).size(4).rounded(2).bg(c)));
}

/** Shares of a whole on one line: `parts` as a donut's. */
export function shareBar(id, parts, { width = 160, height = 6, text = sharesText(parts) } = {}) {
  const t = theme(), list = shares(parts, 5 / width);
  return h_flex().id(id).w(width).h(height).flex_none().gap(2).accessibility_label(text).tooltip(text)
    .children(list.length ? list.map((p) => div().h_full().w(Math.max(3, (p.to - p.from) * (width - 2 * (list.length - 1)))).rounded(height / 2).bg(shareOf(t, p)))
      : [div().size_full().rounded(height / 2).bg(TRACK)]);
}

/** Time left before `until` (Unix s), as a bar that empties, with its words. */
export function countdownBar(id, until, { width = 96, height = 6, ...rest } = {}) {
  const t = theme(), c = countdown(until, rest);
  return h_flex().id(id).gap(8).items_center().flex_none().accessibility_label(c.text)
    .child(div().relative().w(width).h(height).flex_none().rounded(height / 2).bg(TRACK)
      .when(c.left > 0, (el) => el.child(div().absolute().top(0).left(0).h(height).w(Math.max(2, c.left * width)).rounded(height / 2)
        .bg(c.tone === "ok" ? t.muted : TONE[c.tone]))))
    .child(div().text_size(SIZE.small).text_color(c.tone === "ok" || !c.tone ? t.muted : TONE[c.tone]).child(c.text));
}
