// A command running in a pod (`exec`, `download`, `upload`: logic/acts.js), over the page: a header, this view, and a real
// terminal under it, so psql or top work as well as ls. Props {view: "run", terminal, key, title, ctx, ns, name, container, prod, again}.
// kommandd gives the argv, wrapped in a small script that says how the command ended, in the terminal and in its
// title ("<key> <exit code> <seconds>", read here), then waits for Esc or q: nothing closes by itself. While it runs, every key is
// the program's; ✕ here ends it. The terminal is the host's: it bounds what is kept, and forgets it once closed.
import { div } from "gpui-kit";
import { h_flex } from "gpui-base";
import { props, run, hc, home, terminals, openOverlay, closeOverlay, notify, checking } from "herdr";
import { ACTS } from "../logic/acts.js";
import { keyOf } from "../logic/keys.js";
import { openAct } from "./acts.js";
import { MAUVE, PEACH, RED, SIZE, theme, mono } from "./look.js";

const ALL = "1000000"; // lines: more than the host keeps

export const runSpec = (p) => ({ kind: "dialog", modal: true, width: 0.8, height: 0.7, layout: { type: "column", children: [
  { type: "block", size: { px: 52 }, content: { mod: "kommand", props: { view: "run", ...p } } },
  { type: "block", content: { terminal: p.terminal } },
] } });

const address = (r) => { try { return JSON.parse(r.stdout).address ?? null; } catch { return null; } };

/** Starts what kommandd answered, {argv, key, container}, then shows it; `before()` runs just before. {ok} or {ok: false, message, raw}. */
export async function openRun(data, p, before = () => {}) {
  if (!Array.isArray(data?.argv)) return { ok: false, message: "Unexpected answer from kommandd" };
  let r;
  try { r = await hc(["run", "--bg", "--rm", "--no-parent", "--no-notify", "--json", "--cwd", home(), "--", ...data.argv]); } catch (e) { r = { code: 1, stdout: "", stderr: String(e?.message ?? e) }; }
  const terminal = r.code === 0 ? address(r) : null;
  if (!terminal) return { ok: false, message: "The terminal could not be started", raw: r.stderr || null };
  before();
  openOverlay(runSpec({ ...p, terminal, key: data.key, container: data.container }));
  return { ok: true };
}

/** The end a title tells, {code, seconds}; null while it runs, or when it isn't ours. */
export function endOf(title, key) {
  const [k, code, seconds, more] = String(title ?? "").split(" ");
  return key && k === key && /^\d+$/.test(code ?? "") && /^\d+$/.test(seconds ?? "") && more === undefined ? { code: Number(code), seconds: Number(seconds) } : null;
}
export const clock = (s) => (s < 60 ? `${s} s` : `${Math.floor(s / 60)} min ${s % 60} s`);

export function init(self, cx) {
  self.from = Date.now(); self.end = null; self.said = null; self.busy = false; self.cut = false; self.stopping = false;
  if (checking()) return;
  self.clock = cx.timer.every(500, (cx) => tick(self, cx));
}

/** Reads the end in the terminal's title; the clock stops with it. */
export function tick(self, cx) {
  const p = props() ?? {};
  self.end ??= endOf(terminals().find((t) => t.address === p.terminal)?.title, p.key);
  cx.notify();
  if (!self.end) return;
  self.clock?.cancel?.();
  self.handle?.focus(); // nothing more to type in the terminal: c, r and q are for here
  cx.spawn(async (cx) => { self.cut = (await read(p.terminal))?.complete === false; cx.notify(); });
}

async function read(terminal) {
  try { const r = await hc(["read", "--json", "--lines", ALL, terminal]); return r.code === 0 ? JSON.parse(r.stdout) : null; } catch { return null; }
}

/** Closing ends the program here; what it started in the pod may outlive it, and only the pod knows. */
export function close(self) {
  const p = props() ?? {};
  run("terminal.kill", { terminal: p.terminal });
  if (!self.end) notify({ level: "warning", title: "Kommand", body: `Closed while it ran: ${p.title} was stopped on this Mac. In ${p.name}, its process may still be running.` });
}

