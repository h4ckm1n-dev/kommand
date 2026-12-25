// The left sidebar (layout block "sidebar"), in three parts: the namespace scope with the last ones used; the
// views, then the resources (pinned, recent, groups, this cluster's own kinds), which scroll; the clusters.
// What goes where, and where a key moves, is logic/side.js. A click or ↵ on a kind opens Resources on it like
// the ⌘K picker (nav.openRes), and the one shown is marked wherever it was opened from. Trouble marks come from
// the bar's own /v1/incidents (api.js `health`): nothing is asked for them here, and the two always agree.
// Its top 44 px clear the window's buttons; the block drags the window (window_drag), so each control
// stops the press.
import { div } from "gpui-kit";
import { v_flex, h_flex, ScrollHandle } from "gpui-base";
import { run, shared, setShared, focused, keys as hostKeys, settings, checking } from "herdr";
import { poll, call, get, adoptCtx, ctx, ns, setCtx, setNs, isProd, isReadOnly, healthNow, DOWN } from "../api.js";
import { keyOf } from "../logic/keys.js";
import { sideRows, stateOf, toggleGroup, togglePin, sawKind, sawNs, startKey, sideKey, hintsFor, GROUPS, keyOfKind } from "../logic/side.js";
import { MAUVE, PEACH, RED, YELLOW, GREEN, SIZE, stopDrag, theme, icon } from "./look.js";
import { waitLine } from "./emblem.js";
import { resource } from "./resources.js";
import { sessions } from "./term.js";
import * as nav from "./nav.js";
import { readTools, openTool } from "./tool.js";
import { toolsOf } from "../logic/tool.js";
import { toPage, windowOpen } from "./frame.js";

// The views, in order. To add one: a line here, its tab name in nav.js TABS and its module in main.js.
// Without `live` it shows as coming. Resources has no line: its kinds are the rest of the sidebar.
export const VIEWS = [
  { id: "triage", label: "Triage", glyph: "●", live: true, command: "kommand.triage", tip: "What is wrong, and why" },
  { id: "apps", label: "Applications", glyph: "▦", live: true, command: "kommand.apps", tip: "What runs, and what it is made of" },
  { id: "history", label: "Timeline", glyph: "⟿", live: true, command: "kommand.history", tip: "What changed, and when" },
  { id: "helm", label: "Helm", glyph: "⎈", live: true, command: "kommand.helm", tip: "Helm releases, their revisions and their values" },
  { id: "security", label: "Security", glyph: "⛨", live: true, command: "kommand.security", tip: "Hygiene, access, policies, images" },
  { id: "logs", label: "Logs", glyph: "≡", live: true, command: "kommand.logs", tip: "Every pod's logs, by namespace or pod" },
  { id: "terminal", label: "Terminal", glyph: "❯", live: true, command: "kommand.terminalpage", tip: "Shells on this Mac and in pods (⌘J: over any page)" },
];

/** The icon of a view, a group or a kind in sight at the root of the list; inside a group, the indent says enough. */
const ICON = { "/pods": "pod", "apps/deployments": "deployment", "/services": "service", "networking.k8s.io/ingresses": "ingress", "/nodes": "node", "/events": "event" };
const iconOf = (r) => r.type === "view" ? r.view.id : r.key === "g:tools" ? "tools" : r.type === "group" && !r.level ? (GROUPS.some((g) => `g:${g.id}` === r.key) ? r.key.slice(2) : "ext")
  : r.type === "kind" && !r.level ? ICON[keyOfKind(r.ref.id)] ?? GROUPS.find((g) => g.kinds.some((x) => keyOfKind(x.id) === keyOfKind(r.ref.id)))?.id ?? "ext" : null;

const KINDS_MS = 300000; // kommandd keeps a cluster's list of kinds five minutes
const SHORT_PX = 820; // under this height, fewer recent namespaces and clusters show at once
const NO_LINE = "#00000000";
const ROW_H = 27;

let copy = null; // the sidebar on screen, for the bar's unhide (module scope is shared by the mod's copies)

