// Helm: the releases of the context and namespace (those in trouble first) and, on the right, the
// selected one's revisions. ↑↓ choose, → its revisions, ← or Esc back. On a release or on one of its
// revisions: ↵ manifest, ctrl-v values (masked; x shows them there), = what changed between that revision and the
// current one (the last in service when the current one failed), u back to it; on the release: e another chart version or other values, ctrl-d uninstall.
// The list is read by helm itself (kommandd runs it), slower than the API (12 s on a remote cluster): every 2 min, after a change, on ctrl-g, and every 10 s while a change is going on.
import { stamp } from "../logic/text.js";
import { div } from "gpui-kit";
import { v_flex, h_flex, ScrollHandle } from "gpui-base";
import { shared, openOverlay, checking } from "herdr";
import { call, get, poll, ctx, ns, clusterOf, isProd, isReadOnly, isStrict } from "../api.js";
import { keyOf } from "../logic/keys.js";
import { moveTo } from "../logic/vim.js";
import { helmAction, HELM_HINTS, statusOf, sortReleases, newestFirst, releaseId } from "../logic/helm.js";
import { RED, YELLOW, SIZE, keyCap, theme, TONE } from "./look.js";
import { waitPage, waitLine } from "./emblem.js";
import { confirmSpec } from "./confirm.js";
import { textSpec } from "./text.js";
import { upgradeSpec } from "./upgrade.js";
import { say } from "./resources.js";
import * as nav from "./nav.js";
import { split, hintEl } from "./split.js";

const PENDING_MS = 10000;
const place = () => JSON.stringify([ctx(), ns()]);

export function init(self, cx) {
  self.sel = null; self.inside = false; self.revAt = 0; self.hist = null; self.showRaw = false; self.flash = null; self.closed = false;
  self.scroll = ScrollHandle.new(); self.revScroll = ScrollHandle.new();
  self.changedAt = shared("kommand.helm");
  self.poller = poll(self, cx, 120000, () => (ctx() ? call("GET", `/v1/helm/releases?${new URLSearchParams({ ctx: ctx(), ns: ns() })}`) : Promise.resolve({ ok: true, data: null })),
    { key: place, isVisible: () => nav.onScreen("helm") });
  self.policy = {}; // its own pace: what the keys may do
  poll(self.policy, cx, 8000, () => get("/v1/clusters", 8000), { isVisible: () => nav.onScreen("helm") });
  if (checking()) return;
  cx.timer.after(0, () => self.handle?.focus());
  cx.timer.every(300, (cx) => tick(self, cx));
}

export function close(self) { self.closed = true; self.scroll?.release(); self.revScroll?.release(); }

export const releasesOf = (self) => (self.error ? [] : sortReleases(self.data?.releases));
/** The release picked, or the first; another context's is never kept. */
export function selected(self, list = releasesOf(self)) {
  return list.find((r) => releaseId(r) === self.sel) ?? list[0] ?? null;
}
const histKey = (r) => (r ? JSON.stringify([ctx(), releaseId(r), r.revision, r.status]) : null);
/** The selected release's revisions, newest first; null until read. */
export const revisionsOf = (self, rel) => (rel && self.hist?.key === histKey(rel) ? self.hist.rows : null);

/** Reads the history of the release the cursor rests on, and the list again after a change. */
export function tick(self, cx, isShown = () => nav.onScreen("helm")) {
  if (self.closed || !isShown()) return;
  if (shared("kommand.helm") !== self.changedAt) { self.changedAt = shared("kommand.helm"); self.poller?.refresh(); }
  if (self.data?.releases?.some((r) => statusOf(r.status).tone === "warn") && Date.now() - (self.pendingAt ?? 0) > PENDING_MS) { self.pendingAt = Date.now(); self.poller?.refresh(); }
  const rel = selected(self), k = histKey(rel);
  if (k !== self.resting) { self.resting = k; return; } // still moving: helm takes a second per release
  if (!k || self.hist?.key === k) return;
  const mine = self.hist = { key: k, rows: null, error: null };
  cx.spawn(async (cx) => {
    const r = await call("GET", `/v1/helm/history?${new URLSearchParams({ ctx: ctx(), ns: rel.namespace, name: rel.name })}`);
    if (self.closed || self.hist !== mine) return;
    if (r.ok && Array.isArray(r.data?.revisions)) mine.rows = newestFirst(r.data.revisions);
    else mine.error = r.message ?? "Unexpected answer from kommandd";
    cx.notify();
  });
}

