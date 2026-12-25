// One field over everything, opened as a dialog by the top bar (props {view: "picker", kind}):
// - "res" (⌘K, and `:`): Kommander, the command center. Views, kinds, namespaces, clusters, objects by name, what the page under it
//   can do, settings and shortcuts, grouped and ranked by logic/commands.js. `>` keeps the actions, `@` the namespaces, `#` the clusters.
//   A line that starts with a verb is a sentence ("restart web in shop"): logic/language.js reads it, views/sentence.js runs it,
//   views/preview.js says at the right what will happen. Tab completes;
// - "ctx": the kube contexts (/v1/clusters); a pick makes it the shared context;
// - "term": the terminals (⌘⇧J, views/term.js): those open, this Mac, the page's selection, then the pods, those in trouble first;
// - "ns": the context's namespaces (/v1/table of v1/namespaces) plus "All namespaces".
// An action is the page's own key, pressed there (views/frame.js `press`): this file changes nothing by itself, so every
// confirmation and every refusal stays the page's. The page is asked for its keys at the start, by mail.
// `:` takes `q`, `q!` and `w` for the window under it (views/frame.js); going elsewhere closes that window.
// If kommandd fails, its plain message shows, the raw detail under it. One picker at a time: ⌘K while one is open does nothing.
// Namespaces can also be typed: a valid name not in the list (or a list the user may not read) is offered
// as is; kommandd checks it again, and the cluster's RBAC decides.
import { div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, ScrollHandle } from "gpui-base";
import { props, closeOverlay, openOverlay, checking, run, shared, setShared, keys as hostKeys, themes, settings, focused, exec } from "herdr";
import { call, get, ctx, ns, setCtx, setNs, isProd, isReadOnly, clusterOf, healthNow } from "../api.js";
import { MAUVE, PEACH, RED, YELLOW, SIZE, fit, pickerSpec, theme, icon, keyCap, heading } from "./look.js";
import { waitLine } from "./emblem.js";
import * as nav from "./nav.js";
import { readTools, openTool } from "./tool.js";
import { toolsOf } from "../logic/tool.js";
import { applyTheme } from "./themes.js";
import { openSettings } from "./settings.js";
import { settingEntries } from "../logic/settings.js";
import { openIn } from "./triage.js";
import { keyOf } from "../logic/keys.js";
import { under, candidates, send, bar } from "./frame.js";
import { EX } from "../logic/vim.js";
import { matching } from "../logic/match.js";
import { groupsOf, podRows, firstIn } from "../logic/term.js";
import * as term from "./term.js";
import { GROUPS } from "../logic/side.js";
import { exactName } from "../logic/ops.js";
import { verbEntry, verbEntries, helpSections, examples } from "../logic/language.js";
import * as sentence from "./sentence.js";
import { pane } from "./preview.js";
import { FIXED, SCOPES, SCOPE_NAMES, withKeys, themeEntries, actionEntries, otherKeys, objectEntry, iconOfRes, scopeOf, sectionsOf, firstOf, remember, recentOf, aliasEntries, toolEntries } from "../logic/commands.js";
import { WORKLOADS } from "../logic/table.js";
import { added, openAlias } from "./custom.js";

// The open picker's overlay id. Module scope is shared by every copy of the mod: the bar opens, the
// picker's close() clears it.
let openId = null;
/** Opens the picker for `kind` unless one is open already. Returns its overlay id, or null. */
let found = []; // the addresses to choose from, for "url"
export function openPicker(kind, items = []) {
  if (openId !== null) return null;
  found = items;
  openId = openOverlay({ ...pickerSpec(kind), ...(kind === "res" && { width: 1040, height: fit(600) }) });
  return openId;
}

const MAX = 300; // drawn
const FIELD = "KommandPicker"; // its key context
const PANES = 720; // under this width, the list alone
const HINT = { res: "Search, or say it: restart web, logs api, scale web 3…", ctx: "Switch cluster…", ns: "Switch namespace…", term: "Open a terminal: this Mac, or any pod…", url: "Open in the browser…" };

