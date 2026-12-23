// The Logs view without its screen: its keys and commands, the lines held (and those waiting while the reader
// looks up), the rows they make (traces and repeats folded, silences said), filters, the bars over time, and what
// is copied or saved. Pure (test/logs.test.js). See logline.js for what is inside a line.
import { fields } from "./logline.js";

export const PERIODS = [60, 900, 3600, 86400]; // seconds; any other one through `:-3h`
/** Those of many pods at once, which start on a shorter one. */
export const WIDE_PERIODS = [60, 300, ...PERIODS.slice(1)];
/** What `i` goes through: kommandd's `levels`, and its name. */
export const LEVELS = [
  { levels: "", label: "all" },
  { levels: "error,warn", label: "errors, warnings" },
  { levels: "error", label: "errors" },
];
/** Lines a search shows: all, only those found, or with those around. */
export const AROUND = [null, 0, 3, 10];
/** Lines held here: all that kommandd keeps, so a search there finds only lines that can be shown. */
export const HELD = 50000;

// ---- keys --------------------------------------------------------------------------------------

/**
 * This view's keys, all of them: id → [keys, what it does, group]. The view has the keyboard to itself, so a letter
 * may differ from logic/keys.js; `l`, `ctrl-l`, `p`, `/`, `r` don't. Two characters are typed one after the other;
 * "m*" takes any letter.
 */
export const KEYS = {
  down: [["j", "down"], "next line", "Move"], up: [["k", "up"], "previous line", "Move"],
  first: [["gg", "home"], "first line read", "Move"], last: [["shift-g", "end"], "last line, and follow", "Move"],
  halfDown: [["ctrl-d"], "half a page down", "Move"], halfUp: [["ctrl-u"], "half a page up", "Move"],
  pageDown: [["ctrl-f", "pagedown"], "next page", "Move"], pageUp: [["ctrl-b", "pageup"], "previous page", "Move"],
  nextError: [["e"], "next error", "Move"], prevError: [["shift-e"], "previous error", "Move"],
  nextBar: [["]"], "next bar of the chart", "Move"], prevBar: [["["], "previous bar", "Move"],
  mark: [["m*"], "mark the line with a letter", "Move"], toMark: [["'*"], "go to the mark", "Move"],
  find: [["/"], "search: text, or /regex/", "Search"], next: [["n", "cmd-g"], "next match", "Search"],
  prev: [["shift-n", "cmd-shift-g"], "previous match", "Search"], word: [["*"], "search for a value of the line", "Search"],
  only: [["a"], "all lines, those found, or with 3 or 10 around", "Search"], fuzzy: [["f"], "fuzzy search", "Search"],
  level: [["i"], "level: all, errors and warnings, errors", "Filter"], keep: [["&"], "keep the lines with this text, or /regex/", "Filter"],
  drop: [["!"], "hide the lines with this text, or /regex/", "Filter"], values: [["."], "filter on a value of the line", "Filter"],
  sources: [["ctrl-k"], "choose pods and containers", "Filter"], namespaces: [["ctrl-n"], "choose namespaces, in all the logs", "Filter"], unfilter: [["backspace"], "remove the last filter", "Filter"],
  clear: [["shift-x"], "remove every filter", "Filter"],
  open: [["enter", "za"], "unfold the line: JSON, trace, repeats", "Read"], fold: [["zz"], "fold or unfold traces and repeats", "Read"],
  zoom: [["space"], "only the lines, or everything", "Read"], taller: [["alt-down"], "taller chart", "Read"], lower: [["alt-up"], "lower chart", "Read"], usual: [["alt-backspace"], "usual sizes", "Read"],
  wrap: [["w"], "wrap lines", "Read"], times: [["t"], "time, date and time, … ago, nothing", "Read"], utc: [["shift-u"], "local time or UTC", "Read"],
  longer: [["+"], "longer period", "Read"], shorter: [["-"], "shorter period", "Read"], earlier: [["<"], "load earlier", "Read"],
  previous: [["p"], "add the logs from before the restart", "Read"], init: [["shift-i"], "add the init containers", "Read"],
  select: [["shift-v"], "select lines (then j, k, y)", "Keep"], copy: [["y", "c", "cmd-c"], "copy the line or the selection", "Keep"],
  save: [["cmd-s"], "save to a file (:w)", "Keep"], terminal: [["l"], "follow in a terminal", "Keep"], nvim: [["ctrl-l"], "the whole period in nvim", "Keep"],
  newTab: [["cmd-t"], "follow others in a new tab", "Tabs"], closeTab: [["cmd-w"], "close the tab", "Tabs"],
  nextTab: [["gt", "ctrl-tab"], "next tab", "Tabs"], prevTab: [["gT", "ctrl-shift-tab"], "previous tab", "Tabs"],
  command: [[":"], ":17:32 · :-10m · :17:30-17:40 · :w · :q", "Leave"], raw: [["r"], "details of an error", "Leave"],
  help: [["?"], "these keys", "Leave"], quit: [["q"], "close", "Leave"],
};
const IDS = Object.entries(KEYS).flatMap(([id, [keys]]) => keys.map((k) => [k, id]));
const WHOLE = new Map(IDS.filter(([k]) => !isPair(k)));
const PAIRS = new Map(IDS.filter(([k]) => isPair(k)));
const FIRSTS = new Set([...PAIRS.keys()].map((k) => k[0]));
function isPair(k) { return k.length === 2; }