const cluster = (self) => clusterOf(self.policy?.data);

export function perform(self, a, rel) {
  const c = cluster(self), prod = isProd(c);
  const query = { ns: rel.namespace, name: rel.name };
  const text = (title, path, more) => openOverlay(textSpec({ ctx: ctx(), prod, title: `${title} · ${rel.name}`, path, ...more }));
  // null: the policy is not known yet → strict, the safe side
  const ask = (action, more) => openOverlay(confirmSpec({ action, ctx: ctx(), kind: "release", ns: rel.namespace, name: rel.name, strict: !c || isStrict(c), prod, ...more }));
  switch (a.cmd) {
    case "manifest": text(`Manifest, revision ${a.revision}`, "/v1/helm/manifest", { query: { ...query, revision: a.revision } }); break;
    case "values": text(`Values, revision ${a.revision}`, "/v1/helm/values", { query: { ...query, revision: a.revision }, reveal: true, empty: "No values given: the chart's defaults." }); break;
    case "diff": text(`From revision ${a.revision} to ${a.to}`, "/v1/helm/diff", { query: { ...query, revision: a.revision, to: a.to }, diff: true, empty: "The objects and the hooks are the same." }); break;
    case "rollback": ask("rollback", { revision: a.revision, current: Number(rel.revision), what: `${a.failed ? `Applies revision ${a.revision}, which was never live: it had failed` : `Makes revision ${a.revision} live again`} (current: ${rel.revision}). ${rel.status === "deployed" ? "\"=\" shows what changes."
      : "The current revision is not live, but may have been partly applied: what will change is not known exactly."}` }); break;
    case "uninstall": ask("uninstall", { current: Number(rel.revision) }); break;
    case "upgrade": openOverlay(upgradeSpec({ ctx: ctx(), ns: rel.namespace, name: rel.name, chart: rel.chart, revision: Number(rel.revision), strict: !c || isStrict(c), prod })); break;
  }
}

export function onKey(self, e, cx) {
  const k = keyOf(e), list = releasesOf(self), rel = selected(self, list), revs = revisionsOf(self, rel);
  const inside = self.inside && Boolean(revs?.length);
  const n = inside ? revs.length : list.length, at = inside ? self.revAt : list.indexOf(rel);
  const to = moveTo(k, at, n);
  if (to !== undefined) {
    if (!n) return false;
    if (inside) self.revAt = to;
    else { self.sel = releaseId(list[to]); self.revAt = 0; }
    (inside ? self.revScroll : self.scroll)?.scroll_to_item(to);
  } else if (!inside && (k === "right" || k === "h")) {
    if (revs?.length) { self.inside = true; self.revAt = 0; self.revScroll?.scroll_to_item(0); }
  } else if (inside && (k === "left" || k === "escape")) self.inside = false;
  else if (k === "r" && self.error?.raw) self.showRaw = !self.showRaw;
  else if (k === "ctrl-g") { self.poller.refresh(); say(self, cx, "Reading again…"); }
  else {
    const a = actionOf(self, k, rel, revs);
    if (!a) return false;
    if (a.disabled) say(self, cx, a.disabled);
    else perform(self, a, rel);
  }
  cx.stop_propagation();
  cx.notify();
  return true;
}

const actionOf = (self, key, rel, revs) => helmAction(key, { rel, rev: self.inside ? revs?.[self.revAt] ?? null : null, revs, readOnly: isReadOnly(cluster(self)), ctx: ctx() });

