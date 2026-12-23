// The terminals, in the Terminal page or, over any other page, in a window (⌘J): a shell on this Mac first, then one in any pod, each a tab. ⌘J hides the window and stops
// nothing; ⌘⇧J, or +, opens the switcher (views/picker.js, kind "term"). The terminals are the host's, held by herdr-core: they outlive
// the window, and the app. This header says where one types, above all on production.
// - this Mac: the user's own login shell and prompt, with a kubeconfig of its own put before theirs by kommandd: kubectl starts on
//   the cluster shown, and a context or a namespace changed there stays there (a cluster or a user is changed in its own file). The header reads that file again: it says where kubectl points now;
// - a pod: kommandd's policy as for any shell (read-only refuses, strict asks for the name), and a prompt like Starship's, sent with the command.
//   The terminal's title says to the holder of its key which shell started and how it ended (kommandd/src/shell_*.sh).
// A shell that is left closes its tab; one that is cut says why, and offers what comes next, on ↵ too.
import { div } from "gpui-kit";
import { h_flex, v_flex } from "gpui-base";
import { props, run, hc, home, terminals, shared, setShared, openOverlay, closeOverlay, notify, checking, readTextFile, focused, keys as hostKeys } from "herdr";
import { call, get, ctx, ns, clusterOf, isProd } from "../api.js";
import { saidBy, aimOf, nameOf, offerOf, urlsIn } from "../logic/term.js";
import { chordText } from "../logic/commands.js";
import { confirmSpec } from "./confirm.js";
import { MAUVE, PEACH, YELLOW, SIZE, theme, icon, accented, keyCap } from "./look.js";
import * as nav from "./nav.js";

const LIST = "kommand.terms", LAST = "kommand.term"; // shared: the sessions are still there after a restart
const YOUNG_MS = 4000; // the host lists a new terminal a moment later
let openId = null, showing = null, opening = false; // module scope: shared by every copy of the mod

const live = (s) => Date.now() - s.at < YOUNG_MS || terminals().some((t) => t.address === s.terminal);
export const sessions = () => (shared(LIST) ?? []).filter(live);
export const onScreen = () => showing;
export const inWindow = () => Boolean(openId);
const save = (list) => setShared(LIST, list);
const change = (terminal, more) => save(sessions().map((s) => (s.terminal === terminal ? { ...s, ...more } : s)));
const tell = (r) => { notify({ level: "error", title: "Kommand", body: r.message ?? "Unexpected answer from kommandd" }); refocus(); return false; };

export const termSpec = (terminal) => ({ kind: "dialog", modal: true, width: 0.88, height: 0.84, layout: { type: "column", children: [
  { type: "block", size: { px: 78 }, content: { mod: "kommand", props: { view: "term", terminal } } },
  { type: "block", content: { terminal } },
] } });

export function hide() {
  const id = openId;
  openId = null; showing = null;
  if (id) closeOverlay(id);
}
/** In the page when it is the one shown, else in the window: never in both, a terminal has one size. */
export function show(terminal) {
  const pane = nav.paneOf("terminal");
  hide();
  showing = terminal; setShared(LAST, terminal);
  if (pane) { run("terminal.show", { pane, terminal }); return; }
  openId = openOverlay(termSpec(terminal));
}
/** The keyboard back to the terminal when what was over it closes: the host gives it to the window's frame, and only a new window to its terminal. */
export const refocus = () => {
  const id = openId;
  Promise.resolve().then(() => { if (showing && openId === id && (id || nav.paneOf("terminal"))) show(showing); });
};

const lastUsed = () => { const all = sessions(); return all.find((s) => s.terminal === shared(LAST)) ?? all.at(-1) ?? null; };
/** ⌘J: the window, or on the Terminal page the keyboard back to the terminal. */
export function toggle(cx) {
  if (openId) { hide(); return; }
  const last = lastUsed();
  if (last) show(last.terminal); else cx.spawn(() => openLocal());
}
/** The Terminal page, with a shell on this Mac when none is open. The host lists the page a moment later: watch() puts the terminal there. */
export function page(cx) {
  hide();
  nav.show("terminal");
  if (!sessions().length) cx.timer.after(100, (cx) => cx.spawn(() => openLocal()));
}

/** The session `by` places further; false when there is no other. */
export function turn(by) {
  const all = sessions(), i = all.findIndex((s) => s.terminal === showing);
  if (all.length < 2) return false;
  show(all[(i + by + all.length) % all.length].terminal);
  return true;
}