/** A key after those `pending` ("" or the first of two): {id, arg}, {pending} when another must follow, or null. */
export function command(pending, k) {
  if (pending) {
    const id = PAIRS.get(pending + k.replace(/^shift-(.)$/, (_, c) => c.toUpperCase()));
    if (id) return { id };
    const any = PAIRS.get(`${pending}*`);
    return any && /^(shift-)?[a-z]$/.test(k) ? { id: any, arg: k.replace(/^shift-(.)$/, (_, c) => c.toUpperCase()) } : null;
  }
  if (WHOLE.has(k)) return { id: WHOLE.get(k) };
  return FIRSTS.has(k) ? { pending: k } : null;
}

/** A key as it is written on screen. */
export const glyph = (k) => k.replace("cmd-", "⌘").replace(/^alt-(.*)$/, (_, c) => `⌥${{ up: "↑", down: "↓" }[c] ?? c}`).replace(/^(⌘?)shift-(.)$/, (_, m, c) => (m ? `${m}⇧${c}` : c.toUpperCase())).replace(/^(⌘⇧?)(.)$/, (_, m, c) => m + c.toUpperCase())
  .replace("*", k.length === 2 ? "a" : "*").replace("enter", "↵").replace("backspace", "⌫").replace("pagedown", "pg↓").replace("pageup", "pg↑").replace(/^down$/, "↓").replace(/^up$/, "↑").replace(/^home$/, "↖");

const UNIT = { s: 1, m: 60, min: 60, h: 3600, d: 86400 };
/** "17:32", "17:32:10", "22/12 17:32" as a time (ms), the last one before `now`; with `utc`, said in UTC. */
function timeOf(v, now, utc) {
  const m = /^(?:(\d{1,2})\/(\d{1,2})\s+)?(\d{1,2}):(\d\d)(?::(\d\d))?$/.exec(v.trim());
  if (!m || +m[3] > 23 || +m[4] > 59 || +(m[5] ?? 0) > 59) return null;
  const d = new Date(now), set = utc ? "setUTC" : "set", get = utc ? "getUTC" : "get";
  d[`${set}Hours`](+m[3], +m[4], +(m[5] ?? 0), 0);
  if (m[1]) {
    d[`${set}Month`](+m[2] - 1, +m[1]);
    if (d[`${get}Date`]() !== +m[1]) return null;
    if (d > now) d[`${set}FullYear`](d[`${get}FullYear`]() - 1);
  } else if (d > now) d.setTime(d.getTime() - 86400000);
  return d.getTime();
}

/** What `:` was given: {do: "quit" | "save" | "last" | "first"}, {do: "goto", at}, {do: "range", from, to}, or {error}. */
export function typed(v, now = Date.now(), utc = false) {
  const t = v.trim().replace(/^:/, "");
  if (/^(q|q!|quit|x)$/.test(t)) return { do: "quit" };
  if (/^(w|write)$/.test(t)) return { do: "save" };
  if (t === "$") return { do: "last" };
  if (t === "0" || t === "1") return { do: "first" };
  const ago = /^-\s*(\d+)\s*(s|min|m|h|d)$/.exec(t);
  if (ago) return { do: "goto", at: now - ago[1] * UNIT[ago[2]] * 1000 };
  const range = /^(.+?:\d\d)\s*-\s*(.+)$/.exec(t);
  if (range) {
    const from = timeOf(range[1], now, utc), to = timeOf(range[2], now, utc);
    return from != null && to != null && from < to ? { do: "range", from, to } : { error: "Two times in order: 17:30-17:40" };
  }
  const at = timeOf(t, now, utc);
  return at != null ? { do: "goto", at } : { error: "Known here: 17:32 · 22/12 17:32 · -10m · 17:30-17:40 · w · q" };
}

/** A period in words: "15 min", "3 h", "2 d". */
export function span(s) {
  for (const [n, u] of [[86400, "d"], [3600, "h"], [60, "min"]]) if (s >= n * (u === "d" ? 2 : 1) && s % n === 0) return `${s / n} ${u}`;
  return s < 120 ? `${s} s` : `${Math.round(s / 60)} min`;
}

/** The next of a list after `v`, around. */
export const cycle = (list, v) => list[(list.indexOf(v) + 1) % list.length];

export const plural = (n, one, many = `${one}s`) => `${n.toLocaleString("en-US")} ${n === 1 ? one : many}`;

/** `/…/` is a regex, anything else plain text; null when empty. */
export function parseSearch(v) {
  const re = /^\/(.+)\/$/.exec(v);
  return re ? { q: re[1], re: true } : v ? { q: v, re: false } : null;
}

// ---- lines -------------------------------------------------------------------------------------
// A line: {seq, ts (ms), src, level ("e" "w" "i" "d" or ""), hit, text}; or a separator {seq, sep: its text},
// with `gap` when that many lines were lost there.

/**
 * `base`: what came from sessions kommandd has since forgotten, see `rejoin`; `seen`: each source's last line; `lost`:
 * lines that waited, then went; `gone`: those that showed, then went for the newer ones.
 */
export const emptyLog = (base = null) => ({ lines: [], waiting: [], lost: 0, gone: 0, steps: new Map(), step: 60000, sources: base?.sources ?? [], seen: [], base, version: 0 });

const lostText = (n) => `… missing lines: ${n.toLocaleString("en-US")} (they came too fast)`;
const keyOfSource = (s) => `${s.ns}/${s.pod}/${s.container}/${s.previous === true}`;