/** The rows for `kind` from kommandd's answer: {label, hint, value, words, tone?}. */
export function itemsOf(kind, data) {
  if (kind === "ctx") {
    return (Array.isArray(data) ? data : []).map((c) => ({
      label: c.context, value: c.context, words: c.context.toLowerCase(), tone: isProd(c) ? PEACH : null,
      hint: [isProd(c) && "prod", isReadOnly(c) && "read-only", c.status?.reachable === false && (c.status.message || "unreachable")].filter(Boolean).join(" · "),
    }));
  }
  if (kind === "url") return data.map((u) => ({ label: u, value: u, hint: "", words: u.toLowerCase() }));
  if (kind === "ns") {
    const names = (Array.isArray(data?.rows) ? data.rows : []).map((r) => r.name).sort();
    return [{ label: "All namespaces", value: "", hint: "", words: "all namespaces" },
      ...names.map((n) => ({ label: n, value: n, hint: "", words: n.toLowerCase() }))];
  }
  if (kind === "term") {
    const ill = new Set((healthNow().data?.incidents ?? []).map((i) => i.target ?? i.subject).filter(Boolean).map((p) => `${p.namespace}/${p.name}`));
    return podRows(data, ill, ctx());
  }
  return (Array.isArray(data) ? data : []).filter((r) => r.verbs?.includes("list"))
    .sort((a, b) => (a.kind ?? "").localeCompare(b.kind ?? "") || (a.group ?? "").localeCompare(b.group ?? ""))
    .map((r) => ({
      label: r.kind, value: r,
      hint: [`${r.group || "core"}/${r.version}`, r.short_names?.length ? r.short_names.join(", ") : null, r.namespaced ? null : "cluster"].filter(Boolean).join(" · "),
      words: [r.kind, r.plural, ...(r.short_names ?? []), r.group].join(" ").toLowerCase(),
      exact: [r.kind.toLowerCase(), r.plural, ...(r.short_names ?? [])],
    }));
}

/** A namespace typed in the field, offered as a row when it is a valid DNS label (else null). */
export function typedNs(filter) {
  const f = String(filter ?? "").trim();
  if (f.length > 63 || !/^[a-z0-9]([-a-z0-9]*[a-z0-9])?$/.test(f)) return null;
  return { label: f, value: f, hint: "typed namespace", words: f };
}

async function load(kind) {
  const c = ctx();
  if (kind === "ctx") return get("/v1/clusters", 8000);
  if (kind === "url") return { ok: true, data: found };
  if (!c) return { ok: false, message: "No context selected", raw: null };
  if (kind === "res") return call("GET", `/v1/resources?ctx=${encodeURIComponent(c)}`);
  const r = await call("GET", kind === "term" ? `/v1/table?${new URLSearchParams({ ctx: c, res: "v1/pods", ns: ns(), limit: "500" })}` : `/v1/table?ctx=${encodeURIComponent(c)}&res=v1/namespaces&limit=500`);
  if (r.ok && r.data?.error) return { ok: false, message: r.data.error.message, raw: r.data.error.raw ?? null };
  return r;
}

/** itemsOf's rows as entries of ⌘K. */
const ENTRY = {
  res: (i) => ({ id: `res:${i.value.id}`, group: "res", icon: iconOfRes(i.value.id), ctx: ctx(), go: { do: "res", ref: { id: i.value.id, kind: i.value.kind, namespaced: Boolean(i.value.namespaced) } } }),
  ctx: (i) => ({ id: `ctx:${i.value}`, group: "ctx", icon: "cluster", current: i.value === ctx(), go: { do: "ctx", ctx: i.value } }),
  url: (i) => ({ id: `url:${i.value}`, group: "url", icon: "ext", go: { do: "url", url: i.value } }),
  ns: (i) => ({ id: `ns:${i.value}`, group: "ns", icon: "namespace", ctx: ctx(), current: i.value === ns(), go: { do: "ns", ns: i.value } }),
};
export const entriesOf = (kind, items) => items.map((i) => ({ label: i.label, hint: i.hint, words: i.words, exact: i.exact, tone: i.tone, ...ENTRY[kind](i) }));