// ---- drawing -----------------------------------------------------------------------------------

/** The title line of a screen: its name and what it counts. The context and the namespace are in the top bar, always in sight. */
export const screenHead = (t, title, right) => h_flex().h(48).flex_none().px(20).gap(12).items_center().border_b_1().border_color(t.border)
  .child(div().text_size(SIZE.head).font_semibold().child(title)).child(div().flex_1().min_w(0).truncate().text_color(t.muted).child(right));

/** An error in plain words, its raw text under `r`. */
export const errorEl = (self, t, e) => v_flex().p(20).gap(8)
  .child(h_flex().gap(8).items_center().text_color(RED).child("●").child(div().child(e.message)))
  .when(Boolean(e.raw), (el) => el.child(h_flex().gap(6).items_center().text_size(SIZE.small).text_color(t.dim).child(keyCap(t, "r")).child(self.showRaw ? "hide details" : "show details")))
  .when(Boolean(e.raw) && self.showRaw, (el) => el.child(div().text_size(SIZE.small).text_color(t.muted).child(e.raw)));

/** The key hints, with the last message above them. */
export function screenFoot(self, t, hints) {
  const f = self.flash;
  return v_flex().flex_none().border_t_1().border_color(t.border)
    .when(Boolean(f), (el) => el.child(div().id("sc-flash").px(20).pt(6).truncate().text_size(SIZE.small).text_color(f.tone === "bad" ? RED : YELLOW).when(Boolean(f.raw), (x) => x.tooltip(f.raw)).child(f.text)))
    .child(h_flex().h(38).px(20).gap(16).items_center().text_size(SIZE.small).overflow_hidden()
      .children(hints.map((h) => h_flex().id(`sc-hint-${h.key}`).gap(5).items_center().flex_none()
        .when(Boolean(h.disabled), (el) => el.tooltip(h.disabled))
        .child(keyCap(t, h.glyph, !h.disabled)).child(div().text_color(h.disabled ? t.dim : t.muted).child(h.label))))
      .children(hintEl(self, t)));
}

/** How many releases, and how many of them aren't well. */
const countText = (rels) => {
  const n = (tone) => rels.filter((r) => statusOf(r.status).tone === tone).length, bad = n("bad"), warn = n("warn");
  return [rels.length && `${rels.length} release${rels.length === 1 ? "" : "s"}`, bad && `${bad} failed`, warn && `${warn} in progress`].filter(Boolean).join(", ");
};

function list(self, t, rels, rel) {
  return v_flex().id("he-list").size_full().p(8).gap(2).overflow_y_scrollbar().track_scroll(self.scroll).children(rels.map((r, i) => {
    const on = r === rel, st = statusOf(r.status);
    return h_flex().id(`he-${i}`).h(34).flex_none().px(12).gap(12).items_center().rounded(6).cursor_pointer()
      .when(on, (el) => el.bg(t.selected)).when(!on, (el) => el.hover((s) => s.bg(t.hover)))
      .on_click((_e, cx) => { self.sel = releaseId(r); self.inside = false; self.revAt = 0; self.handle?.focus(); cx.notify(); })
      .child(div().w(10).flex_none().text_color(TONE[st.tone] ?? t.dim).child("●"))
      .child(div().flex_1().min_w(110).truncate().tooltip(r.name).when(on, (el) => el.font_semibold()).child(r.name))
      .child(div().w(130).min_w(0).truncate().text_size(SIZE.small).text_color(t.dim).child(r.namespace))
      .child(div().w(210).min_w(0).truncate().text_size(SIZE.small).text_color(t.muted).tooltip(r.app_version ? `Application ${r.app_version}` : r.chart).child(r.chart))
      .child(div().w(130).min_w(76).truncate().text_size(SIZE.small).text_color(TONE[st.tone === "ok" ? "" : st.tone] ?? t.dim).child(`${st.text}, rev. ${r.revision}`));
  }));
}

