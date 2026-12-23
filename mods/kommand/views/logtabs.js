// The Logs page and window: one tab or several, each a whole Logs view (views/logs.js) with its own target, session, filters and place. Those not
// shown are still read, more slowly, and their tab counts the errors that came meanwhile. The tabs go with the window; in the page they
// stay, and the first follows the cluster and the namespace of the sidebar until its own scope is changed.
import { div } from "gpui-kit";
import { h_flex } from "gpui-base";
import { props, run, closeOverlay, checking } from "herdr";
import { call, ctx, ns, clusterOf, isProd } from "../api.js";
import * as nav from "./nav.js";
import * as L from "../logic/logs.js";
import * as V from "./logs.js";
import { MAUVE, RED, SIZE, theme } from "./look.js";
import { settle } from "./split.js";
import * as links from "./links.js";
import { go } from "./frame.js";
import { keyOf } from "../logic/keys.js";
import { after, waiting } from "../logic/vim.js";

export const own = true;
export const MAX_TABS = 8; // kommandd holds 12 sessions
const shown = (self) => self.tabs[self.at];

export function init(self, cx) {
  self.tabs = []; self.at = 0;
  self.host = { key: (e, cx) => onKey(self, e, cx), cancel: (cx) => cancel(self, cx), add: (cx) => add(self, cx), shut: (tab, cx) => shut(self, tab, cx), turn: (n, cx) => { if (self.tabs.length > 1) show(self, (self.at + n + self.tabs.length) % self.tabs.length, cx); else if (!props()?.overlay) run(n > 0 ? "kommand.next" : "kommand.prev"); } };
  if (props()?.overlay) { first(self, cx, props()); return; }
  first(self, cx, wide());
  if (checking()) return;
  prodOf(self, cx);
  self.timer = cx.timer.every(500, (cx) => { if (nav.onScreen("logs")) follow(self, cx); });
}
const wide = () => ({ page: true, wide: true, ctx: ctx(), ns: ns() });
function first(self, cx, p) {
  const choose = p.wide && !p.ns;
  const tab = open(self, cx, p, choose ? { defer: "namespaces" } : {});
  if (choose) V.enter(tab, cx, tab.defer); // every pod of a cluster is much to read: only when asked for
}
/** The page after another cluster, or another namespace, was chosen. */
export function follow(self, cx) {
  const now = wide(), tab = self.tabs[0], was = tab.p;
  if (was.ctx === now.ctx && (was.ns ?? null) === (now.ns ?? null)) return;
  if (was.ctx === now.ctx) { // the tabs opened by hand stay, and so does a scope chosen by hand
    const own = tab.defer || JSON.stringify(tab.scope) === JSON.stringify({ namespaces: was.ns ? [was.ns] : [], pods: [] });
    tab.p = { ...was, ns: now.ns };
    if (!own || !now.ns) return;
    if (tab.mode) { tab.mode = null; tab.panel = null; }
    V.setScope(tab, cx, { namespaces: [now.ns], pods: [] });
    return;
  }
  for (const t of self.tabs) V.close(t);
  self.tabs = []; self.at = 0;
  first(self, cx, now);
  prodOf(self, cx);
  cx.notify();
}
function prodOf(self, cx) {
  const at = ctx();
  cx.spawn(async (cx) => {
    const r = await call("GET", "/v1/clusters"), prod = r.ok && isProd(clusterOf(r.data, at));
    for (const t of self.tabs) if (t.p.ctx === at) t.p.prod = prod;
    cx.notify();
  });
}
/** A tab reads what it hasn't itself (the focus, `host`) from the window, and writes only its own. */
function open(self, cx, p, more = {}) {
  const tab = Object.assign(Object.create(self), { p }, more);
  V.init(tab, cx);
  self.tabs.push(tab);
  return tab;
}

/** Another tab, which first asks what to follow. */
export function add(self, cx) {
  const from = shown(self);
  if (self.tabs.length === MAX_TABS) { V.say(from, cx, `${MAX_TABS} tabs at most: ⌘W closes one`); return; }
  const { ctx, prod, overlay, page } = from.p;
  away(from);
  const tab = open(self, cx, { ctx, prod, overlay, page, wide: true, ns: "" }, { defer: "pods" });
  Object.assign(tab, { width: from.width, listH: from.listH });
  self.at = self.tabs.length - 1;
  V.enter(tab, cx, "pods");
  cx.notify();
}

