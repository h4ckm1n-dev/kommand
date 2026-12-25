// Security, five sections (1 to 5), one question each:
// 1 Overview: what the security tools of this cluster found (views/tool.js has their pages); shown first when there is one;
// 2 Hygiene: what is risky in how the apps are declared, by app, with the fix;
// 3 Rights: who can do something, what a ServiceAccount may, what you may. / asks: "get secrets", "get /metrics", "account ns/name", "user alice", "group devs";
// 4 Policies: what Kyverno's reports refuse;
// 5 Images: known vulnerabilities, only when asked (ctrl-t on a pod or a workload, then ↵), one image at a time.
// Left, what was found; right, the selected one. → goes to its objects, ↵ opens one, ← back.
import { div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, ScrollHandle } from "gpui-base";
import { shared, openOverlay, checking } from "herdr";
import { call, get, poll, ctx, ns, clusterOf } from "../api.js";
import { keyOf } from "../logic/keys.js";
import { moveTo } from "../logic/vim.js";
import { field } from "./frame.js";
import { SECTIONS, NAMES, plural, parseQuestion, hygieneItems, policyItems, rightsItems, imageItems } from "../logic/security.js";
import { MAUVE, GREEN, SIZE, keyCap, theme, TONE } from "./look.js";
import { waitPage, waitLine } from "./emblem.js";
import { detailSpec } from "./detail.js";
import { say } from "./resources.js";
import { screenHead, screenFoot, errorEl } from "./helm.js";
import * as nav from "./nav.js";
import { split } from "./split.js";
import { link } from "./links.js";
import { readTools, openTool, cardsEl } from "./tool.js";
import { toolsOf } from "../logic/tool.js";

export const MAX_OBJECTS = 100; // drawn under one point

export function init(self, cx) {
  self.section = "hygiene"; self.question = ""; self.of = null; self.askedAt = null;
  self.sel = null; self.inside = false; self.objAt = 0; self.showRaw = false; self.flash = null; self.starting = false;
  self.scroll = ScrollHandle.new(); self.objScroll = ScrollHandle.new(); self.objRows = [];
  self.input = field(self, InputState.new({ placeholder: "get secrets, account ns/name, user alice, group devs" }));
  self.input.on("submit", (_e, cx) => { self.question = self.input.value().trim(); reset(self); self.handle?.focus(); cx.notify(); });
  self.chosen = false; // a section asked for, or picked by hand
  take(self);
  const isVisible = () => nav.onScreen("security");
  // whole-cluster reads: once, then every 5 min; ctrl-g reads again
  self.poller = poll(self, cx, 300000, () => load(self), { isVisible, key: () => JSON.stringify([self.section, ctx(), ns(), self.section === "rights" && self.question, self.section === "images" && self.of]) });
  self.scans = {}; // kommandd's own list, not the cluster's
  self.scansPoller = poll(self.scans, cx, 2000, () => call("GET", "/v1/scans"), { isVisible: () => isVisible() && self.section === "images" });
  self.tools = {};
  poll(self.tools, cx, 60000, async () => {
    const r = await readTools();
    if (r.ok && !self.chosen) { self.chosen = true; if (securityTools(r.data).length) self.section = "overview"; }
    return r;
  }, { key: ctx, isVisible });
  self.cards = {}; // tool id → {at, of: the place, data | error}
  self.policy = {};
  poll(self.policy, cx, 8000, () => get("/v1/clusters", 8000), { isVisible });
  if (checking()) return;
  cx.timer.after(0, () => self.handle?.focus());
  cx.timer.every(300, (cx) => { if (take(self)) { self.handle?.focus(); cx.notify(); } if (isVisible()) readCards(self, cx); });
}

export function close(self) { self.input?.release(); self.scroll?.release(); self.objScroll?.release(); }

function reset(self) { self.sel = null; self.inside = false; self.objAt = 0; self.showRaw = false; }

