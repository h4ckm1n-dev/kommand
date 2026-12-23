// The theme gallery (dialog): Kommand's own themes and the whole Ghostty collection when Ghostty is installed
// (ghostty-themes.py), ported from the herdr theme-gallery mod. Type to filter, Tab for all / dark / light,
// ↑ ↓ show a theme in the whole app at once, ↵ keeps it, Escape puts the old one back. A Ghostty theme becomes
// themes/<name>.json when first shown; the file stays: removing one a layout names would break that layout.
import { div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, v_virtual_list, VirtualListScrollHandle, Scrollbar } from "gpui-base";
import { themes, settings, run, exec, appHome, readTextFile, writeTextFile, props, closeOverlay, notify } from "herdr";
import { paletteOf, readable, mix } from "../logic/palette.js";
import { MODES, half, sortThemes, matching, inMode } from "../logic/themes.js";
import { fit, MAUVE, RED, SIZE, keyCap, theme, primary } from "./look.js";

export const themesSpec = () => ({ mod: "kommand", props: { view: "themes" }, kind: "dialog", width: 900, height: fit(580) });

const ROW = 34, LIST_W = 400, SETTLE_MS = 140;
const fileOf = (name) => `${appHome()}/themes/${name}.json`;
const dismiss = () => closeOverlay(props().overlay);

/** A themes() entry in the shape ghostty-themes.py gives. */
const own = (h) => ({
  name: h.name, dark: !h.light, own: true, accent: h.colors.accent,
  background: h.colors.background, foreground: h.colors.foreground, selection: h.colors.selection,
  ansi: Array.from({ length: 16 }, (_, i) => h.colors[`ansi${i}`] ?? h.colors.foreground),
});
/** What paletteOf reads, for a theme that isn't the one shown. */
const colorsOf = (t) => ({ background: t.background, accent: t.accent ?? t.ansi[5], ansi1: t.ansi[1], ansi2: t.ansi[2], ansi3: t.ansi[3] });

/** The file of a Ghostty theme. Lines and the selected row are tints: a solid one can vanish on a see-through window. */
export function fileText({ background, foreground, selection, cursor, ansi, dark }) {
  const tint = dark ? "#ffffff" : "#000000", soft = (k) => readable(mix(foreground, background, k), background);
  const colors = { selected: `${tint}1b`, border: `${tint}1b`, input: `${tint}40`, muted: soft(0.15), dim: soft(0.3), accent: readable(ansi[5], background), accent_foreground: dark ? "#11111b" : "#ffffff" };
  return JSON.stringify({ background, foreground, selection, cursor, ansi, colors }, null, 2) + "\n";
}

export function init(self, cx) {
  Object.assign(self, { list: sortThemes(themes().map(own)), filter: "", mode: "all", at: 0, kept: false, seq: 0, filtering: true, status: "Reading the Ghostty collection…", failed: false });
  self.scroll = VirtualListScrollHandle.new();
  self.input = InputState.new({ placeholder: "Search themes…" });
  self.input.on("change", (_e, cx) => { self.filter = self.input.value(); self.at = 0; moved(self, cx); cx.notify(); });
  self.input.on("submit", (_e, cx) => keep(self, cx));
  self.input.focus();
  const st = settings();
  self.first = { light: st.theme_light ?? "paper", dark: st.theme_dark ?? "graphite" }; // what Escape goes back to
  self.picked = { ...self.first };
  self.shown = self.shownFirst = st.dark ? "dark" : "light";
  self.appearance = undefined; // settings.json's own, once we have changed it: { v }
  cx.spawn(async (cx) => {
    try {
      const r = await exec("python3", ["-I", `${appHome()}/mods/kommand/ghostty-themes.py`]);
      if (r.code !== 0) throw new Error(r.stderr.trim() || `exit code ${r.code}`);
      const have = new Set(self.list.map((t) => t.name.toLowerCase()));
      self.list = sortThemes([...self.list, ...JSON.parse(r.stdout).filter((t) => !have.has(t.name.toLowerCase()))]);
      self.status = null;
    } catch (e) {
      self.status = `The Ghostty collection can't be read: ${e.message ?? e}`;
      self.failed = true;
    }
    if (!self.filter && self.seq === 0) { // not under someone already choosing
      self.at = Math.max(0, rowsOf(self).findIndex((t) => t.name === self.first[self.shownFirst]));
      self.scroll.scroll_to_item(self.at, "center");
    }
    cx.notify();
  });
}

/** One of themes() used at once, by its name (⌘K). */
export async function applyTheme(name) {
  const t = themes().find((x) => x.name === name), shown = settings().dark ? "dark" : "light";
  if (t) await put({ picked: {}, shown, shownFirst: shown }, own(t));
}

const rowsOf = (self) => inMode(matching(self.list, self.filter), self.mode);