/** Adds an answer of kommandd: shown when following, else kept aside so what is read doesn't move. */
export function take(log, d, following) {
  const b = log.base;
  log.sources = b ? b.sources.concat(d.sources ?? []) : d.sources ?? [];
  log.step = d.step ?? log.step;
  for (const [m, n] of d.steps ?? []) {
    const old = b?.steps.get(m); // counted again by the new session, from where it could still read
    log.steps.set(m, old ? n.map((x, i) => Math.max(x, old[i])) : n);
  }
  const add = [];
  if (b?.joining && !d.loading) { // the first lines of the new session: do they follow on those here?
    const newest = Math.max(...[...b.seen.values()].map((v) => v.ts));
    const hole = d.older > 0 || newest < Math.max(d.from ?? 0, d.start ?? 0);
    add.push({ seq: b.seq - 0.25, sep: `session resumed at ${clock(b.joining).slice(0, 8)}${hole ? ": lines may be missing before this" : ""}` });
    b.joining = null;
  }
  for (const [at, ts, from, level, bits, text, shape = 0, styles, marks] of d.lines ?? []) {
    const seq = at + (b?.seq ?? 0), src = from + (b?.sources.length ?? 0);
    const known = b?.seen?.get(keyOfSource(log.sources[src] ?? {}));
    if (known && (ts < known.ts || (ts === known.ts && known.texts.includes(text)))) continue; // shown already
    if (bits & 2) add.push({ seq: seq - 0.25, sep: `older lines, arrived late: ${nameOf(log.sources[src])}` });
    add.push({ seq, ts, src, level, hit: (bits & 1) === 1, rest: (bits & 4) !== 0, shape, styles: styles ?? [], marks: marks ?? [], text });
    const last = log.seen[src];
    if (last?.ts === ts) last.texts.push(text); else log.seen[src] = { ts, texts: [text] };
  }
  if (d.missed > 0) add.unshift({ seq: (add[0]?.seq ?? d.cursor + (b?.seq ?? 0) + 1) - 0.5, gap: d.missed, sep: lostText(d.missed) });
  if (add.length) put(log, add, following);
}

function put(log, add, following) {
  log.version++;
  if (following) { show(log, add); return; }
  log.waiting = log.waiting.concat(add);
  const over = log.waiting.length - HELD;
  if (over > 0) {
    log.lost += log.waiting.slice(0, over).reduce((n, l) => n + weight(l), 0);
    log.waiting = log.waiting.slice(over);
  }
}
function show(log, add) {
  const all = log.lines.concat(add), over = Math.max(0, all.length - HELD);
  for (let i = 0; i < over; i++) log.gone += weight(all[i]);
  log.lines = over ? all.slice(over) : all;
}
const weight = (l) => l.gap ?? (l.sep ? 0 : 1);

/**
 * kommandd forgot the session (restarted, or not asked for too long): what follows comes from another one. The
 * lines stay, numbered on, and what the new session repeats is left out.
 */
export function rejoin(log, now = Date.now()) {
  const last = Math.ceil(log.waiting.at(-1)?.seq ?? log.lines.at(-1)?.seq ?? log.base?.seq ?? 0);
  const seen = new Map(log.base?.seen ?? []);
  log.seen.forEach((v, i) => { if (log.sources[i]) seen.set(keyOfSource(log.sources[i]), v); });
  log.base = { seq: last + 1, sources: log.sources, steps: new Map(log.steps), seen, joining: now };
}

/** What waits, with what was lost of it. */
const waited = (log) => (log.lost && log.waiting.length ? [{ seq: log.waiting[0].seq - 0.1, gap: log.lost, sep: lostText(log.lost) }, ...log.waiting] : log.waiting);
/** All the lines here, shown or not. */
export const everything = (log) => log.lines.concat(waited(log));

/** Shows what waited. */
export function resume(log) {
  if (!log.waiting.length) return;
  show(log, waited(log));
  log.waiting = []; log.lost = 0; log.version++;
}

export const waitingCount = (log) => log.lost + log.waiting.reduce((n, l) => n + weight(l), 0);

/** Where the line `seq` is, or the first one after it (lines.length: none). */
export function indexOf(lines, seq) {
  let lo = 0, hi = lines.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (lines[mid].seq < seq) lo = mid + 1; else hi = mid;
  }
  return lo;
}

/** The nearest line `ok` accepts from `at` (excluded) in direction `dir`, around the end; -1: none. */
export function seek(lines, at, dir, ok) {
  const n = lines.length;
  const from = at < 0 || at >= n ? (dir > 0 ? -1 : n) : at;
  for (let k = 1; k <= n; k++) {
    const i = (((from + dir * k) % n) + n) % n;
    if (ok(lines[i])) return i;
  }
  return -1;
}

// ---- rows --------------------------------------------------------------------------------------

const LONGEST = 1000; // a line that doesn't wrap: past the widest screen
export const shownText = (text) => text.replaceAll("\t", "    ");
const SILENCE = 60000;

/**
 * The rows the list draws, made as lines come. `o`: {cols (characters in a row), wrap, fold, open (Set of seq), utc,
 * silence (say when nothing was logged: not of lines a filter thinned), around (say where lines were skipped)}.
 * A row: {line, part (0: its first row), from, to (of its text)}, and on a first row `rest` (lines of its trace) and
 * `same` (lines that say the same again), folded under it unless open; {line, sep}; or {line, field: {k, v}, …}.
 */
export const emptyRows = (o) => ({ o, rows: [], done: -1, prev: null, quiet: 0, last: null, head: null });