/** What another screen asked for (i on a ServiceAccount, ctrl-t on a pod or a workload). True when it is new. */
export function take(self) {
  const a = shared("kommand.security");
  if (!a || a.at === self.askedAt) return false;
  self.askedAt = a.at;
  if (Date.now() - a.at > 60000 || a.ctx !== ctx()) return false; // left from an earlier session
  self.section = a.tab; self.chosen = true;
  if (a.question) { self.question = a.question; self.input.set_value(a.question); } // ⌘K
  else if (!a.name) {} // the tab alone
  else if (a.tab === "rights") { self.question = `account ${a.ns}/${a.name}`; self.input.set_value(self.question); }
  else self.of = { ctx: a.ctx, res: a.res, kind: a.kind, ns: a.ns ?? "", name: a.name };
  reset(self);
  return true;
}

const url = (path, q) => `${path}?${new URLSearchParams({ ctx: ctx(), ...q })}`;

const securityTools = (data) => toolsOf(data).filter((x) => x.area === "security");
const placeNow = () => JSON.stringify([ctx(), ns()]);
/** The overview's figures, one tool at a time to itself: a slow one never holds the others. */
export function readCards(self, cx) {
  if (self.section !== "overview") return;
  const of = placeNow();
  for (const tool of securityTools(self.tools.data)) {
    const c = self.cards[tool.id];
    if (c?.of === of && (c.busy || Date.now() - c.at < (c.error ? 15000 : Math.max(60, tool.every) * 1000))) continue;
    const mine = self.cards[tool.id] = { of, busy: true, at: Date.now(), data: c?.of === of ? c.data : null, error: null };
    cx.spawn(async (cx) => {
      const r = await call("GET", url("/v1/plugins/page", { ns: ns(), id: tool.id, cards: true }));
      if (r.ok) mine.data = r.data; else mine.error = r.message;
      mine.busy = false; mine.at = Date.now();
      cx.notify();
    });
  }
}

async function load(self) {
  if (self.section === "overview") return { ok: true, data: {} };
  if (!ctx()) return { ok: true, data: null };
  if (self.section === "hygiene") return call("GET", url("/v1/hygiene", { ns: ns() }));
  if (self.section === "policies") return call("GET", url("/v1/policy-reports", { ns: ns() }));
  if (self.section === "images") {
    return self.of && self.of.ctx === ctx() ? call("GET", url("/v1/images", { res: self.of.res, ns: self.of.ns, name: self.of.name })) : { ok: true, data: { images: [] } };
  }
  const q = parseQuestion(self.question);
  if (q?.error) return { ok: true, data: { note: q.error } };
  if (q?.account) return call("GET", url("/v1/rbac/account", q.account));
  if (q) {
    const ask = { verb: q.verb, res: q.res, name: q.name, ns: ns() };
    const [who, me] = await Promise.all([call("GET", url("/v1/rbac/who-can", ask)), call("GET", url("/v1/rbac/can-i", ask))]);
    return who.ok ? { ...who, data: { ...who.data, me: me.ok ? me.data : { error: me.message } } } : who;
  }
  return ns() ? call("GET", url("/v1/rbac/rules", { ns: ns() })) : { ok: true, data: { note: "Ask a question with /, or choose a namespace to see your rights." } };
}

export function itemsOf(self) {
  if (self.section === "images") return imageItems(self.of?.ctx === ctx() ? self.data?.images : [], self.scans.data?.scans);
  if (self.section === "overview") return securityTools(self.tools?.data).map((x) => ({ id: x.id, text: x.name, points: [] }));
  if (self.error || !self.data) return [];
  return { hygiene: hygieneItems, policies: policyItems, rights: rightsItems }[self.section](self.data);
}
export const selected = (self, items = itemsOf(self)) => items.find((i) => i.id === self.sel) ?? items[0] ?? null;
/** The objects drawn under an item, in order: what ↑↓ walk through once inside. */
const objectsOf = (item) => (item?.points ?? []).flatMap((p) => (p.objects ?? []).slice(0, MAX_OBJECTS));

