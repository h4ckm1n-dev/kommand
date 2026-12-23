// `?`: the keys of the view under it (props {view: "help", groups: [[title, [[glyph, label, why]…]]…]}), from the lists
// that view acts on (views/frame.js). A key that can't act now says why.
import { div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { props } from "herdr";
import { SIZE, theme, keyCap, heading } from "./look.js";
import { area, scrollKey } from "./frame.js";

export const reading = true;
export function init(self, cx) { cx.timer.after(0, () => self.handle?.focus()); }
export const onKey = (self, e, cx) => scrollKey(self, e.key, cx);

export function render(self) {
  const t = theme(), groups = props()?.groups ?? [];
  const row = (r) => (typeof r === "string" ? div().whitespace_normal().line_height(1.5).child(r) : keyRow(r)); // a sentence: `gh`
  const keyRow = ([glyph, label, why]) => h_flex().min_h(28).gap(10).items_center()
    .child(h_flex().w(150).flex_none().justify_end().gap(4).children(glyph.split(" ").map((g) => keyCap(t, g, !why))))
    .child(div().flex_1().min_w(0).text_color(why ? t.dim : t.foreground).child(why ? `${label} (${why})` : label));
  return v_flex().id("k-help").size_full().bg(t.popover).text_size(SIZE.body).text_color(t.foreground)
    .child(h_flex().h(52).flex_none().px(20).items_center().border_b_1().border_color(t.border).child(div().text_size(SIZE.title).font_semibold().child(props()?.title ?? "Keys")))
    .child(area(self, "help-rows", v_flex().px(20).py(16).gap(20).children(groups.map(([title, rows]) => v_flex().gap(2)
      .when(Boolean(title), (el) => el.child(heading(t, title).pb(4))).children(rows.map(row))))));
}
