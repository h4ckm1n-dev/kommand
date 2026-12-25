// The settings (dialog, the size of ⌘K): the sections at the left, one section's settings at the right, what the chosen one
// does under them. ← → change a value at once, ⌫ gives the default back, u undoes. There is no Save: every change is
// written where it belongs (logic/settings.js) and shows by itself. kommandd asks before a cluster loses a protection (its name, typed) and
// before recorded history is deleted (↵): the question takes the place of the explanation.
import { div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, ScrollHandle } from "gpui-base";
import { props, checking, openOverlay, exec, appHome, readTextFile, writeTextFile, settings, themes, fonts, keys as hostKeys } from "herdr";
import { call, clearCache, ctx, ns, setCtx, setNs } from "../api.js";
import { keyOf } from "../logic/keys.js";
import { moveTo } from "../logic/vim.js";
import { FIXED, withKeys } from "../logic/commands.js";
import { SECTIONS, settingsOf, fontsFor, said, step, matching, withKey } from "../logic/settings.js";
import { field, leaveField, tell } from "./frame.js";
import { themesSpec } from "./themes.js";
import { confirmSpec } from "./confirm.js";
import { MAUVE, PEACH, RED, SIZE, fit, theme, icon, keyCap, heading, mono } from "./look.js";
import { waitLine } from "./emblem.js";

const settingsSpec = (on = null) => ({ mod: "kommand", kind: "dialog", width: 1040, height: fit(600), props: { view: "settings", on } });

let openId = null; // one window at a time, as the picker
export function openSettings(on) { openId ??= openOverlay(settingsSpec(on)); }

const FILES = { "settings.json": () => `${appHome()}/settings.json`, "layouts/kommand.json": () => `${appHome()}/layouts/kommand.json`, "keys.json": () => `${appHome()}/keys.json` };
const PICKED = 200; // fonts drawn

export function init(self, cx) {
  self.on = props()?.on ?? null; self.filter = ""; self.mode = null; self.ask = null; self.undo = []; self.busy = false; self.todo = []; self.error = null; self.pickAt = 0;
  self.person = null; self.opacity = undefined; self.daemon = null;
  self.scroll = ScrollHandle.new();
  self.input = field(self, InputState.new({ placeholder: "" }));
  self.input.on("change", (_e, cx) => { changed(self, self.input.value()); cx.notify(); });
  self.input.on("submit", (_e, cx) => { submit(self, cx); cx.notify(); });
  if (checking()) return;
  cx.timer.after(0, () => self.handle?.focus());
  read(self, cx);
  cx.timer.every(1000, (cx) => { if (!self.busy) readHost(self, cx); }); // the gallery, ⌘+ and an editor write there too
}
export function close(self) { openId = null; self.input?.release?.(); self.scroll?.release?.(); }

function read(self, cx) {
  readHost(self, cx);
  cx.spawn(async (cx) => {
    const r = await call("GET", "/v1/settings");
    if (r.ok) self.daemon = r.data;
    else self.error = r.status === 404 ? "kommandd is older than this page: quit and install Kommand again." : r.message;
    cx.notify();
  });
}
function readHost(self, cx) {
  cx.spawn(async (cx) => {
    const [a, b] = await Promise.all([readTextFile(FILES["settings.json"]()), readTextFile(FILES["layouts/kommand.json"]())]);
    if (self.seen === `${a}\n${b}`) return;
    try { self.person = a ? JSON.parse(a) : {}; self.opacity = b ? JSON.parse(b).window_opacity ?? null : undefined; self.seen = `${a}\n${b}`; } catch (e) { self.error = `A file can't be read: ${e.message ?? e}`; }
    cx.notify();
  });
}

