// Tools: a page for each product found on this cluster (Argo CD, Trivy, cert-manager…), drawn from what its file declares
// (docs/plugins.md): its figures, its tables (1 to 9), the selected row's detail and what can be done to it. Nothing here knows
// a product. Which one is shown is the shared "kommand.tool"; the sidebar and ⌘K set it. A change goes: the action's options
// (views/choose.js) if it has some, what exactly would be sent (`dry`), then the usual confirmation.
import { div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, ScrollHandle, VirtualListScrollHandle, v_virtual_list, Scrollbar } from "gpui-base";
import { shared, setShared, openOverlay, checking } from "herdr";
import { call, get, poll, ctx, ns, clusterOf, isProd, isReadOnly, isStrict } from "../api.js";
import { keyOf } from "../logic/keys.js";
import { moveTo } from "../logic/vim.js";
import { fmtInt } from "../logic/charts.js";
import { toolsOf, cellText, fitColumns, lineKey, filterLines, cardText, toolAction, heard } from "../logic/tool.js";
import { MAUVE, YELLOW, SIZE, keyCap, theme, TONE, isShort, isTiny, fit } from "./look.js";
import { waitPage, waitLine } from "./emblem.js";
import { donut } from "./charts.js";
import { field } from "./frame.js";
import { say, actOn } from "./resources.js";
import { openIn } from "./triage.js";
import { screenHead, screenFoot, errorEl } from "./helm.js";
import { confirmSpec } from "./confirm.js";
import { chooseSpec } from "./choose.js";
import * as nav from "./nav.js";
import { split, zoomOf } from "./split.js";
import { link } from "./links.js";

const LIST_MS = 60000;
/** The tools of the context shown, for this page, the sidebar, ⌘K and Security: one request for all. */
export const readTools = (c = ctx()) => (c ? get(`/v1/plugins?${new URLSearchParams({ ctx: c })}`, LIST_MS) : Promise.resolve({ ok: true, data: null }));

const pages = new Map(); // the last answer of each page: one comes back to it at once
const KEPT = 12;
const wanted = () => shared("kommand.tool") ?? null;
/** Shows a tool's page, on one of its tables if asked. */
export function openTool(id, table = null) {
  setShared("kommand.tool", { id, table, at: Date.now() });
  nav.show("tool");
}

export function init(self, cx) {
  self.id = null; self.table = 0; self.sel = null; self.inside = false; self.objAt = 0; self.query = ""; self.detail = null; self.closed = false;
  self.flash = null; self.showRaw = false; self.askedAt = null; self.changedAt = shared("kommand.tooled"); self.width = 1100; self.height = 700; self.asking = false;
  self.scroll = VirtualListScrollHandle.new(); self.objScroll = ScrollHandle.new();
  self.input = field(self, InputState.new({ placeholder: "filter" }));
  self.input.on("change", (_e, cx) => { self.query = self.input.value(); self.sel = null; cx.notify(); });
  self.input.on("submit", (_e, cx) => { self.input.blur(); self.handle?.focus(); cx.notify(); });
  const isVisible = () => nav.onScreen("tool");
  self.tools = {};
  poll(self.tools, cx, LIST_MS, () => readTools(), { key: ctx, isVisible });
  self.policy = {};
  poll(self.policy, cx, 8000, () => get("/v1/clusters", 8000), { isVisible });
  take(self);
  self.poller = poll(self, cx, 5000, () => load(self), { key: () => pageKey(self), isVisible });
  if (checking()) return;
  cx.timer.after(0, () => self.handle?.focus());
  cx.timer.every(300, (cx) => tick(self, cx));
}
export function close(self) { self.closed = true; self.input?.release(); self.scroll?.release(); self.objScroll?.release(); }

/** What the sidebar, ⌘K or Security asked for. True when it is new. */
export function take(self) {
  const w = wanted();
  if (!w || w.at === self.askedAt) return false;
  self.askedAt = w.at;
  if (w.id !== self.id) { self.id = w.id; self.table = 0; self.query = ""; self.input.set_value(""); }
  self.titled = w.table; // a table is found by its title once the page is read
  reset(self);
  return true;
}
function reset(self) { self.sel = null; self.inside = false; self.objAt = 0; self.showRaw = false; }

