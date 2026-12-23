// The host, scripted, for `node --test mods/kommand/test`. One file plays three parts:
// - a module-resolution hook (`register("./stub-host.js", import.meta.url)`): "herdr", "gpui-kit" and
//   "gpui-base" resolve to this very file;
// - the `herdr` module: every function delegates to `host`, which a test rewrites (exec, window, …);
// - the `gpui-kit` / `gpui-base` elements: any method returns another element, so a view renders end
//   to end without a window (`.when(cond, f)` runs f when cond holds). Each element records what it was given:
//   `textOf(el)` reads it, `find(el, id)` finds one inside, `click(el, id, cx)` and `clickRow(…)` press it.
// `fetch` is the global one: a test replaces `globalThis.fetch`.

export async function resolve(spec, ctx, next) {
  if (spec === "herdr" || spec === "gpui-kit" || spec === "gpui-base") return { url: import.meta.url, shortCircuit: true };
  return next(spec, ctx);
}

// ---- herdr ------------------------------------------------------------------------------------
const store = new Map();
export const host = {
  exec: async () => ({ code: 1, stdout: "", stderr: "no exec scripted" }),
  window: () => ({ visible: true }),
  props: () => ({}),
  checking: () => false,
  panes: () => [],
  focused: () => null,
  spaces: () => [],
  terminals: () => [],
  machines: () => [{ name: null, layout: "ready" }],
  runs: [],
  overlays: [],
  closed: [],
  notes: [],
  keys: [],
  clicks: new Map(),
  texts: new Map(),
  drawn: [],
  under: 0,
  files: [],
};
/** Back to a fresh host between tests. */
export function resetHost() {
  store.clear();
  store.set("layout", "kommand");
  host.exec = async () => ({ code: 1, stdout: "", stderr: "no exec scripted" });
  host.window = () => ({ visible: true });
  host.props = () => ({});
  host.checking = () => false;
  host.panes = () => [];
  host.focused = () => null;
  host.spaces = () => [];
  host.terminals = () => [];
  host.machines = () => [{ name: null, layout: "ready" }];
  host.runs = [];
  host.overlays = [];
  host.closed = [];
  host.notes = [];
  host.keys = [];
  host.clicks = new Map();
  host.texts = new Map();
  host.drawn = [];
  host.under = 0;
  host.files = [];
  host.disk = {};
}
resetHost();

export const exec = (...a) => host.exec(...a);
export const hc = (args) => host.exec("hc", args);
export const home = () => "/me";
export const terminals = () => host.terminals();
export const shared = (k) => (store.has(k) ? store.get(k) : null);
export const setShared = (k, v) => { store.set(k, v); return null; };
export const props = () => host.props();
export const checking = () => host.checking();
export const window = () => host.window();
export const run = (name, args) => { host.runs.push([name, args]); return null; };
export const openOverlay = (spec) => { host.overlays.push(spec); return `ov${host.overlays.length}`; };
export const closeOverlay = (id) => { host.closed.push(id); return null; };
export const notify = (n) => { host.notes.push(n); return "n"; };
export const panes = () => host.panes();
export const focused = () => host.focused();
export const spaces = () => host.spaces();
export const machines = () => host.machines();
export const readTextFile = async (path) => host.disk?.[path] ?? null;
export const fonts = () => ["Menlo", "Monaco"];
export const writeTextFile = async (path, text, expected) => { host.files.push([path, text, expected]); return null; };
export const appHome = () => "/app";
export const themes = () => [];
export const nextCommand = () => new Promise(() => {});
export const keys = () => host.keys;
export const settings = () => ({ zoom: 1 });
const MOCHA = { background: "#1e1e2e", chrome: "#181825", canvas: "#11111b", foreground: "#cdd6f4", muted: "#a6adc8", dim: "#9399b2", accent: "#cba6f7" };
export const theme = () => new Proxy(MOCHA, { get: (t, k) => t[k] ?? "#888888" });