export function init(self, cx) {
  self.kind = props()?.kind ?? "res";
  self.items = null; self.error = null; self.filter = ""; self.at = null; self.on = null; self.note = null; self.said = null; self.moved = false; self.running = false; self.width = 1040;
  self.scroll = ScrollHandle.new();
  self.input = InputState.new({ placeholder: HINT[self.kind] ?? "" });
  self.input.on("change", (_e, cx) => { typed(self, self.input.value(), cx); cx.notify(); });
  self.input.on("submit", (_e, cx) => enter(self, cx));
  self.input.focus();
  if (self.kind === "res") {
    cx.bind_keys?.([{ keystroke: "tab", action: "kommand_complete", context: `${FIELD} > Input` }]); // the field keeps Tab for itself otherwise
    startAll(self, cx);
  }
  if (self.kind === "term") for (const c of candidates("term")) send(c, { ask: (h) => { self.here = h; } });
  if (checking()) return;
  for (const kind of self.kind === "res" ? ["res", "ns", "ctx"] : [self.kind]) cx.spawn(async (cx) => {
    const r = await load(kind);
    if (self.seq === -1) return; // closed meanwhile
    if (self.kind !== "res") { if (r.ok) { self.items = itemsOf(kind, r.data); self.more = Math.max(0, (r.data?.total ?? 0) - (r.data?.rows?.length ?? 0)); } }
    else if (r.ok) self.lists[kind] = entriesOf(kind, itemsOf(kind, r.data));
    if (r.ok && kind === "ctx") self.clusters = r.data;
    if (self.kind === "res") understand(self, cx);
    if (!r.ok && (kind === self.kind || !self.error)) self.error = { message: r.message, raw: r.raw };
    cx.notify();
  });
}

/** What ⌘K knows at once, and the page's keys, which come a moment later. */
function startAll(self, cx) {
  const st = settings() ?? {};
  self.fixed = [...withKeys(FIXED, hostKeys() ?? []), ...aliasEntries(added().aliases), ...settingEntries(ctx()), ...themeEntries(themes(), st.dark ? st.theme_dark ?? "graphite" : st.theme_light ?? "paper")];
  // Kubernetes' own kinds are known without asking; the cluster's list takes their place
  self.lists = { res: entriesOf("res", GROUPS.flatMap((g) => g.kinds).filter((k) => k.id !== WORKLOADS.id).map((k) => ({ label: k.kind, hint: "", value: k, words: `${k.kind} ${k.id}`.toLowerCase(), exact: [k.kind.toLowerCase(), k.id.split("/").pop()] }))), ns: [], ctx: [] };
  if (!checking()) cx.spawn(async (cx) => { const r = await readTools(); if (r.ok) { self.fixed = [...self.fixed, ...toolEntries(toolsOf(r.data))]; understand(self, cx); cx.notify(); } });
  self.verbs = sentence.verbs(); self.commands = verbEntries(self.verbs);
  self.objects = []; self.seq = 0; self.page = null; self.here = null;
  for (const c of candidates()) send(c, { ask: (h, from) => { self.here = h; self.page = from; } });
  // its answer is written in another copy's turn: this one looks for it, and goes on without after a while
  const wait = (n) => cx.timer.after(20, (cx) => { if (!self.here && n) wait(n - 1); else { self.here ??= { subject: null, rows: [], on: null }; understand(self, cx); cx.notify(); } });
  wait(20);
}

/** Reads the line again: something it needed has come. */
function understand(self, cx) {
  self.said = sentence.understand(self, [...self.fixed, ...self.lists.res, ...self.lists.ns, ...self.lists.ctx], cx, (cx) => { understand(self, cx); cx.notify(); });
}

/** Another text: the best answer is chosen again, and objects are looked for once the typing rests. */
export function typed(self, text, cx) {
  self.filter = text; self.at = null; self.on = null; self.note = null; self.moved = false;
  self.scroll?.scroll_to_item?.(0);
  if (self.kind !== "res") return;
  const seq = ++self.seq;
  understand(self, cx);
  if (self.said) { self.objects = []; return; }
  const { groups, text: name } = scopeOf(text);
  if (groups || !/^[a-z0-9][-a-z0-9.]{2,}$/i.test(name) || !ctx()) { self.objects = []; return; }
  cx.timer.after(OBJECTS_MS, (cx) => { if (seq === self.seq) cx.spawn((cx) => findObjects(self, name.toLowerCase(), seq, cx)); });
}