// ⌘K offers neither itself nor what depends on the page
const ALSO = [["Kommander", "kommand.resources"], ["Next page", "tab.next"], ["Previous page", "tab.prev"], ["Next shell, or page", "kommand.next"], ["Previous shell, or page", "kommand.prev"], ["Close the window or the logs", "kommand.close"]].map(([label, action]) => ({ label, action }));
const shortcuts = () => withKeys([...ALSO, ...FIXED], hostKeys() ?? []).filter((e) => e.cap).map(({ label, cap }) => ({ label, cap }));
/** Every setting as it is now. */
export function listOf(self) {
  const st = settings() ?? {};
  return settingsOf({ person: self.person, opacity: self.opacity, daemon: self.daemon, themes: themes().map((t) => t.name), ctx: ctx(), theme: st.dark ? st.theme_dark : st.theme_light, keys: shortcuts() });
}
/** What is drawn: the section of the chosen one, or all that the filter finds. */
function view(self) {
  const all = listOf(self), found = self.filter.trim() ? matching(all, self.filter) : all;
  // what a link names may not have come yet: it stays wanted
  const at = found.find((s) => s.id === self.on) ?? (self.section ? found.find((s) => s.section === self.section) : null) ?? found[0] ?? null;
  return { all, found, at, rows: self.filter.trim() || !at ? found : found.filter((s) => s.section === at.section) };
}

function choose(self, s) {
  if (!s) return;
  if (s.id !== self.on) { self.ask = null; if (self.mode && self.mode !== "filter") { self.mode = null; leaveField(self); } }
  self.on = s.id; self.section = s.section;
  self.scroll.scroll_to_item(Math.max(0, self.places?.[s.id] ?? 0));
}

// ---- a change ----------------------------------------------------------------------------------
/** `value` for `s`; undefined: its default. `yes`: {typed} or {confirmed}, the answer to what kommandd asked; {undo}. */
export async function put(self, s, value, cx, yes = {}) {
  if (s.fixed) return;
  const before = s.set ? s.value : undefined;
  self.error = null;
  try {
    if (s.in === "kubeconfig") {
      if (!value || value === s.ctx) { self.ask = null; cx.notify(); return; }
      const r = await call("POST", "/v1/contexts", { ctx: s.ctx, rename: value ?? "", confirm: { confirmed: true } });
      if (!r.ok) throw new Error(r.message);
      clearCache();
      if (ctx() === s.ctx) { const n = ns(); setCtx(value); setNs(n); }
      const now = await call("GET", "/v1/settings");
      if (now.ok) self.daemon = now.data;
      self.on = `name@${value}`; self.ask = null;
      tell(self, cx, r.data.message); cx.notify();
      return; // nothing to undo: its id went with its name
    }
    if (s.in === "kommandd.toml") {
      const r = await call("POST", "/v1/settings", { ...(s.ctx && { ctx: s.ctx }), key: s.key, value: value ?? null, ...yes });
      if (r.status === 409 && r.data?.error === "needs_confirm") {
        self.ask = { s, value, message: r.data.message, expect: r.data.expect ?? null, wrong: Boolean(yes.typed), undo: yes.undo };
        if (self.ask.expect) typeIn(self, "ask", "", cx);
        cx.notify();
        return;
      }
      if (!r.ok) throw new Error(r.message);
      self.daemon = r.data;
      clearCache(); // the pages ask again for what each cluster allows
    } else {
      const path = FILES[s.in](), text = await readTextFile(path);
      if (s.in !== "settings.json" && !text) throw new Error(`${s.in} is missing`);
      const next = withKey(text, s.key, value ?? (s.in === "settings.json" && s.key !== "font" ? undefined : s.base));
      await writeTextFile(path, next, text);
      if (s.in === "settings.json") self.person = JSON.parse(next); else self.opacity = JSON.parse(next).window_opacity;
    }
    self.ask = null;
    if (yes.undo) self.undo.pop(); else self.undo.push({ id: s.id, value: before });
  } catch (e) { self.error = `${s.label} was not changed: ${e.message ?? e}`; } 
  cx.notify();
}
const change = (self, s, value, cx, yes) => inTurn(self, cx, (cx) => put(self, s, value, cx, yes));
/** One change after the other: a key pressed fast, or held, counts each time, from where the last one led. */
const move = (self, s, d, cx, turn = false) => inTurn(self, cx, async (cx) => {
  const now = self.ask ? null : listOf(self).find((x) => x.id === s.id), v = now && step(now, d, turn);
  if (now && v !== undefined) await put(self, now, v, cx);
});
function inTurn(self, cx, f) {
  self.todo.push(f);
  if (self.busy) return;
  self.busy = true;
  cx.spawn(async (cx) => { try { while (self.todo.length) await self.todo.shift()(cx); } finally { self.busy = false; } });
}