/** The tool shown: the one asked for, if this cluster has it; without a choice, its first. */
export const toolOf = (self) => { const l = toolsOf(self.tools?.data); return (self.id ? l.find((x) => x.id === self.id) : l[0]) ?? null; };
const pageKey = (self) => JSON.stringify([ctx(), ns(), toolOf(self)?.id ?? null]);

async function load(self) {
  const tool = toolOf(self), k = pageKey(self);
  if (!ctx() || !tool) return { ok: true, data: null };
  const was = pages.get(k), again = shared("kommand.tooled");
  if (was && was.again === again && !self.force && Date.now() - was.at < tool.every * 1000) return { ok: true, data: was.data }; // its own pace
  self.force = false;
  const r = await call("GET", `/v1/plugins/page?${new URLSearchParams({ ctx: ctx(), ns: ns(), id: tool.id })}`);
  if (r.ok) {
    pages.delete(k); pages.set(k, { at: Date.now(), data: r.data, again });
    if (pages.size > KEPT) pages.delete(pages.keys().next().value);
  }
  return r;
}
/** The page read last, while a new reading is on its way. */
export const pageOf = (self) => self.data ?? pages.get(pageKey(self))?.data ?? null;
export const tableOf = (self) => pageOf(self)?.tables?.[self.table] ?? null;
const linesOf = (self) => filterLines(tableOf(self)?.lines ?? [], self.query);
export const selected = (self, lines = linesOf(self)) => lines.find((l) => lineKey(l) === self.sel) ?? lines[0] ?? null;

const detailKey = (self, l) => (l?.object?.res && !tableOf(self).grouped ? JSON.stringify([pageKey(self), tableOf(self).title, l.object]) : null);
/** The selected row's sections and actions: with the page for a group, else read when the cursor rests on it. */
const detailOf = (self, l = selected(self)) => (l?.sections?.length ? { sections: l.sections, actions: [] } : self.detail?.key && self.detail.key === detailKey(self, l) ? self.detail : null);
/** The lines one can go into: those of its lists. */
const objectsOf = (d) => (d?.sections ?? []).filter((s) => s.list).flatMap((s) => s.lines);

export function tick(self, cx, isShown = () => nav.onScreen("tool")) {
  if (self.closed || !isShown()) return;
  if (take(self)) { self.handle?.focus(); cx.notify(); }
  const page = pageOf(self);
  if (page && self.titled) { const i = page.tables.findIndex((x) => x.title === self.titled); self.titled = null; if (i >= 0) { self.table = i; cx.notify(); } }
  if (shared("kommand.tooled") !== self.changedAt) { self.changedAt = shared("kommand.tooled"); self.poller?.refresh(); }
  const l = selected(self), k = detailKey(self, l);
  if (k !== self.resting) { self.resting = k; return; } // still moving
  if (!k || (self.detail?.key === k && self.detail.of === page) || self.reading === k) return;
  self.reading = k;
  cx.spawn(async (cx) => {
    const o = l.object, r = await call("GET", `/v1/plugins/detail?${new URLSearchParams({ ctx: ctx(), id: toolOf(self).id, table: tableOf(self).title, res: o.res, ns: o.namespace ?? "", name: o.name })}`);
    if (self.reading === k) self.reading = null;
    if (self.closed || detailKey(self, selected(self)) !== k) return;
    self.detail = r.ok ? { key: k, of: page, ...r.data } : { key: k, of: page, sections: [], actions: [], error: r.message };
    cx.notify();
  });
}

const cluster = (self) => clusterOf(self.policy?.data);
const targetOf = (o) => ({ ctx: ctx(), res: o.res, kind: o.kind, ns: o.namespace ?? "", name: o.name });
const isArgoApp = (o) => /^argoproj\.io\/[^/]+\/applications$/.test(o?.res ?? "");
/** Reads that any object has, whatever the tool. */
const READS = [["y", "yaml", "YAML"], ["d", "describe", "describe"], ["v", "events", "events"], ["=", "differences", "differences with git", isArgoApp]];

