// The top bar (layout block "bar"): logo, the context pill (peach on prod), the namespace picker, the
// ⌘K, named Kommander (runs kommand.resources) and the health counts of the context and namespace (critical,
// warnings, healthy pods, from /v1/incidents; a click opens Triage). When kommandd doesn't answer, the
// counts give way to "kommandd is not answering", and come back by themselves.
// The bar is the one copy that answers the mod's commands: every shown copy gets them, and only one
// may open the picker.
import { div, image } from "gpui-kit";
import { h_flex } from "gpui-base";
import { run, openOverlay, checking, notify, focused, settings, themes, shared, setShared } from "herdr";
import { poll, call, get, runChanges, adoptCtx, ctx, ns, clusterOf, isProd, isReadOnly, health, healthKey, healthNow, DOWN } from "../api.js";
import { countsOf, doubtsOf, doubtText } from "../logic/triage.js";
import * as nav from "./nav.js";
import { PEACH, RED, SIZE, stopDrag, theme, TONE, icon } from "./look.js";
import { openPicker } from "./picker.js";
import { forwardsSpec, listOf } from "./forwards.js";
import { openAtStart } from "./resources.js";
import { unhide } from "./side.js";
import { themesSpec } from "./themes.js";
import { added, readOwn } from "./custom.js";
import { openSettings } from "./settings.js";
import * as term from "./term.js";
import { toPage, topWindow } from "./frame.js";

export function init(self, cx) {
  openAtStart(cx); // the window opens on Resources
  if (!checking()) cx.timer.every(1000, term.watch);
  if (!checking()) cx.timer.every(100, runChanges); // the releases' changes, for dialogs that may close first
  poll(self, cx, 10000, async () => {
    const h = await call("GET", "/v1/health");
    if (!h.ok) return h;
    const c = await get("/v1/clusters", 8000);
    if (c.ok) adoptCtx(c.data);
    return { ok: true, data: { version: h.data?.version ?? null, clusters: c.ok ? c.data : null } };
  });
  // the counts: their own pace, so a slow cluster never holds the bar's health check
  self.counts = {};
  poll(self.counts, cx, COUNTS_MS, async () => {
    const key = healthKey();
    const r = ctx() ? await call("GET", `/v1/incidents?${new URLSearchParams({ ctx: ctx(), ns: ns() })}`) : { ok: true, data: null };
    if (key === healthKey()) Object.assign(health, { key, data: r.ok ? r.data : null, error: r.ok ? null : { message: r.message, raw: r.raw } });
    return r;
  }, { key: healthKey });
  self.own = {};
  poll(self.own, cx, 10000, async () => { await readOwn(); return { ok: true, data: true }; });
  if (!checking()) cx.timer.every(500, () => dress());
  self.forwards = {};
  poll(self.forwards, cx, COUNTS_MS, () => call("GET", "/v1/forwards"));
}

export const COUNTS_MS = 5000;

/**
 * The theme of the cluster shown, then the usual one again; one chosen by hand meanwhile is kept. Only a theme of the half
 * on screen (light or dark): the other would have to change the person's appearance setting too.
 */
export function dress(st = settings() ?? {}, list = themes()) {
  const was = shared("kommand.dressed"), t = list.find((x) => x.name === added().themes?.[ctx()]);
  if (was ? was.ctx === ctx() && was.want === t?.name : !t) return;
  const nowOf = (half) => st[`theme_${half}`] ?? { dark: "graphite", light: "paper" }[half];
  const half = t?.light ? "light" : "dark", fits = t && half === (st.dark ? "dark" : "light");
  const back = was && nowOf(was.half) === was.want ? was.usual : null;
  if (!fits && !was) return;
  setShared("kommand.dressed", fits ? { ctx: ctx(), want: t.name, half, usual: back && was.half === half ? back : nowOf(half) } : null);
  if (back && !(fits && was.half === half)) run("app.theme", { name: back });
  if (fits) run("app.theme", { name: t.name });
}

