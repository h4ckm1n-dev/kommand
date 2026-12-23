// What every view shares, put around it by main.js: Vim's keys (logic/vim.js), the way out (✕, q, Esc, :q) and `?`.
// A view only exports, all optional:
//   onKey(self, e, cx)  → true when the key did something. Moves come by name (down, end, gd…: logic/vim.js);
//                         "escape" goes one level back, false when there is none: the frame then closes the window;
//   keys(self)          → [{glyph, label, why?}], its own keys, for `?`; moves: false when nothing moves;
//   reading: true       → text only read: ctrl-d and ctrl-u scroll half a page and never reach the view;
//   quit(self, cx, force) → its own way out (`force`: `:q!`), when leaving may lose something;
//   save(self, cx)      → what `:w` does;
//   leftField(self)     → Esc has just left a field;
//   subject(self)       → what its keys act on, {ctx, res, kind, ns, name}, for ⌘K; null for nothing;
//   sections(self)      → [[id, label]], what `space` enlarges, one after the other (views/split.js);
//   about(self)         → the lines `gh` shows: in full, what the selection cuts or says on hover only;
//   writes: true        → its field always has the keyboard (⌘K): every letter is text, Esc closes;
//   own: true           → a whole keyboard of its own (Logs): nothing is drawn or listened to around it.
// No other view listens to keys itself. A window's header leaves the ✕ its room: .pr(48).
// Helpers: field(self, input) for a text field (letters stay text, Esc leaves it), area(self, id, …contents) and
// scrollKey(self, name, cx) for text that scrolls; Vim's moves and search in an editor's text: views/reader.js.
import { press } from "./custom.js";
import { div } from "gpui-kit";
import { h_flex, v_flex, ScrollHandle } from "gpui-base";
import { props, run, focused, openOverlay, closeOverlay } from "herdr";
import { keyOf } from "../logic/keys.js";
import { readKey, eventOf, waiting, scrollTo, moveRows, leaveRows, goRows, winRows, G_MS } from "../logic/vim.js";
import { fit, MAUVE, SIZE, keyCap, theme } from "./look.js";
import * as nav from "./nav.js";
import * as split from "./split.js";
import * as links from "./links.js";
import { ctx } from "../api.js";

const ESCAPE = { key: "escape", keystroke: "escape", modifiers: {} };
const CONTEXT = "KommandWindow";

// ---- the copies on screen: `:q` typed in the palette is for the one under it --------------------
const copies = []; // module scope is shared by every copy of the mod
/** The window on top (the palette apart), else the page shown. */
export function under() {
  return candidates()[0] ?? null;
}
/** The same, with its twins: a view open in two tabs has two copies, and only the one shown reads its mail. */
export function candidates(but = null) {
  const top = copies.filter((c) => c.over && c.name !== "picker" && c.name !== but).at(-1);
  return top ? [top] : copies.filter((c) => !c.over && c.name === nav.current());
}

/** The window on top, ⌘K apart (what it runs is for what is under it), or null. */
export const topWindow = () => copies.filter((c) => c.over && c.name !== "picker").at(-1) ?? null;
export const windowOpen = () => copies.some((c) => c.over);

export function init(self, name, view, cx) {
  const c = self.copy = { name, view, over: Boolean(props()?.overlay), terminal: props()?.terminal ?? null, mail: [] };
  self.area ??= ScrollHandle.new();
  copies.push(c);
  // the host closes a dialog on Esc and ⌘W before a mod sees the key, unless the dialog binds them itself
  if (c.over) cx.bind_keys?.([["escape", "back"], ["cmd-w", "close"], ["cmd-shift-w", "close"], ["cmd-s", "save"]].map(([keystroke, a]) => ({ keystroke, action: `kommand_${a}`, context: CONTEXT })));
}
export function close(self) {
  const c = self.copy;
  copies.splice(copies.indexOf(c), 1);
  self.area?.release?.();
}
/**
 * `cmd` ("q", "q!", "w", or ⌘K's {ask}, {key, on} and {run}: see `here`, `pressed` and `bar`) to the copy `c`, which reads it when the host gives it the command "mail" (main.js). Never
 * straight, nor by a promise: what another copy runs or resolves sees that other copy's props(), so another object.
 */
export function send(c, cmd) {
  if (!c) return;
  c.mail.push(cmd);
  run("kommand.mail");
}
/** The copy's mail, read by itself. */
export const receive = (self, cx) => { for (const cmd of self.copy?.mail.splice(0) ?? []) (typeof cmd === "string" ? command : cmd.run ? hand : cmd.ask ? answer : pressed)(self, cmd, cx); };