const OBJECTS_MS = 300, OBJECTS_EACH = 5;
const FOUND_IN = [["v1/pods", "Pod"], ["apps/v1/deployments", "Deployment"], ["apps/v1/statefulsets", "StatefulSet"], ["v1/services", "Service"]].map(([id, kind]) => ({ id, kind }));
/**
 * Objects whose name holds `name`, in every namespace. kommandd filters rows it keeps in memory: the cluster is listed once per
 * kind (then followed, and forgotten after a minute without a question), never per key. One search at a time.
 */
export async function findObjects(self, name, seq, cx) {
  if (self.finding) { self.next = [name, seq]; return; }
  self.finding = true;
  const c = ctx();
  const found = await Promise.all(FOUND_IN.map(async (res) => {
    const r = await call("GET", `/v1/table?${new URLSearchParams({ ctx: c, res: res.id, filter: exactName(name).slice(1, -1), limit: "50" })}`);
    return (Array.isArray(r.data?.rows) ? r.data.rows : []).filter((x) => x.name?.includes(name)).slice(0, OBJECTS_EACH).map((x) => objectEntry(c, res, x));
  }));
  self.finding = false;
  if (seq === self.seq && c === ctx()) { self.objects = found.flat(); cx.notify(); }
  const next = self.next;
  self.next = null;
  if (next && next[1] === self.seq) await findObjects(self, ...next, cx);
}

export function close(self) {
  openId = null; // only one picker is ever open
  self.seq = -1; // no search goes on after it
  self.input?.release();
  self.scroll?.release();
  if (!self.chose) term.refocus();
}

/** The lists drawn: [{id, title, n, rows}], a title for ⌘K only. */
export function sections(self) {
  const text = self.filter.trim(), ex = text.replace(/^:/, ""), to = self.kind === "res" && Object.hasOwn(EX, ex) ? under() : null;
  // Vim's way out, before anything else
  const out = to && (ex !== "w" || to.view.save) ? [{ id: "ex", title: null, n: 1, rows: [{ id: `ex:${ex}`, label: `:${ex}`, hint: EX[ex], icon: "key", ex, to }] }] : [];
  if (self.kind === "term") return groupsOf({ open: term.sessions(), shown: term.onScreen(), here: self.here?.target ?? null, pods: self.items ?? [] }, self.filter);
  if (self.kind !== "res") {
    const list = matching(self.items ?? [], self.filter), named = self.kind === "ns" ? typedNs(self.filter) : null;
    const rows = named && !list.some((i) => i.value === named.value) ? [...list, named] : list;
    return rows.length ? [{ id: self.kind, title: null, n: rows.length, rows }] : [];
  }
  if (!self.fixed || (!self.here && !text)) return out; // a moment: the page's actions must not push the rows down
  if (self.said?.verb?.special === "help") return helpSections(self.verbs);
  if (self.said) return self.said.rows.length ? [{ id: "said", title: self.said.rows.some((r) => r.runs === false) ? "Which one" : self.said.verb.word.replace(/^./, (c) => c.toUpperCase()), n: self.said.rows.length, rows: self.said.rows }] : [];
  const page = nav.current(), acts = actionEntries(self.here?.rows ?? []);
  const found = sectionsOf([...acts, ...self.commands, ...self.fixed, ...self.lists.res, ...self.objects, ...self.lists.ns, ...self.lists.ctx, ...otherKeys(acts)], self.filter, recentOf(shared("kommand.recent"), ctx(), ns(), page === "resources" ? `res:${shared("kommand.res")?.id ?? "v1/pods"}` : `view:${page}`), examples(self.verbs, self.here?.target));
  const { mark, text: name } = scopeOf(self.filter), named = mark === "@" ? typedNs(name) : null;
  if (named && !self.lists.ns.some((e) => e.go.ns === named.value)) found.push({ id: "typed", title: null, n: 1, rows: entriesOf("ns", [named]) });
  return [...out, ...found];
}
/** The rows offered, in order. */
export const shown = (self) => sections(self).flatMap((s) => s.rows);