export function init(self, cx) {
  copy = self;
  self.cur = null; self.over = null; self.drawn = []; self.more = false; self.height = 900;
  self.scroll = ScrollHandle.new(); self.footScroll = ScrollHandle.new();
  poll(self, cx, 10000, async () => {
    const r = await get("/v1/clusters", 8000);
    if (r.ok) adoptCtx(r.data);
    return r;
  });
  self.kinds = {};
  poll(self.kinds, cx, KINDS_MS, async () => {
    const c = ctx();
    const r = c ? await call("GET", `/v1/resources?ctx=${encodeURIComponent(c)}`) : { ok: true, data: null };
    if (c === ctx()) self.kinds.of = c; // the poll drops the old answer up to a second after a switch: rowsOf can't wait
    return r;
  }, { key: ctx });
  self.tools = {};
  poll(self.tools, cx, 60000, async () => { const c = ctx(), r = await readTools(c); if (c === ctx()) self.tools.of = c; return r; }, { key: ctx });
  if (checking()) return;
  cx.timer.every(300, (cx) => tick(self, cx));
}

export function close(self) {
  if (copy === self) copy = null;
  self.scroll?.release(); self.footScroll?.release();
}

/** Remembers the kind and namespace shown, wherever they were chosen; redraws when what it draws from changed. */
export function tick(self, cx) {
  const s = state();
  let next = s;
  if (nav.current() === "resources") {
    next = sawKind(s, resource());
    if (next !== s) next = sawKind(s, resource(), rowsOf(self).mid.filter((r) => r.recent).map((r) => r.ref)); // the rows only when needed
  }
  next = sawNs(next, ctx(), ns());
  if (next !== s) setShared("kommand.side", next);
  self.more = below(self.scroll);
  const { data, error } = healthNow();
  const now = [Boolean(self.handle?.is_focused()), self.more, data, error, ctx(), kindsNow(self).data, self.tools?.data, shared("kommand.tool")?.id, sessions().length];
  if (now.every((v, i) => v === self.drawn[i])) return;
  self.drawn = now;
  cx.notify();
}

/** Whether the list goes on under what is on screen, by more than half a row. */
const below = (scroll) => Boolean(scroll) && scroll.offset().y + scroll.viewport_size().height < scroll.content_size().height - ROW_H / 2;

/** This cluster's list of kinds, or why it failed; never the previous cluster's. */
const kindsNow = (self) => (self.kinds?.of === ctx() ? self.kinds : { data: null, error: null });

const state = () => stateOf(shared("kommand.side"));

/** Every row, from the shared state and what is loaded. */
export function rowsOf(self) {
  const kinds = kindsNow(self), { data, error } = healthNow();
  return sideRows({
    state: state(), kinds: kinds.data ?? null, failed: kinds.error ?? null, views: VIEWS, tools: self.tools?.of === ctx() ? toolsOf(self.tools.data) : [], tool: shared("kommand.tool")?.id ?? null, view: nav.current(), res: resource(),
    ctx: ctx(), ns: ns(), data, error,
    clusters: Array.isArray(self.data) ? self.data : [], nsShown: self.height < SHORT_PX ? 2 : 3,
  });
}
const flat = (r) => [...r.top, ...r.mid, ...r.foot];

/**
 * kommand.sidebar (⌘L): the keyboard comes here, on what is shown ("focus": the host's pane.go gave it).
 * ponytail: the pane left keeps its focused frame, which the host draws. pane.go would clear it, but then
 * (0.1.18) a click back in the table doesn't end the sidebar's turn, and closing a dialog gives it the keys.
 */
export function command(self, c) {
  if (c !== "sidebar" && c !== "focus") return;
  if (c === "sidebar" && windowOpen()) return; // the window over the page keeps the keyboard
  if (c === "sidebar" && self.handle?.is_focused?.()) { self.leftAt = Date.now(); toPage(); return; } // ⌘L again: back
  self.handle?.focus();
  const rows = rowsOf(self);
  self.cur = startKey(flat(rows));
  reveal(self, rows);
}

/** The bar's part of ⌘L: commands reach shown copies only, so it is the bar that brings back a sidebar hidden by ⌘B. */
export function unhide(cx) {
  run("layout.show", { id: "sidebar" });
  cx.timer.after(60, () => { if (copy && !copy.handle?.is_focused() && !(Date.now() - copy.leftAt < 500)) command(copy, "sidebar"); });
}

