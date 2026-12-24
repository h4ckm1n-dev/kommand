// The one door to a change: a dialog that asks one question and names cluster, namespace and object.
// An act of logic/acts.js brings its own `words` and `send` {path, body}; `run`, when a command's window (views/run.js) follows.
// props {view: "confirm", action, ctx, res, kind, ns, name, strict, prod, replicas?, value? (what its field starts with), current? (a release's revision, sent back to prove it hasn't moved), what? (one more line that says exactly what)}, action one of
// WORDS. A scale asks for the replicas, a port-forward for its ports (both checked before the button is on).
// A change to an object Argo CD manages says so first (/v1/managed): Argo may revert it. Not a restart: git
// says nothing of it. On a whole application (kind "Application", `app` its id): app-restart, app-sync, whose
// `lines` say what is touched and `workloads` what kommandd checks against its own list.
// - normal: ↵ or the button sends; Esc or q cancels (in a field, Esc leaves it first; i goes back in);
// Closed once sent, the request goes on: what it gave is told by a notification;
// - strict (prod, or the cluster's confirm = strict): the button stays off until the object's name is
//   typed exactly; that text goes to kommandd, which checks it again (the UI is not the guard).
// The request always goes out; a refusal (403 read-only, 412 confirmation, 400) shows kommandd's message
// as it is, in place, and the dialog stays. A delete that finds the object gone (404) is not an error:
// its message shows as info, and the Resources table drops the row ("kommand.removed").
import { div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input } from "gpui-base";
import { props, closeOverlay, notify, run, setShared, checking } from "herdr";
import { call, change } from "../api.js";
import { parseReplicas, parsePorts } from "../logic/ops.js";
import { parseTaint, parseImage, taintProblem } from "../logic/nodes.js";
import { MAUVE, PEACH, RED, YELLOW, SIZE, theme, mono, accented, keyCap } from "./look.js";
import { keyOf } from "../logic/keys.js";
import * as nav from "./nav.js";
import { openRun } from "./run.js";
import { launch, refocus } from "./term.js";
import { area, scrollKey, field as textField, waitFirst } from "./frame.js";

// One size for both modes: herdr can't resize an open overlay, and a 412 can turn a normal dialog strict
// (field + error added). The middle scrolls; the name to type, an error and the buttons never clip.
export const HEIGHT = 440;
export const confirmSpec = (p) => ({
  mod: "kommand", kind: "dialog", modal: true, width: 520, height: HEIGHT,
  props: { view: "confirm", ...p },
});

const WORDS = {
  delete: { verb: "Delete", button: "Delete", sending: "Deleting…" },
  shell: { verb: "Open a shell in", button: "Open the shell", sending: "Opening…" },
  scale: { verb: "Change the replicas of", button: "Apply", sending: "Applying…" },
  restart: { verb: "Restart", button: "Restart", sending: "Restarting…", note: "Pods are replaced gradually." },
  undo: { verb: "Undo the last rollout of", button: "Roll back", sending: "Rolling back…", note: "Goes back to the previous revision (h shows the history)." },
  "app-restart": { verb: "Restart all of ", button: "Restart all", sending: "Restarting…", note: "Restarts:" },
  "app-sync": { verb: "Sync ", button: "Sync", sending: "Requesting…", note: "Argo CD applies the current state of git, including commits made since its last comparison." },
  rollback: { verb: "Roll back", button: "Roll back", sending: "Rolling back…", path: "/v1/helm/rollback" },
  uninstall: { verb: "Uninstall", button: "Uninstall", sending: "Uninstalling…", path: "/v1/helm/uninstall", note: "Its objects are deleted, and its history with them: no rollback is possible." },
  refresh: { verb: "Re-read the repository for", button: "Refresh", sending: "Requesting…", path: "/v1/argo/refresh", note: "Argo CD compares with the repository again. With automatic sync, it deploys what has changed." },
  renew: { verb: "Renew", button: "Renew", sending: "Requesting…", path: "/v1/certs/renew", note: "cert-manager requests a new certificate from the authority, which limits how many it issues (Let's Encrypt: 5 identical ones a week)." },
  custom: { verb: "Run on", button: "Run", sending: "Opening…", path: "/v1/actions/custom" },
  forward: { verb: "Forward a port to", button: "Forward", sending: "Opening…" },
  cordon: { verb: "Cordon", button: "Cordon", sending: "Cordoning…", note: "Its pods keep running; no new pod is placed on it." },
  uncordon: { verb: "Uncordon", button: "Uncordon", sending: "Uncordoning…", note: "Pending pods can be placed on it." },
  taint: { verb: "Change the taints of", button: "Apply", sending: "Applying…" },
  debug: { verb: "Debug", button: "Open", sending: "Opening…" },
};
const wordsOf = (p) => p?.words ?? WORDS[p?.action] ?? WORDS.delete;
const OPENS = new Set(["debug", "custom"]); // answered by a terminal's command
const DEBUG_NOTE = {
  Node: "A privileged pod is created on the node, in this namespace, and deleted when you leave the terminal.",
  Pod: "A temporary container is added to the pod and sees its processes. It stops with the terminal, after 4 h at the latest, and stays listed in the pod until the pod ends.",
};
const CHANGES = new Set(["delete", "scale", "undo"]); // what Argo CD may revert