/** The web addresses on a terminal's screen and just above, the last first. */
export async function urls(terminal) {
  try { const r = await hc(["read", "--json", "--lines", "300", terminal]); return urlsIn(JSON.parse(r.stdout).text ?? ""); } catch { return []; }
}

/** Ends a session; the one before takes its place on screen. */
export function end(terminal) {
  const rest = sessions().filter((s) => s.terminal !== terminal), shown = showing === terminal;
  save(rest);
  if (shown) { hide(); if (rest.length) show(rest.at(-1).terminal); }
  run("terminal.kill", { terminal });
}

/** Runs what kommandd answered and shows it. `place.replaces`: the ended session it takes over; `before()` runs just before it shows. */
export async function launch(data, { replaces = null, ...place }, before = () => {}) {
  if (!Array.isArray(data?.argv)) return tell({});
  let r;
  try { r = await hc(["run", "--bg", "--rm", "--no-parent", "--no-notify", "--json", "--cwd", home(), "--", ...data.argv]); } catch (e) { r = { code: 1, stderr: String(e?.message ?? e) }; }
  let terminal = null;
  try { terminal = r.code === 0 ? JSON.parse(r.stdout).address ?? null : null; } catch { /* said below */ }
  if (!terminal) return tell({ message: `The terminal could not be started${r.stderr ? `: ${r.stderr.trim()}` : ""}` });
  const made = { ...place, terminal, key: data.key ?? null, kubeconfig: data.kubeconfig ?? null, at: Date.now(), ...(data.container && { container: data.container }) };
  const all = sessions(), at = all.findIndex((s) => s.terminal === replaces);
  save(at < 0 ? [...all, made] : all.with(at, made));
  before();
  show(terminal);
  if (at >= 0) run("terminal.kill", { terminal: replaces });
  return true;
}

export async function openLocal() {
  if (opening) return false; // ⌘J twice
  opening = true;
  try {
    const r = await call("POST", "/v1/shell/local", { ctx: ctx() ?? "", ns: ns() ?? "" });
    return r.ok ? await launch(r.data, { kind: "local" }) : tell(r);
  } finally { opening = false; }
}

const targetOf = (t) => call("GET", `/v1/shell/target?${new URLSearchParams({ ctx: t.ctx, res: t.res, ns: t.ns, name: t.name })}`);
/** A shell in a pod, or in the best pod of a workload: {ctx, res, ns, name, container?, attach? (its main process instead)}. */
export async function openShell(t) {
  const r = await targetOf(t);
  return r.ok ? enter({ ctx: t.ctx, ns: t.ns }, { ...r.data, ...(t.container && { container: t.container }), attach: Boolean(t.attach) }) : tell(r);
}
/** `to`: /v1/shell/target's answer. A strict cluster asks for the pod's name first: kommandd says so. */
async function enter({ ctx, ns, replaces = null }, to) {
  const place = { kind: "pod", ctx, ns, name: to.pod, uid: to.uid, container: to.container, containers: to.containers, owner: to.owner, prod: to.prod, replaces, ...(to.attach && { attach: true }) };
  const r = await call("POST", "/v1/shell/pod", { ctx, ns, name: to.pod, uid: to.uid, container: to.container, ...(to.attach && { attach: true }), ink: PEACH });
  if (r.ok) return launch(r.data, place);
  if (r.status !== 412) return tell(r);
  openOverlay(confirmSpec({ ctx, res: "v1/pods", kind: "Pod", ns, name: to.pod, action: "shell", strict: true, prod: to.prod, shell: place }));
  return true;
}

/** What the switcher chose. */
export function pick(t, cx) {
  if (t.do === "show") show(t.terminal);
  else if (t.do === "local") cx.spawn(() => openLocal());
  else if (t.do === "shell") cx.spawn(() => openShell(t.target));
  else {
    const s = sessions().find((x) => x.terminal === t.terminal);
    if (s) cx.spawn(() => enter({ ctx: s.ctx, ns: s.ns }, { ...s, pod: s.name, container: t.container }));
  }
}

/** The page just shown gets its terminal back; so does one whose shell the host did not know yet when it was asked to show it. */
function fill() {
  const pane = !openId && nav.paneOf("terminal"), f = pane && showing && focused();
  if (f && f.pane === pane && f.shown !== showing && terminals().some((t) => t.address === showing)) { run("terminal.show", { pane, terminal: showing }); return true; }
  const last = pane && !showing && lastUsed();
  if (last) show(last.terminal);
  return Boolean(last);
}
/** Every second, from the top bar, window shown or not: which shell started, and what follows one that was left. */
export function watch() {
  const all = sessions();
  for (const s of all) {
    const said = !s.inside && s.key && saidBy(terminals().find((t) => t.address === s.terminal)?.title, s.key);
    if (said?.inside) change(s.terminal, { inside: said.inside });
  }
  const page = nav.paneOf("terminal");
  if (!openId && !page) showing = null; // closed by the host, or another page
  if (fill()) return;
  if (!showing || all.some((s) => s.terminal === showing)) return;
  hide(); // its terminal has ended
  if (all.length) show(all.at(-1).terminal);
}