export function addRows(v, lines) {
  const o = v.o;
  let i = indexOf(lines, v.done + 0.001);
  for (; i < lines.length; i++) {
    const l = lines[i];
    v.done = l.seq;
    if (l.sep) { shut(v); v.last = null; v.rows.push({ line: l, part: 0, sep: l.sep }); continue; }
    const said = between(v, l);
    v.prev = l;
    if (said) { shut(v); v.last = null; v.rows.push({ line: l, part: 0, sep: said, quiet: true }); }
    const h = v.head;
    if (o.fold && l.rest && h && h.line.src === l.src) {
      h.rest.push(l);
      h.sig = (Math.imul(h.sig, 31) + l.shape) | 0;
      h.hit ||= l.hit;
      if (h.open) text(v, l, { child: true });
      continue;
    }
    shut(v);
    const at = v.rows.length, open = o.open.has(l.seq);
    text(v, l);
    v.head = Object.assign(v.rows[at], { at, open, rest: [], same: [], sig: l.shape, hit: l.hit });
    if (open && !l.rest) opened(v, l);
  }
}

/** The entry `v.head` is whole: is it the one before, said again? */
function shut(v) {
  const h = v.head, before = v.last;
  v.head = null;
  if (!h) return;
  v.last = h;
  if (!v.o.fold || h.line.rest || h.line.shape === 0 || !before || before.line.src !== h.line.src || before.sig !== h.sig || before.line.level !== h.line.level) return;
  if (before.open) { h.open = true; for (const r of v.rows.slice(h.at)) r.child = true; return; } // each one shows
  if (h.open) return;
  v.rows.length = h.at;
  before.same.push(h.line, ...h.rest);
  before.times = (before.times ?? 1) + 1;
  before.until = h.line.ts;
  before.hit ||= h.hit;
  v.last = before;
}

function text(v, line, more = {}) {
  const n = shownText(line.text).length, cols = v.o.wrap ? v.o.cols : Infinity;
  for (let from = 0, part = 0; part === 0 || from < n; part++) {
    let to = Math.min(n, from + cols);
    if (to < n && /[\ud800-\udbff]/.test(shownText(line.text)[to - 1])) to++; // not between the halves of an emoji
    v.rows.push({ line, part, from, to: v.o.wrap ? to : Math.min(n, LONGEST), ...more });
    from = to;
  }
}

/** What an open line says, one field a row; a long value takes several. */
function opened(v, line) {
  const width = Math.max(20, v.o.cols - 30);
  const all = fields(line.text);
  if (!all.length && line.text.length > v.o.cols) all.push({ k: null, v: line.text });
  for (const [nth, f] of all.entries()) {
    const whole = f.v.replace(/\s*\n\s*/g, " ⏎ ");
    for (let at = 0, part = 0; part === 0 || at < whole.length; at += width, part++) v.rows.push({ line, part, field: f, nth, shown: whole.slice(at, at + width) });
  }
}

const dayOf = (ts, utc) => (utc ? new Date(ts).toISOString().slice(0, 10) : new Date(ts).toDateString());
/** What to say between the line before and `l`: another day, a silence, lines skipped. */
function between(v, l) {
  const p = v.prev, o = v.o;
  if (!p) return null;
  const gap = l.ts - p.ts, usual = v.quiet;
  if (gap > 0) v.quiet = gap;
  if (dayOf(l.ts, o.utc) !== dayOf(p.ts, o.utc)) return new Date(l.ts).toLocaleDateString("en-GB", { weekday: "long", day: "numeric", month: "long", ...(o.utc && { timeZone: "UTC" }) });
  // a job that talks every 5 min isn't silent each time
  if (o.silence && gap >= SILENCE && gap > 5 * usual) return `${lasting(gap)} without a line`;
  if (o.around && l.seq > p.seq + 1) return "⋯";
  return null;
}

/** "2 min 14 s", "3 h 05 min". */
export function lasting(ms) {
  const s = Math.round(ms / 1000);
  if (s < 60) return `${s} s`;
  if (s < 3600) return `${Math.floor(s / 60)} min${s % 60 ? ` ${s % 60} s` : ""}`;
  return s < 86400 ? `${Math.floor(s / 3600)} h ${two(Math.floor((s % 3600) / 60))} min` : `${Math.floor(s / 86400)} d`;
}

/** Lines dropped from the start of the log take their rows with them. */
export function trimRows(v, first) {
  if (!v.rows.length || v.rows[0].line.seq >= first) return;
  const n = v.rows.findIndex((r) => r.line.seq >= first), cut = n < 0 ? v.rows.length : n;
  v.rows.splice(0, cut);
  if (v.head) v.head.at -= cut;
  if (v.head?.at < 0) v.head = null;
}

/** The row where line `seq` is, or is folded; -1: before all. */
export function rowOf(rows, seq) {
  let lo = 0, hi = rows.length;
  while (lo < hi) { const mid = (lo + hi) >> 1; if (rows[mid].line.seq <= seq) lo = mid + 1; else hi = mid; }
  let i = lo - 1;
  while (i > 0 && (rows[i].sep && !rows[i].line.sep || rows[i].part || rows[i].field)) i--;
  return i;
}

