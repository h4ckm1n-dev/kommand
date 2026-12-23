// What every screen shares: the accents, the type scale and the small elements. Colours come from theme(), and
// the accents are worked out from it (logic/palette.js), so a theme picked in the gallery changes the whole app.
// They are live bindings, refreshed by syncLook() before each render: read them while drawing, never keep one in
// a constant of a module (use a getter, as TONE does).
// MAUVE is for actions, PEACH for prod, RED / YELLOW / GREEN for state only, INK for text on any of them.
import { div, svg } from "gpui-kit";
import { h_flex } from "gpui-base";
import { theme as hostTheme, settings } from "herdr";
import { readable } from "../logic/contrast.js";
import { paletteOf, codeHues, isLight } from "../logic/palette.js";

/** The theme; its dim text says useful things in small letters, and some themes (ink: 3.2:1) make it too faint to read. */
export const theme = () => { const t = hostTheme(); return Object.create(t, { dim: { value: readable(t.dim, t.background, t.foreground) } }); };

export let MAUVE, PEACH, RED, YELLOW, GREEN, INK;
/** A card's background and a chart's empty track: tints, since a solid colour can vanish on the see-through window. */
export let CARD, TRACK;

let seen = null;
export function syncLook() {
  const t = hostTheme(), key = [t.background, t.accent, t.ansi1, t.ansi2, t.ansi3].join();
  if (key === seen) return;
  seen = key;
  ({ MAUVE, PEACH, RED, YELLOW, GREEN, INK } = paletteOf(t));
  const light = isLight(t.background);
  CARD = light ? "#00000009" : "#ffffff0a";
  TRACK = light ? "#0000001f" : "#ffffff24";
}
syncLook();

export const TONE = { get bad() { return RED; }, get warn() { return YELLOW; }, get ok() { return GREEN; } };

// a page's own height, once known: under SHORT (a terminal below) its header is one line, under TINY it leaves the room to the list
export const isShort = (self) => self.height < 360;
export const isTiny = (self) => self.height < 220;

/** Text sizes: nothing under 11 px. `figure` is for the one number a screen is about. */
export const SIZE = { figure: 28, head: 20, title: 16, body: 13, small: 12, micro: 11 };

/** The font of what must line up (YAML, diffs, logs): the terminals' one. The rest of the app is in the system's. */
export const mono = () => settings()?.font || "JetBrains Mono";

/** The colours of code, the theme's own made readable: keys blue, texts green, numbers orange, as editors do. By the kinds of logic/yamlpaint.js. */
export const codeInk = () => {
  const t = theme(), c = codeHues(t);
  return { key: c.blue, text: c.green, number: PEACH, bool: c.pink, type: c.yellow, mark: c.pink, punct: c.teal, mask: t.dim, comment: t.dim, block: t.foreground };
};
/** The same while typing. The editor takes keys and texts for one thing, so both have the keys' colour. */
export const yamlLook = () => { const c = codeInk(); return { language: "yaml", font_family: mono(), syntax: { string: c.key, "string.escape": c.mark, number: c.number, boolean: c.bool, constant: c.bool, type: c.mark, punctuation: c.punct, comment: c.comment } }; };

/** On a window_drag block (sidebar, top bar), a control stops the press so it doesn't drag the window. */
export const stopDrag = (_e, cx) => cx.stop_propagation();

/** A key, drawn quietly: the accent is for what to do next, not for every shortcut. */
export const keyCap = (t, text, on = true) => h_flex().h(20).min_w(20).px(6).flex_none().items_center().justify_center().rounded(5)
  .bg(on ? TRACK : CARD).text_color(on ? t.foreground : t.dim).text_size(SIZE.micro).font_medium().child(text);

/** One of icons/, in a colour. */
export const icon = (name, color, size = 16) => svg(`mods/kommand/icons/${name}.svg`).size(size).flex_none().text_color(color);

/** What says "this is the next step": a veil of the accent, as see-through as the window. Never a solid block. */
export const accented = (el) => el.bg(`${MAUVE}1f`).border_1().border_color(`${MAUVE}4d`).text_color(theme().foreground);

/** The one next step of a screen, with its key. */
export const primary = (id, label, glyph, on_click) => accented(h_flex().id(id).h(32).pl(12).pr(10).gap(10).items_center().flex_none().rounded(6).cursor_pointer())
  .text_size(SIZE.body).font_medium().hover((s) => s.bg(`${MAUVE}33`)).accessibility_label(label).on_click(on_click)
  .child(label).child(div().text_size(SIZE.small).text_color(MAUVE).child(glyph));

/** The title of a part of a screen, with its count. */
export const heading = (t, text, n = null) => h_flex().gap(6).items_center().text_size(SIZE.small)
  .child(div().font_semibold().text_color(t.muted).child(text)).children(n === null ? [] : [div().text_color(t.dim).child(String(n))]);

/** `h`, or what the window has room for: the host narrows a dialog too wide, but cuts one too high. */
export function fit(h) {
  const room = globalThis.window?.viewport_size?.()?.height;
  return room ? Math.min(h, Math.floor(room / (settings()?.zoom || 1)) - 24) : h;
}

/** The picker overlay for `kind`: "res" (⌘K), "ctx" or "ns". */
export const pickerSpec = (kind) => ({ mod: "kommand", props: { view: "picker", kind }, kind: "dialog", width: 560, height: fit(440) });
