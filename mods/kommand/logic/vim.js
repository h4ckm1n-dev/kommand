// Vim's keys, the same in every view (test/vim.test.js): what a key means before the view sees it. A view only
// knows names: down, up, home, end, pagedown, pageup, gd, gu, go; and, where text is only read, halfdown, halfup.
// Pure; views/frame.js runs it.
import { keyOf } from "./keys.js";

const MOVES = { j: "down", k: "up", "shift-g": "end", "ctrl-f": "pagedown", "ctrl-b": "pageup" };
/** Only where nothing can be deleted: in a table ctrl-d is "delete". */
const HALF = { "ctrl-d": "halfdown", "ctrl-u": "halfup" };
/** The pages, after `g`: [key, what views/frame.js opens, its name]. */
const PAGES = [["i", "triage", "Triage (incidents)"], ["a", "apps", "Applications"], ["c", "history", "Timeline (changes)"], ["m", "helm", "Helm"], ["s", "security", "Security"], ["e", "tool", "Tools of this cluster"], ["r", "resources", "Resources"],
  ["l", "logs", "Logs"], ["x", "terminal", "Terminal"], ["p", "forwards", "Port forwards"], ["n", "namespaces", "Namespace…"], ["b", "back", "the page before"], ["shift-b", "ahead", "the page after"], ["t", "next", "next page"], ["shift-t", "prev", "previous page"]];
const WIN = { h: "win:left", j: "win:down", k: "win:up", l: "win:right", left: "win:left", down: "win:down", up: "win:up", right: "win:right", w: "win:next",
  o: "size:space", "<": "size:alt-left", ">": "size:alt-right", "+": "size:alt-down", "-": "size:alt-up", "=": "size:alt-backspace", c: "q", q: "q" };
const AFTER = { g: { g: "home", d: "gd", u: "gu", o: "go", f: "links", h: "about", y: "copy:name", "shift-y": "copy:full", ...Object.fromEntries(PAGES.map(([k, to]) => [k, `go:${to}`])) }, "ctrl-w": WIN };
/** What `k` means after `pre` ("g" or "ctrl-w"), or undefined. */
export const after = (pre, k) => AFTER[pre][pre === "g" ? k : k.replace(/^ctrl-/, "")];
export const G_MS = 4000;

/** Whether a `g` or a `ctrl-w` waits for its second key. */
export const waiting = (self, now = Date.now()) => now - (self.gAt ?? -Infinity) < G_MS;

/**
 * The name of what was pressed; null while `g` or `ctrl-w` waits for the next key, "" for a key that does nothing. A `g` followed by
 * anything else is forgotten; after `ctrl-w` the key goes too: it was meant for the panels, not for the object selected.
 */
export function readKey(self, e, reading = false, now = Date.now()) {
  const k = keyOf(e), pre = waiting(self, now) ? self.pre ?? "g" : null, to = pre && after(pre, k);
  self.gAt = null; self.pre = null;
  if (to) return to;
  if (pre && (pre === "ctrl-w" || k === "escape")) return "";
  if (k === "g" || k === "ctrl-w") { self.gAt = now; self.pre = k; return null; }
  return MOVES[k] ?? (reading ? HALF[k] : null) ?? k;
}

/** The event a view gets for `name`: its own when the name is the key's. */
export const eventOf = (e, name) => (keyOf(e) === name ? e : { key: name, keystroke: name, modifiers: {}, is_held: e.is_held });

/** What `:` takes besides a resource. */
export const EX = { q: "close, or go back", "q!": "close without keeping the edits", w: "check before confirming (or seal)" };

/** Where a move leads in a list of `n`, from `at`; undefined when `name` is no move. */
export const moveTo = (name, at, n, page = 15) => {
  const to = { down: at + 1, up: at - 1, home: 0, end: n - 1, pagedown: at + page, pageup: at - page }[name];
  return to === undefined ? undefined : Math.max(0, Math.min(n - 1, to));
};

const STEP = 40;
/** The same in a scrolled area, in pixels: `y` from its top, `view` its height, `all` its content's. */
export function scrollTo(name, y, view, all) {
  const to = { down: y + STEP, up: y - STEP, home: 0, end: all, halfdown: y + view / 2, halfup: y - view / 2, pagedown: y + view - STEP, pageup: y - view + STEP }[name];
  return to === undefined ? undefined : Math.max(0, Math.min(all - view, to));
}

/** The lines of the help: how to move here, and how to leave. `reading`: text only read. */
export const moveRows = (reading) => [["j k", "down, up (or ↑ ↓)"], ["gg G", "to the start, to the end"], ["ctrl-f ctrl-b", "next, previous page"], ...(reading ? [["ctrl-d ctrl-u", "half a page"]] : [])];
/** What `g` and `ctrl-w` lead to, for the help and the panel shown while they wait. */
export const goRows = () => [["gf", "a letter on what can be clicked: type it"], ["gh", "all the text of what is selected"], ["gy gY", "copy its name, or namespace/name"], ...PAGES.map(([k, , name]) => [`g${k.replace(/^shift-(.)$/, (_m, c) => c.toUpperCase())}`, name])];
export const winRows = () => [["h j k l", "the panel on that side"], ["w", "sidebar, or back to the page"], ["o", "enlarge a section"], ["< > + -", "move the dividers"], ["=", "usual sizes"], ["c", "close"]];
export const leaveRows = (over) => [["q Esc", over ? "close, or go back" : "go back; q also closes the logs open below"], [":", "change resource; :q closes, :q! without keeping"], ["?", "these keys"]];

/** The matches of `text` in `all`, as [start, end]; a capital typed makes the case count, as Vim's smartcase. */
export function matchesOf(all, text) {
  if (!text) return [];
  const fold = text === text.toLowerCase(), hay = fold ? all.toLowerCase() : all, out = [];
  if (hay.length !== all.length) return []; // ponytail: a few letters change length in lower case (İ); type a capital there
  for (let i = hay.indexOf(text); i >= 0; i = hay.indexOf(text, i + text.length)) out.push([i, i + text.length]);
  return out;
}