/** From row `at`, `n` rows further (or back): the first row there that starts a line; the last one at the end. */
export function step(rows, at, n) {
  const ok = (r) => r && !r.sep && !r.part && !r.field, dir = Math.sign(n);
  let i = Math.max(0, Math.min(rows.length - 1, at + n));
  while (i >= 0 && i < rows.length && !ok(rows[i])) i += dir;
  if (ok(rows[i])) return i;
  for (i = Math.max(0, Math.min(rows.length - 1, at + n)); i >= 0 && i < rows.length && !ok(rows[i]);) i -= dir;
  return ok(rows[i]) ? i : at;
}

// ---- time --------------------------------------------------------------------------------------

export const TIMES = ["time", "date", "ago", "none"];
const two = (n) => String(n).padStart(2, "0");
export function clock(ts, day = false, utc = false) {
  const d = new Date(utc ? ts : ts - new Date(ts).getTimezoneOffset() * 60000).toISOString();
  return day ? `${d.slice(8, 10)}/${d.slice(5, 7)} ${d.slice(11, 19)}` : d.slice(11, 23);
}
/** The time of a line as `mode` shows it. */
export function timeText(ts, mode, utc, now = Date.now()) {
  if (mode === "ago") return now - ts < 1000 ? "now" : `${lasting(now - ts).replace(/ (\d+ s|\d\d min)$/, "")} ago`;
  return mode === "date" ? `${clock(ts, true, utc)}${clock(ts, false, utc).slice(8)}` : clock(ts, false, utc);
}
/** "local time (UTC+7)" or "UTC". */
export function zone(utc, now = new Date()) {
  const m = -now.getTimezoneOffset(), a = Math.abs(m);
  return utc ? "UTC" : `local time (UTC${m < 0 ? "−" : "+"}${Math.floor(a / 60)}${a % 60 ? `:${two(a % 60)}` : ""})`;
}

/** A moment as short as it can be said: the hour, with the day when it isn't today. */
export const moment = (ts, utc = false, now = Date.now()) => (dayOf(ts, utc) === dayOf(now, utc) ? clock(ts, false, utc).slice(0, 5) : clock(ts, true, utc).slice(0, 11));

const nameOf = (s) => (s ? `${s.pod}/${s.container}${s.previous ? " (prev.)" : ""}` : "?");

/** What tells a source from the others: the pod without the workload's name, its container when they differ. */
export function sourceLabel(s, target, manyContainers) {
  if (!s) return "";
  const pod = target && s.pod.startsWith(`${target}-`) ? s.pod.slice(target.length + 1) : s.pod;
  const base = pod.replace(/(^|-)[a-f0-9]{8,10}-([a-z0-9]{5})$/, (_, a, b) => (a ? `…${b}` : b)); // a Deployment's: the hash of its version tells little
  return `${base}${manyContainers ? `/${s.container}` : ""}${s.previous ? " (prev.)" : ""}`;
}

/** `s` in `n` characters: its end is what tells a pod from the next. */
export function middle(s, n) {
  if (s.length <= n) return s;
  const i = s.indexOf("…"), keep = i - (s.length - n); // already cut once: cut more at the same place
  return keep > 2 ? s.slice(0, keep) + s.slice(i) : `${s.slice(0, n - 9)}…${s.slice(-8)}`;
}

// ---- the bars ------------------------------------------------------------------------------------

const WIDTHS = [10, 20, 30, 60, 120, 300, 600, 1200, 1800, 3600, 7200, 14400, 21600, 43200, 86400];
/**
 * The bars over the last `seconds`, 90 at most: {from, to (ms), error, warn, info, debug, other, total, unread}.
 * `since` (ms): nothing before was read.
 */
export function bars(log, seconds, since = null, now = Date.now()) {
  const width = (WIDTHS.find((w) => w * 1000 >= log.step && seconds / w <= 90) ?? 86400) * 1000;
  const n = Math.ceil((seconds * 1000) / width) + 1, start = (Math.floor(now / width) - n + 1) * width;
  const out = Array.from({ length: n }, (_, i) => ({ from: start + i * width, to: start + (i + 1) * width, error: 0, warn: 0, info: 0, debug: 0, other: 0, total: 0, unread: since != null && start + i * width < since }));
  for (const [m, c] of log.steps) {
    const b = out[Math.floor((m * log.step - start) / width)];
    if (!b) continue;
    b.error += c[0]; b.warn += c[1]; b.info += c[2]; b.debug += c[3]; b.other += c[4];
    b.total += c[0] + c[1] + c[2] + c[3] + c[4];
  }
  return out;
}

const hm = (ts, b, utc) => clock(ts, false, utc).slice(0, b.to - b.from < 60000 ? 8 : 5);
export const barText = (b, utc = false) => `${b.to - b.from >= 86400000 ? clock(b.from, true, utc).slice(0, 5) : `${hm(b.from, b, utc)}–${hm(b.to, b, utc)}`}: ${b.unread && !b.total ? "not read" : `${[plural(b.error, "error"), plural(b.warn, "warning"), plural(b.total, "line")].join(", ")}${b.unread ? " (partly read)" : ""}`}`;

const isReading = (s) => Boolean(s.reading) && ["starting", "open"].includes(s.status);
/** Why what was read isn't all the period: a few words each, the most serious first. */
export function gaps(d) {
  const n = (ok) => (d?.sources ?? []).filter(ok).length, out = [];
  if (d?.offline) out.push("cluster unreachable");
  if (d?.error) out.push("pods can't be read");
  const unread = n((s) => ["queued", "failed"].includes(s.status)), reading = n(isReading), again = n((s) => s.restarted), cut = n((s) => s.cut);
  if (unread) out.push(`${plural(unread, "container")} not read`);
  if (reading) out.push(`${plural(reading, "container")} still being read`);
  if (again) out.push(`${plural(again, "restart")} not read`);
  if (cut) out.push("start not read");
  if (n((s) => s.lost && !s.restarted)) out.push("end of a deleted pod not read");
  return out;
}