function history(self, t, rel, revs) {
  const row = (r, i) => {
    const on = self.inside && i === self.revAt, st = statusOf(r.status);
    return h_flex().id(`he-rev-${r.revision}`).min_h(34).flex_none().px(12).gap(10).items_center().rounded(6).cursor_pointer()
      .when(on, (el) => el.bg(t.selected)).when(!on, (el) => el.hover((s) => s.bg(t.hover)))
      .on_click((_e, cx) => { self.inside = true; self.revAt = i; self.handle?.focus(); cx.notify(); })
      .child(div().w(34).flex_none().font_semibold().child(String(r.revision)))
      .child(div().w(110).flex_none().truncate().text_size(SIZE.small).text_color(TONE[st.tone] ?? t.dim).child(st.text))
      .child(div().w(120).flex_none().truncate().text_size(SIZE.small).text_color(t.muted).child(r.updated ? stamp(r.updated) : ""))
      .child(div().flex_1().min_w(0).truncate().text_size(SIZE.small).text_color(t.dim).tooltip(r.description ?? "").child([r.description, r.chart].filter(Boolean).join(" · ")));
  };
  return v_flex().size_full()
    .child(div().flex_none().px(20).pt(16).pb(10).text_size(SIZE.title).font_semibold().truncate().child(rel ? `Revisions of ${rel.name}` : ""))
    .child(v_flex().id("he-revs").flex_1().min_h(0).px(8).gap(2).overflow_y_scrollbar().track_scroll(self.revScroll)
      .children(revs ? revs.map(row) : [self.hist?.error ? div().p(8).text_color(RED).child(self.hist.error) : waitLine(t).p(8)]));
}

function hintsOf(self) {
  const rel = selected(self), revs = revisionsOf(self, rel);
  return [self.inside ? { key: "left", glyph: "←", label: "back" } : { key: "right", glyph: "→", label: "its revisions" },
    ...HELM_HINTS.map((h) => ({ ...h, disabled: actionOf(self, h.key, rel, revs)?.disabled })), { key: "ctrl-g", glyph: "ctrl-g", label: "refresh" }];
}
/** What `space` enlarges. */
export const sections = (self) => (releasesOf(self).length ? [["revisions", "Revisions"], ["list", "Releases"]] : []);
/** What the keys act on, for ⌘K. */
export function subject(self) {
  const rel = selected(self), rev = self.inside && revisionsOf(self, rel)?.[self.revAt];
  return rel && { ctx: ctx(), kind: "Release", ns: rel.namespace, name: rel.name, release: rel, more: rev ? `, revision ${rev.revision}` : "" };
}
export const keys = (self) => hintsOf(self).map((h) => ({ ...h, why: h.disabled }));

export function render(self) {
  const t = theme(), rels = releasesOf(self), rel = selected(self, rels), revs = revisionsOf(self, rel);
  if (!revs?.length) self.inside = false;
  const body = !ctx() ? div().p(20).text_color(t.dim).child("No context selected: choose a cluster on the left.")
    : self.error ? errorEl(self, t, self.error)
      : !self.data ? waitPage(t, "helm is reading the releases… On a large or distant cluster this can take a minute.")
        : !rels.length ? div().p(20).text_color(t.dim).child(`No Helm release${ns() ? ` in ${ns()}` : ""}. An app deployed by Argo CD creates none, even with a chart.`)
          : split(self, t, { id: "list", axis: "x", room: 1100, at: 0.56, min: [260, 260] }, { ids: ["list"], el: () => list(self, t, rels, rel) }, { ids: ["revisions"], el: () => history(self, t, rel, revs) });
  return v_flex().id("k-helm").size_full().bg(t.background).text_size(SIZE.body).text_color(t.foreground)
    .child(screenHead(t, "Helm", countText(rels)))
    .child(v_flex().flex_1().min_h(0).overflow_hidden().child(body))
    .child(screenFoot(self, t, hintsOf(self)));
}