/** Mod commands ("kommand.<command>", from keys.json, the palette or a click). */
export function command(_self, c, cx) {
  const kind = { resources: "res", contexts: "ctx", namespaces: "ns", terminals: "term" }[c];
  if (kind) openPicker(kind); // not a second one over an open picker
  else if (["triage", "apps", "history", "helm", "security", "logs"].includes(c)) nav.show(c);
  else if (c === "tools") nav.show("tool");
  else if (c === "forwards") openOverlay(forwardsSpec());
  else if (c === "terminal") term.toggle(cx);
  else if (c === "focus") toPage(); // no key is for the bar
  else if (c === "next" || c === "prev") turn(c === "next" ? 1 : -1);
  else if (c === "close") close();
  else if (c === "end") end();
  else if (c === "urls") cx.spawn(() => pickUrl());
  else if (c === "terminalpage") term.page(cx);
  else if (c === "themes") openOverlay(themesSpec());
  else if (c === "settings") openSettings();
  else if (c === "sidebar") unhide(cx);
}


const say = (body) => notify({ level: "info", title: "Kommand", body });
/**
 * What ⌘W, ⌘⇧W, ⌃⇥ and ⌘⇧U are for: what is on top, then what has the keyboard, never what is behind. {window: true, terminal} a window
 * (and the terminal in it), {shell, over} one of ours, in its window or its page, {pane, terminal} a terminal under a page, {} a page.
 */
function aim() {
  const top = topWindow(), at = focused(), page = nav.paneOf("terminal");
  if (top && top.name !== "term") return { window: true, terminal: top.terminal };
  if (term.inWindow()) return { shell: term.onScreen(), over: true };
  if (at?.terminal && at.pane !== page) return { pane: at.pane, terminal: at.terminal };
  return page ? { shell: term.onScreen() } : {};
}
/** ⌃⇥: the next shell where the shells are, else the next page. */
export function turn(by) {
  const at = aim();
  if (at.window || ("shell" in at && term.turn(by)) || at.over) return;
  nav.leaving();
  run(by > 0 ? "tab.next" : "tab.prev");
}
/** ⌘W where no window has taken it: closes what is over the page, else the logs under it. It ends no shell. */
function close() {
  const at = aim();
  if (at.window) run("overlay.close");
  else if (at.over) term.hide();
  else if (!nav.closeLogs() && (at.shell || at.terminal)) say("⌘⇧W ends this terminal");
}
/** ⌘⇧W: ends the terminal one is in; a window closes, a page stays. */
function end() {
  const at = aim();
  if (at.window) run("overlay.close");
  else if (at.shell) term.end(at.shell);
  else if (at.pane) run("pane.close", { pane: at.pane });
}
/** ⌘⇧U: an address on the terminal's screen, to open in the browser. */
async function pickUrl() {
  const at = aim(), terminal = at.shell ?? at.terminal, found = terminal ? await term.urls(terminal) : [];
  if (found.length) openPicker("url", found); else say(terminal ? "No web address on this terminal's screen" : "Put the keyboard in a terminal first");
}

/** The counts' hover text: what they count, or why they are missing. */
export function healthTip(self) {
  if (!self.data) return "connecting to kommandd…";
  const lines = [`kommandd ${self.data.version ?? ""}`.trim()];
  const { data, error } = healthNow(), doubts = doubtsOf(data, error);
  if (doubts.length) lines.push("Incomplete health:", ...doubts.map(doubtText));
  if (!data && !error) lines.push("Health: loading…");
  else if (data) lines.push(`Health of ${ctx()}${ns() ? ` · ${ns()}` : ""}: critical, warnings, pods without incident`, "Click: Triage");
  return lines.join("\n");
}

/** The context pill's text and colors. */
export function pill(t, c, name) {
  const words = [name ?? "no context"];
  if (isProd(c)) words.push("prod");
  if (isReadOnly(c)) words.push("read-only");
  return isProd(c)
    ? { text: words.join(" · "), bg: `${PEACH}1f`, line: `${PEACH}4d`, fg: PEACH }
    : { text: words.join(" · "), bg: t.raised, line: t.border, fg: t.foreground };
}