const away = (tab) => { tab.away = true; tab.pending = ""; if (tab.mode) { tab.mode = null; tab.panel = null; } };
export function show(self, i, cx) {
  const from = shown(self), to = self.tabs[i];
  if (!to || from === to) return;
  away(from);
  Object.assign(to, { away: false, unseen: 0, width: from.width, listH: from.listH });
  self.at = i;
  self.handle?.focus();
  V.shownAgain(to, cx);
  cx.notify();
}

export function shut(self, tab, cx) {
  if (self.tabs.length === 1) { if (tab.p.overlay) closeOverlay(tab.p.overlay); return; }
  const i = self.tabs.indexOf(tab);
  if (i === self.at) show(self, i ? i - 1 : 1, cx);
  const on = shown(self);
  self.tabs.splice(i, 1);
  self.at = self.tabs.indexOf(on);
  V.close(tab);
  cx.notify();
}

export const close = (self) => (self.timer?.cancel?.(), Promise.all(self.tabs.map((t) => V.close(t))));
export const keys = (self) => V.keys(shown(self));
export const sections = V.sections;
/** The host gave the keyboard to the page: a field or a panel being used keeps it (`focus` comes once main.js has taken it). */
export function command(self, c) { const tab = shown(self); if (c === "focus" && tab.mode && tab.mode !== "help") tab.input.focus(); }
/** Esc after `gf`, `g` or `ctrl-w`: only that is given up. */
function cancel(self, cx) {
  const tab = shown(self), had = self.picking || waiting(self) || tab.pending;
  self.picking = false; self.gAt = null; tab.pending = "";
  if (had) cx.notify();
  return Boolean(had);
}
/** Logs' own keys first; then `g` and `ctrl-w` as on every page (views/frame.js). */
export function onKey(self, e, cx) {
  const tab = shown(self), k = keyOf(e), done = () => { tab.pending = ""; cx.stop_propagation(); cx.notify(); };
  if (tab.mode) { V.onKey(tab, e, cx); return; }
  if (self.picking) { links.pick(self, e, cx); done(); return; }
  const pre = waiting(self) && self.pre === "ctrl-w" ? "ctrl-w" : tab.pending === "g" && !L.command("g", k) ? "g" : null;
  self.gAt = null;
  if (pre) { go(self, { own, onKey: (_s, e, cx) => V.onKey(tab, e, cx), about: () => V.about(tab) }, after(pre, k) ?? "", cx); done(); return; }
  if (k === "ctrl-w") done(); else V.onKey(tab, e, cx);
  if (k === "ctrl-w" || tab.pending === "g") { self.gAt = Date.now(); self.pre = k; cx.timer.after(400, (cx) => cx.notify()); } // what may follow is shown
}

function strip(self, t) {
  return h_flex().h(40).flex_none().pl(12).pr(12).gap(4).items_center().border_b_1().border_color(t.border).children(self.tabs.map((x, i) => {
    const on = i === self.at, name = x.defer ? "New tab" : L.tabName(x.p, x.scope);
    return h_flex().id(`lt-${i}`).h(28).pl(10).pr(4).gap(6).items_center().min_w(0).max_w(260).rounded(6).cursor_pointer().text_color(on ? t.foreground : t.muted)
      .when(on, (el) => el.bg(t.selected)).when(!on, (el) => el.hover((h) => h.bg(t.hover)))
      .tooltip([x.scope ? [...x.scope.namespaces, ...x.scope.pods].join("\n") || "Every pod" : [x.p.kind ?? "Application", name].join(" "), x.p.ctx].join("\n")).on_click((_e, cx) => show(self, i, cx))
      .child(div().size(6).rounded(3).flex_none().bg(on ? MAUVE : t.dim))
      .child(div().min_w(0).truncate().child(name))
      .when(x.unseen > 0, (el) => el.child(div().flex_none().text_size(SIZE.small).text_color(RED).font_semibold().child(`✕ ${x.unseen > 999 ? "999+" : x.unseen}`)))
      .child(h_flex().id(`lt-x-${i}`).size(18).flex_none().items_center().justify_center().rounded(4).text_size(SIZE.micro).text_color(t.dim)
        .hover((h) => h.bg(t.hover).text_color(t.foreground)).tooltip("Close this tab").accessibility_label(`Close ${name}`)
        .on_click((_e, cx) => { cx.stop_propagation(); shut(self, x, cx); }).child("✕"));
  }));
}

export function render(self) {
  const el = V.render(shown(self), self.tabs.length > 1 ? strip(self, theme()) : null);
  settle(shown(self)); // its dividers are the tab's: views/frame.js knows only the window
  return el;
}