const idOf = (item) => (item ? `${item.group ?? ""}/${item.id ?? item.value}` : null);
/** The rows, the chosen one staying chosen when others arrive above it. */
function follow(self, list = shown(self)) {
  const i = self.on === null ? -1 : list.findIndex((x) => idOf(x) === self.on);
  if (self.said?.rows.length && !self.moved) self.at = self.said.at; // a sentence says itself which object it means, or that it must be chosen
  else if (i >= 0) self.at = i;
  else if (self.moved && self.on !== null) self.at = -1; // the one chosen is gone: never its neighbour in its place
  else if (self.kind === "term") self.at ??= firstIn(list, self.filter);
  else self.at ??= firstOf(list, scopeOf(self.filter).text);
  self.at = Math.min(self.at, Math.min(list.length, MAX) - 1);
  self.on = idOf(list[self.at]);
  return list;
}

const LEAVES = new Set(["alias", "view", "tab", "res", "object", "page", "incident", "question", "rights"]); // they show a page: a window over it goes
/** ↵: the row chosen, or what is still to choose. */
export function enter(self, cx) {
  const item = follow(self)[self.at];
  if (item) { choose(self, item, cx); return; }
  self.note = self.said?.note ?? (self.count ? "Choose one: ↓" : null);
  cx.notify();
}
/** The field takes `text`, as if it had been typed. */
function fill(self, text, cx) {
  self.input.set_value(text); self.input.focus?.();
  typed(self, text, cx); cx.notify();
}
/** Tab: the line completed with the row chosen, else the first. */
export function complete(self, cx) {
  const item = shown(self)[Math.max(0, self.at ?? 0)], text = item?.text ?? (item?.go?.do === "scope" ? item.go.text : null);
  if (text) fill(self, text.trim() === self.filter.trim() ? `${text.trim()} ` : text, cx);
}

/** acts.js: read first, with this window open (its work would stop with it), then opened in its place. */
function openAct(self, row, cx) {
  self.running = true; self.note = "Reading the cluster…"; cx.notify();
  const id = props()?.overlay;
  cx.spawn(async (cx) => {
    let r;
    try { r = await sentence.act(row, cx, () => closeOverlay(id)); } catch (e) { r = { ok: false, message: String(e?.message ?? e) }; }
    self.running = false; self.note = r?.ok ? null : r?.message ?? "It could not be opened";
    cx.notify();
  });
}

const SHOWS_PAGE = new Set(["events", "access", "scan"]);
export function choose(self, item, cx) {
  if (!item || self.running) return;
  if (item.why) { self.note = item.why; cx?.notify(); return; }
  if (item.runs === false || item.missing) { fill(self, `${item.text.trim()} `, cx); if (item.missing) self.note = `Missing: ${item.missing}.`; return; }
  if (item.act?.domain === "more") { openAct(self, item, cx); return; }
  if (item.act) {
    const over = under();
    self.chose = true;
    closeOverlay(props()?.overlay);
    sentence.run(item, self.clusters);
    if (SHOWS_PAGE.has(item.act.cmd) && over?.over) send(over, "q");
    return;
  }
  const go = item.go ?? { do: self.kind, ref: item.value, ctx: item.value, ns: item.value };
  if (go.do === "scope") { fill(self, go.text, cx); return; }
  const over = under(), id = props()?.overlay;
  if (item.go) setShared("kommand.recent", remember(shared("kommand.recent"), item));
  if (go.do === "theme") { // before closing: a dialog's work stops with it
    cx.spawn(async (cx) => {
      try { await applyTheme(go.name); closeOverlay(id); } catch (e) { self.note = `${go.name} can't be used: ${e.message ?? e}`; cx.notify(); }
    });
    return;
  }
  self.chose = go.do !== "ctx" && go.do !== "ns";
  closeOverlay(id);
  if (item.term) { send(bar(), { run: (cx) => term.pick(item.term, cx) }); return; } // from the top bar: this window's work stops with it
  if (item.ex) { send(item.to, item.ex); return; }
  switch (go.do) {
    case "key": send(self.page, { key: go.key, on: self.here.on }); break;
    case "alias": send(bar(), { run: (cx) => cx.spawn(() => openAlias(go.alias)) }); break;
    case "view": nav.show(go.view); break;
    case "tab": setShared("kommand.security", { tab: go.tab, ctx: ctx(), at: Date.now() }); nav.show("security"); break;
    case "tool": openTool(go.id); break;
    case "res": nav.openRes(go.ref); break;
    case "object": openIn(self, cx, go.ref); break;
    case "settings": send(bar(), { run: () => openSettings(go.on) }); break; // from the top bar: what it reads would stop with this window
    case "ctx": setCtx(go.ctx); break;
    case "ns": setNs(go.ns); break;
    case "url": send(bar(), { run: (cx) => cx.spawn(() => exec("/usr/bin/open", [go.url])) }); break; // http(s) only: logic/term.js
    case "run": run(go.command, go.args); break;
    case "page": if (go.ctx !== ctx()) setCtx(go.ctx); openIn(self, cx, go.ref); break;
    default: sentence.lead(go);
  }
  if (LEAVES.has(go.do) && over?.over) send(over, "q"); // an unsaved edit stays, and says so
}