function step(self, d, cx) {
  const n = rowsOf(self).length;
  if (!n) return;
  self.at = Math.abs(d) === 1 ? (self.at + d + n) % n : Math.max(0, Math.min(n - 1, self.at + d));
  self.scroll.scroll_to_item(self.at);
  moved(self, cx);
}

/** Shows the selected theme once the arrows rest. */
function moved(self, cx) {
  const seq = ++self.seq;
  cx.timer.after(SETTLE_MS, (cx) => { if (seq === self.seq) cx.spawn((cx) => preview(self, rowsOf(self)[self.at], cx)); });
}

async function put(self, t) {
  if (!t.own && (await readTextFile(fileOf(t.name))) === null) await writeTextFile(fileOf(t.name), fileText(t), null);
  run("app.theme", { name: t.name });
  self.picked[half(t)] = t.name;
  await showHalf(self, half(t));
}

async function preview(self, t, cx) {
  if (!t || self.kept || (self.picked[half(t)] === t.name && self.shown === half(t))) return;
  try { await put(self, t); } catch (e) { self.status = `${t.name} can't be shown: ${e.message ?? e}`; self.failed = true; }
  cx.notify();
}

function keep(self, cx) {
  const t = rowsOf(self)[self.at];
  if (!t || self.kept) return;
  self.kept = true;
  self.seq++;
  cx.spawn(async (cx) => {
    try { await put(self, t); } catch (e) { self.kept = false; self.status = `${t.name} can't be used: ${e.message ?? e}`; self.failed = true; cx.notify(); return; }
    if (half(t) !== self.shownFirst && [undefined, "system"].includes(self.appearance?.v)) {
      notify({ level: "info", title: "Kommand", body: `${t.name} is a ${half(t)} theme: Kommand stays ${half(t)} and no longer follows macOS.` });
    }
    dismiss();
  });
}

/**
 * app.theme only sets the half (light or dark) the theme belongs to: a light one changes nothing on a dark
 * screen. So the half goes on screen through settings.json's `appearance`, given back as it was on return.
 */
async function showHalf(self, h) {
  if (self.shown === h) return;
  const path = `${appHome()}/settings.json`, text = await readTextFile(path), s = text ? JSON.parse(text) : {};
  self.appearance ??= { v: s.appearance };
  const v = h === self.shownFirst ? self.appearance.v : h;
  if (v === undefined) delete s.appearance; else s.appearance = v;
  await writeTextFile(path, JSON.stringify(s, null, 2) + "\n", text);
  self.shown = h;
}

export async function close(self) {
  self.seq++;
  if (self.kept) return;
  for (const h of ["light", "dark"]) if (self.picked[h] !== self.first[h]) run("app.theme", { name: self.first[h] });
  self.picked = { ...self.first };
  await showHalf(self, self.shownFirst);
}

const dot = (c, size = 8) => div().size(size).rounded(size / 2).flex_none().bg(c);

function row(self, x, on) {
  const t = theme(), p = paletteOf(colorsOf(x)), current = x.name === self.first[half(x)] && half(x) === self.shownFirst;
  return h_flex().h(ROW).w(LIST_W - 8).px(8).gap(10).items_center().rounded(6).cursor_pointer().text_size(SIZE.body)
    .when(on, (el) => el.bg(t.selected))
    .child(h_flex().w(64).h(22).gap(4).flex_none().rounded(5).border_1().border_color(t.border).bg(x.background).items_center().justify_center()
      .child(div().text_size(SIZE.micro).font_semibold().text_color(x.foreground).child("Aa")).child(dot(p.RED, 6)).child(dot(p.YELLOW, 6)).child(dot(p.GREEN, 6)))
    .child(div().flex_1().min_w(0).truncate().text_color(on ? t.foreground : t.muted).when(on, (el) => el.font_semibold()).child(x.name))
    .when(current, (el) => el.child(div().flex_none().text_size(SIZE.micro).text_color(MAUVE).child("current")))
    .child(div().flex_none().text_size(SIZE.micro).text_color(t.dim).child(half(x)));
}

/** Kommand in small, in that theme's own colours. */
function card(x) {
  const p = paletteOf(colorsOf(x)), dim = readable(mix(x.foreground, x.background, 0.3), x.background), line = `${x.foreground}22`;
  const item = (glyph, color, name, what, on) => h_flex().h(36).px(10).gap(10).items_center().rounded(6).when(Boolean(on), (el) => el.bg(line))
    .child(div().w(12).text_color(color).child(glyph))
    .child(div().flex_1().min_w(0).truncate().text_color(x.foreground).child(name))
    .child(div().flex_none().text_size(SIZE.small).text_color(color === p.GREEN ? dim : color).child(what));
  return v_flex().w_full().p(14).gap(6).rounded(8).border_1().border_color(line).bg(x.background).text_size(SIZE.body)
    .child(h_flex().pb(8).gap(10).items_center()
      .child(div().flex_1().text_size(SIZE.title).font_semibold().text_color(x.foreground).child("2 problems"))
      .child(h_flex().h(20).px(8).items_center().rounded(4).bg(p.PEACH).text_color(p.INK).text_size(SIZE.micro).font_semibold().child("prod")))
    .child(item("✕", p.RED, "billing-api", "CrashLoopBackOff", true))
    .child(item("▲", p.YELLOW, "worker", "not ready"))
    .child(item("✓", p.GREEN, "web", "Running"))
    .child(h_flex().pt(8).gap(10).items_center()
      .child(h_flex().h(28).px(12).items_center().rounded(6).bg(`${p.MAUVE}1f`).border_1().border_color(`${p.MAUVE}4d`).text_color(x.foreground).font_medium().child("See the logs"))
      .child(div().text_color(dim).text_size(SIZE.small).child("secondary text")))
    .child(h_flex().pt(8).gap(4).children(x.ansi.slice(0, 8).map((c) => div().flex_1().h(10).rounded(3).bg(c))))
    .child(h_flex().gap(4).children(x.ansi.slice(8).map((c) => div().flex_1().h(10).rounded(3).bg(c))));
}