/**
 * The bars in words: {error, warn, text, more, partial}. Zero is only said of a number of lines read since a time,
 * beside why others were not read.
 */
export function barsSummary(list, d = null, utc = false) {
  const sum = (k) => list.reduce((n, b) => n + b[k], 0);
  const error = sum("error"), warn = sum("warn"), why = gaps(d);
  const worst = list.reduce((a, b) => (b.error > (a?.error ?? 0) ? b : a), null);
  const read = `in ${plural(sum("total"), "line")} read since ${moment(Math.max(d?.from ?? 0, d?.start ?? 0, list[0].from), utc)}`;
  const peak = worst && error > 1 ? [`peak at ${hm(worst.from, worst, utc)}: ${worst.error} in ${lasting(worst.to - worst.from)}`] : [];
  const found = [plural(error, "error"), ...(warn ? [plural(warn, "warning")] : [])].join(" · ");
  return { error, warn, partial: why.length > 0, text: error || warn ? found : `${found} ${read}`, more: [...(error || warn ? [read] : []), ...why, ...(why.length ? [] : peak)].join(" · ") };
}

const few = (list, name) => `${list.slice(0, 3).map(name).join(", ")}${list.length > 3 ? ` and ${list.length - 3} more` : ""}`;
const inPod = (s) => `${s.pod}/${s.container}`;
/** The containers that say nothing, or no more, and why: [{text, bad}], those in trouble first. */
export function silentSources(d) {
  const say = { stuck: "", failed: "", queued: "waiting for a connection", starting: "not started yet", ended: "finished" };
  return ["stuck", "failed", "queued", "starting", "ended"].flatMap((status) => (d?.sources ?? []).filter((s) => s.status === status)
    .map((s) => ({ text: `${inPod(s)}: ${s.note || (isReading(s) ? "still being read" : say[status]) || "can't be read"}`, bad: status !== "starting" && status !== "ended" })));
}

/** What the reader should know of what is missing, the most serious first: [{text, raw, bad}]. */
export function notesOf(d, utc = false) {
  if (!d) return [];
  const out = [], src = (d.sources ?? []).filter((s) => !(s.previous && s.status === "ended")); // a run of before, read whole
  const list = (status, bad, title) => {
    const l = src.filter((s) => s.status === status);
    if (l.length) out.push({ text: title(l), raw: l.map((s) => `${inPod(s)}${s.note ? `: ${s.note}` : ""}`).join("\n"), bad });
  };
  const why = (l) => `${inPod(l[0])}: ${l[0].note ?? "can't be read"}${l.length > 1 ? ` (and ${l.length - 1} more)` : ""}`;
  if (d.offline) out.push({ text: `The cluster has not answered since ${moment(d.offline.since, utc)}: lines frozen`, raw: d.offline.raw, bad: true });
  if (d.error) out.push({ text: d.error.message, raw: d.error.raw, bad: true });
  list("stuck", true, why);
  list("failed", true, why);
  list("queued", true, (l) => `${plural(l.length, "container")} waiting (${d.streams?.max ?? "?"} followed at a time): ${few(l, inPod)}`);
  const cut = src.filter((s) => s.cut);
  const again = src.filter((s) => s.restarted && !s.lost), lost = src.filter((s) => s.lost && s.restarted), torn = src.filter((s) => s.lost && !s.restarted);
  const said = (l) => `${few(l, (s) => `${inPod(s)} at ${moment(s.restarted, utc)}`)}`;
  if (again.length) out.push({ text: `Restarted: ${said(again)}, logs from before not read`, raw: again.map((s) => `${inPod(s)}: restarted at ${moment(s.restarted, utc)}`).join("\n"), bad: true, key: "previous" });
  if (lost.length) out.push({ text: `Restarted: ${said(lost)}, some logs from before are lost`, raw: "Kubernetes only keeps the logs of the current run and of the previous one", bad: true });
  if (torn.length) out.push({ text: why(torn), raw: torn.map((s) => `${inPod(s)}: ${s.note}`).join("\n"), bad: true });
  if (cut.length) out.push({ text: `Lines before ${moment(Math.max(...cut.map((s) => s.cut)), utc)} not read`, raw: cut.map((s) => `${inPod(s)}: read since ${moment(s.cut, utc)}`).join("\n"), bad: true, key: "earlier" });
  if (d.dropped) out.push({ text: `Older lines dropped: ${d.dropped.toLocaleString("en-US")} (the last ${d.held.toLocaleString("en-US")} are kept, a search reaches them all)`, bad: true });
  list("starting", false, (l) => `No lines yet: ${few(l, (s) => `${inPod(s)} (${s.note ?? (isReading(s) ? "still being read" : "not started yet")})`)}`);
  list("ended", false, (l) => `Finished: ${few(l, (s) => `${inPod(s)}${s.note && s.note !== "finished" ? ` (${s.note})` : ""}`)}`);
  for (const n of d.notes ?? []) out.push({ text: n });
  return out;
}

// ---- filters -----------------------------------------------------------------------------------