// ---- the header --------------------------------------------------------------------------------
export function init(self, cx) {
  Object.assign(self, { end: null, offer: null, busy: false, aim: null, clusters: null, asked: 0, of: null, overlay: props()?.overlay ?? null });
  if (checking()) return;
  // not from here: when another window closes in this same turn, the host never answers a request made after an `await`
  self.timer = cx.timer.every(250, (cx) => tick(self, cx));
}
export function close(self) {
  self.timer?.cancel?.();
  if (self.overlay && self.overlay === openId) openId = null; // closed by the host: watch() sees to the rest
}

const inPage = () => props()?.view === "terminal";
const mine = () => (inPage() ? lastUsed() : sessions().find((s) => s.terminal === props()?.terminal));

export function tick(self, cx) {
  if (inPage()) fill(); // at once, not at the next second
  const s = mine();
  if (s?.terminal !== self.of) { Object.assign(self, { of: s?.terminal, end: null, offer: null, aim: null, asked: 0 }); cx.notify(); } // the page's header goes from one to the other
  if (!s) return;
  if (!self.clusters) {
    self.clusters = [];
    cx.spawn(async (cx) => { const r = await get("/v1/clusters", 8000); if (r.ok) { self.clusters = r.data; cx.notify(); } else cx.timer.after(5000, () => { self.clusters = null; }); });
  }
  if (s.kubeconfig) cx.spawn(async (cx) => {
    const aim = aimOf(await readTextFile(s.kubeconfig).catch(() => null));
    if (self.of === s.terminal && JSON.stringify(aim) !== JSON.stringify(self.aim)) { self.aim = aim; cx.notify(); }
  });
  const said = saidBy(terminals().find((t) => t.address === s.terminal)?.title, s.key);
  if (said && !said.inside) self.end = said;
  if (self.end && !self.busy && (!self.offer || self.offer.wait) && Date.now() - self.asked > 2000) assess(self, s, cx);
  if (self.end && self.end.enters > (s.went ?? 0) && self.offer?.act && !self.busy) { change(s.terminal, { went: self.end.enters }); follow(self, cx); } // each ↵ once, even if it was cancelled
}
function assess(self, s, cx) {
  self.asked = Date.now(); self.busy = true;
  cx.spawn(async (cx) => {
    const of = { ctx: s.ctx, ns: s.ns }, is = await targetOf({ ...of, res: "v1/pods", name: s.name });
    const gone = is.ok ? is.data.ending : is.status === 404;
    const offer = offerOf(s, self.end.code, is, gone && s.owner ? await targetOf({ ...of, res: s.owner.res, name: s.owner.name }) : null);
    if (self.of === s.terminal) self.offer = offer;
    self.busy = false; cx.notify();
  });
}
/** Does what is offered. */
export function follow(self, cx) {
  const s = mine(), o = self.offer;
  if (!s || !o?.act || self.busy) return;
  if (o.act === "debug") {
    end(s.terminal); hide(); // the debug shell opens under the page
    openOverlay(confirmSpec({ ctx: s.ctx, res: "v1/pods", kind: "Pod", ns: s.ns, name: s.name, action: "debug", strict: Boolean(s.prod), prod: Boolean(s.prod) }));
    return;
  }
  self.busy = true;
  cx.spawn(async (cx) => { await enter({ ctx: s.ctx, ns: s.ns, replaces: s.terminal }, o.to); self.busy = false; cx.notify(); });
}

/** The window goes; in the page, the keyboard goes back to the terminal. */
const leave = () => { if (inPage()) refocus(); else hide(); };
export const quit = () => { leave(); return true; };
/** Once the header is clicked; otherwise every key is the shell's. */
export function onKey(self, e, cx) {
  if (e.key === "enter" && inPage() && !mine()) { cx.spawn(() => openLocal()); return true; }
  if (e.key !== "escape") return false;
  leave();
  return true;
}
export const moves = false;