function undo(self, cx) {
  inTurn(self, cx, async (cx) => {
    const last = self.undo.at(-1), s = last && listOf(self).find((x) => x.id === last.id);
    if (!s || s.fixed) { self.undo.pop(); tell(self, cx, s?.fixed ?? "Nothing to undo"); return; }
    self.filter = ""; choose(self, s);
    await put(self, s, last.value, cx, { undo: true }); // it stays to undo until done: the question may be left
  });
}

// ---- the field: "filter", "edit" (a text), "pick" (a font) or "ask" (a cluster's name) ----------
function typeIn(self, mode, text, cx) {
  self.mode = mode; self.pickAt = 0; self.typed = text;
  self.input.set_value(text);
  self.input.focus();
  cx.notify();
}
function changed(self, text) {
  self.typed = text;
  if (self.mode === "filter") self.filter = text; else if (self.mode === "pick") self.pickAt = 0;
}
const fontsOf = (self) => fontsFor(fonts() ?? [], self.typed ?? "");
function submit(self, cx) {
  const { at } = view(self), mode = self.mode, text = (self.typed ?? "").trim();
  if (mode === "pick" && !fontsOf(self).length) return;
  const font = fontsOf(self)[self.pickAt], ask = self.ask;
  self.mode = null; leaveField(self);
  if (mode === "edit" && at && text !== at.value) change(self, at, text || undefined, cx);
  else if (mode === "pick" && at) change(self, at, font, cx);
  else if (mode === "ask" && ask) change(self, ask.s, ask.value, cx, { typed: text, undo: ask.undo });
}
/** Esc has left the field: nothing changes. The filter stays until the next Esc. */
export function leftField(self) { if (self.mode === "ask") self.ask = null; self.mode = null; }

export function openFile(self, s, cx) {
  const path = s?.in === "kommandd.toml" ? self.daemon?.path : FILES[s?.in]?.();
  if (!path) { tell(self, cx, "No file holds this one"); return; }
  cx.spawn(async (cx) => { const r = await exec("/usr/bin/open", ["-t", path]).catch((e) => ({ code: 1, stderr: String(e?.message ?? e) })); if (r.code !== 0) { self.error = r.stderr || "The file can't be opened"; cx.notify(); } });
}

function act(self, s, cx) {
  if (!s) return;
  if (s.fixed) tell(self, cx, s.fixed);
  else if (s.key === "remove") openOverlay(confirmSpec({ ctx: s.ctx, kind: "", name: s.ctx, action: "remove-context", strict: true, prod: s.prod, what: s.why,
    words: { verb: "Take out of the kubeconfig:", button: "Take it out", sending: "Writing…" }, send: { path: "/v1/contexts", body: {} } }));
  else if (s.kind === "open") openOverlay(themesSpec());
  else if (s.kind === "text") typeIn(self, "edit", s.value, cx);
  else if (s.kind === "pick") typeIn(self, "pick", "", cx);
  else if (s.kind === "info") tell(self, cx, s.why);
  // ↵ would both ask for less history and confirm it
  else if (s.section === "history") tell(self, cx, "← → change it");
  else move(self, s, 1, cx, true);
}