/** The extra field an action asks for: {label, placeholder, parse (null = refused), hint, problem (why refused)}. */
const FIELDS = {
  scale: (p) => ({ label: `Replicas (0 to 1000)${p.replicas == null ? "" : `, currently ${p.replicas}`}:`, placeholder: "number of replicas", parse: parseReplicas,
    hint: (v) => (v === 0 ? "0 stops all the pods." : "") }),
  taint: () => ({ label: "key=value:NoSchedule to add, key:NoSchedule- to remove:", placeholder: "dedicated=gpu:NoSchedule", parse: parseTaint, hint: () => "", problem: taintProblem }),
  debug: () => ({ label: "Image (empty: busybox:1.36):", placeholder: "busybox:1.36", parse: parseImage, hint: () => "" }),
  forward: () => ({ label: "Remote port, or local:remote (empty: the first declared port); an address before, to listen on it:", placeholder: "8080, 9000:8080 or 0.0.0.0:9000:8080", parse: parsePorts,
    hint: (v) => (v.address && !v.address.startsWith("127.") ? "Anyone who reaches this Mac on that address reaches the port." : "") }),
};

/** Where several objects are: their namespace, or how many. */
const placeOf = (p) => {
  const all = [...new Set((p.many ? p.send?.body?.items ?? [] : []).map((i) => i.ns).filter(Boolean))];
  return p.place || p.ns || (all.length > 1 ? `${all.length} namespaces` : all[0]) || "— (cluster resource)";
};

/** The request this dialog sends, for its action and what was typed. */
export function requestOf(p, typed, value = null, how = null) {
  const confirm = { confirmed: true, typed: p.strict ? typed : null };
  if (p.send) return [p.send.path, { ctx: p.ctx, ns: p.ns ?? "", name: p.name, ...p.send.body, ...(p.many && p.action === "scale" && { replicas: value }), ...how, confirm }];
  if (p.action === "shell") return ["/v1/shell/pod", { ctx: p.ctx, ns: p.ns ?? "", name: p.name, uid: p.shell?.uid, container: p.shell?.container, ...(p.shell?.attach && { attach: true }), ink: PEACH, confirm }];
  if (p.action === "debug") return ["/v1/actions/debug", { ctx: p.ctx, ns: p.ns ?? "", name: p.name, kind: p.kind.toLowerCase(), image: value ?? "", confirm }];
  if (p.action === "forward") return ["/v1/forwards", { ctx: p.ctx, ns: p.ns ?? "", kind: p.kind.toLowerCase(), name: p.name, ...value, confirm }];
  if (p.app) return [`/v1/actions/${p.action}`, { ctx: p.ctx, app: p.app, ...(p.workloads && { workloads: p.workloads }), confirm }];
  const body = { ctx: p.ctx, res: p.res, ns: p.ns ?? "", name: p.name, confirm };
  if (p.action === "custom") return [WORDS.custom.path, { ...body, action: p.custom, ...p.more }];
  if (WORDS[p.action]?.path) return [WORDS[p.action].path, p.action === "rollback" ? { ...body, revision: p.revision, current: p.current } : p.action === "uninstall" ? { ...body, current: p.current } : body];
  return [`/v1/actions/${p.action}`, p.action === "scale" ? { ...body, replicas: value } : p.action === "taint" ? { ...body, taint: value } : { ...body, ...(p.action === "delete" && p.uid && { uid: p.uid }), ...how }];
}