/** Asks an action's options, or goes straight to what it would send. */
export function start(self, action, o, cx) {
  const c = cluster(self), base = { tool: toolOf(self).id, action, target: targetOf(o), strict: !c || isStrict(c), prod: isProd(c) };
  if (action.options?.length) { openOverlay(chooseSpec(base)); return; }
  if (self.asking) return;
  self.asking = true;
  cx.spawn(async (cx) => {
    const r = await ask(base, {});
    self.asking = false;
    if (r.ok) openOverlay(r.spec); else say(self, cx, r.message, "bad", r.raw);
    cx.notify();
  });
}
/** The confirmation of an action, with what kommandd says it would send: {ok, spec} or {message, raw}. */
export async function ask({ tool, action, target, strict, prod }, options) {
  const body = { id: tool, action: action.name, res: target.res, options };
  const r = await call("POST", "/v1/plugins/act", { ...body, ctx: target.ctx, ns: target.ns, name: target.name, dry: true });
  if (!r.ok) return { ok: false, message: r.message, raw: r.raw };
  const lines = [...(r.data?.warning ? [{ text: r.data.warning, warn: true }] : []), ...(r.data?.sends ?? []).flatMap((x) => x.split("\n").map((text, i) => ({ text, code: i > 0 })))];
  return { ok: true, spec: { ...confirmSpec({ ...target, strict, prod, action: "tool", what: action.does, lines, touches: "kommand.tooled",
    words: { verb: `${action.name}:`, button: action.name, sending: "Sending…" }, send: { path: "/v1/plugins/act", body: { ...body, shown: r.data?.sends ?? [] } } }), width: 600, height: fit(400 + 19 * Math.min(lines.length, 14)) } };
}

export function show(self, i) { self.table = i; self.query = ""; self.input.set_value(""); reset(self); self.scroll?.scroll_to_item(0); }

export function onKey(self, e, cx) {
  const k = keyOf(e);
  if (self.typing) return false;
  const page = pageOf(self), lines = linesOf(self), line = selected(self, lines), d = detailOf(self, line), objects = objectsOf(d);
  const inside = self.inside && objects.length > 0, o = inside ? objects[self.objAt]?.object : line?.object;
  const n = inside ? objects.length : lines.length, to = moveTo(k, inside ? self.objAt : lines.indexOf(line), n);
  const acts = !inside && toolAction(k, d?.actions, isReadOnly(cluster(self))), read = o?.res && READS.find(([key, , , only]) => key === k && (!only || only(o)));
  if (page?.tables[Number(k) - 1]) show(self, Number(k) - 1);
  else if (to !== undefined) {
    if (!n) return false;
    if (inside) { self.objAt = to; self.objScroll?.scroll_to_item(self.objRows?.[to] ?? 0); }
    else { self.sel = lineKey(lines[to]); self.objAt = 0; self.scroll?.scroll_to_item(to); self.objScroll?.scroll_to_item(0); }
  } else if (k === "/") { self.zoom = null; self.input.focus(); }
  else if (k === "r" && self.error?.raw && !page) self.showRaw = !self.showRaw;
  else if (k === "ctrl-g") { self.force = true; self.poller.refresh(); say(self, cx, "Reading again…"); }
  else if (inside && (k === "left" || k === "escape")) self.inside = false;
  else if (k === "escape" && self.query) { self.query = ""; self.input.set_value(""); }
  else if (!inside && (k === "right" || k === "enter") && objects.length) { self.inside = true; self.objAt = 0; self.objScroll?.scroll_to_item(self.objRows?.[0] ?? 0); }
  else if (k === "enter" && o) openIn(self, cx, o);
  else if (acts) { if (acts.disabled) say(self, cx, acts.disabled); else if (!e.is_held) start(self, acts.action, line.object, cx); }
  else if (read) { actOn(self, read[1], targetOf(o), cluster(self), cx); if (read[1] === "events") nav.show("resources"); }
  else return false;
  cx.stop_propagation();
  cx.notify();
  return true;
}