/** The windows whose keys ⌘K offers. Not those that ask before a change: there, ↵ is pressed where the change is read. */
const OFFERED = new Set(["containers", "detail", "metrics", "text", "logs", "forwards"]);
/** What the keys do here and on what: {target, subject: it in words, rows: view.keys, on: what must not have changed when one is pressed}. */
export function here(self) {
  const { name, view, over } = self.copy;
  if (over && !OFFERED.has(name)) return { target: null, subject: null, rows: [], on: null };
  const target = view.subject?.(self) ?? null;
  const subject = target && `${target.kind} ${[target.ns, target.name].filter(Boolean).join("/")}${target.more ?? ""}`.trim();
  return { target, subject, rows: [...(view.keys?.(self) ?? []), ...split.keys(self)], on: JSON.stringify([ctx(), subject]) };
}
/** Work that must outlive ⌘K: done by the top bar, which is never closed. */
export const bar = () => copies.find((c) => c.name === "bar") ?? null;
const hand = (_self, cmd, cx) => cmd.run(cx);
const answer = (self, cmd) => cmd.ask(here(self), self.copy);
/** ⌘K's choice is that key, pressed here: the same checks and the same confirmation. */
function pressed(self, { key, on }, cx) {
  const { view } = self.copy;
  if (here(self).on !== on) { tell(self, cx, "The selection has changed: nothing was done"); return; }
  if (self.filtering) { self.input?.blur?.(); self.filtering = false; }
  leaveField(self);
  self.picking = false; self.gAt = null; self.pre = null; // a `g` typed before ⌘K is not for this key
  for (const k of view.own ? key.match(/^z.$/) ? [...key] : [key] : [key]) {
    const e = { key: k, keystroke: k, modifiers: {} };
    if (view.own) view.onKey(self, e, cx); else onKey(self, view, e, cx);
  }
}

export function command(self, cmd, cx) {
  const { view } = self.copy;
  if (cmd !== "w") quit(self, view, cx, cmd === "q!");
  else if (view.save) view.save(self, cx);
  else tell(self, cx, "Nothing to save here");
  cx.notify();
}

/** A sentence for a few seconds, at the bottom. */
export function tell(self, cx, text) {
  self.told = text;
  cx.timer.after(4000, (cx) => { if (self.told === text) { self.told = null; cx.notify(); } });
}

/**
 * A dialog's own work stops with it, so one that waits for a change's answer stays until it comes. `:q!` leaves, and
 * its close() says that the end isn't known. (Changes to a Helm release run from the top bar: api.js `change`.)
 */
export function waitFirst(self, cx, force = false) {
  if (!force) tell(self, cx, "Sending: wait for the cluster's answer (:q! closes without knowing it)");
  return !force;
}

/** Closes the window; on a page there is nothing to close, and Kommand never quits. */
function leave(self, cx) {
  const id = props()?.overlay;
  if (id) closeOverlay(id);
  else tell(self, cx, "Nothing to close here");
}
/** Esc: one level back, else out. */
function back(self, view, cx) {
  if (split.unzoom(self)) return;
  if (!view.onKey?.(self, ESCAPE, cx)) leave(self, cx);
}
/** q, ✕, :q and :q!: the same, unless the view has its own way out. */
export function quit(self, view, cx, force = false) {
  if (!self.copy?.over && split.unzoom(self)) return;
  if (view.quit ? view.quit(self, cx, force) : !(force && self.copy?.over) && view.onKey?.(self, ESCAPE, cx)) return;
  if (self.copy?.over || !nav.closeLogs()) leave(self, cx);
}

/** `input` takes the letters while it has the keyboard; Esc gives the keys back to the view. */
export function field(self, input) {
  input.on("focus", (_e, cx) => { self.typing = input; cx.notify(); });
  input.on("blur", (_e, cx) => { if (self.typing === input) self.typing = null; cx.notify(); });
  return input;
}
export function leaveField(self) {
  self.typing?.blur?.(); self.typing = null; self.handle?.focus();
}