export function onKey(self, e, cx) {
  const k = keyOf(e), stop = () => { cx.stop_propagation(); cx.notify(); return true; };
  if (self.typing) {
    const by = { down: 1, up: -1, "ctrl-n": 1, "ctrl-p": -1 }[k];
    if (!by) return false;
    if (self.mode === "pick") self.pickAt = Math.max(0, Math.min(Math.min(PICKED, fontsOf(self).length) - 1, self.pickAt + by));
    else if (self.mode === "filter") { self.mode = null; leaveField(self); }
    return stop();
  }
  const { found, at } = view(self), i = found.indexOf(at);
  if (self.ask) {
    if (k === "enter" && !self.ask.expect) { const { s, value, undo } = self.ask; if (!e.is_held) change(self, s, value, cx, { confirmed: true, undo }); return stop(); }
    if (k === "escape") { self.ask = null; return stop(); }
  }
  const to = moveTo(k, i, found.length, 8);
  if (to !== undefined) { choose(self, found[to]); return stop(); }
  const d = { left: -1, h: -1, right: 1, l: 1 }[k];
  if (d && at) {
    if (at.fixed) tell(self, cx, at.fixed);
    else if (step(at, d) !== undefined || self.busy) { self.ask = null; move(self, at, d, cx); }
    return stop();
  }
  if (k === "tab" || k === "shift-tab") { // the next section
    const ids = [...new Set(found.map((s) => s.section))], next = ids[(ids.indexOf(at?.section) + (k === "tab" ? 1 : ids.length - 1)) % ids.length];
    choose(self, found.find((s) => s.section === next));
  } else if (k === "enter") { if (!e.is_held) act(self, at, cx); }
  else if (k === "backspace" && at) { if (at.set && !at.fixed) change(self, at, undefined, cx); else tell(self, cx, "This is the default already"); }
  else if (k === "u" || k === "cmd-z") undo(self, cx);
  else if (k === "o") openFile(self, at, cx);
  else if (k === "/") typeIn(self, "filter", self.filter, cx);
  else if (k === "escape" && self.filter) self.filter = "";
  else return false;
  return stop();
}
export const keys = () => [["← →", "change"], ["↵", "change, type or choose"], ["⌫", "back to the default"], ["u", "undo"], ["o", "open the file"], ["/", "find a setting"], ["Tab", "next section"]].map(([glyph, label]) => ({ glyph, label }));