/** What a delete does to what the object made: kommandd's word, then ours. */
export const AFTER = [["background", "What it made: deleted after it"], ["foreground", "What it made: deleted first, then the object"], ["orphan", "What it made: kept, with no owner"]];
/** The delete's options, sent only when they aren't the usual ones. */
export const howOf = (self, p) => (p.action !== "delete" || p.app ? null : { ...(self.after && { propagation: AFTER[self.after][0] }), ...(self.force && { force: true }) });

/** What the extra field says, parsed; null when it is not valid (or there is no field). */
const valueOf = (self, p) => FIELDS[p.action]?.(p).parse(self.extra) ?? null;

/** Whether the button is on: not sending, a valid field if there is one, and in strict mode the exact name typed. */
export const canSend = (self, p) => !self.sending && !self.unknown && !self.reading && (!FIELDS[p.action] || valueOf(self, p) !== null) && (!self.strict || self.typed === p.name);

export function init(self, cx) {
  const p = props() ?? {};
  self.strict = Boolean(p.strict);
  self.typed = ""; self.extra = p.value == null ? "" : String(p.value); self.sending = false; self.error = null; self.warning = null; self.argo = null; self.info = null; self.field = null; self.reading = false; self.lines = []; self.going = null; self.unknown = false; self.closed = false;
  self.after = 0; self.force = false;
  self.input = textField(self, InputState.new({ placeholder: p.name ?? "" }));
  self.input.on("change", (_e, cx) => { self.typed = self.input.value(); cx.notify(); });
  self.input.on("submit", (_e, cx) => send(self, cx));
  if (FIELDS[p.action]) {
    self.field = textField(self, InputState.new({ placeholder: FIELDS[p.action](p).placeholder, value: self.extra }));
    self.field.on("change", (_e, cx) => { self.extra = self.field.value(); cx.notify(); });
    self.field.on("submit", (_e, cx) => {
      if (self.strict && self.typed !== p.name) self.input.focus(); // then the name
      else send(self, cx);
    });
  }
  if (checking()) return;
  cx.timer.after(0, () => (self.field && !(self.strict && self.extra) ? self.field.focus() : self.strict ? self.input.focus() : self.handle?.focus()));
  if (p.action === "taint") {
    cx.spawn(async (cx) => {
      const r = await call("GET", `/v1/nodes/taints?${new URLSearchParams({ ctx: p.ctx ?? "", name: p.name ?? "" })}`);
      self.info = !r.ok ? `Current taints could not be read: ${r.message}` : r.data?.taints?.length ? `Current taints: ${r.data.taints.join("  ")}` : "No taint currently.";
      cx.notify();
    });
  }
  if (p.action === "uninstall") { // what stays and what goes with it: read before it can be confirmed
    self.reading = true;
    self.lines = [{ text: "Reading what will remain…", tone: null }];
    cx.spawn(async (cx) => {
      const r = await call("GET", `/v1/helm/leftovers?${new URLSearchParams({ ctx: p.ctx ?? "", ns: p.ns ?? "", name: p.name ?? "", revision: p.current ?? 0 })}`);
      self.reading = false;
      self.lines = r.ok
        ? [...(r.data?.takes ?? []).map((text) => ({ text, tone: "bad" })), { text: "Will remain on the cluster:", tone: null }, ...(r.data?.stays ?? []).map((x) => ({ text: `· ${x}`, tone: null }))]
        : [{ text: `Could not read what will remain, nor whether data (PVC), a namespace or types (CRD) will be deleted with everything they contain: ${r.message}`, tone: "warn" }];
      cx.notify();
    });
  }
  if (CHANGES.has(p.action) && p.many) {
    self.argo = "Argo CD: checking…";
    cx.spawn(async (cx) => {
      const { res, items } = p.send.body;
      const all = await Promise.all(items.map((i) => call("GET", `/v1/managed?${new URLSearchParams({ ctx: p.ctx ?? "", res, ns: i.ns, name: i.name })}`)));
      const n = all.filter((r) => r.ok && r.data?.warning).length, failed = all.filter((r) => !r.ok).length;
      if (n) self.warning = `Argo CD manages ${n} of them: it may put back what git says.`;
      self.argo = failed ? `Argo CD: could not tell for ${failed} of them.` : null;
      cx.notify();
    });
  } else if (CHANGES.has(p.action)) {
    self.argo = "Argo CD: checking…";
    cx.spawn(async (cx) => { // on its own: the button never waits for it
      const q = new URLSearchParams({ ctx: p.ctx ?? "", res: p.res ?? "", ns: p.ns ?? "", name: p.name ?? "" });
      const r = await call("GET", `/v1/managed?${q}`);
      if (r.ok && r.data?.warning) self.warning = r.data.warning;
      self.argo = r.ok ? null : `Argo CD: could not tell whether it manages this object (${r.message}).`;
      cx.notify();
    });
  }
}