/** The cursor's row comes on screen: ↵ must never act on one that can't be seen. */
function reveal(self, { mid, foot }) {
  for (const [rows, scroll] of [[mid, self.scroll], [foot, self.footScroll]]) {
    const i = rows.findIndex((r) => r.key === self.cur);
    if (i >= 0) scroll?.scroll_to_item(i);
  }
}

export const keys = (self) => hintsFor(flat(rowsOf(self)).find((r) => r.key === self.cur));

/** `gh`: the row, whose name may be cut. */
export const about = (self) => { const r = flat(rowsOf(self)).find((r) => r.key === self.cur); return r ? [r.label, ...tipOf(r).split("\n")] : []; };

/** Runs a row's action. */
export function act(a) {
  switch (a?.do) {
    case "view": run(a.command); break;
    case "kind": nav.openRes(a.ref); break;
    case "tool": openTool(a.id); break;
    case "toggle": setShared("kommand.side", toggleGroup(state(), a.id)); break;
    case "pickNs": run("kommand.namespaces"); break;
    case "ns": setNs(a.ns); break;
    case "ctx": setCtx(a.ctx); break;
  }
}
const pin = (ref) => setShared("kommand.side", togglePin(state(), ref));

export function onKey(self, e, cx) {
  const rows = flat(rowsOf(self)), wider = { "alt-left": -20, "alt-right": 20 }[keyOf(e)];
  if (wider && self.width) { run("layout.resize", { id: "sidebar", px: Math.max(160, Math.min(360, Math.round(self.width) + wider)) }); return true; }
  const r = sideKey(rows, self.cur, keyOf(e));
  if (!r) return false;
  // its row left (a group folded with the mouse, another cluster): the key only shows where the cursor is now
  if (!r.picker && !r.leave && !rows.some((x) => x.key === self.cur)) self.cur = startKey(rows);
  else if (r.act) act(r.act);
  else if (r.pin) {
    pin(r.pin);
    const now = flat(rowsOf(self)); // follow the kind to where it went
    if (!now.some((x) => x.key === self.cur)) self.cur = now.find((x) => x.ref?.id === r.pin.id)?.key ?? startKey(now);
  } else if (r.picker) run("kommand.resources");
  else if (r.leave) toPage();
  else self.cur = r.cur;
  reveal(self, rowsOf(self));
  cx.stop_propagation();
  cx.notify();
  return true;
}

/** What a cluster row says on hover: its policy, and why it can't be reached. */
export function clusterTip(c) {
  const lines = [];
  if (isProd(c)) lines.push("Production: strict confirmation");
  if (isReadOnly(c)) lines.push("Read-only");
  if (c.status?.reachable === false) {
    lines.push(c.status.message || "Cluster unreachable");
    if (c.status.raw) lines.push(c.status.raw);
  } else if (c.status?.version) lines.push(`Kubernetes ${c.status.version}`);
  return lines.join("\n") || c.context;
}

export function clusterDot(c) {
  if (c.status?.reachable === false) return RED;
  return isProd(c) ? PEACH : GREEN;
}

const many = (n, one, more) => `${n} ${n === 1 ? one : more}`;
/** "3 critical, 1 warning", or null when all is well. */
export function troubleTip(t) {
  return [t?.critical ? many(t.critical, "critical", "critical") : null, t?.warning ? many(t.warning, "warning", "warnings") : null].filter(Boolean).join(", ") || null;
}

/** What a row says on hover. */
export function tipOf(r) {
  // the full name first: the row may cut it
  if (r.type === "cluster") return [...new Set([r.cluster.context, clusterTip(r.cluster)])].join("\n");
  if (r.type === "scope") return `${r.label}\nSwitch namespace`;
  if (r.type === "ns") return r.act.ns ? `Namespace ${r.act.ns}, used recently` : "All namespaces";
  const lines = [];
  if (r.type === "view") lines.push(r.act ? r.view.tip : `${r.label}: coming soon`);
  if (r.type === "kind") lines.push(`${r.ref.kind} · ${r.ref.id}`);
  if (r.wide) lines.push("◇ Cluster resource: does not depend on the namespace");
  if (r.tip) lines.push(r.tip);
  if (r.recent) lines.push("Opened recently");
  const bad = troubleTip(r.trouble);
  if (bad) lines.push(bad);
  if (r.doubt) lines.push(`? Health unknown\n${r.doubt}`);
  if (r.waiting) lines.push("Health: loading…");
  return lines.join("\n");
}