export const sections = (self) => (selected(self) ? [["detail", "Detail"], ["list", "Table"]] : []);
export function subject(self) {
  const l = selected(self), d = detailOf(self, l), o = self.inside ? objectsOf(d)[self.objAt]?.object : l?.object;
  return o ? targetOf(o) : l ? { ctx: ctx(), kind: "", ns: "", name: l.cells[0]?.text ?? "" } : null;
}
export function about(self) {
  const l = selected(self), x = self.inside ? objectsOf(detailOf(self, l))[self.objAt] : l;
  return (x?.cells ?? []).map((c) => cellText(c)).filter(Boolean);
}
export const leftField = () => {};
export function keys(self) {
  const l = selected(self), d = detailOf(self, l), ro = isReadOnly(cluster(self)), o = l?.object;
  return [...(self.inside ? [] : (d?.actions ?? []).map((a) => ({ glyph: a.key, label: a.name.toLowerCase(), why: toolAction(heard(a.key), d.actions, ro).disabled }))),
    ...(o?.res ? READS.filter(([, , , only]) => !only || only(o)).map(([glyph, , label]) => ({ glyph, label })) : []),
    self.inside ? { glyph: "←", label: "back" } : { glyph: "→", label: "go into its detail" }, { glyph: "↵", label: "open the object in Resources" }, { glyph: "/", label: "filter this table" },
    { glyph: "1 to 9", label: "this page's tables" }, { glyph: "ctrl-g", label: "refresh" }];
}

// ---- drawing -----------------------------------------------------------------------------------

const small = (color, text) => div().text_size(SIZE.small).text_color(color).child(text);

/** A tool's figures, side by side; `go(table)` when one leads to a table. Security draws them too. */
export function cardsEl(t, id, { cards, notes }, go) {
  return h_flex().id(`${id}-cards`).flex_wrap().gap_x(40).gap_y(16).items_start().children(cards.map((c, i) => {
    const said = cardText(c, !notes?.length), whole = c.rows > 0 && said.parts.reduce((n, p) => n + p.n, 0) === c.rows; // a share only of what adds up
    const lead = said.parts[0];
    const box = h_flex().id(`${id}-card-${i}`).gap(14).items_center().flex_none().max_w(330).rounded(6)
      .when(whole, (el) => el.child(donut(`${id}-ring-${i}`, said.parts, { size: 62, width: 7, center: div().text_size(SIZE.small).font_semibold().child(fmtInt(c.rows)) })))
      .child(v_flex().gap(2).line_height(1.35)
        .child(small(t.dim, c.title))
        .when(!said.parts.length, (el) => el.child(div().text_color(TONE[said.tone] ?? t.muted).child(said.says)))
        .when(!whole && Boolean(lead), (el) => el.child(h_flex().gap(14).items_baseline().children(said.parts.map((p) => v_flex()
          .child(div().text_size(SIZE.head).font_semibold().text_color(TONE[p.tone] ?? t.foreground).child(fmtInt(p.n))).child(small(t.muted, p.label))))))
        .when(whole, (el) => el.children(said.parts.slice(0, 4).map((p) => h_flex().gap(6).items_center()
          .child(div().size(7).rounded(2).flex_none().bg(TONE[p.tone] ?? t.dim)).child(small(t.muted, `${fmtInt(p.n)} ${p.label}`))))
          .when(said.parts.length > 4, (x) => x.child(small(t.dim, `and ${said.parts.length - 4} more`))))
        .children(said.notes.map((n) => small(TONE[n.tone] ?? t.dim, n.text))));
    return c.opens && go ? link(box.cursor_pointer().hover((s) => s.bg(t.hover)).tooltip(`See ${c.opens}`), () => go(c.opens)) : box;
  }));
}