/** One line that sums the section up, or says why nothing shows. */
export function summary(self, items) {
  const d = self.data;
  if (self.section === "overview") return !self.tools?.data ? "Looking for the security tools of this cluster…" : items.length ? "" : "No security tool found on this cluster. Kommand has a page for Trivy, Kyverno, Falco and Sealed Secrets; the other sections need none.";
  if (self.section === "images") {
    const tool = self.scans.data?.tool;
    if (self.scans.data && !tool) return "Neither trivy nor grype is installed: \"brew install trivy\", then ctrl-g.";
    if (self.of?.ctx === ctx()) return `Images of ${self.of.kind} ${self.of.name}`;
    return items.length ? "Already scanned" : "In Resources or Applications, ctrl-t on a pod or a workload lists its images here.";
  }
  if (!d) return "";
  if (self.section === "hygiene") return [!d.checked && !items.length ? "No workload here: nothing was checked" : items.length ? `${plural(items.length, "app")} with something to review` : "Nothing to report", `${plural(d.checked, "workload")} checked`, ...(d.notes ?? [])].join(" · ");
  if (self.section === "policies") return !d.installed ? "No policy reports on this cluster: Kyverno is not installed there." : !items.length && !d.passed ? "No results: no policy checked anything here." : `${items.length ? plural(items.length, "failed rule") : "No violation reported"} · ${plural(d.passed, "check")} passed`;
  if (d.note) return d.note;
  if (d.holders) {
    const me = d.me?.error ? `You: unknown (${d.me.error})` : `You: ${d.me?.allowed ? "yes" : "no"}`;
    return [me, `${plural(d.holders.length, "holder")} according to RBAC roles, ${ns() ? `in ${ns()}` : "whole cluster"}`, d.known === false && `"${d.asked}": resource unknown to this cluster`, d.known_verb === false && `"${d.verb}" is not a Kubernetes verb: a typo?`].filter(Boolean).join(" · ");
  }
  if (d.grants) {
    const kind = parseQuestion(self.question)?.account?.kind, to = `given to this ${kind === "user" || kind === "group" ? kind : "account"}`;
    return d.grants.length ? plural(d.grants.length, `role ${to}`, `roles ${to}`) + (kind === "user" ? " · its groups are known at sign-in only: ask each with \"group name\"" : "") : `No role ${to}.`;
  }
  return `What you can do in ${ns()}${d.incomplete ? " (incomplete list: the cluster can't enumerate everything)" : ""}`;
}

function openObject(o) {
  openOverlay(detailSpec({ mode: "yaml", ctx: ctx(), res: o.res, kind: o.kind, ns: o.namespace ?? "", name: o.name }));
}

/** ↵ on an image: scans it. kommandd refuses a second one at the same time. */
export function scan(self, item, cx) {
  if (self.starting) return;
  if (item.scan?.state === "running") { say(self, cx, "Already running (ctrl-d stops it)"); return; }
  self.starting = true;
  cx.spawn(async (cx) => {
    const r = await call("POST", "/v1/scans", { image: item.id });
    self.starting = false;
    if (!r.ok) say(self, cx, r.message, "bad", r.raw);
    self.scansPoller.refresh();
    cx.notify();
  });
}
export function stop(self, item, cx) {
  if (item?.scan?.state !== "running") { say(self, cx, "No scan running on this image"); return; }
  cx.spawn(async (cx) => {
    const r = await call("DELETE", `/v1/scans/${item.scan.id}`);
    if (!r.ok) say(self, cx, r.message, "bad", r.raw);
    self.scansPoller.refresh();
    cx.notify();
  });
}

export function show(self, section) { self.section = section; self.chosen = true; reset(self); }