/** The page without a shell. */
function none(t) {
  const way = (id, glyph, label, go) => h_flex().id(id).h(32).px(12).gap(8).items_center().rounded(6).border_1().border_color(t.border).cursor_pointer().hover((h) => h.bg(t.hover)).on_click(go).child(icon(glyph, MAUVE, 14)).child(label);
  return v_flex().id("k-term").size_full().items_center().justify_center().gap(16).text_size(SIZE.body).text_color(t.foreground)
    .child(div().text_color(t.muted).child("No shell is open"))
    .child(h_flex().gap(8).child(way("tm-local", "terminal", "This Mac  ↵", (_e, cx) => cx.spawn(() => openLocal()))).child(way("tm-pod", "pod", "A pod…", () => run("kommand.terminals"))));
}

export function render(self) {
  const t = theme(), s = mine(), all = sessions();
  if (!s) return inPage() ? none(t) : div().id("k-term").size_full().bg(t.popover);
  const chord = (action) => { const b = (hostKeys() ?? []).find((k) => k.action === action); return b ? chordText(b.keys) : null; };
  const tab = (x) => {
    const on = x.terminal === s.terminal;
    return h_flex().id(`tm-${x.terminal}`).h(28).pl(10).pr(4).gap(6).items_center().min_w(0).max_w(260).rounded(6).cursor_pointer().text_color(on ? t.foreground : t.muted)
      .when(on, (el) => el.bg(t.selected)).when(!on, (el) => el.hover((h) => h.bg(t.hover)))
      .tooltip(x.kind === "local" ? "Your own shell, on this Mac" : [nameOf(x), x.ns, x.ctx].join("\n")).on_click(() => { if (!on) show(x.terminal); })
      .child(icon(x.kind === "local" ? "terminal" : "pod", x.prod ? PEACH : on ? MAUVE : t.dim, 14))
      .child(div().min_w(0).truncate().child(nameOf(x)))
      .child(h_flex().id(`tm-x-${x.terminal}`).size(18).flex_none().items_center().justify_center().rounded(4).text_size(SIZE.micro).text_color(t.dim)
        .hover((h) => h.bg(t.hover).text_color(t.foreground)).tooltip("End this shell").accessibility_label(`End ${nameOf(x)}`)
        .on_click((_e, cx) => { cx.stop_propagation(); end(x.terminal); }).child("✕"));
  };
  const aim = s.kind === "local" ? self.aim : { ctx: s.ctx, ns: s.ns };
  const prod = s.kind === "local" ? isProd(clusterOf(self.clusters, aim?.ctx)) : s.prod;
  const word = (text, color = t.muted) => div().flex_none().text_color(color).child(text);
  const where = aim ? [
    ...(s.kind === "local" ? [word("kubectl on", t.dim)] : []),
    word(prod ? `${aim.ctx} · prod` : aim.ctx, prod ? PEACH : t.foreground), word(aim.ns ?? "default"),
    ...(s.kind === "local" ? [] : [div().min_w(0).truncate().text_color(t.foreground).child(nameOf(s)), ...(s.inside ? [word(s.inside)] : [])]),
  ] : [word("your own shell")];
  const o = self.offer;
  const hint = (action, what) => { const c = chord(action); return c ? [h_flex().flex_none().gap(6).items_center().child(keyCap(t, c)).child(word(what, t.dim))] : []; };
  return v_flex().id("k-term").w_full().h(78).when(!inPage(), (el) => el.bg(t.popover)).border_b_1().border_color(t.border).text_size(SIZE.body).text_color(t.foreground)
    .child(h_flex().h(44).flex_none().pl(12).pr(inPage() ? 12 : 48).gap(4).items_center().children(all.map(tab))
      .child(h_flex().id("tm-new").size(28).flex_none().items_center().justify_center().rounded(6).cursor_pointer().text_color(t.muted).hover((h) => h.bg(t.hover).text_color(t.foreground))
        .tooltip("Another terminal: this Mac or any pod").accessibility_label("Another terminal").on_click(() => run("kommand.terminals")).child("+")))
    .child(h_flex().flex_1().min_h(0).px(20).gap(12).items_center().text_size(SIZE.small)
      .child(h_flex().flex_1().min_w(0).gap(10).items_center().overflow_hidden().children(self.end ? [div().min_w(0).truncate().text_color(YELLOW).child(o?.text ?? "Ended. Looking at the pod…")] : where))
      .children(o?.act ? [accented(h_flex().id("tm-offer").h(24).px(10).gap(8).flex_none().items_center().rounded(6).cursor_pointer()).on_click((_e, cx) => follow(self, cx)).child(o.label).child(div().text_color(MAUVE).child("↵"))]
        : self.end ? [] : [...hint("kommand.terminals", "switch"), ...(inPage() ? [] : hint("kommand.terminal", "hide"))]));
}