/** A filter: {on, v, k?, not?} as kommandd takes it. Text between slashes is a regex. */
export function textFilter(v, not = false) {
  const q = parseSearch(v.trim());
  return q && { on: q.re ? "re" : "text", v: q.q, ...(not && { not }) };
}
/** On a value of a line, from `fields`. */
export const valueFilter = (f, not = false) => ({ ...(f.k === "http" ? { on: "http", v: f.v } : f.k ? { on: "field", k: f.k, v: f.v } : { on: "text", v: f.v }), ...(not && { not }) });

const short = (v, n = 40) => (v.length > n ? `${v.slice(0, n - 1)}…` : v);
export function filterText(f, utc = false) {
  const what = { pod: () => f.v.slice(f.v.indexOf("/") + 1), container: () => `container ${f.v}`, text: () => `"${short(f.v)}"`, re: () => `/${short(f.v)}/`, field: () => `${f.k} = ${short(f.v)}`, http: () => `HTTP ${f.v}`,
    time: () => `${clock(+f.v, false, utc).slice(0, 8)}–${clock(+f.k, false, utc).slice(0, 8)}` }[f.on]();
  return `${f.not ? "without " : ""}${what}`;
}
const sameFilter = (a, b) => a.on === b.on && a.v === b.v && (a.k ?? "") === (b.k ?? "");
/** `list` with `f` added, or without it when it is there; its opposite gives way to it, and one time to another. */
export function toggleFilter(list, f) {
  const there = list.some((x) => sameFilter(x, f) && Boolean(x.not) === Boolean(f.not));
  const rest = list.filter((x) => !sameFilter(x, f) && !(f.on === "time" && x.on === "time"));
  return there ? rest : [...rest, f];
}

/** Letters of `q` in `name`, in order: their places, or null. For short names; kommandd searches the lines. */
export function loose(q, name) {
  const at = [], low = name.toLowerCase();
  for (const word of q.toLowerCase().split(/\s+/).filter(Boolean)) {
    const whole = low.indexOf(word);
    if (whole >= 0) { for (let i = 0; i < word.length; i++) at.push(whole + i); continue; }
    let i = -1;
    for (const c of word) { i = low.indexOf(c, i + 1); if (i < 0) return null; at.push(i); }
  }
  return at.sort((a, b) => a - b);
}
/** Those of `items` ({name, …}) whose name `q` matches, the letters closest together first: [{…, at}]. */
export function pick(items, q) {
  const width = (at) => (at.length ? at.at(-1) - at[0] - at.length : 0);
  return items.map((x) => ({ ...x, at: loose(q, x.name) })).filter((x) => x.at)
    .map((x, i) => [width(x.at), i, x]).sort((a, b) => a[0] - b[0] || a[1] - b[1]).map((x) => x[2]);
}

/** Pods and containers to choose from: [{name, filter, note, bad}]. */
export function units(sources) {
  const pods = new Map(), containers = new Map();
  for (const s of sources) {
    const k = `${s.ns}/${s.pod}`, p = pods.get(k) ?? { name: s.pod, filter: { on: "pod", v: k }, of: [] };
    pods.set(k, p); p.of.push(s);
    containers.set(s.container, (containers.get(s.container) ?? new Set()).add(k));
  }
  const say = { stuck: "does not start", failed: "can't be read", queued: "waiting", starting: "not started yet", ended: "finished" };
  const list = [...pods.values()].map(({ name, filter, of }) => {
    const off = of.find((s) => s.status !== "open" && !s.previous);
    return { name, filter, note: off ? off.note || say[off.status] : "", bad: ["stuck", "failed", "queued"].includes(off?.status) };
  });
  return containers.size < 2 ? list : [...[...containers].map(([name, on]) => ({ name, filter: { on: "container", v: name }, note: `container of ${plural(on.size, "pod")}`, bad: false })), ...list];
}

// ---- all the logs: which namespaces, which pods ---------------------------------------------------

/** What a scope can hold, from kommandd's `pods` ({ns, name, of: its workload, kind, phase}): [{name, v, note, in: the workload it goes with, bad}].
 * A workload with one pod is that one line: chosen, it stays followed when its pod is replaced. */
export function choices(pods, mode, namespaces = []) {
  const by = (key) => pods.reduce((m, p) => m.set(key(p), [...(m.get(key(p)) ?? []), p]), new Map());
  if (mode === "namespaces") return [...by((p) => p.ns)].map(([ns, of]) => ({ name: ns, v: ns, note: plural(of.length, "pod") }));
  const say = (p) => ({ note: [p.ns, p.phase !== "Running" && p.phase].filter(Boolean).join(" · "), bad: p.phase === "Failed" || p.phase === "Pending" });
  const of = by((p) => `${p.ns}/${p.of || p.name}`);
  return [...of].filter(([, l]) => !namespaces.length || namespaces.includes(l[0].ns)).flatMap(([v, l]) => (l.length === 1 ? [{ name: l[0].name, v, ...say(l[0]) }]
    : [{ name: l[0].of, v, note: `${l[0].ns} · ${l[0].kind}, ${plural(l.length, "pod")}` }, ...l.map((p) => ({ name: p.name, v: `${p.ns}/${p.name}`, in: v, ...say(p) }))]));
}
/** Is it followed: chosen itself, or with its workload. */
export const isPicked = (picks, item) => picks.has(item.v) || picks.has(item.in);
/** `picks` with `item`, or without: a pod taken out of a chosen workload leaves the others. */
export function togglePick(picks, item, items) {
  const out = new Set(picks);
  if (out.delete(item.v)) return out;
  if (item.in && out.delete(item.in)) for (const x of items) { if (x.in === item.in && x.v !== item.v) out.add(x.v); }
  else {
    for (const x of items) if (x.in === item.v) out.delete(x.v);
    out.add(item.v);
  }
  return out;
}
export const podOf = (v) => v.slice(v.indexOf("/") + 1);
/** What a tab follows, in a few words. */
export function tabName(p, scope) {
  if (!scope) return p.name ?? "";
  const l = scope.pods.length ? scope.pods.map(podOf) : scope.namespaces;
  return l.length ? `${l[0]}${l.length > 1 ? ` +${l.length - 1}` : ""}` : "All logs";
}