/** The key bound to one of the mod's commands as macOS writes it ("⌘L"), or null: a hint must not lie. */
export function boundKey(command) {
  const b = (hostKeys() ?? []).find((x) => x.action === command);
  return b ? b.keys.split("-").map((p) => ({ cmd: "⌘", shift: "⇧", ctrl: "⌃", alt: "⌥" }[p] ?? p.toUpperCase())).join("") : null;
}

export function render(self) {
  const t = theme();
  const rows = rowsOf(self);
  const focus = Boolean(self.handle?.is_focused());
  const cursor = focus ? flat(rows).find((r) => r.key === self.cur) : null;
  const short = self.height < SHORT_PX;
  const zoom = Number(settings()?.zoom) || 1;

  const label = (text, right = null) => h_flex().px(8).pt(12).pb(4).text_size(SIZE.small).text_color(t.dim)
    .child(div().flex_1().font_semibold().child(text)).when(Boolean(right), (el) => el.child(right));
  const hintKey = (command, text, tip) => div().id(`side-key-${command}`).flex_none().rounded(4).px(4).text_color(t.dim).cursor_pointer()
    .hover((s) => s.bg(t.hover).text_color(t.foreground)).tooltip(tip)
    .on_mouse_down("left", stopDrag).on_click(() => run(command)).child(text);
  const marks = (x) => h_flex().flex_none().gap(4).text_size(SIZE.small)
    .when(x.critical > 0, (el) => el.child(div().text_color(RED).child(`✕${x.critical}`)))
    .when(x.warning > 0, (el) => el.child(div().text_color(YELLOW).child(`▲${x.warning}`)));

  /** One row: a 12 px glyph column, the label, then what stands out. */
  const row = (r, glyph, right = null, tone = t.dim) => {
    const pic = iconOf(r);
    const live = Boolean(r.act), strong = r.on || r.type === "scope";
    return h_flex().id(`side-${r.key}`).h(ROW_H).flex_none().px(8).gap(9).items_center().rounded(6).border_1()
      .border_color(cursor === r ? MAUVE : NO_LINE)
      .text_color(!live ? t.dim : strong || r.echo ? t.foreground : t.muted)
      .when(r.on, (el) => el.bg(t.selected).font_semibold())
      .tooltip(tipOf(r)).accessibility_label(r.label)
      .when(live, (el) => el.cursor_pointer().hover((s) => s.bg(t.hover).text_color(t.foreground))
        .on_mouse_down("left", stopDrag)
        .on_click(() => act(r.act)))
      .when(Boolean(r.level), (el) => el.pl(8 + 6 * r.level))
      .when(Boolean(r.first), (el) => el.mt(8))
      .child(pic ? icon(pic, r.on ? MAUVE : t.dim) : div().w(16).flex_none().flex().justify_center().whitespace_nowrap().text_color(tone).child(glyph))
      .child(div().flex_1().min_w(0).truncate().child(r.label))
      .when(troubleTip(r.trouble) !== null, (el) => el.child(marks(r.trouble)))
      .when(Boolean(r.doubt || r.waiting), (el) => el.child(div().flex_none().text_size(SIZE.small).text_color(t.dim).child(r.doubt ? "?" : "–")))
      .when(Boolean(right), (el) => el.child(right));
  };
  const micro = (text) => div().flex_none().text_size(SIZE.micro).text_color(t.dim).child(text);
  const star = (r) => div().id(`side-pin-${r.key}`).flex_none().text_color(r.pinned ? MAUVE : t.dim).cursor_pointer()
    .hover((s) => s.text_color(t.foreground)).tooltip(r.pinned ? "Unpin (*)" : "Pin (*)")
    .on_mouse_down("left", stopDrag)
    .on_click((_e, cx) => { cx.stop_propagation(); pin(r.ref); })
    .child(r.pinned ? "★" : "☆");

  const draw = (r) => {
    switch (r.type) {
      case "label": {
        const command = r.hint === "side" ? "kommand.sidebar" : "kommand.resources", key = boundKey(command);
        return label(r.label, key && hintKey(command, r.hint === "side" ? `keyboard ${key}` : key, r.hint === "side" ? "Move through this sidebar with the keyboard" : "Search all resources"));
      }
      case "note":
        return h_flex().id(`side-${r.key}`).px(8).py(2).gap(8).items_start().text_size(SIZE.small).text_color(t.muted).tooltip(r.tip)
          .child(div().w(12).flex_none().text_color(YELLOW).child("▲")).child(div().flex_1().min_w(0).whitespace_normal().child(r.label));
      case "view": {
        const open = r.view.id === "terminal" ? sessions().length : 0;
        const right = !r.act ? "soon" : open ? `${open} open` : null;
        return row(r, r.view.glyph, right ? micro(right) : null, r.on ? t.foreground : t.muted);
      }
      case "tool": return row(r, "·");
      case "group": return row(r, "", micro(r.open ? "▾" : "▸"), t.muted);
      case "kind": {
        const shown = self.over === r.key || cursor === r;
        return row(r, r.wide ? "◇" : r.recent ? "·" : "", shown ? star(r) : null)
          .on_hover((inside, cx) => {
            if (inside) self.over = r.key; else if (self.over === r.key) self.over = null; else return;
            cx.notify();
          });
      }
      case "scope": return row(r, "ns", micro("▾")).border_color(cursor === r ? MAUVE : t.border);
      case "ns": return row(r, r.act.ns ? "·" : "");
      case "cluster": return row(r, "◆", isReadOnly(r.cluster) ? micro("RO") : null, self.error ? t.dim : clusterDot(r.cluster)); // kommandd down: their state is no longer known
    }
  };

  const status = self.error
    ? h_flex().id("side-down").px(8).gap(8).items_center().text_color(RED).tooltip(self.error.raw ?? self.error.message)
      .child(div().w(12).flex_none().child("●")).child(div().flex_1().truncate().child(self.error.message ?? DOWN))
    : !self.data
      ? waitLine(t).px(8)
      : rows.foot.length ? null : div().px(8).text_color(t.dim).child("no context in the kubeconfig");

  const hints = () => h_flex().w_full().flex_wrap().pl(2).pr(12).pt(6).gap_x(6).gap_y(2).text_size(SIZE.small)
    .children(hintsFor(cursor).map((h) => h_flex().gap(3).flex_none().child(div().text_color(MAUVE).font_semibold().child(h.glyph)).child(div().text_color(t.muted).child(h.label))));

  // Its place is kept when there is nothing below: a list that grew by it would fit, lose it, and need it again.
  const last = rows.mid[rows.mid.length - 1];
  const more = div().id("side-more").h(18).flex_none().px(8).mr(10).truncate().text_size(SIZE.small).text_color(t.muted)
    .when(self.more, (el) => el.cursor_pointer().hover((s) => s.text_color(t.foreground)).tooltip("The list goes on: scroll, or click to go to the end")
      .on_mouse_down("left", stopDrag).on_click(() => self.scroll.scroll_to_item(rows.mid.length - 1))
      .child(last.type === "group" ? `▾ ${last.label} below` : "▾ more below"));

  // The right margin is inside the lists that scroll: their scrollbar takes the clicks on 16 px, which would
  // otherwise cover a row's star.
  return v_flex().id("k-side").size_full().pt(48).pb(12).pl(10).gap(2).bg(t.chrome).border_r_1().border_color(t.border)
    .text_size(SIZE.body).text_color(t.foreground)
    .on_size_change((size, cx) => { self.height = size.height / zoom; self.width = size.width / zoom; cx.notify(); })
    .child(v_flex().flex_none().gap(2).pr(10).children(rows.top.map(draw)))
    .child(v_flex().id("side-mid").flex_1().min_h(0).gap(2).pr(10).overflow_y_scrollbar().track_scroll(self.scroll).children(rows.mid.map(draw)))
    .child(more)
    .when(Boolean(cursor), (el) => el.child(hints()))
    .child(label("CLUSTERS"))
    .when(Boolean(status), (el) => el.child(div().pr(10).child(status)))
    .child(v_flex().id("side-clusters").flex_none().gap(2).pr(10).h(Math.min(rows.foot.length * (ROW_H + 2), short ? 4.5 * (ROW_H + 2) : 8.5 * (ROW_H + 2))).overflow_y_scrollbar().track_scroll(self.footScroll).children(rows.foot.map(draw)));
}