export const writes = true;
/** The field has the letters: Vim's ctrl-n and ctrl-p move too. */
export function onKey(self, e, cx) {
  const n = self.count, k = keyOf(e);
  const by = { down: 1, "ctrl-n": 1, up: -1, "ctrl-p": -1, pagedown: 10, pageup: -10 }[k];
  if (!by || !n) return false;
  self.at ??= 0;
  self.moved = true;
  if (self.at < 0) self.at = by > 0 ? 0 : n - 1;
  else self.at = Math.abs(by) > 1 ? Math.max(0, Math.min(n - 1, self.at + by)) : (self.at + n + by) % n;
  self.on = idOf(shown(self)[self.at]); self.note = null;
  self.scroll.scroll_to_item(self.at === 0 ? 0 : self.places?.[self.at] ?? self.at); // the first brings its heading back
  cx.stop_propagation(); cx.notify();
  return true;
}

export function render(self) {
  const t = theme(), parts = sections(self), list = follow(self, parts.flatMap((s) => s.rows)), all = self.kind === "res";
  const current = self.kind === "ctx" ? ctx() : self.kind === "ns" ? ns() : null;

  const row = (item, i) => {
    const on = i === self.at, off = Boolean(item.why), here = item.current || (current !== null && item.value === current);
    return h_flex().id(`pk-${i}`).h(32).flex_none().px(10).gap(10).items_center().rounded(6).cursor_pointer()
      .when(on, (el) => el.bg(t.selected)).when(!on, (el) => el.hover((s) => s.bg(t.hover)))
      .accessibility_label(item.label)
      .on_click((_e, cx) => choose(self, item, cx))
      .child(icon(item.icon ?? (item.res ? iconOfRes(item.res) : null) ?? (self.kind === "ctx" ? "cluster" : "namespace"), on && !off ? MAUVE : t.dim))
      .child(div().id(`pk-l-${i}`).max_w(320).flex_none().truncate().tooltip([item.label, item.hint].filter(Boolean).join("\n")).text_color(off ? t.dim : item.tone ?? t.foreground).child(item.label))
      .child(div().flex_1().min_w(0).truncate().text_size(SIZE.small).text_color(t.dim).child(item.act ? item.hint : item.why ?? item.hint ?? ""))
      .when(Boolean(here), (el) => el.child(div().flex_none().text_size(SIZE.micro).text_color(MAUVE).child("current")))
      .when(Boolean(item.cap), (el) => el.child(keyCap(t, item.cap, !off)));
  };

  // headings and rows are all children of the scrolled list: the host scrolls to a child only
  const els = [];
  let i = 0;
  self.places = [];
  for (const s of parts) {
    if (s.title && i < MAX) els.push(h_flex().flex_none().h(30).px(10).gap(8).items_center().when(els.length > 0, (el) => el.mt(6).border_t_1().border_color(t.border))
      .child(heading(t, s.title, s.n > s.rows.length ? `${s.rows.length} of ${s.n}` : null))
      .when(s.id === "actions" && Boolean(self.here?.subject), (el) => el.child(div().flex_1().min_w(0).truncate().text_size(SIZE.small).text_color(t.dim).child(self.here.subject))));
    for (const item of s.rows) { if (i >= MAX) break; self.places.push(els.length); els.push(row(item, i++)); }
  }
  if (list.length > MAX) els.push(div().px(10).py(6).flex_none().text_color(t.dim).child(`and ${list.length - MAX} more: type to search`));
  self.count = i;

  const note = self.note ?? self.said?.note;
  const says = (text) => div().flex_none().px(10).py(8).text_color(t.dim).child(text);
  const waits = all ? !self.here && !self.filter.trim() : !self.items && !self.error;
  const error = self.error && v_flex().id("pk-error").flex_none().gap(4).px(20).py(10).border_b_1().border_color(t.border)
    .child(div().text_color(RED).child(self.error.message ?? "Error"))
    .when(Boolean(self.error.raw), (el) => el.child(div().text_size(SIZE.small).text_color(t.dim).max_h(60).overflow_hidden().child(self.error.raw)))
    .when(self.kind === "ns" && !list.length, (el) => el.child(div().text_color(t.dim).child("Type the namespace's name, then ↵.")));
  const hint = (glyph, what) => h_flex().gap(6).items_center().flex_none().child(keyCap(t, glyph)).child(div().text_size(SIZE.small).text_color(t.dim).child(what));

  return v_flex().id("k-picker").size_full().min_h(0).bg(t.popover).text_size(SIZE.body).text_color(t.foreground)
    .on_size_change((size, cx) => { self.width = size.width / (settings()?.zoom || 1); cx.notify(); })
    .child(h_flex().h(52).flex_none().pl(20).pr(48).gap(10).items_center().border_b_1().border_color(t.border)
      .when(all, (el) => el.key_context(FIELD).on_action("kommand_complete", (_e, cx) => complete(self, cx))) // not on the root: the frame gives it its own context
      .child(icon("search", MAUVE))
      .child(Input.new(self.input).flex_1().min_w(0).h_full().text_size(SIZE.title).text_color(t.foreground))
      .when(self.kind !== "ctx" && Boolean(ctx()), (el) => el.child(div().max_w(180).truncate().flex_none().text_size(SIZE.small).text_color(isProd(clusterOf(self.clusters)) ? PEACH : t.dim).child(ctx()))))
    .when(Boolean(error), (el) => el.child(error))
    .child(h_flex().flex_1().min_h(0).items_stretch()
      .child(v_flex().id("pk-list").flex_1().min_w(0).min_h(0).px(10).py(6).overflow_y_scrollbar().track_scroll(self.scroll)
        .children(els.length ? els : self.error && !self.said ? [] : [waits ? waitLine(t).px(10).py(8) : says(self.said?.note ?? "Nothing by that name")]))
      .when(all && self.width >= PANES, (el) => el.child(h_flex().w(Math.round(self.width * 0.45)).flex_none().min_h(0).items_stretch().border_l_1().border_color(t.border).child(pane(self, list[self.at] ?? (self.said?.verb ? verbEntry(self.said.verb) : null))))))
    .child(h_flex().h(40).flex_none().px(20).gap(16).items_center().border_t_1().border_color(t.border)
      .children(note ? [div().flex_1().min_w(0).truncate().text_size(SIZE.small).text_color(self.note || self.said?.bad ? YELLOW : t.muted).child(note)]
        : [hint("↑ ↓", "choose"), hint("↵", all ? "run" : self.kind === "term" ? "open" : "use"), ...(self.kind === "term" && self.more ? [div().text_size(SIZE.small).text_color(t.dim).child(`${self.more} more pods: ⌘K, then "shell" and a name`)] : []), ...(all ? [hint("⇥", "complete"), hint("?", "commands")] : []), div().flex_1(), ...(all ? Object.keys(SCOPES).map((m) => hint(m, SCOPE_NAMES[m])) : [])]));
}