export function close(self) {
  const p = props() ?? {};
  if (self.sending) notify(self.helm ? { level: "info", title: "Kommand", body: "The request goes on: its result will show here." }
    : { level: "warning", title: "Kommand", body: `Closed before the answer: the request may have gone through. Check the state of ${p.kind ?? ""} ${p.name ?? ""} before trying again.` });
  self.closed = true;
  if (p.action === "shell") refocus();
  self.input?.release(); self.field?.release();
}

/** The field, if one is shown. */
function toField(self) {
  const f = self.field ?? (self.strict ? self.input : null);
  f?.focus();
  return Boolean(f);
}
/** "focus": the dialog is back on top. */
export function command(self, c) { if (c === "focus") toField(self); }

export function onKey(self, e, cx) {
  const k = keyOf(e);
  if (k === "enter") { if (!e.is_held) send(self, cx); } // not the ↵ still down from the list under it
  else if (k === "escape") return quit(self, cx);
  else if (!self.typing && !self.sending && props()?.action === "delete" && (k === "o" || k === "f")) { if (k === "o") self.after = (self.after + 1) % AFTER.length; else self.force = !self.force; cx.notify(); }
  else if (self.typing || !(k === "i" ? toField(self) : scrollKey(self, k, cx))) return false;
  cx.stop_propagation();
  return true;
}
export const keys = (self) => [{ glyph: "↵", label: wordsOf(props()).button }, (self.field || self.strict) && { glyph: "i", label: "back to the field" }, props()?.action === "delete" && { glyph: "o", label: "what happens to what it made" }, props()?.action === "delete" && { glyph: "f", label: "without waiting for it to stop" }].filter(Boolean);

/** A change under way is waited for, except a release's: the top bar follows it to its end. */
export const quit = (self, cx, force) => self.sending && !self.helm && waitFirst(self, cx, force);

/** Once sent, leaving cancels nothing. */
export const cancelWord = (self) => (self.sending || self.unknown ? "Close · q" : self.typing ? "Cancel" : "Cancel · q");