/** One line of a table: the cells that fit. */
function cellsEl(t, cols, line, id, bold = false) {
  return cols.map(({ i, w }, n) => {
    const c = line.cells[i], text = cellText(c);
    return div().id(`${id}-${n}`).when(w === null, (el) => el.flex_1().min_w(0)).when(w !== null, (el) => el.w(w).flex_none()).pr(10).truncate()
      .text_color(TONE[c?.tone] ?? (c?.tone === "dim" ? t.dim : n === 0 ? t.foreground : t.muted)).when(n === 0 && bold, (el) => el.font_semibold())
      .when(text.length > 18, (el) => el.tooltip(text)).child(text);
  });
}
const headEl = (t, names, cols) => h_flex().h(26).flex_none().px(12).text_size(SIZE.micro).text_color(t.dim)
  .children(cols.map(({ i, w }) => div().when(w === null, (el) => el.flex_1().min_w(0)).when(w !== null, (el) => el.w(w).flex_none()).pr(10).truncate().child(names[i])));

const LIST = (self) => ({ id: "list", axis: "x", room: self.width, at: 0.56, min: [320, 300] });

function list(self, t, table, lines, line) {
  const room = (zoomOf(self) === "list" ? self.width : (self.listWidth ?? self.width * 0.56)) - 40, cols = fitColumns(table.columns, table.lines, room);
  return v_flex().id("tool-list").size_full()
    .on_size_change((s, cx) => { if (self.listWidth !== s.width) { self.listWidth = s.width; cx.notify(); } })
    .child(div().px(8).pt(6).flex_none().child(headEl(t, table.columns, cols)))
    .when(!lines.length, (el) => el.child(div().px(20).py(12).text_color(t.dim).child(self.query ? "Nothing matches. Esc clears the filter." : table.empty || "Nothing here.")))
    .child(div().relative().flex_1().min_h(0).px(8).pb(8)
      .child(v_virtual_list("tool-rows", lines.length, lines.map(() => 32), (i) => `${i}-${lineKey(lines[i])}`, (range) => lines.slice(range.start, range.end).map((l, n) => {
        const i = range.start + n, on = l === line;
        return h_flex().id(`tool-row-${i}`).w_full().h(30).px(12).items_center().rounded(6).cursor_pointer().when(on, (el) => el.bg(t.selected)).when(!on, (el) => el.hover((s) => s.bg(t.hover)))
          .children(cellsEl(t, cols, l, `tool-cell-${i}`, on));
      })).size_full().track_scroll(self.scroll).on_item_click((id, cx) => {
        const l = lines[Number(String(id).split("-")[0])];
        if (!l) return;
        self.sel = lineKey(l); self.inside = false; self.objAt = 0; self.objScroll?.scroll_to_item(0); self.handle?.focus(); cx.notify();
      }))
      .child(Scrollbar.vertical("tool-rows").absolute().inset_0()))
    .when(table.total > table.lines.length, (el) => el.child(div().px(20).py(6).flex_none().child(small(YELLOW, `The first ${fmtInt(table.lines.length)} of ${fmtInt(table.total)}: choose a namespace to see fewer.`))));
}

