// The right half of ⌘K: what the chosen row will do, on what, by which key, and why it can't. Read-only text.
import { div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { ctx, ns, isProd, clusterOf } from "../api.js";
import { MAUVE, PEACH, YELLOW, SIZE, theme, icon, keyCap, mono } from "./look.js";
import { preview, verbHelp } from "../logic/language.js";
import { HINTS } from "../logic/keys.js";
import { iconOfRes } from "../logic/commands.js";
import { HELM_HINTS } from "../logic/helm.js";

/** What stands between ↵ and the change. A command in a pod runs at once where a shell opens at once. */
const AT_ONCE = new Set(["shell", "exec", "download", "upload"]);
const asks = (act, { strict }) => (AT_ONCE.has(act.cmd) ? (strict ? "Asks for the name to be typed first." : "Starts at once on this cluster.") : `Asks before it changes anything${strict ? ": this cluster is strict" : ""}.`);
const glyphOf = (key) => [...HINTS, ...HELM_HINTS].find((h) => h.key === key)?.glyph ?? key;

/** What a row that is no sentence does. */
function says(self, item) {
  const go = item.go ?? {}, where = ns() ? `in ${ns()}` : "in every namespace";
  switch (go.do) {
    case "view": case "tab": return `Shows ${item.label}.`;
    case "res": return `Lists them ${go.ref.namespaced ? where : `on ${ctx()}`}.`;
    case "object": return "Shows it in Resources.";
    case "ns": return go.ns ? `Keeps every page to the namespace ${go.ns}.` : "Shows every namespace.";
    case "ctx": return `Switches the whole app to ${go.ctx}.`;
    case "settings": return item.go.why;
    case "theme": return "Changes the colors of the whole app at once.";
    case "key": return self.here?.subject ? `On ${self.here.subject}, as its key does.` : "On this page, as its key does.";
    case "scope": return item.verb && item.verb === self.said?.verb ? "Write a name after it, or choose one." : "↵ writes it in the field: nothing runs yet.";
    default: return null;
  }
}

export function pane(self, item) {
  const t = theme(), el = v_flex().id("pk-pane").flex_1().min_w(0).min_h(0).px(20).py(18).gap(14).overflow_y_scrollbar();
  const small = (text, color = t.dim) => div().text_size(SIZE.small).text_color(color).child(text);
  const line = (name, value, color = t.foreground) => h_flex().gap(12).items_start().child(div().w(84).flex_none().text_size(SIZE.small).text_color(t.dim).child(name)).child(div().flex_1().min_w(0).text_color(color).child(value));
  if (!item) return el.child(small(self.said?.note ?? "Nothing chosen: ↓ chooses."));
  const p = preview(item), v = item.verb && verbHelp(item.verb), target = item.target;
  const at = target?.ctx ?? ctx(), prod = target ? target.prod : isProd(clusterOf(self.clusters));
  const cap = item.cap ?? (p?.key ? glyphOf(p.key) : null);
  const rows = [];
  if (target?.name) rows.push(line(target.kind, target.name));
  if (target?.ns) rows.push(line("Namespace", target.ns));
  if (at && (target || !item.go || ["key", "ns", "res", "object", "view", "tab"].includes(item.go.do))) rows.push(line("Cluster", prod ? `${at} · prod` : at, prod ? PEACH : t.foreground));
  if (v) {
    if (v.kinds) rows.push(line("Acts on", v.kinds));
    if (v.args) rows.push(line("Then", v.args));
    if (v.also) rows.push(line("Or", v.also));
  }
  if (cap) rows.push(h_flex().gap(12).items_center().child(div().w(84).flex_none().text_size(SIZE.small).text_color(t.dim).child("Key")).child(keyCap(t, cap)));
  return el
    .child(h_flex().gap(10).items_center().child(icon(item.icon ?? (item.res ? iconOfRes(item.res) : "action"), MAUVE, 18)).child(div().flex_1().min_w(0).text_size(SIZE.title).font_medium().child(item.act && item.text ? item.text : item.label)))
    .children([p?.says ?? item.says ?? says(self, item)].filter(Boolean).map((s) => div().text_color(t.muted).child(s)))
    .children(rows.length ? [v_flex().gap(8).pt(14).border_t_1().border_color(t.border).children(rows)] : [])
    .children(item.why ?? item.missing ? [div().text_color(YELLOW).child(item.why ?? `Missing: ${item.missing}.`)] : [])
    .children(item.act?.write && !item.why && !item.missing ? [small(asks(item.act, target))] : [])
    .children(p?.line ? [v_flex().gap(6).pt(14).border_t_1().border_color(t.border).child(small("The same, in a terminal")).child(div().text_size(SIZE.small).font_family(mono()).text_color(t.muted).child(p.line))] : []);
}