/** What can be asked of a line's values: [{name, filter}], where it comes from last. */
export function valuesOf(line, source) {
  const list = fields(line.text).map((f) => ({ name: f.k ? `${f.k === "http" ? "HTTP" : f.k} = ${f.v}` : f.v, v: f.v, filter: valueFilter(f) }));
  if (source) list.push({ name: `pod = ${source.pod}`, v: source.pod, filter: { on: "pod", v: `${source.ns}/${source.pod}` } }, { name: `container = ${source.container}`, v: source.container, filter: { on: "container", v: source.container } });
  return list;
}

const HUES = 6;
/** A colour number for each name: its own as far as possible, so that it is the same from one view to the next. */
export function hues(names) {
  const out = new Map(), used = new Set();
  for (const n of names) {
    let h = 0;
    for (const c of n) h = (Math.imul(h, 31) + c.charCodeAt(0)) >>> 0;
    h %= HUES;
    if (used.size < HUES) while (used.has(h)) h = (h + 1) % HUES;
    used.add(h); out.set(n, h);
  }
  return out;
}

/** Adds what an answer left out to the count: {filters: [n], level, no_level, search}. */
export function leftOut(sum, d) {
  const o = d.left_out ?? {}, f = o.filters ?? [];
  return sum ? { filters: sum.filters.map((n, i) => n + (f[i] ?? 0)), level: sum.level + (o.level ?? 0), no_level: sum.no_level + (o.no_level ?? 0), search: sum.search + (o.search ?? 0) }
    : { filters: f, level: o.level ?? 0, no_level: o.no_level ?? 0, search: o.search ?? 0 };
}
/** The same in words, but the filters' (each chip has its own): {total, text}. */
export function hiddenText(o) {
  if (!o) return { total: 0, text: "" };
  const by = o.filters.reduce((a, b) => a + b, 0), n = (x) => x.toLocaleString("en-US");
  const total = by + o.level + o.no_level + o.search;
  const why = [[by, "by the filters"], [o.level, "by the level"], [o.no_level, "with no known level"], [o.search, "not matching the search"]].filter(([x]) => x);
  const because = why.length === 1 ? ` ${why[0][1]}` : `: ${why.map(([x, w]) => `${n(x)} ${w}`).join(", ")}`;
  return { total, text: total ? `${n(total)} ${total === 1 ? "line" : "lines"} hidden${because}` : "" };
}

/** The lines as a file: what they are and what is missing, then time, pod/container, text. */
export function fileText(lines, sources, head = []) {
  return head.map((h) => `# ${h.replaceAll("\n", " ")}\n`).join("") + lines.map((l) => {
    if (l.sep) return `# ${l.sep}`;
    const s = sources?.[l.src];
    return `${new Date(l.ts).toISOString()} ${s ? `${s.pod}/${s.container}${s.previous ? " (previous)" : ""}` : ""} ${l.text}`;
  }).join("\n") + "\n";
}

/** That file's head. `view`: {period, withInit, previous, level, query, around, filters, out, last, error, log}. */
export function fileHead(p, view, now = new Date()) {
  const q = view.query;
  return [
    view.scope ? `Logs · ${view.scope.pods.map(podOf).join(", ") || "every pod"} · saved at ${now.toISOString()}` : `Logs · ${p.app ? "application" : p.kind ?? ""} ${p.name ?? ""} · saved at ${now.toISOString()}`,
    `Context: ${p.ctx} · namespace: ${view.scope ? [...new Set(view.scope.pods.map((v) => v.split("/")[0]))].join(", ") || view.scope.namespaces.join(", ") || "all" : p.ns || "all of the application's"}`,
    `Period: ${span(view.period)}${view.withInit ? " · with init" : ""}${view.previous ? " · with the previous logs" : ""}`,
    `Level: ${view.level.label} · search: ${q ? `${q.re ? `/${q.q}/` : q.q}${view.around == null ? " (all lines)" : ` (only these lines${view.around ? `, and ${view.around} around` : ""})`}` : "none"} · filters: ${view.filters.map((f) => filterText(f, true)).join("; ") || "none"}`,
    ...(view.log?.gone ? [`Warning: ${plural(view.log.gone, "older line is", "older lines are")} missing: at most ${HELD.toLocaleString("en-US")} are kept here`] : []),
    ...(hiddenText(view.out).total ? [hiddenText(view.out).text] : []),
    ...(view.error ? [`Warning: ${view.error.message}. Nothing has been read since: the rest is missing`] : []),
    ...(view.last?.more || view.last?.loading || view.last?.sources?.some(isReading) ? ["Warning: saved while still reading, lines are missing"] : []),
    ...notesOf(view.last, true).map((n) => `Warning: ${n.text}`),
  ];
}

export const fileName = (p, now = new Date()) => `${(p.name ?? "logs").replace(/[^A-Za-z0-9._-]/g, "_")}-${now.toISOString().slice(0, 19).replace(/[:T]/g, "-")}.log`;