function detail(self, t, table, line, d) {
  const o = line.object, name = o ? `${o.kind} ${[o.namespace, o.name].filter(Boolean).join("/")}` : line.cells[0]?.text ?? "", ro = isReadOnly(cluster(self));
  const room = Math.max(280, self.width - (self.listWidth ?? self.width * 0.56) - 48);
  // every line is a child of the scrolled list: the host scrolls to a child only
  const els = [], facts = (names, cells) => names.forEach((n, i) => {
    const c = cells[i], text = cellText(c);
    if (text) els.push(h_flex().flex_none().gap(12).items_start().line_height(1.5).child(div().w(room < 360 ? 92 : 150).flex_none().text_color(t.dim).child(n)).child(div().flex_1().min_w(0).text_color(TONE[c.tone] ?? t.foreground).child(text)));
  });
  let n = -1;
  self.objRows = [];
  const shown = d?.sections ?? [];
  if (d?.error) els.push(div().flex_none().text_color(YELLOW).child(d.error));
  if (!shown.length) facts(table.columns, line.cells);
  for (const [at, s] of shown.entries()) {
    els.push(h_flex().flex_none().gap(8).pt(at ? 14 : 0).pb(2).child(div().font_semibold().child(s.title)).when(s.list, (el) => el.child(small(t.dim, fmtInt(s.total)))));
    if (!s.list) { facts(s.columns, s.lines[0].cells); continue; }
    const cols = fitColumns(s.columns, s.lines, room - 20);
    els.push(headEl(t, s.columns, cols).mx(-12));
    for (const l of s.lines) {
      const i = ++n, on = self.inside && i === self.objAt;
      self.objRows.push(els.length);
      els.push(h_flex().id(`tool-o-${i}`).h(28).flex_none().px(12).mx(-12).items_center().rounded(6).cursor_pointer().text_size(SIZE.small).when(on, (el) => el.bg(t.selected)).when(!on, (el) => el.hover((x) => x.bg(t.hover)))
        .on_click((e, cx) => { self.inside = true; self.objAt = i; self.handle?.focus(); if (l.object?.res && e.click_count === 2) openIn(self, cx, l.object); cx.notify(); })
        .children(cellsEl(t, cols, l, `tool-oc-${i}`, on)));
    }
    if (s.total > s.lines.length) els.push(div().flex_none().py(4).child(small(t.dim, `… ${fmtInt(s.total - s.lines.length)} more`)));
  }
  const chip = (a) => {
    const why = toolAction(heard(a.key), d.actions, ro)?.disabled;
    return link(h_flex().id(`tool-act-${a.key}`).h(26).px(6).gap(6).items_center().flex_none().rounded(5).tooltip(why ?? a.does).when(!why, (el) => el.cursor_pointer().hover((s) => s.bg(t.hover)))
      .child(keyCap(t, a.key, !why)).child(small(why ? t.dim : a.tag === "danger" ? TONE.bad : t.foreground, a.name)), (cx) => { if (why) say(self, cx, why); else start(self, a, o, cx); self.handle?.focus(); cx.notify(); });
  };
  const loading = detailKey(self, line) && !d;
  return v_flex().size_full()
    .child(v_flex().flex_none().px(20).pt(14).pb(10).gap(8)
      .child(div().id("tool-name").text_size(SIZE.title).font_semibold().truncate().tooltip(name).child(name))
      .when(Boolean(d?.actions?.length), (el) => el.child(h_flex().flex_wrap().gap(4).ml(-6).children(d.actions.map(chip)))))
    .child(v_flex().id("tool-detail").flex_1().min_h(0).px(20).pb(16).gap(3).overflow_y_scrollbar().track_scroll(self.objScroll).children(els)
      .when(Boolean(loading), (el) => el.child(waitLine(t, "reading…"))));
}

function tabs(self, t, page) {
  const table = tableOf(self), on = self.typing || self.query, narrow = self.width < 700; // then the filter goes under the tabs, which wrap
  return (narrow ? v_flex().py(7).items_stretch() : h_flex().h(42).items_center()).flex_none().px(16).gap(narrow ? 8 : 4).border_b_1().border_color(t.border)
    .child((narrow ? h_flex().flex_none().flex_wrap() : h_flex().flex_1().overflow_hidden()).min_w(0).gap(4).children(page.tables.map((x, i) => h_flex().id(`tool-tab-${i}`).h(28).pl(8).pr(10).gap(7).items_center().flex_none().rounded(6).cursor_pointer()
      .when(i === self.table, (el) => el.bg(t.selected).font_semibold()).when(i !== self.table, (el) => el.hover((s) => s.bg(t.hover)))
      .on_click((_e, cx) => { show(self, i); self.handle?.focus(); cx.notify(); })
      .child(keyCap(t, String(i + 1))).child(x.title).child(small(t.dim, fmtInt(x.total))))))
    .child(h_flex().when(!narrow, (el) => el.w(210)).flex_none().h(28).px(8).gap(6).items_center().rounded(6).border_1().border_color(on ? MAUVE : t.input).bg(t.background)
      .child(keyCap(t, "/")).child(Input.new(self.input).flex_1().h_full().text_color(t.foreground))
      .when(Boolean(self.query), (el) => el.child(small(t.dim, `${linesOf(self).length} / ${table?.lines.length ?? 0}`))));
}

