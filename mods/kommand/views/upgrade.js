// Update a Helm release (props {view: "upgrade", ctx, ns, name, chart, revision, strict, prod}): another chart version, other
// values, or both. As for any edit: ⌘S asks the cluster what would change (nothing does), ↵ then applies
// that: same values, same chart version, only if the release is still at the same revision and the chart still
// renders the same objects. A slow cluster is followed to the end: Esc then closes, and stops nothing. When kommandd stops answering, nobody
// knows how it ended: the release is read again before anything else can be sent.
// Values come masked; one left as it is keeps its value. Helm doesn't record where a chart came from: the
// field is filled from the user's repositories when one has it, else it must be typed.
import { div } from "gpui-kit";
import { v_flex, h_flex, EditorState, InputState, Input } from "gpui-base";
import { props, closeOverlay, notify, checking } from "herdr";
import { call, settle, change } from "../api.js";
import { diffLines } from "../logic/ops.js";
import { chartOf, newestFirst, statusOf } from "../logic/helm.js";
import { diffEls } from "./text.js";
import { READ_MS } from "./edit.js";
import { keyOf } from "../logic/keys.js";
import * as reader from "./reader.js";
import { area, scrollKey, field as textField, toTop } from "./frame.js";
import { PEACH, RED, YELLOW, SIZE, theme, mono, accented, yamlLook } from "./look.js";
import { waitPage } from "./emblem.js";
import { letter } from "./links.js";

export const upgradeSpec = (p) => ({ mod: "kommand", kind: "dialog", modal: true, width: 0.86, height: 0.86, props: { view: "upgrade", ...p } });

export function init(self, cx) {
  const p = props() ?? {}, now = chartOf(p.chart);
  self.step = "loading"; // "loading" | "edit" | "diff"
  self.strict = Boolean(p.strict); self.revision = p.revision;
  self.editor = null; self.base = ""; self.checked = null; self.lines = []; self.busy = false; self.error = null; self.note = null; self.leaving = false; self.showRaw = false; self.typed = ""; self.latest = null; self.repos = []; self.going = null; self.unknown = false; self.chartFound = ""; self.versionNow = now.version;
  self.chart = textField(self, InputState.new({ placeholder: "repo/chart, oci://… or an absolute path" }));
  self.version = textField(self, InputState.new({ placeholder: "latest", value: now.version }));
  self.input = textField(self, InputState.new({ placeholder: p.name ?? "" }));
  self.input.on("change", (_e, cx) => { self.typed = self.input.value(); cx.notify(); });
  self.input.on("submit", (_e, cx) => apply(self, cx));
  for (const f of [self.chart, self.version]) {
    f.on("change", (_e, cx) => { self.leaving = false; self.note = null; cx.notify(); });
    f.on("submit", (_e, cx) => check(self, cx));
  }
  reader.init(self, () => (self.step === "edit" ? self.editor : null), { edits: true });
  if (checking()) return;
  cx.timer.after(0, () => self.handle?.focus());
  load(self, cx);
  cx.spawn(async (cx) => {
    const repos = await call("GET", "/v1/helm/repos");
    if (repos.ok && Array.isArray(repos.data?.repos)) { self.repos = repos.data.repos; cx.notify(); }
  });
  cx.spawn(async (cx) => {
    const r = await call("GET", `/v1/helm/charts?${new URLSearchParams({ name: now.name })}`);
    const found = r.ok && Array.isArray(r.data?.charts) ? r.data.charts : [];
    if (self.closed || !found.length) return;
    // the repository that has the version in service is most likely where it came from
    const from = found.find((c) => c.version === now.version) ?? found[0];
    self.latest = found.find((c) => c.name === from.name)?.version ?? null;
    if (!self.chart.value()) { self.chartFound = from.name; self.chart.set_value(from.name); }
    cx.notify();
  });
}

export function close(self) {
  self.closed = true;
  for (const s of [self.editor, self.chart, self.version, self.input]) s?.release();
  reader.close(self);
}
function focusStep(self) {
  if (self.step === "diff" && self.strict) self.input.focus();
  else self.handle?.focus();
}
export function command(self, c) { if (c === "focus") focusStep(self); }