export function onKey(self, e, cx) {
  const k = keyOf(e);
  if (self.typing) return false; // the field has the keyboard
  const items = itemsOf(self), item = selected(self, items), objects = objectsOf(item);
  const inside = self.inside && objects.length > 0;
  const n = inside ? objects.length : items.length, at = inside ? self.objAt : items.indexOf(item);
  const to = moveTo(k, at, n);
  if (SECTIONS[Number(k) - 1]) show(self, SECTIONS[Number(k) - 1]);
  else if (to !== undefined) {
    if (!n) return false;
    if (inside) { self.objAt = to; self.objScroll?.scroll_to_item(self.objRows[to] ?? 0); }
    else { self.sel = items[to].id; self.objAt = 0; self.scroll?.scroll_to_item(to); self.objScroll?.scroll_to_item(0); }
  } else if (k === "/" && self.section === "rights") self.input.focus();
  else if (k === "r" && self.error?.raw) self.showRaw = !self.showRaw;
  else if (k === "enter" && self.section === "overview") { if (item) openTool(item.id); }
  else if (k === "ctrl-g") { self.cards = {}; self.poller.refresh(); self.scansPoller.refresh(); say(self, cx, "Reading again…"); }
  else if (inside && (k === "left" || k === "escape")) self.inside = false;
  else if (k === "enter" && self.section === "images") { if (item) scan(self, item, cx); }
  else if (k === "ctrl-d" && self.section === "images") { if (!e.is_held) stop(self, item, cx); }
  else if (k === "enter" && inside) openObject(objects[self.objAt]);
  else if ((k === "right" || k === "enter") && objects.length) { self.inside = true; self.objAt = 0; }
  else return false;
  cx.stop_propagation();
  cx.notify();
  return true;
}

// ---- drawing -----------------------------------------------------------------------------------

const lineColor = (t, tone) => TONE[tone] ?? (tone === "plain" ? t.foreground : t.muted);

function left(self, t, items, item) {
  return v_flex().id("se-list").size_full().p(8).gap(2).overflow_y_scrollbar().track_scroll(self.scroll).children(items.map((it, i) => {
    const on = it === item;
    return h_flex().id(`se-${i}`).h(34).flex_none().px(12).gap(12).items_center().rounded(6).cursor_pointer()
      .when(on, (el) => el.bg(t.selected)).when(!on, (el) => el.hover((s) => s.bg(t.hover)))
      .on_click((_e, cx) => { self.sel = it.id; self.inside = false; self.objAt = 0; self.handle?.focus(); cx.notify(); })
      .child(div().w(10).flex_none().text_color(TONE[it.tone] ?? t.dim).child("●"))
      .child(div().id(`se-t-${i}`).flex_1().min_w(0).truncate().when(on, (el) => el.font_semibold()).tooltip(it.text).child(it.text))
      .child(div().flex_none().max_w(230).truncate().text_size(SIZE.small).text_color(TONE[it.tone] ?? t.dim).child(it.note));
  }));
}

/** Each tool's figures, under its name; ↵ opens its page. */
function overview(self, t, items, item) {
  return v_flex().id("se-overview").size_full().p(12).gap(4).overflow_y_scrollbar().track_scroll(self.scroll).children(items.map((it, i) => {
    const c = self.cards[it.id], mine = c?.of === placeNow() ? c : null, on = it === item, notes = mine?.data?.notes ?? [];
    return v_flex().id(`se-tool-${it.id}`).flex_none().px(16).py(14).gap(12).rounded(6).cursor_pointer().when(on, (el) => el.bg(t.selected)).when(!on, (el) => el.hover((s) => s.bg(t.hover)))
      .on_click((_e, cx) => { openTool(it.id); cx.notify(); })
      .child(div().text_size(SIZE.title).font_semibold().child(it.text))
      .when(Boolean(mine?.data), (el) => el.child(cardsEl(t, `se-${it.id}`, { cards: mine.data.cards, notes: mine.error ? [mine.error] : notes }, null)))
      .when(!mine?.data && !mine?.error, (el) => el.child(waitLine(t, "reading…")))
      .when(Boolean(mine?.error), (el) => el.child(div().text_color(TONE.warn).child(`Not read: ${mine.error}`)))
      .children(notes.map((n) => div().text_size(SIZE.small).text_color(TONE.warn).child(n)));
  }));
}

