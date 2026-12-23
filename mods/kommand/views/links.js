// Vim's link hints: `gf` puts a letter on everything that only a click would reach, and that letter does what the click does.
// A view draws such a thing with link(el, go) instead of on_click; views/frame.js reads the keys.
import { div } from "gpui-kit";
import { keyOf } from "../logic/keys.js";
import { MAUVE, SIZE, theme } from "./look.js";

const LETTERS = [..."abcdefghijklmnopqrstuvwxyz"].flatMap((c, _i, all) => (c === "z" ? [c, ...all.map((x) => `shift-${x}`)] : [c])); // ponytail: 52 at once, the next ones have no letter
let drawing = null; // the copy being drawn: a list drawn later by the host (its rows have the arrows) registers nothing

export function draw(self, render) {
  drawing = self; self.links = [];
  try { return render(); } finally { drawing = null; }
}

/** `el`, whole (what it holds is drawn under the letter), does go(cx) on a click, and by its letter. */
export const link = (el, go) => letter(el.on_click((_e, cx) => go(cx)), go);
/** Only the letter, for what has its click already. */
export function letter(el, go) {
  const c = drawing && LETTERS[drawing.links.length];
  if (!c) return el;
  drawing.links.push(go);
  if (!drawing.picking) return el;
  const t = theme();
  return el.relative().child(div().absolute().top(0).left(0).px(4).rounded(3).bg(t.popover).border_1().border_color(MAUVE).text_color(MAUVE).text_size(SIZE.small).font_semibold().child(c.replace(/^shift-(.)$/, (_, x) => x.toUpperCase())));
}

/** `gf`: false when nothing here has a letter. */
export const start = (self) => (self.picking = Boolean(self.links?.length));
/** The key after `gf`; any other takes the letters away. */
export function pick(self, e, cx) {
  const go = self.links[LETTERS.indexOf(keyOf(e))];
  self.picking = false;
  go?.(cx);
}