/** The release's values, masked, and the revision they are of (again: what was typed is dropped). */
export function load(self, cx, again = false) {
  const p = props() ?? {}, q = new URLSearchParams({ ctx: p.ctx, ns: p.ns, name: p.name });
  self.step = "loading"; self.error = null; self.note = null; self.leaving = false;
  cx.spawn(async (cx) => {
    if (again) {
      const h = await call("GET", `/v1/helm/history?${q}`);
      if (self.closed) return;
      if (!h.ok || !h.data?.revisions?.length) { self.error = { message: h.message ?? "Unexpected answer from kommandd", raw: h.raw }; cx.notify(); return; }
      self.revision = newestFirst(h.data.revisions)[0].revision;
    }
    const r = await call("GET", `/v1/helm/values?${q}&revision=${self.revision}`);
    if (self.closed) return;
    if (r.ok && typeof r.data?.text === "string") {
      self.base = r.data.text;
      self.editor?.release();
      self.typing = null; reader.forget(self);
      self.editor = textField(self, EditorState.new({ ...yamlLook(), value: self.base, soft_wrap: false }));
      self.editor.on("change", (_e, cx) => { self.leaving = false; self.note = null; cx.notify(); });
      self.step = "edit"; self.unknown = false;
      focusStep(self);
    } else self.error = { message: r.message ?? "Unexpected answer from kommandd", raw: r.raw };
    cx.notify();
  });
}

/** After an unknown end: what the release says of it. Nothing new there: the edit is kept, to check again. */
export function reread(self, cx) {
  if (self.busy) return;
  self.busy = true;
  cx.notify();
  cx.spawn(async (cx) => {
    const r = await call("GET", `/v1/helm/history?${new URLSearchParams({ ctx: p0().ctx, ns: p0().ns, name: p0().name })}`);
    if (self.closed) return;
    self.busy = false;
    const last = r.ok ? newestFirst(r.data?.revisions)[0] : null;
    if (!last) self.error = { message: `The release still can't be read: ${r.message ?? "unexpected answer from kommandd"}`, raw: r.raw, unknown: true };
    else if (last.revision === self.revision) {
      self.unknown = false; self.error = null; self.step = "edit";
      self.note = `The release is still at revision ${last.revision} (${statusOf(last.status).text}): no trace of the upgrade so far. ⌘S to check again.`;
      focusStep(self);
    } else self.error = { message: `The release moved to revision ${last.revision} (${statusOf(last.status).text}).`, raw: last.description, conflict: true, unknown: true };
    cx.notify();
  });
}

const asked = (self) => ({ chart: self.chart.value().trim(), version: self.version.value().trim(), values: self.editor.value() });
const bodyOf = (self, what, extra) => { const p = p0(); return { ctx: p.ctx, ns: p.ns, name: p.name, revision: self.revision, ...what, ...extra }; };

/** Something typed: values, chart or version. */
const dirty = (self) => self.step === "edit" && (self.editor.value() !== self.base || self.version.value().trim() !== self.versionNow || self.chart.value().trim() !== self.chartFound);

/** ⌘S: the dry run; its diff is the next step. */
export function check(self, cx) {
  if (self.step !== "edit" || self.busy) return;
  const want = asked(self);
  self.error = null; self.leaving = false; self.showRaw = false;
  if (!want.chart) { self.note = "Where does the chart come from? Helm does not record it: give repo/chart, oci://… or a path."; cx.notify(); return; }
  self.busy = true; self.note = null;
  cx.notify();
  cx.spawn(async (cx) => {
    const r = await settle(await call("POST", "/v1/helm/upgrade", bodyOf(self, want, { dry_run: true })), (m) => { self.note = m; cx.notify(); });
    if (self.closed) return;
    self.busy = false; self.note = null;
    if (r.unknown) self.error = { message: "kommandd stopped answering. This was only a dry run: nothing has changed.", raw: r.raw };
    else if (!r.ok) self.error = { message: r.message, raw: r.raw, conflict: r.status === 409 };
    else if (JSON.stringify(asked(self)) !== JSON.stringify(want)) self.note = "The request changed during the check: ⌘S again.";
    else {
      const d = r.data ?? {};
      self.checked = { ...want, version: d.version, prints: d.prints }; // the version found, not "the latest" again
      const head = { text: `Chart: ${d.from} → ${chartOf(p0().chart).name}-${d.version}`, tone: "head" };
      self.lines = [...(d.note ? [{ text: d.note, tone: "warn" }] : []), head, ...(d.values ? [{ text: "Values (a changed value has another mark)", tone: "head" }, ...diffLines(d.values)] : []),
        ...(d.objects ? diffLines(d.objects) : [{ text: d.note ? "No object changes compared with this revision." : "No object changes.", tone: null }]),
        ...(d.runs?.length ? [{ text: "Run on every upgrade, changed or not", tone: "head" }, ...d.runs.map((text) => ({ text, tone: null }))] : []),
        { text: "Not in this diff", tone: "head" }, { text: `Helm never upgrades the types (CRD) in a chart's crds/ folder${d.crds?.length ? `: here ${d.crds.join(", ")}` : ", nor those of its dependencies"}.`, tone: null }];
      toTop(self);
      self.step = "diff"; self.diffAt = Date.now(); self.typed = ""; self.input.set_value("");
      focusStep(self);
    }
    cx.notify();
  });
}
const p0 = () => props() ?? {};