function right(self, t, item) {
  let n = -1; // the object's place in objectsOf
  const objEl = (o) => {
    const i = ++n, on = self.inside && i === self.objAt;
    return h_flex().id(`se-o-${i}`).min_h(30).flex_none().px(10).mx(-10).gap(10).items_center().rounded(6).cursor_pointer().text_size(SIZE.small)
      .when(on, (el) => el.bg(t.selected)).when(!on, (el) => el.hover((s) => s.bg(t.hover)))
      .on_click((_e, cx) => { self.inside = true; self.objAt = i; openObject(o); cx.notify(); })
      .child(div().flex_none().max_w(320).truncate().text_color(MAUVE).child(`${o.kind} ${o.namespace ? `${o.namespace}/` : ""}${o.name}`))
      .child(div().id(`se-d-${i}`).flex_1().min_w(0).truncate().text_color(t.dim).tooltip(o.detail ?? "").child(o.detail ?? ""));
  };
  // every line is a child of the scrolled list, not of its point: the host scrolls to a child only
  const els = [];
  self.objRows = [];
  for (const p of item?.points ?? []) {
    const more = (p.objects?.length ?? 0) - MAX_OBJECTS;
    for (const l of p.lines) els.push(div().flex_none().line_height(1.5).text_color(lineColor(t, l.tone)).child(l.text));
    for (const o of (p.objects ?? []).slice(0, MAX_OBJECTS)) { self.objRows.push(els.length); els.push(objEl(o)); }
    if (more > 0) els.push(div().flex_none().text_color(t.dim).child(`… ${more} more`));
    els.push(div().flex_none().h(14));
  }
  return v_flex().size_full()
    .child(div().flex_none().px(20).pt(16).pb(10).text_size(SIZE.title).font_semibold().truncate().child(item?.head ?? ""))
    .child(v_flex().id("se-right").flex_1().min_h(0).px(20).gap(5).overflow_y_scrollbar().track_scroll(self.objScroll).children(els));
}

function tabs(self, t) {
  return h_flex().h(46).flex_none().px(16).gap(4).items_center().border_b_1().border_color(t.border)
    .children(SECTIONS.map((s, i) => h_flex().id(`se-tab-${s}`).h(30).pl(8).pr(12).gap(8).items_center().rounded(6).cursor_pointer()
      .when(s === self.section, (el) => el.bg(t.selected).font_semibold()).when(s !== self.section, (el) => el.hover((x) => x.bg(t.hover)))
      .on_click((_e, cx) => { show(self, s); self.handle?.focus(); cx.notify(); })
      .child(keyCap(t, String(i + 1))).child(NAMES[s])))
    .child(div().flex_1())
    .when(self.section === "rights", (el) => el.child(h_flex().w(380).h(30).px(8).gap(6).items_center().rounded(6).border_1().border_color(self.typing ? MAUVE : t.input).bg(t.background)
      .child(keyCap(t, "/")).child(Input.new(self.input).flex_1().h_full().text_color(t.foreground))));
}