/** What follows `g` and `ctrl-w`; false for another name (logic/vim.js). */
export function go(self, view, name, cx) {
  const [what, to] = name.split(":");
  if (what === "go" && !to) return false; // `go`: to the pod's node, the view's own
  if (what === "links") { if (!links.start(self)) tell(self, cx, "Nothing here needs a letter: the keys are in ?"); }
  else if (what === "about") {
    const lines = (view.about?.(self) ?? [here(self).subject]).filter(Boolean);
    if (lines.length) openOverlay({ ...helpSpec(self, view), props: { view: "help", title: "In full", groups: [[null, lines]] } });
    else tell(self, cx, "Nothing more to read here");
  } else if (what === "copy") {
    const o = here(self).target;
    if (!o?.name) tell(self, cx, "Nothing selected to copy");
    else {
      const text = to === "full" && o.ns ? `${o.ns}/${o.name}` : o.name;
      cx.write_to_clipboard(text);
      tell(self, cx, `Copied: ${text}`);
    }
  } else if (what === "size") {
    const done = view.own ? false : split.onKey(self, to);
    if (typeof done === "string") tell(self, cx, done);
    else if (!done) view.onKey?.(self, { key: to, keystroke: to, modifiers: {} }, cx);
  } else if (what !== "go" && what !== "win") return false;
  else if (self.copy?.over) tell(self, cx, "Close this window first (q)");
  else if (what === "win") {
    if (to !== "next") run("pane.go", { direction: to });
    else if (self.copy?.name === "side") toPage(); else run("kommand.sidebar");
  } else if (to === "back") { if (!nav.back()) tell(self, cx, "No page before this one"); }
  else if (to === "ahead") { if (!nav.back(1)) tell(self, cx, "No page after this one"); }
  else if (to === "next" || to === "prev") { nav.leaving(); run(`tab.${to}`); }
  else if (to === "terminal") run("kommand.terminalpage"); // with a shell when none is open
  else if (nav.TABS[to]) nav.show(to);
  else run(`kommand.${to}`);
  return true;
}
/** The keyboard to the page, or to the terminal under it that had it. */
export function toPage() {
  const pane = focused()?.pane;
  if (pane) run("pane.focus", { pane });
}

/** Whether ctrl-d and ctrl-u move here: a view that only reads, or says when it does. */
const readsOnly = (self, view) => (typeof view.reading === "function" ? view.reading(self) : view.reading);

/** Every key of every view. */
export function onKey(self, view, e, cx) {
  const raw = keyOf(e), done = () => { cx.stop_propagation(); cx.notify(); };
  if (view.writes) { if (raw === "escape") { back(self, view, cx); done(); } else view.onKey(self, e, cx); return; }
  if (self.typing || self.filtering) { // text; Esc leaves the field first
    if (raw === "escape" && self.typing) { leaveField(self); view.leftField?.(self); done(); } else view.onKey?.(self, e, cx);
    return;
  }
  if (self.picking) { links.pick(self, e, cx); done(); return; }
  const name = readKey(self, e, readsOnly(self, view));
  if (name === null) { for (const ms of [PANEL_MS + 20, G_MS + 20]) cx.timer.after(ms, (cx) => cx.notify()); done(); return; } // the panel comes, then goes away
  if (name === "" || go(self, view, name, cx)) { done(); return; }
  if (name === "q") { quit(self, view, cx); done(); return; }
  if (name === "escape") { back(self, view, cx); done(); return; }
  if (name === ":") { run("kommand.resources"); done(); return; }
  if (name === "?" && self.copy?.name !== "help") { openOverlay(helpSpec(self, view)); done(); return; }
  const sized = split.onKey(self, name);
  if (sized) { if (typeof sized === "string") tell(self, cx, sized); done(); return; }
  if (/^alt-[a-z]$/.test(name)) { // the user's own keys
    const why = press(name, view.subject?.(self) ?? null, view.cells?.(self), cx);
    if (why !== null) { if (why) tell(self, cx, why); done(); return; }
  }
  if (view.onKey?.(self, eventOf(e, name), cx)) { split.follow(self); done(); }
}

export const helpSpec = (self, view) => ({ mod: "kommand", kind: "dialog", width: 520, height: fit(520), props: { view: "help", groups: [
  ["Here", (view.keys?.(self) ?? []).map(({ glyph, label, why }) => [glyph, label, why ?? null])],
  ["Sections", split.keys(self).map(({ glyph, label }) => [glyph, label, null])],
  ["Go", self.copy?.over ? goRows().slice(0, 2) : goRows()],
  ["Panels: ctrl-w, then", self.copy?.over ? [] : winRows()],
  ["Move", view.moves === false ? [] : moveRows(readsOnly(self, view))],
  ["Close", leaveRows(self.copy?.over)],
].filter(([, rows]) => rows.length) } });