export function render(self) {
  const t = theme();
  const c = clusterOf(self.data?.clusters);
  const p = pill(t, c, ctx());
  const unreachable = c?.status?.reachable === false;

  const ctxPill = h_flex().id("bar-ctx").px(10).h(26).gap(6).items_center().rounded(6).flex_none().cursor_pointer()
    .bg(p.bg).border_1().border_color(p.line).text_color(p.fg).font_semibold()
    .tooltip(unreachable ? `${c.status.message ?? "Cluster unreachable"}\nSwitch context` : "Switch context")
    .on_mouse_down("left", stopDrag)
    .on_click(() => command(self, "contexts"))
    .when(unreachable, (el) => el.child(div().text_color(RED).child("●")))
    .child(p.text);

  // no box: the field is in the window it opens
  const kommander = h_flex().id("bar-k").h(28).px(10).gap(8).items_center().flex_none().rounded(6).cursor_pointer().text_color(t.muted)
    .hover((s) => s.bg(t.hover).text_color(t.foreground))
    .tooltip("Go anywhere, or run anything").accessibility_label("Kommander (⌘K)")
    .on_mouse_down("left", stopDrag)
    .on_click(() => run("kommand.resources"))
    .child(div().font_medium().child("Kommander"))
    .child(div().text_color(t.dim).child("⌘K"));

  const seen = healthNow(), doubt = doubtsOf(seen.data, seen.error).length > 0;
  const counts = self.error
    ? h_flex().id("bar-down").gap(6).items_center().flex_none().text_color(RED).tooltip(self.error.raw ?? self.error.message)
      .child("●").child(self.error.message ?? DOWN)
    : h_flex().id("bar-health").h(26).gap(12).items_center().flex_none().text_color(t.dim).font_medium().cursor_pointer().rounded(6).px(8)
      .hover((s) => s.bg(t.hover))
      .tooltip(healthTip(self))
      .on_mouse_down("left", stopDrag)
      .on_click(() => nav.show("triage"))
      .children(countsOf(seen.data).map((c) => div().text_color(TONE[c.tone] ?? t.dim).child(`${c.glyph} ${c.n ?? (doubt ? "?" : "–")}`)))
      .when(doubt && Boolean(seen.data), (el) => el.child(div().child("?")));

  // the open port-forwards, shown only when there are some; red when one has stopped
  const fw = listOf(self.forwards ?? {});
  const tunnels = h_flex().id("bar-forwards").px(6).h(22).items_center().rounded(4).flex_none().cursor_pointer()
    .text_color(fw.some((f) => f.stopped) ? RED : t.muted).hover((s) => s.bg(t.hover))
    .tooltip("Port forwards")
    .on_mouse_down("left", stopDrag)
    .on_click(() => command(self, "forwards"))
    .child(`⇄ ${fw.length}`);

  const themeBtn = h_flex().id("bar-themes").size(26).items_center().justify_center().rounded(6).flex_none().cursor_pointer()
    .text_color(t.muted).hover((s) => s.bg(t.hover).text_color(t.foreground)).tooltip("Themes").accessibility_label("Themes")
    .on_mouse_down("left", stopDrag)
    .on_click(() => command(self, "themes"))
    .child(icon("theme", t.muted));

  return h_flex().id("k-bar").size_full().px(16).gap(12).items_center().bg(t.chrome).border_b_1().border_color(t.border)
    .text_size(SIZE.body).text_color(t.foreground)
    .child(image("mods/kommand/logo.svg").size(22).flex_none())
    .child(div().text_size(SIZE.title).font_semibold().flex_none().child("Kommand"))
    .child(ctxPill)
    .child(div().flex_1())
    .child(kommander)
    .when(fw.length > 0, (el) => el.child(tunnels))
    .child(counts)
    .child(themeBtn);
}