const none = (t, ...lines) => v_flex().size_full().items_center().justify_center().gap(8).pb(60).children(lines.map((x, i) => div().max_w(560).text_center().text_color(i ? t.dim : t.muted).child(x)));

export function render(self) {
  const t = theme(), tool = toolOf(self), page = tool && pageOf(self);
  if (page && self.table >= page.tables.length) self.table = 0;
  const table = page && tableOf(self), lines = table ? linesOf(self) : [], line = selected(self, lines), d = detailOf(self, line), objects = objectsOf(d);
  if (!objects.length) self.inside = false;
  self.objAt = Math.max(0, Math.min(self.objAt, objects.length - 1));
  const bad = self.tools?.data?.bad ?? [], notes = [...(page?.notes ?? []), ...(page && self.error ? [`Not read again: ${self.error.message}. This is the last reading.`] : [])];
  const body = !ctx() ? div().p(20).text_color(t.dim).child("No context selected: choose a cluster on the left.")
    : self.tools.error ? errorEl(self, t, self.tools.error)
      : !self.tools.data ? waitPage(t, "Looking for the tools of this cluster…", isTiny(self))
        : !tool && self.id && toolsOf(self.tools.data).length ? none(t, "This cluster doesn't have that tool.", "Those it has are on the left, under Tools.")
        : !tool ? none(t, "No tool that Kommand knows was found on this cluster.", "A page appears here by itself for each one installed. One file is enough to add a product: see docs/plugins.md.")
          : self.error && !page ? errorEl(self, t, self.error)
            : !page ? waitPage(t, `Reading ${tool.name}…`, isTiny(self))
              : v_flex().size_full().min_h(0)
                .when(page.cards.length > 0 && !isShort(self) && !zoomOf(self), (el) => el.child(div().flex_none().px(20).py(16).border_b_1().border_color(t.border).child(cardsEl(t, "tool", { cards: page.cards, notes }, (title) => { const i = page.tables.findIndex((x) => x.title === title); if (i >= 0) show(self, i); }))))
                .when(page.tables.length > 0, (el) => el.child(tabs(self, t, page)).child(div().flex_1().min_h(0).child(!line ? list(self, t, table, lines, line)
                  : split(self, t, LIST(self), { ids: ["list"], el: () => list(self, t, table, lines, line) }, { ids: ["detail"], el: () => detail(self, t, table, line, d) }))));
  const hints = [...(self.inside ? [{ key: "left", glyph: "←", label: "back" }, { key: "enter", glyph: "↵", label: "open", disabled: objects[self.objAt]?.object?.res ? undefined : "Not an object of the cluster" }] : objects.length ? [{ key: "right", glyph: "→", label: "its detail" }] : []),
    { key: "/", glyph: "/", label: "filter" }, { key: "ctrl-g", glyph: "ctrl-g", label: "refresh" }, { key: "?", glyph: "?", label: "keys" }];
  return v_flex().id("k-tool").size_full().bg(t.background).text_size(SIZE.body).text_color(t.foreground)
    .on_size_change((s, cx) => { self.width = s.width; self.height = s.height; cx.notify(); })
    .when(!isTiny(self), (el) => el.child(screenHead(t, tool?.name ?? "Tools", tool ? [tool.about, tool.file && `from your file ${tool.file.split("/").pop()}`].filter(Boolean).join(" · ") : "")))
    .child(v_flex().flex_1().min_h(0).overflow_hidden().child(body))
    .children(notes.slice(0, 3).map((n, i) => div().id(`tool-note-${i}`).flex_none().px(20).py(3).truncate().text_size(SIZE.small).text_color(YELLOW).tooltip(n).child(n)))
    .children(bad.slice(0, 2).map((b, i) => div().id(`tool-bad-${i}`).flex_none().px(20).py(3).truncate().text_size(SIZE.small).text_color(YELLOW).tooltip(`${b.file}\n${b.why}`).child(`${b.file.split("/").pop()} is left out: ${b.why}`)))
    .child(screenFoot(self, t, hints));
}