// ---- what is drawn around a view ---------------------------------------------------------------
const PANEL_MS = 350;
/** What can follow `g` or `ctrl-w`, for who waits before the second key. */
function panel(self, t) {
  if (!waiting(self) || Date.now() - self.gAt < PANEL_MS) return [];
  const rows = self.pre === "ctrl-w" ? winRows() : goRows();
  return [v_flex().id("k-panel").absolute().bottom(52).right(16).px(14).py(10).gap(4).rounded(8).border_1().border_color(MAUVE).bg(t.popover).text_size(SIZE.small)
    .children(rows.map(([k, label]) => h_flex().gap(10).items_center().child(h_flex().w(84).flex_none().justify_end().child(keyCap(t, k))).child(div().text_color(t.foreground).child(label))))];
}
export function around(self, view, el) {
  split.settle(self);
  const t = theme(), over = self.copy?.over, open = panel(self, t), note = open.length ? null : waiting(self) ? `${self.pre ?? "g"}…` : self.told;
  if (view.own) return open.length || note ? el.relative().children(open).when(Boolean(note), (x) => x.child(toldEl(t, note))) : el;
  Promise.resolve().then(nav.settle); // not while drawing
  return el.relative()
    .when(Boolean(view.onKey) || over, (x) => x.on_key_down((e, cx) => onKey(self, view, e, cx)))
    .when(over, (x) => x.key_context(CONTEXT)
      .on_action("kommand_back", (_e, cx) => onKey(self, view, ESCAPE, cx))
      .on_action("kommand_close", (_e, cx) => { quit(self, view, cx); cx.notify(); })
      .on_action("kommand_save", (_e, cx) => { view.save?.(self, cx); cx.notify(); })
      .child(div().id("k-close").absolute().top(9).right(10).size(26).flex().items_center().justify_center().rounded(6).cursor_pointer()
        .text_color(t.muted).hover((s) => s.bg(t.hover).text_color(t.foreground)).tooltip("Close (q)").accessibility_label("Close")
        .on_click((_e, cx) => { quit(self, view, cx); cx.notify(); }).child("✕")))
    .children(open)
    .when(Boolean(note), (x) => x.child(toldEl(t, note)));
}
const toldEl = (t, note) => div().id("k-told").absolute().bottom(52).right(16).px(10).py(4).rounded(6).border_1().border_color(MAUVE)
  .bg(t.popover).text_size(SIZE.small).text_color(t.foreground).child(note);

/** In a page's footer: how to close the terminals under it. */
export const closeEl = (t) => nav.closeHints().map(([glyph, label]) => h_flex().gap(6).items_center().flex_none().child(keyCap(t, glyph)).child(div().text_size(SIZE.small).text_color(t.dim).child(label)));

// ---- text that scrolls -------------------------------------------------------------------------
/**
 * `contents`, one under the other, in an area that scrolls by wheel, bar and keys (scrollKey). A scroll handle can only
 * bring a child into view (`self.area.scroll_to_item(i)`: the i-th of `contents`, from 1): child 0 is an empty one
 * that takes no room, put where the keys lead.
 */
export function area(self, id, ...contents) {
  const at = self.areaTo;
  return v_flex().id(id).relative().flex_1().min_h(0).overflow_y_scrollbar().track_scroll(self.area)
    .child(at ? spot(at.y, at.h) : div().flex_none().h(0)).children(contents.map((c) => c.flex_none()));
}
/** An empty child of an area, `h` tall, `y` under its top. Absolute: a negative margin makes the host think that nothing overflows. */
export const spot = (y, h) => div().absolute().left(0).top(Math.max(0, y)).w(1).h(h);

/** Whether the end is in view: new text may then be followed. */
export function atEnd(self) {
  const h = self.area, view = h?.viewport_size?.().height;
  return typeof view !== "number" || h.offset().y + view >= h.content_size().height - 40;
}
/** Whether `k` pages through a text one enlarged to read it, rather than through the list out of sight. */
export const isReading = (self, k) => (k === "pagedown" || k === "pageup") && ![null, "list"].includes(split.zoomOf(self));
/** Back to the top: another content. */
export const toTop = (self) => { self.areaTo = null; self.area?.scroll_to_item?.(0); };

export function scrollKey(self, name, cx) {
  const h = self.area, view = h?.viewport_size?.().height;
  if (typeof view !== "number") return false;
  const y = scrollTo(name, self.areaTo?.y ?? h.offset().y, view, h.content_size().height);
  if (y === undefined) return false;
  const at = self.areaTo = { y, h: view };
  h.scroll_to_item(0);
  cx.timer.after(80, (cx) => { if (self.areaTo === at) { self.areaTo = null; cx.notify(); } }); // shorter content must not keep room for it
  return true;
}