// ---- gpui-kit / gpui-base ----------------------------------------------------------------------
/** The texts drawn since a test emptied it. */
export const drawn = [];
const REC = Symbol("record");
const el = (made = []) => {
  const rec = { made, calls: [], kids: [] };
  const self = new Proxy(function () {}, {
    get: (_t, k) => {
      if (k === REC) return rec;
      if (k === "then") return undefined;
      if (k === "value") return () => "";
      if (k === "when") return (cond, f) => (cond ? f(self) ?? self : self);
      return (...a) => {
        if (k === "child" || k === "children") { rec.kids.push(...a.flat()); drawn.push(...a.flat().filter((x) => typeof x === "string")); }
        else rec.calls.push([k, a]);
        return self;
      };
    },
    apply: (_t, _s, a) => el(a),
  });
  return self;
};
const recOf = (e) => (typeof e === "function" ? e[REC] : undefined);
/** What is inside an element; a virtual list counts as showing all its rows. */
const kidsOf = (r) => (typeof r.made[4] === "function" ? [...r.kids, ...r.made[4]({ start: 0, end: r.made[1] })] : r.kids);
const given = (r, name) => r.calls.find(([k]) => k === name)?.[1];
/** The words an element shows, in order. */
export const textOf = (e) => { const r = recOf(e); return r ? kidsOf(r).map(textOf).filter(Boolean).join(" ") : typeof e === "string" || typeof e === "number" ? String(e) : ""; };
/** The element of that id inside `e`, or null. */
export function find(e, id) {
  const r = recOf(e);
  if (!r) return null;
  if (given(r, "id")?.[0] === id || (typeof r.made[4] === "function" && r.made[0] === id)) return e;
  for (const k of kidsOf(r)) { const hit = find(k, id); if (hit) return hit; }
  return null;
}
/** Every background and border colour inside an element. */
export const colorsOf = (e) => { const r = recOf(e); return r ? [...r.calls.filter(([k]) => k === "bg" || k === "border_color").map(([, a]) => a[0]), ...kidsOf(r).flatMap(colorsOf)] : []; };
/** Every text colour inside an element. */
export const inksOf = (e) => { const r = recOf(e); return r ? [...r.calls.filter(([k]) => k === "text_color").map(([, a]) => a[0]), ...kidsOf(r).flatMap(inksOf)] : []; };
/** The arguments of an element's `name(…)`, undefined when it wasn't called. */
/** The texts drawn on `colour`. */
export const textsOn = (e, colour) => { const r = recOf(e); return r ? (r.calls.some(([k, a]) => k === "bg" && a[0] === colour) ? [textOf(e)] : kidsOf(r).flatMap((x) => textsOn(x, colour))) : []; };
export const argsOf = (e, name) => given(recOf(e), name);
export const click = (e, id, cx) => argsOf(find(e, id), "on_click")[0]({}, cx);
export const clickRow = (e, list, key, cx) => argsOf(find(e, list), "on_item_click")[0](key, cx);
export class View {}
export const PathBuilder = { fill: () => el(), stroke: () => el() };
globalThis.window ??= { paint_path: (_path, color) => el().bg(color) }; // the page's own window, as the charts draw with it
export const div = el();
export const svg = el();
export const image = el();
export const h_flex = el();
export const v_flex = el();
export const Input = el();
export const InputState = el();
/** A plain scroll area: at its end unless a test says what is under it (host.under, px). */
export const ScrollHandle = { new: () => ({
  offset: () => ({ x: 0, y: 0 }), viewport_size: () => ({ width: 200, height: 400 }), content_size: () => ({ width: 200, height: 400 + host.under }),
  scroll_to_item() {}, release() {},
}) };
export const TextView = el();
export const VirtualListScrollHandle = el();
export const v_virtual_list = el();
export const Scrollbar = el();
/** The text of every editor made, in order. */
export const editors = [];
export const EditorState = { new: (o) => { editors.push(o.value); return el(); } };
export const Editor = el();