export const canApply = (self, p) => self.step === "diff" && !self.busy && !self.unknown && (!self.strict || self.typed === p.name);

/** ↵ on the diff: the upgrade, with what the diff was made from. */
export function apply(self, cx) {
  const p = p0();
  if (!canApply(self, p)) return;
  self.busy = true; self.error = null; self.note = null;
  cx.notify();
  cx.spawn(async (cx) => {
    const r = await change("/v1/helm/upgrade", bodyOf(self, self.checked, { confirm: { confirmed: true, typed: self.strict ? self.typed : null } }),
      { title: `Upgrade of ${p.name}`, closed: () => self.closed, going: (m) => { self.going = m; cx.notify(); } });
    if (self.closed) return; // already said
    self.busy = false; self.going = null;
    if (r.ok) {
      notify({ level: "success", title: "Kommand", body: r.data?.message ?? `Upgrade: ${p.name}` });
      closeOverlay(p.overlay);
      return;
    }
    self.unknown = Boolean(r.unknown);
    self.error = { message: r.message, raw: r.raw, conflict: r.status === 409, unknown: self.unknown };
    if (r.status === 412 && r.data?.expect) self.strict = true;
    focusStep(self);
    cx.notify();
  });
}

/** Esc: diff → editor; editor → closes, asking once more when something was typed. */
export function back(self, cx) {
  if (self.step === "diff" && !self.going && !self.unknown) {
    if (self.busy) return; // the change is on its way: its answer decides
    self.step = "edit"; self.error = null; self.note = null;
    focusStep(self);
  } else if (!self.leaving && dirty(self)) self.leaving = true;
  else closeOverlay(p0().overlay);
  cx.notify();
}

export function onKey(self, e, cx) {
  const k = keyOf(e);
  if (e.key === "enter" && self.step === "diff") {
    if (!e.is_held && Date.now() - self.diffAt >= READ_MS) apply(self, cx); // not a ↵ meant for the editor
  } else if (self.typing) return false;
  else if (reader.onKey(self, e, cx)) { // moves, search
  } else if (k === "escape") back(self, cx);
  else if (k === "i") self.step === "edit" ? reader.type(self) : focusStep(self);
  else if (self.step !== "diff" || !scrollKey(self, k, cx)) return false;
  cx.stop_propagation(); cx.notify();
  return true;
}
export const reading = true; // out of the fields
export const keys = (self) => (self.step === "diff" ? [{ glyph: "↵", label: "upgrade" }, self.strict && { glyph: "i", label: "back to the field" }].filter(Boolean)
  : [{ glyph: "i", label: "type the values (Esc leaves the field)" }, { glyph: ":w", label: "check and show the diff (or ⌘S)" }, ...reader.keys(self)]);

/** `:w` and ⌘S. */
export function save(self, cx) {
  if (self.step === "diff") { self.note = self.busy ? null : "Nothing has changed yet: ↵ applies this diff."; cx.notify(); } else check(self, cx);
}
/** q, ✕, ⌘W, `:q`; an edit is dropped only by `:q!`. */
export function quit(self, cx, force) {
  if (self.step === "diff" && self.busy) { if (!self.unknown) notify({ level: "info", title: "Kommand", body: "The upgrade was sent and goes on: its result will show here." }); }
  else if (!force && self.step === "diff" && !self.unknown) { back(self, cx); return true; }
  else if (!force && dirty(self)) {
    self.note = "Edit not applied: :w checks it, :q! drops it.";
    cx.notify();
    return true;
  }
  return false; // the frame closes
}