/** The search field keeps every letter (`filtering`: views/frame.js); these keys are the list's. */
export function onKey(self, e, cx) {
  const k = e.key;
  if (k === "escape") dismiss();
  else if (k === "down") step(self, 1, cx);
  else if (k === "up") step(self, -1, cx);
  else if (k === "pagedown") step(self, 10, cx);
  else if (k === "pageup") step(self, -10, cx);
  else if (k === "tab") { self.mode = MODES[(MODES.indexOf(self.mode) + (e.modifiers?.shift ? 2 : 1)) % 3]; self.at = 0; moved(self, cx); }
  else return false;
  cx.stop_propagation();
  cx.notify();
  return true;
}

const hint = (t, k, what) => h_flex().gap(6).items_center().flex_none().child(keyCap(t, k)).child(div().text_size(SIZE.small).text_color(t.dim).child(what));

export function render(self) {
  const t = theme(), rows = rowsOf(self), found = matching(self.list, self.filter);
  self.at = Math.max(0, Math.min(self.at, rows.length - 1));
  const sel = rows[self.at];
  const chip = (m) => h_flex().id(`themes-${m}`).h(30).px(10).gap(6).items_center().rounded(6).flex_none().cursor_pointer().text_size(SIZE.small)
    .when(self.mode === m, (el) => el.bg(t.selected).font_semibold()).hover((s) => s.bg(t.hover))
    .on_click((_e, cx) => { self.mode = m; self.at = 0; moved(self, cx); cx.notify(); })
    .child(m[0].toUpperCase() + m.slice(1)).child(div().text_color(t.dim).child(String(inMode(found, m).length)));

  return v_flex().id("k-themes").size_full().min_h(0).bg(t.popover).text_color(t.foreground).text_size(SIZE.body)
    .child(h_flex().pl(20).pr(48).pt(18).pb(14).gap(10).items_center().flex_none()
      .child(div().flex_1().text_size(SIZE.head).font_semibold().child("Themes"))
      .children(MODES.map(chip)))
    .child(h_flex().mx(20).h(36).px(12).items_center().flex_none().rounded(6).border_1().border_color(t.input).child(Input.new(self.input).flex_1().min_w(0)))
    .when(Boolean(self.status), (el) => el.child(div().px(20).pt(8).flex_none().text_size(SIZE.small).text_color(self.failed ? RED : t.dim).child(self.status)))
    .child(h_flex().flex_1().min_h(0).px(20).pt(12).pb(12).gap(20).items_start()
      .child(v_flex().relative().w(LIST_W).h_full()
        .child(v_virtual_list("themes-list", rows.length, ROW, (i) => rows[i].name, (r) => rows.slice(r.start, r.end).map((x, j) => row(self, x, r.start + j === self.at)))
          .track_scroll(self.scroll).size_full()
          .on_item_click((name, cx) => {
            const i = rowsOf(self).findIndex((x) => x.name === name);
            if (i < 0) return;
            if (i === self.at) return keep(self, cx);
            self.at = i;
            moved(self, cx);
            cx.notify();
          }))
        .child(Scrollbar.vertical("themes-list").absolute().inset_0()))
      .child(sel
        ? v_flex().flex_1().min_w(0).gap(14).child(card(sel))
          .child(h_flex().child(primary("themes-use", `Use ${sel.name}`, "↵", (_e, cx) => keep(self, cx))))
        : v_flex().flex_1().pt(40).items_center().gap(6).text_color(t.muted).child("No theme has that name")
          .when(self.mode !== "all" && found.length > 0, (el) => el.child(div().text_size(SIZE.small).text_color(t.dim).child(`${found.length} under All (Tab)`)))))
    .child(h_flex().flex_none().px(20).h(44).gap(18).items_center().border_t_1().border_color(t.border)
      .child(hint(t, "↑ ↓", "preview")).child(hint(t, "↵", "use")).child(hint(t, "Tab", "all, dark, light")).child(hint(t, "Esc", "put the old one back")));
}