export function send(self, cx) {
  const p = props() ?? {};
  if (!canSend(self, p)) return;
  self.sending = true; self.error = null;
  const w = wordsOf(p);
  cx.notify();
  const [path, body] = requestOf({ ...p, strict: self.strict }, self.typed, valueOf(self, p), howOf(self, p));
  const helm = self.helm = path.startsWith("/v1/helm/");
  cx.spawn(async (cx) => {
    // Esc may close it meanwhile: the change goes on, and its end is a notice
    const r = helm ? await change(path, body, { title: `${w.verb} ${p.name}`, closed: () => self.closed, going: (m) => { self.going = m; cx.notify(); } }) : await call("POST", path, body);
    if (helm && self.closed) return; // already said
    if (r.ok && p.run) { // this window stays until the next one is there
      const o = await openRun(r.data, p.run, () => closeOverlay(p.overlay));
      self.sending = false;
      if (!o.ok) { self.error = { message: o.message, raw: o.raw ?? null }; cx.notify(); }
      return;
    }
    if (r.ok && p.action === "shell") { // this window stays until the terminal is there
      await launch(r.data, p.shell, () => closeOverlay(p.overlay));
      self.sending = false; cx.notify();
      return;
    }
    self.sending = false; self.going = null;
    if (r.ok && OPENS.has(p.action) && !r.data?.message) {
      closeOverlay(p.overlay);
      if (Array.isArray(r.data?.argv)) nav.openTerminal(r.data.argv, r.data.title ?? undefined);
    } else if (r.ok && p.action === "forward") {
      closeOverlay(p.overlay);
      notify({ level: "success", title: "Kommand", body: `http://127.0.0.1:${r.data?.local} → ${p.kind} ${p.name}:${r.data?.remote} (⇄ at the top to open or stop it)` });
    } else if (r.ok) {
      if (p.touches) setShared(p.touches, Date.now()); // the page that asked reads again
      if (p.many) setShared("kommand.many", Date.now()); // the table takes its marks off
      closeOverlay(p.overlay);
      // sent before the check above answered: the warning comes with the result
      const refused = (r.data?.results ?? []).filter((x) => !x.ok), bad = refused.slice(0, 5).map((x) => `\n${x.name}: ${x.message}`).join("") + (refused.length > 5 ? `\n… and ${refused.length - 5} more` : "");
      const late = bad ? bad : r.data?.warning && !self.warning ? `\n${r.data.warning}` : "";
      notify({ level: late ? "warning" : r.data?.running ? "info" : "success", title: "Kommand", body: (r.data?.message ?? `Done: ${p.kind} ${p.name}`) + late });
    } else if (r.status === 404 && p.action === "delete") {
      setShared("kommand.removed", { ctx: p.ctx, res: p.res, ns: p.ns ?? "", name: p.name, at: Date.now() });
      closeOverlay(p.overlay);
      notify({ level: "info", title: "Kommand", body: r.message ?? `Already deleted: ${p.name}` });
    } else {
      self.unknown = Boolean(r.unknown);
      self.error = { message: r.unknown ? `${r.message}. Close, then check the state of the release before trying again.` : r.message ?? "Refused by kommandd", raw: r.raw ?? null };
      // kommandd wants the name typed (its policy is stricter than the one shown): ask for it here
      if (r.status === 412 && r.data?.expect && !self.strict) { self.strict = true; self.input.focus(); }
    }
    cx.notify();
  });
}