export function stop(self, cx) {
  self.stopping = true;
  cx.spawn(async (cx) => {
    const r = await hc(["keys", props().terminal, "ctrl+c"]).catch(() => null);
    if (r?.code !== 0) self.said = "Not stopped: ✕ ends it";
    cx.notify();
  });
}
export function copy(self, cx) {
  cx.spawn(async (cx) => {
    const d = await read(props().terminal);
    if (typeof d?.text === "string") cx.write_to_clipboard(self.end ? d.text.replace(/\n?\[(finished after|exit code)[^\n]*\]\s*$/, "") : d.text);
    self.said = typeof d?.text !== "string" ? "Could not be read" : d.complete === false ? "Copied, without the oldest lines" : "Copied";
    cx.notify();
  });
}
/** From the start: kommandd's policy again, and the name again where it asks for one. */
export function again(self, cx) {
  const p = props() ?? {}, act = ACTS.find((a) => a.verb === p.again?.verb);
  if (!act || self.busy || !self.end) return;
  self.busy = true;
  cx.spawn(async (cx) => {
    const r = await openAct(act, p.again.target, p.again.typed, cx, { before: () => closeOverlay(p.overlay) });
    self.busy = false; self.said = r.ok ? null : r.message;
    cx.notify();
  });
}

/** The header's own keys, once clicked: the terminal has them otherwise. */
export function onKey(self, e, cx) {
  const k = keyOf(e);
  if (k === "c" || k === "y") copy(self, cx);
  else if (k === "r" && self.end) again(self, cx);
  else return false;
  return true;
}
export const moves = false;
export const keys = (self) => [{ glyph: "c", label: "copy all" }, self.end ? { glyph: "r", label: "run again" } : null].filter(Boolean);

export function render(self) {
  const t = theme(), p = props() ?? {}, end = self.end;
  const link = (id, label, on_click, tone) => h_flex().id(id).h(28).px(8).flex_none().items_center().rounded(6).cursor_pointer().text_size(SIZE.small)
    .text_color(tone ?? t.muted).hover((s) => s.bg(t.hover)).on_click(on_click).child(label);
  const state = !end ? `${self.stopping ? "stopping" : "running"} · ${clock(Math.floor((Date.now() - self.from) / 1000))}` : end.code ? `exit code ${end.code} · ${clock(end.seconds)}` : `finished · ${clock(end.seconds)}`;
  const place = [p.name, p.container, p.ns].filter(Boolean).join(" · ");
  return h_flex().id("k-run").size_full().pl(20).pr(48).gap(12).items_center().bg(t.popover).border_b_1().border_color(t.border).text_size(SIZE.body).text_color(t.foreground)
    .child(div().id("rn-title").min_w(80).truncate().font_family(mono()).font_semibold().tooltip(p.title ?? "").child(p.title ?? ""))
    .child(div().id("rn-place").min_w(0).truncate().text_size(SIZE.small).text_color(t.muted).tooltip(place).child(place))
    .child(div().flex_none().text_size(SIZE.small).text_color(p.prod ? PEACH : t.muted).child(p.prod ? `${p.ctx} · prod` : p.ctx ?? ""))
    .child(div().flex_1())
    .when(Boolean(self.said ?? self.cut), (el) => el.child(div().id("rn-said").min_w(0).truncate().text_size(SIZE.small).text_color(t.dim).tooltip(self.said ?? "").child(self.said ?? "the oldest lines were dropped")))
    .child(div().id("rn-state").flex_none().text_size(SIZE.small).text_color(!end ? MAUVE : end.code ? RED : t.dim).child(state))
    .when(!end, (el) => el.child(link("rn-stop", "Stop", (_e, cx) => { stop(self, cx); cx.notify(); }, t.foreground)))
    .child(link("rn-copy", "Copy all", (_e, cx) => copy(self, cx)))
    .when(Boolean(end), (el) => el.child(link("rn-again", self.busy ? "Starting…" : "Run again", (_e, cx) => { again(self, cx); cx.notify(); }, t.foreground)));
}