export function render(self) {
  const t = theme(), p = p0(), diff = self.step === "diff";
  const button = (id, text, on, onClick, primary = false) => h_flex().id(id).h(32).px(14).items_center().rounded(6).flex_none().font_semibold()
    .when(primary && on, (el) => accented(el)).when(primary && !on, (el) => el.bg(t.raised).text_color(t.dim))
    .when(!primary, (el) => el.border_1().border_color(t.border).hover((s) => s.bg(t.hover)))
    .when(on, (el) => el.cursor_pointer().on_click(onClick)).child(text);
  const field = (state, w) => h_flex().h(32).px(10).items_center().rounded(6).border_1().border_color(t.input).bg(t.background).when(Boolean(w), (el) => el.w(w).flex_none()).when(!w, (el) => el.flex_1())
    .child(Input.new(state).flex_1().h_full().text_color(t.foreground));
  const hint = self.going ? `${self.going} Esc closes without stopping anything.` : self.leaving ? "Edit not applied: Esc again to drop it."
    : self.unknown ? "Outcome unknown: read the release again before retrying."
    : self.note ?? (diff && self.busy ? "Upgrade sent…" : diff ? "Nothing has changed yet: this is what Helm will change." : "Values hidden: left as they are, they don't change. :w or ⌘S shows the diff.");
  return v_flex().id("k-upgrade").size_full().bg(t.popover).text_size(SIZE.body).text_color(t.foreground)
    .child(h_flex().h(52).flex_none().pl(20).pr(48).gap(10).items_center().border_b_1().border_color(t.border)
      .child(div().text_size(SIZE.title).font_semibold().min_w(0).truncate().child(`Upgrade ${p.name ?? ""}`))
      .child(div().min_w(0).truncate().text_color(t.dim).child(p.ns ?? ""))
      .child(div().flex_none().text_color(p.prod ? PEACH : t.muted).child(p.prod ? `${p.ctx} · prod` : p.ctx ?? "")))
    .when(!diff, (el) => el.child(h_flex().flex_none().px(20).py(10).gap(10).items_center().border_b_1().border_color(t.border)
      .child(div().flex_none().text_color(t.muted).child("Chart")).child(field(self.chart))
      .child(div().flex_none().text_color(t.muted).child("Version")).child(field(self.version, 130))
      .when(Boolean(self.latest), (el) => el.child(div().flex_none().text_size(SIZE.small).text_color(t.dim).child(`latest known: ${self.latest}`)))
      .child(div().id("up-repos").flex_none().text_size(SIZE.small).text_color(t.dim).tooltip(self.repos.map((x) => `${x.name}: ${x.url}`).join("\n") || "helm repo add <name> <url>, in a terminal")
        .child(self.repos.length ? `${self.repos.length} ${self.repos.length === 1 ? "repository" : "repositories"}` : "no repository"))))
    .child(diff ? area(self, "up-diff", v_flex().px(20).py(14).font_family(mono()).line_height(1.5).children(diffEls(t, self.lines)))
      : self.step === "edit" ? reader.render(self, t, self.editor)
        : div().flex_1().min_h(0).when(!self.error, (el) => el.child(waitPage(t))))
    .when(Boolean(self.error), (el) => el.child(v_flex().id("up-error").flex_none().max_h(180).px(20).py(10).gap(4).border_t_1().border_color(t.border).overflow_y_scrollbar()
      .child(div().text_color(self.error.unknown ? YELLOW : RED).child(self.error.message))
      .when(Boolean(self.error.raw), (x) => x.child(div().text_size(SIZE.small).text_color(t.muted).child(self.error.raw)))))
    .when(diff && self.strict, (el) => el.child(h_flex().flex_none().px(20).py(10).gap(10).items_center().border_t_1().border_color(t.border)
      .child(div().flex_none().text_color(t.muted).child(`Type "${p.name}" to confirm:`)).child(field(self.input))))
    .child(h_flex().h(54).flex_none().px(20).gap(10).items_center().border_t_1().border_color(t.border)
      .child(div().flex_1().min_w(0).truncate().text_size(SIZE.small).text_color(self.leaving || self.note || self.going ? YELLOW : t.dim).child(hint))
      .when(Boolean(self.error) && (self.error.conflict || self.step === "loading"), (el) => el.child(letter(button("up-reload", self.step === "loading" ? "Retry" : "Reload (drops the edit)", true, (_e, cx) => load(self, cx, true)), (cx) => load(self, cx, true))))
      .when(self.unknown && diff && !self.error?.conflict, (el) => el.child(letter(button("up-reread", "Read the release again", !self.busy, (_e, cx) => reread(self, cx)), (cx) => { if (!self.busy) reread(self, cx); })))
      .child(button("up-back", diff && !self.going && !self.unknown ? "Back · q" : self.typing ? "Close" : "Close · q", !(diff && self.busy && !self.going), (_e, cx) => back(self, cx)))
      .when(diff, (el) => el.child(button("up-apply", self.busy && !self.unknown ? "Upgrading…" : "Upgrade · ↵", canApply(self, p), (_e, cx) => apply(self, cx), true)))
      .when(self.step === "edit", (el) => el.child(button("up-check", self.busy ? "Checking…" : "Show the diff · ⌘S", !self.busy, (_e, cx) => check(self, cx), true))));
}