export function render(self) {
  const t = theme(), p = props() ?? {};
  const w = wordsOf(p);
  const on = canSend(self, p);
  const field = self.field ? FIELDS[p.action](p) : null;
  const value = field ? valueOf(self, p) : null;
  const line = (label, value, tone) => h_flex().gap(10).items_center()
    .child(div().w(96).flex_none().text_color(t.dim).child(label))
    .child(div().id(`c-${label}`).flex_1().min_w(0).truncate().tooltip(value).text_color(tone ?? t.foreground).font_semibold().child(value));

  const option = (id, glyph, text, odd, turn) => h_flex().id(id).gap(8).items_center().cursor_pointer().on_click((_e, cx) => { turn(); cx.notify(); })
    .child(keyCap(t, glyph)).child(div().flex_1().min_w(0).text_color(odd ? YELLOW : t.muted).child(text));
  const button = (id, text, primary, enabled, onClick) => h_flex().id(id).h(32).px(14).gap(8).items_center().rounded(6).flex_none()
    .when(primary && enabled, (el) => accented(el).cursor_pointer())
    .when(primary && !enabled, (el) => el.bg(t.raised).text_color(t.dim))
    .when(!primary, (el) => el.border_1().border_color(t.border).text_color(t.foreground).cursor_pointer().hover((s) => s.bg(t.hover)))
    .when(enabled, (el) => el.on_click(onClick))
    .child(div().font_semibold().child(text));

  return v_flex().id("k-confirm").size_full().p(20).gap(14).bg(t.popover).text_size(SIZE.body).text_color(t.foreground)
    .child(div().id("c-title").flex_none().pr(30).truncate().tooltip(p.name ?? "").text_size(SIZE.title).font_semibold().child(p.app ? `${w.verb}application ${p.name}?` : `${[w.verb, p.kind, p.name].filter(Boolean).join(" ")}?`))
    .child(area(self, "c-middle", v_flex().gap(12)
    .child(v_flex().gap(6)
      .child(line("Cluster", p.prod ? `${p.ctx} · prod` : p.ctx ?? "", p.prod ? PEACH : null))
      .child(line("Namespace", placeOf(p)))
      .child(line(p.many ? "Objects" : "Object", p.many ?? `${p.kind ?? ""} ${p.name ?? ""}`.trim())))
    .when(p.action === "delete" && !p.app, (el) => el.child(v_flex().gap(6)
      .child(option("c-after", "o", AFTER[self.after][1], self.after > 0, () => { self.after = (self.after + 1) % AFTER.length; }))
      .child(option("c-force", "f", self.force ? "Time to stop: none, forced. A process of it may still run for a while." : "Time to stop: the usual", self.force, () => { self.force = !self.force; }))))
    .when(Boolean(p.what), (el) => el.child(div().text_color(t.foreground).child(p.what)))
    .children(self.lines.map((l) => div().text_size(SIZE.small).text_color(l.tone === "bad" ? RED : l.tone === "warn" ? YELLOW : t.muted).child(l.text)))
    .when(Boolean(self.going), (el) => el.child(div().text_color(YELLOW).child(`${self.going} Esc closes without stopping anything.`)))
    .when(Boolean(w.note), (el) => el.child(div().text_color(t.muted).child(w.note)))
    .when(Boolean(p.lines?.length), (el) => el.child(v_flex().id("c-lines").max_h(p.action === "tool" ? 290 : 104).flex_none().overflow_y_scrollbar()
      .children(p.lines.map((l) => div().text_color(l.warn ? YELLOW : l.code ? t.muted : t.foreground).when(Boolean(l.code), (el) => el.font_family(mono()).text_size(SIZE.small).pl(12)).child(l.code ? l.text.replace(/^ +/, (x) => "\u00a0".repeat(x.length)) : l.text)))))
    .when(p.action === "tool" && (p.lines ?? []).reduce((n, l) => n + Math.ceil((l.text.length || 1) / 70), 0) > 14, (el) => el.child(div().id("c-more").text_size(SIZE.small).text_color(YELLOW).child("The change is longer than this box: scroll to read it all.")))
    .when(p.action === "debug", (el) => el.child(div().text_color(t.muted).child(DEBUG_NOTE[p.kind] ?? "")))
    .when(Boolean(self.info), (el) => el.child(div().text_color(t.muted).child(self.info)))
    .when(Boolean(self.warning), (el) => el.child(div().text_color(YELLOW).child(self.warning)))
    .when(Boolean(self.argo), (el) => el.child(div().text_size(SIZE.small).text_color(t.dim).child(self.argo)))
    .when(Boolean(field), (el) => el.child(v_flex().gap(6)
      .child(div().text_color(t.muted).child(field.label))
      .child(h_flex().h(34).px(12).items_center().rounded(6).border_1().border_color(value !== null ? MAUVE : t.input).bg(t.background)
        .child(Input.new(self.field).flex_1().h_full().text_color(t.foreground)))
      .when(value !== null && Boolean(field.hint(value)), (el) => el.child(div().text_color(YELLOW).child(field.hint(value))))
      .when(value === null && Boolean(self.extra), (el) => el.child(div().text_color(RED).child(field.problem?.(self.extra) ?? "Invalid value.")))))
    ))
    .when(self.strict, (el) => el.child(v_flex().id("c-typed").flex_none().gap(6) // under what scrolls: one must see where to type
      .child(div().text_color(t.muted).child(`Type "${p.name}" to confirm:`))
      .child(h_flex().h(34).px(12).items_center().rounded(6).border_1().border_color(self.typed === p.name ? MAUVE : t.input).bg(t.background)
        .child(Input.new(self.input).flex_1().h_full().text_color(t.foreground)))))
    .when(Boolean(self.error), (el) => el.child(v_flex().id("c-error").flex_none().max_h(96).overflow_y_scrollbar().gap(4) // likewise
      .child(div().text_color(self.unknown ? YELLOW : RED).child(self.error.message))
      .when(Boolean(self.error.raw), (el) => el.child(div().text_size(SIZE.small).text_color(t.dim).child(self.error.raw)))))
    .child(h_flex().flex_none().gap(10).items_center()
      .child(div().flex_1().min_w(0).text_size(SIZE.small).text_color(t.dim).child(self.strict && self.typed !== p.name && !self.sending ? "The button turns on when the name matches exactly." : ""))
      .child(button("c-cancel", cancelWord(self), false, true, (_e, cx) => { if (!quit(self, cx)) closeOverlay(p.overlay); cx.notify(); }))
      .child(button("c-send", self.sending ? w.sending : `${w.button} · ↵`, true, on, (_e, cx) => send(self, cx))));
}