// ---- drawn -------------------------------------------------------------------------------------
export function render(self) {
  const t = theme(), { all, found, at, rows } = view(self), finding = self.mode === "filter" || Boolean(self.filter.trim());
  const hint = (glyph, what) => h_flex().gap(6).items_center().flex_none().child(keyCap(t, glyph)).child(div().text_size(SIZE.small).text_color(t.dim).child(what));

  const side = ({ id, label, icon: glyph }) => {
    const on = at?.section === id, there = found.some((s) => s.section === id);
    return h_flex().id(`set-s-${id}`).h(32).px(10).gap(10).items_center().rounded(6).flex_none().cursor_pointer().text_color(there ? t.foreground : t.dim)
      .when(on, (el) => el.bg(t.selected)).when(!on, (el) => el.hover((s) => s.bg(t.hover)))
      .on_click((_e, cx) => { choose(self, found.find((s) => s.section === id)); cx.notify(); })
      .child(icon(glyph, on ? MAUVE : t.dim)).child(div().flex_1().child(label))
      .when(all.some((s) => s.section === id && s.set), (el) => el.child(div().id(`set-d-${id}`).size(6).rounded(3).bg(MAUVE).flex_none().tooltip("Something here is not the default")));
  };

  const arrow = (s, d) => {
    const v = step(s, d);
    return div().id(`set-${d < 0 ? "l" : "r"}-${s.id}`).w(22).h(22).flex_none().flex().items_center().justify_center().rounded(5).text_color(v === undefined ? "#00000000" : t.muted)
      .when(v !== undefined, (el) => el.cursor_pointer().hover((x) => x.bg(t.hover)).accessibility_label(`${s.label}: ${said(s, v)}`)
        .on_click((_e, cx) => { cx.stop_propagation(); choose(self, s); self.ask = null; move(self, s, d, cx); cx.notify(); })).child(d < 0 ? "‹" : "›");
  };
  const value = (s) => {
    const text = div().max_w(240).truncate().text_color(s.fixed || s.value === "" ? t.dim : t.foreground).when(s.id === "font", (el) => el.font_family(mono())).child(said(s));
    // one column for every kind: the value between its two arrows, or with the … of what opens
    const more = div().w(22).flex_none().flex().justify_center().text_color(t.dim).child(["text", "pick", "open"].includes(s.kind) ? "…" : "");
    const choice = s.kind === "choice";
    return h_flex().w(290).flex_none().items_center().child(choice ? arrow(s, -1) : div().w(22).flex_none())
      .child(h_flex().flex_1().min_w(0).justify_center().child(s.kind === "info" ? keyCap(t, s.value) : text)).child(choice ? arrow(s, 1) : more);
  };
  const row = (s) => {
    const on = s === at;
    return h_flex().id(`set-${s.id}`).h(36).flex_none().pl(10).pr(6).gap(10).items_center().rounded(6).cursor_pointer()
      .when(on, (el) => el.bg(t.selected)).when(!on, (el) => el.hover((x) => x.bg(t.hover))).accessibility_label(`${s.label}: ${said(s)}`)
      .on_click((_e, cx) => { if (on && s.kind !== "choice") act(self, s, cx); choose(self, s); cx.notify(); })
      .child(div().size(6).rounded(3).flex_none().when(Boolean(s.set), (el) => el.bg(MAUVE)))
      .child(div().flex_1().min_w(0).truncate().child(s.label)).child(value(s));
  };

  const els = [];
  let last = null;
  self.places = {};
  for (const s of rows) {
    const group = s.group ?? (finding ? SECTIONS.find((x) => x.id === s.section).label : null), first = group !== last;
    if (group && first) els.push(h_flex().h(34).px(10).gap(8).flex_none().items_center().when(els.length > 0, (el) => el.mt(8).border_t_1().border_color(t.border))
      .child(heading(t, group)).when(Boolean(s.prod), (el) => el.child(div().text_size(SIZE.micro).text_color(PEACH).child("production")))
      .when(s.group === ctx(), (el) => el.child(div().text_size(SIZE.micro).text_color(MAUVE).child("current"))));
    self.places[s.id] = Math.max(0, els.length - (group && first ? 1 : 0)); // its heading comes with it
    els.push(row(s));
    last = group;
  }

  const picking = self.mode === "pick" ? fontsOf(self) : null;
  const list = picking
    ? (picking.length ? picking.slice(0, PICKED).map((f, i) => h_flex().id(`set-f-${i}`).h(32).px(10).gap(10).flex_none().items_center().rounded(6).cursor_pointer()
      .when(i === self.pickAt, (el) => el.bg(t.selected)).when(i !== self.pickAt, (el) => el.hover((x) => x.bg(t.hover)))
      .on_click((_e, cx) => { self.pickAt = i; submit(self, cx); cx.notify(); })
      .child(div().w(280).truncate().flex_none().child(f)).child(div().flex_1().min_w(0).truncate().text_color(t.muted).font_family(f).child("kubectl get pods 0O 1lI => {}"))
      .when(f === at?.value, (el) => el.child(div().text_size(SIZE.micro).text_color(MAUVE).child("current"))))
      : [div().px(10).py(8).text_color(t.dim).child("No font by that name")])
    : els.length ? els : [finding ? div().px(10).py(8).text_color(t.dim).child("No setting by that name") : waitLine(t, "Reading…").px(10).py(8)];
  if (picking) self.scroll.scroll_to_item(self.pickAt);

  const box = (glyph) => h_flex().h(32).w(340).px(10).gap(8).items_center().flex_none().rounded(6).border_1().border_color(MAUVE).children(glyph ? [icon(glyph, MAUVE)] : []).child(Input.new(self.input).flex_1().min_w(0));
  const line = (text, color = t.dim) => div().text_size(SIZE.small).text_color(color).child(text);
  // the question, the field or what the setting does
  const below = () => {
    if (self.ask) return [div().font_medium().text_color(PEACH).child(self.ask.message),
      ...(self.ask.expect ? [h_flex().gap(12).items_center().child(box()).child(line(self.ask.wrong ? `That is not its name: type ${self.ask.expect}` : `Type ${self.ask.expect}, then ↵ · Esc changes nothing`, self.ask.wrong ? RED : t.dim))]
        : [h_flex().gap(16).child(hint("↵", "do it")).child(hint("Esc", "change nothing"))])];
    if (!at) return [];
    if (self.mode === "edit") return [div().font_medium().child(at.why), h_flex().gap(12).items_center().child(box()).child(line(`↵ saves${at.base === "" ? " · empty: none" : ""} · Esc changes nothing`))];
    const facts = [at.set ? `Default: ${said(at, at.base)}` : at.base === undefined ? null : "This is the default", at.in ? `in ${at.in}` : null].filter(Boolean).join(" · ");
    return [div().text_color(t.foreground).child(at.why), at.fixed ? line(at.fixed, PEACH) : line(facts)];
  };
  const problem = self.error ?? (self.daemon?.broken ? `kommandd.toml can't be used as it is, so clusters and history can't be changed here: ${self.daemon.broken}` : null);
  const edited = self.daemon?.edited ? "kommandd.toml was edited by hand: that part counts once kommandd restarts." : null;

  return v_flex().id("k-settings").size_full().min_h(0).bg(t.popover).text_size(SIZE.body).text_color(t.foreground)
    .child(h_flex().h(52).flex_none().pl(20).pr(48).gap(12).items_center().border_b_1().border_color(t.border)
      .child(div().flex_1().text_size(SIZE.title).font_semibold().child(picking ? "Terminal font" : "Settings"))
      .child(self.mode === "filter" || picking ? box("search") : h_flex().id("set-find").h(32).w(340).px(10).gap(8).items_center().flex_none().rounded(6).border_1().border_color(t.border).cursor_pointer()
        .on_click((_e, cx) => typeIn(self, "filter", self.filter, cx)).child(icon("search", t.dim)).child(div().flex_1().min_w(0).truncate().text_color(self.filter ? t.foreground : t.dim).child(self.filter || "Find a setting")).child(keyCap(t, "/"))))
    .children(problem || edited ? [div().id("set-problem").flex_none().max_h(64).overflow_hidden().px(20).py(8).border_b_1().border_color(t.border).text_size(SIZE.small).text_color(problem ? RED : t.muted).child(problem ?? edited)] : [])
    .child(h_flex().flex_1().min_h(0).items_stretch()
      .child(v_flex().w(190).flex_none().px(10).py(10).gap(2).border_r_1().border_color(t.border).children(SECTIONS.map(side))
        .children(!self.daemon && !self.error ? [waitLine(t, "Reading kommandd's settings…").px(10).py(8).text_size(SIZE.small)] : []))
      .child(v_flex().flex_1().min_w(0).min_h(0)
        .child(v_flex().id("set-list").flex_1().min_h(0).px(10).py(8).overflow_y_scrollbar().track_scroll(self.scroll).children(list))
        .child(v_flex().h(96).flex_none().px(20).gap(8).justify_center().border_t_1().border_color(t.border).children(picking ? [line("↵ uses it · Esc keeps the one you have · a terminal needs letters of one width: those come first")] : below()))))
    .child(h_flex().h(40).flex_none().px(20).gap(16).items_center().border_t_1().border_color(t.border)
      .child(hint("↑ ↓", "choose")).child(hint("← →", "change")).child(hint("⌫", "default")).child(hint("u", "undo")).child(hint("o", "open the file")).child(hint("Tab", "section")).child(div().flex_1())
      .children(self.undo.length ? [div().text_size(SIZE.small).text_color(t.dim).child(`${self.undo.length} changed`)] : []));
}
