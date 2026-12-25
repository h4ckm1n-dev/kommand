// Kommand's logo as the figure of a page with nothing to say: the prompt slides in, its point drops into place and
// then blinks slowly, as a cursor that waits; a comet goes round it while the cluster is watched, and
// faster while a page is read (`waitPage`, `waitLine`: every wait looks the same, and never red). All of it runs
// natively (`transition`, `loop`, `spin`): nothing is redrawn by the mod. With macOS' "Reduce motion", it stands still.
import { div, svg, PathBuilder } from "gpui-kit";
import { h_flex, v_flex } from "gpui-base";
import { exec } from "herdr";
import { MAUVE, SIZE, icon } from "./look.js";

const TILE = "#313244", PROMPT = "#cba6f7", POINT = "#f38ba8"; // app/kommand.svg, the same in every theme
const LAP = 9000, BLINK = 2800, HURRY = 1400; // a lap while something is read

/** Whether macOS asks for less motion. */
export const wantsStill = () => exec("/usr/bin/defaults", ["read", "com.apple.universalaccess", "reduceMotion"]).then((r) => r.stdout.trim() === "1").catch(() => false);

/** Appears `n`th, once `on`: fades and rises a little. */
export const arrive = (el, id, on, n, still) => (still ? el : div().id(id).relative().opacity(on ? 1 : 0).top(on ? 0 : 8)
  .transition("opacity", { duration: 420, delay: 380 + n * 70, easing: "ease-out" }).transition("top", { duration: 420, delay: 380 + n * 70, easing: "ease-out" }).child(el));

/** `size`: the orbit's width, `color` its colour. The comet is there when all is `sure`, and moves while `turning`, a `lap` in that many ms. */
export function emblem(id, { size, color, on, sure, turning, still, text, lap = LAP, point: dot = POINT }) {
  const tile = Math.round(size * 0.5), u = tile / 96, at = (size - tile) / 2;
  const prompt = PathBuilder.stroke(8 * u).move_to(30 * u, 30 * u).line_to(48 * u, 48 * u).line_to(30 * u, 66 * u).build();
  const cap = ([x, y]) => div().absolute().left((x - 4) * u).top((y - 4) * u).size(8 * u).rounded(4 * u).bg(PROMPT); // round ends and corner, as the logo's
  const shown = on || still, r = 7.5 * u;
  const glyph = div().id(`${id}-prompt`).absolute().top(0).left(shown ? 0 : -16 * u).size(tile).opacity(shown ? 1 : 0)
    .when(!still, (el) => el.spring("left", { response: 520, damping: 0.72 }).transition("opacity", { duration: 260, easing: "ease-out" }))
    .child(window.paint_path(prompt, PROMPT).absolute().inset_0()).children([[30, 30], [48, 48], [30, 66]].map(cap));
  const point = div().id(`${id}-point`).absolute().left(64 * u - r).top(shown ? 62 * u - r : 34 * u - r).size(2 * r).opacity(shown ? 1 : 0)
    .when(!still, (el) => el.spring("top", { response: 620, damping: 0.55 }).transition("opacity", { duration: 200, delay: 120, easing: "ease-out" }))
    .child(div().id(`${id}-blink`).size_full().rounded(r).bg(dot).when(turning && !still, (el) => el.loop("opacity", { from: 1, to: 0.35, period: BLINK })));
  return div().id(id).relative().size(size).flex_none().accessibility_label(text).tooltip(text)
    .child(div().absolute().inset(Math.round(size * 0.036)).rounded(size / 2).border(1).border_color(`${color}40`))
    .when(sure, (el) => el.child(svg("mods/kommand/icons/comet.svg").absolute().top(0).left(0).size(size).text_color(color).when(turning && !still, (x) => x.spin(lap))))
    .child(div().absolute().left(at).top(at).size(tile).rounded(22 * u).bg(TILE).child(glyph).child(point));
}

let calm = null; // asked once, at the first wait: a wait is over too soon to ask each time
const isCalm = () => {
  if (calm === null) { calm = false; wantsStill().then((v) => { calm = v; }); }
  return calm;
};

/** A page, or a large part of one, that is being read. `tiny`: no room for the figure. */
export const waitPage = (t, text = "loading…", tiny = false) => (tiny ? waitLine(t, text).p(20)
  : v_flex().size_full().min_h(170).p(20).gap(14).items_center().justify_center()
    .child(emblem("wait", { size: 92, color: MAUVE, on: true, sure: true, turning: true, still: isCalm(), text, lap: HURRY, point: PROMPT }))
    .child(div().max_w(520).text_center().line_height(1.5).text_color(t.dim).child(text)));

/** In a line of a list: an arc that turns, the comet is too thin at this size. */
export const waitLine = (t, text = "loading…") => h_flex().flex_none().gap(8).items_center().text_color(t.dim)
  .child(icon("wait", MAUVE, 14).when(!isCalm(), (el) => el.spin(HURRY))).child(text);