function hintsOf(self) {
  const item = selected(self), objects = objectsOf(item);
  return [
    ...(self.section === "rights" ? [{ key: "/", glyph: "/", label: "ask a question" }] : []),
    ...(self.section === "overview" && item ? [{ key: "enter", glyph: "↵", label: "open its page" }] : []),
    ...(self.section === "images" ? [
      { key: "enter", glyph: "↵", label: "scan", disabled: item ? undefined : "No image" },
      { key: "ctrl-d", glyph: "ctrl-d", label: "stop the scan", disabled: item?.scan?.state === "running" ? undefined : "No scan running on this image" }]
      : self.inside ? [{ key: "left", glyph: "←", label: "back" }, { key: "enter", glyph: "↵", label: "YAML" }]
        : objects.length ? [{ key: "right", glyph: "→", label: "its objects" }] : []),
    { key: "ctrl-g", glyph: "ctrl-g", label: "refresh" },
  ];
}
/** What `space` enlarges. */
export const sections = (self) => (self.section !== "overview" && itemsOf(self).length ? [["finding", "Finding"], ["list", "List"]] : []);
/** What the keys act on, for ⌘K. */
export function subject(self) {
  const item = selected(self), o = self.inside && objectsOf(item)[self.objAt];
  return o ? { ctx: ctx(), res: o.res, kind: o.kind, ns: o.namespace ?? "", name: o.name } : item ? { kind: "", ns: "", name: item.text } : null;
}
/** The question shown is the one answered. */
export const leftField = (self) => self.input.set_value(self.question);
export const keys = (self) => [{ glyph: "1 to 5", label: "overview, hygiene, access, policies, images" }, ...hintsOf(self).map((h) => ({ ...h, why: h.disabled }))];

/** Nothing listed: why, where the eye is, and for Access what can be asked. */
const ASKS = ["get secrets", "create pods/exec", "delete deployments"];
function empty(self, t) {
  const fine = self.section === "hygiene" ? self.data?.checked > 0 : self.section === "policies" && self.data?.installed && self.data.passed > 0;
  return v_flex().size_full().items_center().justify_center().gap(14).pb(60)
    .when(fine, (el) => el.child(div().text_size(SIZE.figure).text_color(GREEN).child("✓")))
    .child(div().max_w(520).text_center().text_color(t.muted).child(summary(self, [])))
    .when(self.section === "rights" && !self.question, (el) => el.child(h_flex().gap(8)
      .children(ASKS.map((q, i) => link(h_flex().id(`se-ask-${i}`).h(30).px(12).items_center().rounded(6).border_1().border_color(t.border).cursor_pointer().hover((x) => x.bg(t.hover)).child(`Who can ${q}?`), (cx) => { self.question = q; self.input.set_value(q); reset(self); self.handle?.focus(); cx.notify(); })))));
}

/** What the section counts, once it is read. */
const summaryOf = (self, items) => (ctx() && (self.section === "images" ? self.scans.data && !self.scans.error : self.data && !self.error) ? summary(self, items) : "");

export function render(self) {
  const t = theme(), items = itemsOf(self), item = selected(self, items), objects = objectsOf(item);
  if (!objects.length) self.inside = false;
  self.objAt = Math.max(0, Math.min(self.objAt, objects.length - 1));
  const waiting = self.section === "overview" ? false : self.section === "images" ? !self.scans.data && !self.scans.error : !self.data;
  const error = self.section === "overview" ? self.tools?.error : self.section === "images" ? self.scans.error ?? self.error : self.error;
  const body = !ctx() ? div().p(20).text_color(t.dim).child("No context selected: choose a cluster on the left.")
    : error ? errorEl(self, t, error)
      : waiting ? waitPage(t, "reading…")
        : v_flex().size_full().min_h(0)
          .when(!items.length, (el) => el.child(empty(self, t)))
          .when(items.length > 0 && self.section === "overview", (el) => el.child(overview(self, t, items, item)))
          .when(items.length > 0 && self.section !== "overview", (el) => el.child(split(self, t, { id: "list", axis: "x", room: 1100, at: 0.54, min: [260, 260] }, { ids: ["list"], el: () => left(self, t, items, item) }, { ids: ["finding"], el: () => right(self, t, item) })));
  return v_flex().id("k-security").size_full().bg(t.background).text_size(SIZE.body).text_color(t.foreground)
    .child(screenHead(t, "Security", items.length ? summaryOf(self, items) : ""))
    .child(tabs(self, t))
    .child(v_flex().flex_1().min_h(0).overflow_hidden().child(body))
    .child(screenFoot(self, t, hintsOf(self)));
}
