// The Logs view: what it holds, asks and does with a key (logic/logs.js, views/logs.js), host stubbed.
import { test, before, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import * as L from "../logic/logs.js";

register("./stub-host.js", import.meta.url);
let host, resetHost, V, theme, stub;
before(async () => {
  ({ host, resetHost, theme } = stub = await import("./stub-host.js"));
  V = await import("../views/logs.js");
});
beforeEach(() => { resetHost(); host.checking = () => true; host.props = () => ({ view: "logs", ctx: "orbstack", res: "apps/v1/deployments", kind: "Deployment", ns: "shop", name: "web", overlay: "ov1" }); });

const cx = { notify() {}, spawn() {}, stop_propagation() {}, bind_keys() {}, write_to_clipboard(t) { this.copied = t; }, timer: { every() {}, after() {} } };
const line = (seq, o = {}) => [seq, 1000 * seq, o.src ?? 0, o.level ?? "", (o.hit ? 1 : 0) | (o.rest ? 4 : 0), o.text ?? `line ${seq}`, o.shape ?? seq, o.styles ?? []];
const answer = (lines, o = {}) => ({ cursor: lines.at(-1)?.[0] ?? 0, rev: 1, lines, steps: [], step: 60000, left_out: { filters: [], level: 0, no_level: 0, search: 0 }, sources: [{ ns: "shop", pod: "web-1", container: "app" }], containers: ["app"], pods: 1, held: lines.length, dropped: 0, missed: 0, ...o });
/** A log of these lines, and its rows with `o`. */
const logOf = (lines, o) => { const log = L.emptyLog(); L.take(log, answer(lines, o), true); return log; };
const rowsFor = (lines, o = {}) => { const v = L.emptyRows({ cols: 80, wrap: false, fold: true, open: new Set(), utc: true, silence: true, around: false, ...o }); L.addRows(v, lines); L.addRows(v, lines); return v.rows; };
const says = (rows) => rows.map((r) => r.sep ?? (r.field ? `${r.field.k}=${r.shown}` : `${r.line.text}${r.times ? ` x${r.times}` : ""}${r.rest?.length ? ` +${r.rest.length}` : ""}`));
const type = (self, ...keys) => { for (const k of keys) V.onKey(self, /^(ctrl|cmd)-/.test(k) ? chord(k) : key(k), cx); };
const seqs = (l) => l.lines.map((x) => x.seq);
const src = (o = {}) => ({ ns: "shop", pod: "web-1", container: "app", previous: false, status: "open", cut: null, note: null, ...o });
const key = (k) => (/^[A-Z]$/.test(k) ? { key: k.toLowerCase(), keystroke: `shift-${k.toLowerCase()}`, key_char: k, modifiers: { shift: true } } : { key: k, keystroke: k, key_char: k.length === 1 ? k : undefined, modifiers: {} });

const chord = (k) => ({ key: k.at(-1), keystroke: k, modifiers: { platform: k.includes("cmd-"), control: k.includes("ctrl-"), shift: k.includes("shift-") } });

/** A view with a list `view` px high whose scroll the test sets. */
function open() {
  const self = {};
  V.init(self, cx);
  const s = { y: 0, moves: [] };
  self.vscroll = {
    release() {}, offset: () => ({ y: s.y }), viewport_size: () => ({ height: 100 }),
    content_size: () => ({ height: self.log.lines.length * 20 }),
    scroll_to_bottom() { s.y = Math.max(0, self.log.lines.length * 20 - 100); }, scroll_to_item(i) { s.y = i * 20; s.moves.push(i); },
  };
  self.scroll = s;
  return self;
}

test("lines: shown when following; else they wait, counted, and nothing shown moves", () => {
  const log = L.emptyLog();
  L.take(log, answer([line(1), line(2)]), true);
  L.take(log, answer([line(3)]), false);
  assert.deepEqual(seqs(log), [1, 2]);
  assert.equal(L.waitingCount(log), 1);
  L.resume(log);
  assert.deepEqual(seqs(log), [1, 2, 3]);
  assert.equal(L.waitingCount(log), 0);
});

test("lines: bounded both ways, and what is lost is shown as a gap", () => {
  const log = L.emptyLog();
  const many = (from, n) => Array.from({ length: n }, (_, i) => line(from + i));
  L.take(log, answer(many(1, L.HELD + 5)), true);
  assert.equal(log.lines.length, L.HELD);
  L.take(log, answer(many(60001, L.HELD), {}), false);
  L.take(log, answer(many(110001, 7)), false);
  assert.equal(log.waiting.length, L.HELD);
  assert.equal(L.waitingCount(log), L.HELD + 7);
  L.resume(log);
  assert.equal(log.lines.length, L.HELD);
  L.take(log, answer([line(120000)], { missed: 42 }), true);
  assert.deepEqual(log.lines.slice(-2).map((l) => l.gap ?? l.seq), [42, 120000]);
});

test("search text: plain, /regex/, empty", () => {
  assert.deepEqual(L.parseSearch("a.b"), { q: "a.b", re: false });
  assert.deepEqual(L.parseSearch("/a.b/"), { q: "a.b", re: true });
  assert.deepEqual(L.parseSearch("/v1/pods"), { q: "/v1/pods", re: false });
  assert.equal(L.parseSearch(""), null);
});

test("seek goes both ways and around; indexOf finds a line or its place", () => {
  const l = [1, 3, 5, 7].map((seq) => ({ seq }));
  const ok = (x) => x.seq === 3 || x.seq === 7;
  assert.equal(L.seek(l, -1, 1, ok), 1);
  assert.equal(L.seek(l, 1, 1, ok), 3);
  assert.equal(L.seek(l, 3, 1, ok), 1);
  assert.equal(L.seek(l, -1, -1, ok), 3);
  assert.equal(L.seek(l, 1, -1, ok), 3);
  assert.equal(L.seek(l, 0, 1, () => false), -1);
  assert.equal(L.seek([], -1, 1, ok), -1);
  assert.deepEqual([0, 3, 4, 9].map((s) => L.indexOf(l, s)), [0, 1, 2, 4]);
});

test("wrapping cuts a line in rows without losing a character, an emoji included", () => {
  const text = "\tabcdefgh🙂ijkl", { lines } = logOf([line(1, { text: "" }), line(2, { text })]);
  for (const cols of [5, 7, 13]) {
    const rows = rowsFor(lines, { cols, wrap: true });
    const cut = rows.filter((r) => r.line.seq === 2).map((r) => L.shownText(text).slice(r.from, r.to));
    assert.equal(cut.join(""), "    abcdefgh🙂ijkl");
    assert.ok(cut.every((x) => !/[\ud800-\udbff]$/.test(x)), String(cols));
    assert.deepEqual([L.rowOf(rows, 1), L.rowOf(rows, 2), L.rowOf(rows, 0)], [0, 1, -1]);
  }
  assert.equal(rowsFor(lines).length, 2);
});

test("a trace is folded under its first line, a repeat under the first one, and both open again", () => {
  const boom = (at, src = 0) => [line(at, { src, level: "e", text: "boom", shape: 7 }), line(at + 1, { src, level: "e", text: " at a", rest: true, shape: 8 }), line(at + 2, { src, level: "e", text: " at b", rest: true, shape: 9 })];
  const { lines } = logOf([...boom(1), ...boom(4), ...boom(7), line(10, { text: "ok", shape: 3 }), line(11, { text: "ok", shape: 3, level: "w" }), line(12, { text: "" , shape: 0 }), line(13, { text: "", shape: 0 }), line(14)]);
  const rows = rowsFor(lines);
  assert.deepEqual(says(rows), ["boom x3 +2", "ok", "ok", "", "", "line 14"], "another level, or nothing said, isn't a repeat");
  assert.equal(L.rowOf(rows, 8), 0, "a line is found where it is folded");
  assert.deepEqual(says(rowsFor(lines, { open: new Set([1]) })).slice(0, 5), ["boom +2", " at a", " at b", "boom +2", "boom +2"], "each time shows, its trace folded");
  assert.equal(rowsFor(lines, { fold: false }).length, lines.length);
  // another trace is no repeat, and a trace whose first line went by stands alone
  assert.deepEqual(says(rowsFor(logOf([line(1, { text: "boom", shape: 7 }), line(2, { rest: true, shape: 8 }), line(3, { text: "boom", shape: 7 }), line(4, { rest: true, shape: 1 }), line(5, { src: 1, rest: true })]).lines)), ["boom +1", "boom +1", "line 5"]);
});

test("rows made as lines come are those made at once, and the lines dropped take theirs", () => {
  const all = Array.from({ length: 60 }, (_, i) => line(i + 1, { shape: [7, 7, 8, 9, 9][i % 5], rest: i % 5 === 2, text: `t${[7, 7, 8, 9, 9][i % 5]}` }));
  const { lines } = logOf(all), once = says(rowsFor(lines));
  const v = L.emptyRows({ cols: 80, wrap: false, fold: true, open: new Set(), utc: true, silence: true, around: false });
  for (let n = 1; n <= lines.length; n++) L.addRows(v, lines.slice(0, n));
  assert.deepEqual(says(v.rows), once);
  L.trimRows(v, 31);
  assert.ok(v.rows[0].line.seq >= 31);
  L.addRows(v, [...lines, { ...lines[0], seq: 61, ts: 61000, text: "new", shape: 1 }]);
  assert.equal(says(v.rows).at(-1), "new");
});

test("a silence, another day and lines skipped are said between two lines", () => {
  const at = (seq, ts) => [seq, ts, 0, "", 0, `line ${seq}`, seq, []];
  const day = Date.UTC(2026, 11, 21, 23, 50), lines = logOf([at(1, day), at(2, day + 1000), at(3, day + 135000), at(4, day + 900000), at(9, day + 901000)]).lines;
  assert.deepEqual(says(rowsFor(lines)), ["line 1", "line 2", "2 min 14 s without a line", "line 3", "Tuesday 22 December", "line 4", "line 9"]);
  assert.deepEqual(says(rowsFor(lines, { silence: false, around: true })), ["line 1", "line 2", "line 3", "Tuesday 22 December", "line 4", "⋯", "line 9"]);
  // what speaks every 5 minutes isn't silent each time
  assert.deepEqual(says(rowsFor(logOf([0, 1, 2, 3].map((i) => at(i + 1, day - 3e6 + i * 300000))).lines)).filter((x) => /without/.test(x)), ["5 min without a line"]);
});

test("an open line shows its fields, one a row, a long one on several", () => {
  const { lines } = logOf([line(1, { text: JSON.stringify({ msg: "x".repeat(70), http: { status: 502 } }) }), line(2)]);
  const rows = rowsFor(lines, { open: new Set([1]) });
  assert.deepEqual(says(rows).slice(1), [`msg=${"x".repeat(50)}`, `msg=${"x".repeat(20)}`, "http.status=502", "line 2"]);
  assert.equal(L.rowOf(rows, 1), 0);
  assert.equal(L.step(rows, 0, 1), 4, "j goes from line to line");
  assert.equal(L.step(rows, 4, -1), 0);
  assert.equal(L.step(rows, 4, 1), 4);
});

test("bars: 90 at most over the period, the same in words", () => {
  const now = 1000 * 60000 + 5;
  const log = { step: 60000, steps: new Map([[1000, [3, 1, 5, 0, 2]], [998, [1, 0, 0, 0, 0]], [2, [9, 9, 9, 9, 9]]]) };
  const b = L.bars(log, 900, null, now);
  assert.equal(b.length, 16, "never finer than what kommandd counts");
  assert.deepEqual([b[15].error, b[15].warn, b[15].total, b[13].error], [3, 1, 11, 1]);
  const s = L.barsSummary(b, null, true);
  assert.equal(s.text, "4 errors · 1 warning");
  assert.equal(s.more, "in 12 lines read since 01/01 16:25 · peak at 16:40: 3 in 1 min");
  assert.equal(L.barText(b[15], true), "16:40–16:41: 3 errors, 1 warning, 11 lines");
  for (const p of [...L.PERIODS, 10800, 30 * 86400]) {
    const list = L.bars({ step: 10000, steps: new Map([[Math.floor(now / 10000), [4, 0, 0, 0, 0]]]) }, p, null, now);
    assert.ok(list.length <= 91 && list.at(-1).error === 4, `${p}: ${list.length}`);
  }
  assert.match(L.barsSummary(L.bars({ step: 60000, steps: new Map([[1000, [0, 0, 9, 0, 0]]]) }, 3600, null, now)).text, /^0 errors in 9 lines read since [\d/ ]*\d\d:\d\d$/);
});

test("notes: errors first, then what is not followed or was dropped", () => {
  const n = L.notesOf(answer([], { error: { message: "Access denied", raw: "403" }, streams: { open: 30, queued: 5, max: 30 }, notes: ["CronJobs not followed: 2"], dropped: 10, held: 50000,
    from: Date.now(), sources: [src({ pod: "a", status: "failed", note: "x" }), src({ pod: "b", cut: Date.now() }), ...["q1", "q2", "q3", "q4", "q5"].map((pod) => src({ pod, status: "queued" }))] }));
  assert.equal(n.length, 6);
  assert.ok(n.slice(0, 5).every((x) => x.bad) && !n[5].bad);
  assert.equal(n[2].text, "5 containers waiting (30 followed at a time): q1/app, q2/app, q3/app and 2 more");
  assert.match(n[2].raw, /q5\/app/);
  assert.match(n[3].text, /^Lines before \d\d:\d\d not read$/);
  assert.deepEqual(L.notesOf(null), []);
});

test("a source is named by what differs; a file has time, pod and text", () => {
  const s = { pod: "web-7d9-abc", container: "app" };
  assert.equal(L.sourceLabel(s, "web", false), "7d9-abc");
  assert.equal(L.sourceLabel({ pod: "web-5c7c48b4bd-zdcpq" }, "web", false), "zdcpq");
  assert.equal(L.sourceLabel({ pod: "web-5c7c48b4bd-zdcpq" }, null, false), "web…zdcpq");
  assert.equal(L.sourceLabel({ ...s, previous: true }, null, true), "web-7d9-abc/app (prev.)");
  assert.equal(L.fileText([{ ts: 0, src: 0, text: "a\tb" }, { gap: 3, sep: "lost: 3" }], [s], ["x\ny"]), "# x y\n1970-01-01T00:00:00.000Z web-7d9-abc/app a\tb\n# lost: 3\n");
  assert.equal(L.fileName({ name: "a/b c" }, new Date(0)), "a_b_c-1970-01-01-00-00-00.log");
});

test("what is asked: the target, the period, then the cursor, search and level", () => {
  const self = open();
  assert.deepEqual(V.openBody(self, host.props()), { ctx: "orbstack", res: "apps/v1/deployments", ns: "shop", name: "web", seconds: 900, container: "", init: false, previous: false, deep: false });
  assert.equal(V.openBody(self, { ctx: "c", app: "argo/shop", name: "shop" }).app, "argo/shop");
  self.id = "7-0"; self.cursor = 12; self.rev = 3; self.query = { q: "a&b", re: false }; self.around = 0; self.level = L.LEVELS[1];
  assert.equal(V.readPath(self), "/v1/logs/7-0?wait=20&tail=50000&cursor=12&rev=3&q=a%26b&re=false&only=true&levels=error%2Cwarn");
  // lines around: kommandd must know the last one given, in its own numbers
  L.take(self.log, answer([line(8)]), true); self.log.base = { seq: 5, sources: [], steps: new Map(), seen: new Map() };
  self.around = 3; self.level = L.LEVELS[0]; self.filters = [{ on: "http", v: "500" }, { on: "container", v: "app" }];
  const q = new URLSearchParams(V.readPath(self).split("?")[1]);
  assert.deepEqual([q.get("around"), q.get("given"), q.get("levels")], ["3", "3", null]);
  assert.deepEqual(JSON.parse(q.get("filters")), self.filters);
  // further back, the one container kept is read alone
  self.deep = true;
  assert.equal(V.openBody(self, host.props()).container, "app");
  assert.equal(V.logsSpec({ name: "web" }).props.view, "logs");
});

test("following pauses when the reader goes up, and resumes at the end", () => {
  const self = open();
  V.receive(self, answer(Array.from({ length: 20 }, (_, i) => line(i + 1))));
  V.watchScroll(self);
  assert.equal(self.scroll.y, 300);
  self.scroll.y = 200; // the wheel
  V.receive(self, answer([line(21)]));
  assert.equal(self.follow, false);
  assert.equal(L.waitingCount(self.log), 1);
  assert.equal(self.scroll.y, 200);
  self.sel = 5; self.scroll.y = 300; // a jump to a line near the end isn't the reader going there
  assert.equal(V.watchScroll(self), false);
  self.sel = null; self.scroll.y = 200; V.watchScroll(self);
  self.scroll.y = 300; // back down
  assert.equal(V.watchScroll(self), true);
  assert.ok(self.follow);
  assert.equal(self.log.lines.at(-1).seq, 21);
});

test("a search lands on its last result; n, N, ⌘G go around, e on errors, m and ' on marks, y copies, G follows", () => {
  const self = open();
  self.id = "s";
  V.receive(self, answer([line(1)]));
  V.search(self, cx, "boom");
  V.receive(self, answer([line(1, { hit: true }), line(2, { level: "e" }), line(3, { hit: true }), line(4)]));
  assert.equal(self.sel, 3);
  assert.equal(self.follow, false);
  type(self, "n"); assert.equal(self.sel, 1);
  type(self, "N"); assert.equal(self.sel, 3);
  type(self, "cmd-g"); assert.equal(self.sel, 1);
  type(self, "e"); assert.equal(self.sel, 2);
  type(self, "m", "a", "k"); assert.equal(self.sel, 1);
  type(self, "'", "a"); assert.equal(self.sel, 2);
  type(self, "y"); assert.equal(cx.copied, "line 2");
  type(self, "V", "j", "j", "y"); assert.equal(cx.copied, "line 2\nline 3\nline 4");
  assert.equal(self.anchor, null);
  type(self, "g", "g"); assert.equal(self.sel, 1);
  type(self, "g", "x"); assert.deepEqual([self.pending, self.previous], ["", false], "a key after another that means nothing does nothing");
  type(self, "G");
  assert.ok(self.follow && self.sel === null);
});

test("e without a line chosen goes to the latest error, then on from there", () => {
  const self = open();
  V.receive(self, answer([line(1, { level: "e" }), line(2), line(3, { level: "e" }), line(4)]));
  type(self, "e"); assert.equal(self.sel, 3);
  type(self, "E"); assert.equal(self.sel, 1);
  type(self, "e"); assert.equal(self.sel, 3);
});

test("the line chosen stays on screen when a notice makes the list shorter", () => {
  const self = open();
  V.receive(self, answer([1, 2, 3, 4, 5, 6, 7, 8, 9, 10].map((i) => line(i))));
  V.go(self, 5); self.vscroll.moves?.splice(0); self.scroll.moves.length = 0; self.scroll.y = 0;
  V.keepInView(self, 200); assert.equal(self.scroll.moves.length, 0, "still seen");
  V.keepInView(self, 60); assert.equal(self.scroll.moves.length, 1, "brought back");
});

test("j past the last line follows again; copying a folded trace takes all of it", () => {
  const self = open();
  V.receive(self, answer([line(1, { text: "boom" }), line(2, { text: " at a", rest: true }), line(3)]));
  type(self, "k", "k"); assert.equal(self.sel, 1);
  type(self, "y"); assert.equal(cx.copied, "boom\n at a");
  type(self, "z", "a"); assert.deepEqual([...self.open], [1]);
  type(self, "j"); assert.equal(self.sel, 2);
  type(self, "j", "j"); assert.ok(self.follow);
});

test("changing the level while looking up without a line selected shows the end, not nothing", () => {
  const self = open();
  self.id = "s";
  V.receive(self, answer([line(1), line(2)]));
  self.follow = false;
  V.onKey(self, key("i"), cx);
  V.receive(self, answer([line(2, { level: "e" })]));
  assert.deepEqual(seqs(self.log), [2]);
});

test("Esc: a key begun, the keys' list, the field, the selection, the search; then it closes, as q and :q do", () => {
  const self = open();
  self.id = "s"; V.receive(self, answer([line(1), line(2)])); self.query = { q: "x", re: false };
  const left = () => [self.pending, self.mode, self.anchor, self.query?.q ?? null, host.closed.length];
  type(self, "k", "V", "/"); self.pending = "g";
  V.back(self, cx); assert.deepEqual(left(), ["", "find", 2, "x", 0]);
  V.back(self, cx); assert.deepEqual(left(), ["", null, 2, "x", 0]);
  V.back(self, cx); assert.deepEqual(left(), ["", null, null, "x", 0]);
  type(self, "?"); V.back(self, cx); assert.deepEqual(left(), ["", null, null, "x", 0]);
  V.back(self, cx); assert.deepEqual(left(), ["", null, null, null, 0]);
  V.back(self, cx); assert.deepEqual(host.closed, ["ov1"]);
  type(self, "q"); assert.equal(host.closed.length, 2);
  type(self, ":"); V.submit(self, cx, "q"); assert.equal(host.closed.length, 3);
});

test("the ↵ that leaves the field does not open the line it lands on; the next one does", () => {
  const self = open();
  self.id = "s"; V.receive(self, answer([line(1, { text: "a" }), line(2, { text: "a" })]));
  type(self, "k", "/"); V.submit(self, cx, "a"); type(self, "enter"); // the window sends both, for one key
  assert.equal(self.open.size, 0);
  self.submitted = 0; type(self, "enter");
  assert.equal(self.open.size, 1);
});

test("in the field letters stay text", () => {
  const self = open();
  self.id = "s"; V.receive(self, answer([line(1), line(2)]));
  type(self, "/", "q", "j", "p", "V");
  assert.deepEqual([self.mode, self.previous, self.anchor, self.sel, host.closed.length], ["find", false, null, null, 0]);
});

test("the last command, by time: goes there, before the period reads further, a range narrows", () => {
  const now = Date.UTC(2026, 11, 22, 17, 45);
  const at = (v) => L.typed(v, now, true);
  assert.deepEqual(at(":17:32"), { do: "goto", at: now - 13 * 60000 });
  assert.deepEqual(at("18:00"), { do: "goto", at: now - 23.75 * 3600000 }, "the last one before now");
  assert.deepEqual(at("21/12 17:45:00"), { do: "goto", at: now - 86400000 });
  assert.deepEqual(at("31/12 10:00").at, Date.UTC(2025, 11, 31, 10));
  assert.deepEqual(at("-10m"), { do: "goto", at: now - 600000 });
  assert.deepEqual(at("17:30-17:40"), { do: "range", from: now - 900000, to: now - 300000 });
  assert.deepEqual([at("w").do, at("q").do, at("$").do], ["save", "quit", "last"]);
  for (const bad of ["25:00", "31/02 10:00", "17:40-17:30", "rm", ""]) assert.ok(at(bad).error, bad);
  const self = open(), ago = (min) => Date.now() - min * 60000;
  self.id = "s";
  V.receive(self, answer([[1, ago(10), 0, "", 0, "a", 1, []], [2, ago(5), 0, "", 0, "b", 2, []], [3, ago(1), 0, "", 0, "c", 3, []]]));
  type(self, ":"); V.submit(self, cx, "-6m");
  assert.equal(self.sel, 2);
  self.id = null; type(self, ":"); V.submit(self, cx, "-2h");
  assert.ok(self.period >= 7200 && self.period < 7300 && self.id === null, "opened again, further back");
  assert.ok(self.landing.at > 0);
});

test("filters: one more or one less, its opposite gives way, each says what it hides", () => {
  const f = { on: "http", v: "500" };
  let list = L.toggleFilter([], f);
  list = L.toggleFilter(list, { ...f, not: true });
  assert.deepEqual(list, [{ ...f, not: true }]);
  assert.deepEqual(L.toggleFilter(list, { ...f, not: true }), []);
  assert.equal(L.toggleFilter([{ on: "time", v: "1", k: "2" }], { on: "time", v: "3", k: "4" }).length, 1);
  assert.deepEqual(L.textFilter("/a|b/", true), { on: "re", v: "a|b", not: true });
  assert.equal(L.textFilter("  "), null);
  assert.deepEqual([f, { on: "text", v: "x", not: true }, { on: "field", k: "a.b", v: "1" }, { on: "pod", v: "ns/p" }].map((x) => L.filterText(x)), ["HTTP 500", 'without "x"', "a.b = 1", "p"]);
  const out = L.leftOut(L.leftOut(null, { left_out: { filters: [3, 1], level: 2, no_level: 40, search: 0 } }), { left_out: { filters: [1, 0], level: 0, no_level: 2, search: 0 } });
  assert.deepEqual(out.filters, [4, 1]);
  assert.deepEqual(L.hiddenText(out), { total: 49, text: "49 lines hidden: 5 by the filters, 2 by the level, 42 with no known level" });
});

test("a value of the line filters, hides or is searched; ⌫ and X take filters off", () => {
  const self = open();
  self.id = "s";
  const text = "status=502 path=/pay";
  V.receive(self, answer([line(1, { text })]));
  const pick = (k, name, e) => { type(self, "k", k); self.panel.q = name; V.submit(self, cx, name, e); V.receive(Object.assign(self, { cursor: null }), answer([line(1, { text })])); };
  pick(".", "path"); assert.deepEqual(self.filters, [{ on: "field", k: "path", v: "/pay" }]);
  pick(".", "status", { shift: true }); assert.equal(self.filters[1].not, true);
  pick("*", "status"); assert.equal(self.query.q, "502");
  self.query = null;
  type(self, "backspace"); assert.equal(self.filters.length, 1);
  type(self, "X"); assert.equal(self.filters.length, 0);
  // a click on a value of the open line
  self.open.add(1);
  V.clicked(self, "1:0:1", cx, true); assert.deepEqual(self.filters, [{ on: "field", k: "path", v: "/pay", not: true }]);
});

test("a jump opens what hides its line: a trace in a repeat", () => {
  const self = open(), boom = (at) => [line(at, { text: "boom", shape: 7 }), line(at + 1, { text: " at a", rest: true, shape: 8 })];
  V.receive(self, answer([...boom(1), ...boom(3), line(5)]));
  assert.equal(V.rowsOf(self).length, 2);
  V.go(self, 4);
  assert.equal(self.sel, 4);
  assert.deepEqual(V.rowsOf(self).map((r) => r.line.seq), [1, 2, 3, 4, 5]);
});

test("a loose search: ↵ goes to the line, Esc back where the reader was", () => {
  const self = open();
  self.id = "s";
  V.receive(self, answer(Array.from({ length: 40 }, (_, i) => line(i + 1))));
  V.go(self, 30); const y = self.scroll.y;
  type(self, "f");
  self.panel.items = [{ seq: 5, name: "line 5", at: [0] }, { seq: 9, name: "line 9", at: [0] }];
  type(self, "down"); V.submit(self, cx, "l9");
  assert.equal(self.sel, 9);
  V.back(self, cx);
  assert.deepEqual([self.sel, self.scroll.y, host.closed.length], [30, y, 0]);
});

test("a pod or a container is found by a few of its letters", () => {
  const s = [src({ pod: "pay-api-7d9" }), src({ pod: "pay-worker-1", container: "proxy", status: "stuck", note: "image not found" })];
  const all = L.units(s);
  assert.deepEqual(all.map((u) => u.name), ["app", "proxy", "pay-api-7d9", "pay-worker-1"]);
  assert.deepEqual(L.pick(all, "pwrk").map((u) => [u.name, u.bad]), [["pay-worker-1", true]]);
  assert.deepEqual(L.pick(all, "api pay").map((u) => u.filter), [{ on: "pod", v: "shop/pay-api-7d9" }]);
  const h = L.hues(["a", "b", "c", "d", "e", "f"]);
  assert.equal(new Set(h.values()).size, 6, "six pods, six colours");
  assert.equal(L.middle("pay-api-7747947889-dsjzx", 19), "pay-api-77…89-dsjzx");
  assert.equal(L.middle("pay-worker…zdcpq/worker", 20), "pay-wor…zdcpq/worker", "one ellipsis, not two");
});

test("time: with the day, how long ago, in UTC, its zone written", () => {
  const ts = Date.UTC(2026, 11, 22, 17, 32, 5, 41);
  assert.equal(L.timeText(ts, "time", true), "17:32:05.041");
  assert.equal(L.timeText(ts, "date", true), "22/12 17:32:05.041");
  assert.equal(L.timeText(ts, "ago", true, ts + 194000), "3 min ago");
  assert.equal(L.timeText(ts, "ago", true, ts + 11100000), "3 h ago");
  assert.equal(L.zone(true), "UTC");
  assert.match(L.zone(false), /^local time \(UTC[+−]\d/);
  assert.deepEqual([60, 900, 5400, 86400, 172800].map(L.span), ["1 min", "15 min", "90 min", "24 h", "2 d"]);
});

test("saving puts a new file in the place chosen, however large the old one, with what it holds and lacks on top", async () => {
  const self = open();
  V.receive(self, answer([line(1)], { from: Date.now(), sources: [src({ cut: Date.now() })] }));
  let done;
  const ran = [], c = { ...cx, spawn: (f) => { done = f(c); } };
  host.exec = async () => ({ code: 1, stdout: "", stderr: "execution error: User canceled. (-128)" });
  V.save(self, c); await done;
  assert.deepEqual([host.files.length, self.saving, self.flash], [0, false, null]);
  host.exec = async (cmd, args) => {
    ran.push([cmd, args]);
    return cmd === "/usr/bin/osascript" ? { code: 0, stdout: "/tmp/a b/x.log\n", stderr: "" } : { code: 0, stdout: "", stderr: "" };
  };
  V.save(self, c); await done;
  const [[part, text, expected]] = host.files;
  assert.match(part, /^\/tmp\/a b\/\.kommand-\d+\.part$/);
  assert.equal(expected, null, "never compared with the old file: the host reads 1 MiB at most");
  assert.deepEqual(ran.at(-1), ["/bin/mv", ["-f", part, "/tmp/a b/x.log"]]);
  assert.match(text, /^# Logs · Deployment web/);
  assert.match(text, /# Context: orbstack · namespace: shop\n# Period: 15 min.*\n# Level: all · search: none · filters: none\n# Warning: Lines before/);
  assert.ok(text.endsWith("\n1970-01-01T00:00:01.000Z web-1/app line 1\n"));
  // the move fails: said, and nothing left behind
  host.exec = async (cmd, args) => { ran.push([cmd, args]); return cmd === "/usr/bin/osascript" ? { code: 0, stdout: "/tmp/x.log\n", stderr: "" } : { code: cmd === "/bin/mv" ? 1 : 0, stdout: "", stderr: "denied" }; };
  V.save(self, c); await done;
  assert.equal(ran.at(-1)[0], "/bin/rm");
  assert.equal(self.flash.raw, "denied");
});

test("keys: each once, none hides the start of another, and one that does something reaches nothing underneath", () => {
  const all = Object.values(L.KEYS).flatMap(([keys]) => keys), pairs = all.filter((k) => k.length === 2);
  assert.equal(new Set(all).size, all.length);
  for (const k of pairs) assert.ok(!all.includes(k[0]), `${k}: its first key acts at once`);
  for (const [id, [keys, text, group]] of Object.entries(L.KEYS)) {
    assert.ok(text && group, id);
    for (const k of keys) {
      const c = k.length === 2 ? L.command(k[0], k[1] === "*" ? "x" : k[1]) : L.command("", k);
      assert.equal(c?.id, id, k);
    }
  }
  assert.deepEqual(L.command("m", "shift-b"), { id: "mark", arg: "B" });
  assert.equal(L.command("m", "escape"), null);
  let stopped = 0;
  const c = { ...cx, stop_propagation() { stopped++; } };
  for (const k of all.filter((k) => k.length < 3 || k.startsWith("ctrl-"))) {
    const self = open(); self.id = null; stopped = 0;
    for (const x of k.length === 2 ? [...k.replace("*", "a")] : [k]) V.onKey(self, k.startsWith("ctrl-") ? chord(x) : key(x), c);
    assert.equal(stopped, k.length === 2 ? 2 : 1, k);
  }
});

test("nothing read is never called nothing wrong", () => {
  const since = new Date(); since.setHours(0, 0, 0, 0);
  // the bars only go an hour back
  const from = L.moment(Math.max(since.getTime(), L.bars({ step: 60000, steps: new Map() }, 3600)[0].from));
  const none = L.bars({ step: 60000, steps: new Map() }, 3600);
  const cut = answer([], { from: since.getTime(), sources: [src({ cut: since.getTime() })] });
  const said = (d) => { const s = L.barsSummary(none, d); return [s.text, s.more, s.partial]; };
  assert.deepEqual(said(cut), [`0 errors in 0 lines read since ${from}`, "start not read", true]);
  assert.deepEqual(said(answer([], { from: since.getTime(), offline: { since: 1 }, sources: [src({ status: "queued" }), src({ restarted: since.getTime() })] })).slice(1), ["cluster unreachable · 1 container not read · 1 restart not read", true]);
  assert.deepEqual(said(answer([], { sources: [src()] })).slice(1), ["", false]);
  // the part of the bars nobody read is told from the calm part
  const now = 1000 * 60000 + 5, b = L.bars({ step: 60000, steps: new Map() }, 900, 995 * 60000, now);
  assert.deepEqual([b[9].unread, b[10].unread], [true, false]);
  assert.match(L.barText(b[0]), /not read$/);
  // on screen too: errors, search, and the way to read further back
  const self = open(), spawned = [];
  self.id = "s";
  V.receive(self, { ...cut, lines: [line(1)], cursor: 1, held_from: since.getTime() });
  const c = { ...cx, spawn: (f) => spawned.push(f) };
  V.onKey(self, key("e"), c);
  assert.match(self.flash.text, /^0 errors in 0 lines read since .* · start not read$/);
  self.id = null;
  V.onKey(self, key("<"), c);
  assert.equal(V.openBody(self, host.props()).deep, true);
  assert.equal(spawned.length, 1, "opened again");
});

test("a restart in the period: what it said before isn't read, that is told, and p reads it", () => {
  const at = new Date().setHours(0, 5, 0, 0);
  const n = L.notesOf(answer([], { from: at, sources: [src({ restarted: at, lost: false }), src({ pod: "b", restarted: at, lost: true }), src({ pod: "c", lost: true, status: "ended", note: "pod deleted during an interruption" })] }));
  assert.deepEqual(n.map((x) => [x.text, x.key, x.bad]), [["Restarted: web-1/app at 00:05, logs from before not read", "previous", true], ["Restarted: b/app at 00:05, some logs from before are lost", undefined, true], ["c/app: pod deleted during an interruption", undefined, true], ["Finished: c/app (pod deleted during an interruption)", undefined, false]]);
});

test("an error read but not among the lines shown is never denied, and how to reach it is said", () => {
  const self = open(), steps = [[Math.floor(Date.now() / 60000), [2, 0, 0, 0, 0]]];
  self.id = "s";
  const e = () => { type(self, "e"); return self.flash.text; };
  V.receive(self, answer([line(1)], { steps }));
  assert.equal(e(), "0 errors among the lines shown, 2 among the lines read: ctrl-l opens the whole period in nvim");
  self.filters = [{ on: "http", v: "500" }];
  assert.match(e(), /2 among the lines read: X removes the filters$/);
  self.follow = false;
  V.receive(self, answer([line(2, { level: "e" })]));
  assert.match(e(), /there are some in the new ones \(G\)$/);
});

test("no summary before anything is read, nor beside an error", () => {
  const self = open();
  const drawn = () => stub.textOf(V.render(self, cx));
  assert.doesNotMatch(drawn(), /\d error|lines? read/);
  V.receive(self, answer([], { loading: true, cursor: null })); assert.doesNotMatch(drawn(), /\d error|lines? read/);
  V.receive(self, answer([line(1)])); assert.match(drawn(), /0 errors in 0 lines read/);
  self.error = { message: "Access denied", raw: null }; assert.doesNotMatch(drawn(), /0 error/);
});

test("lines this view let go are counted, and the file says they are missing", () => {
  const many = (from, n) => Array.from({ length: n }, (_, i) => line(from + i)), log = L.emptyLog();
  L.take(log, answer(many(1, L.HELD + 5)), true);
  assert.equal(log.gone, 5);
  L.take(log, answer(many(100001, L.HELD + 7)), false);
  assert.equal(L.everything(log)[L.HELD].gap, 7, "between what shows and what waits");
  L.resume(log);
  assert.equal(log.gone, 5 + L.HELD + 7);
  const head = L.fileHead({}, { period: 900, level: L.LEVELS[0], filters: [], query: null, out: null, last: null, log });
  assert.ok(head.some((h) => /older lines are missing/.test(h)), head.join("\n"));
});

test("containers that say nothing say why, those in trouble first", () => {
  const d = answer([], { sources: [src({ pod: "done", status: "ended", note: "finished" }), src({ pod: "new", status: "starting", note: "container being created" }), src({ pod: "bad", status: "stuck", note: "can't pull the image: x" }), src()] });
  assert.deepEqual(L.silentSources(d).map((s) => [s.text, s.bad]), [["bad/app: can't pull the image: x", true], ["new/app: container being created", false], ["done/app: finished", false]]);
  assert.deepEqual(L.notesOf(d).map((n) => n.text), ["bad/app: can't pull the image: x", "No lines yet: new/app (container being created)", "Finished: done/app"]);
  const off = L.notesOf(answer([], { offline: { since: Date.now(), raw: "timeout" }, sources: [src()] }));
  assert.match(off[0].text, /^The cluster has not answered since/);
  assert.ok(off[0].bad);
});

test("lines older than those shown are announced", () => {
  const log = L.emptyLog();
  L.take(log, answer([line(1), [2, 5, 0, "", 2, "old"], [3, 6, 0, "", 3, "old, found"]]), true);
  assert.deepEqual(log.lines.map((l) => l.sep ?? l.text), ["line 1", "older lines, arrived late: web-1/app", "old", "older lines, arrived late: web-1/app", "old, found"]);
  assert.equal(log.lines.at(-1).hit, true);
  assert.equal(L.waitingCount({ lost: 0, waiting: log.lines }), 3, "a separator isn't a line");
});

test("a session forgotten: the lines, marks and place stay, nothing comes twice, later lines are numbered on", () => {
  const self = open();
  self.id = "s1";
  const sources = [src(), src({ pod: "web-2" })];
  V.receive(self, answer([line(1), line(2, { src: 1 }), line(3), line(4)], { sources, steps: [[0, [1, 0, 3, 0, 0]]] }));
  self.marks.set("a", 3); V.go(self, 3);
  L.rejoin(self.log); self.cursor = null; self.rejoined = true;
  // the new one reads the same period again, its sources in another order, and one line more
  V.receive(self, answer([[1, 2000, 0, "", 0, "line 2"], [2, 3000, 1, "", 0, "line 3"], [3, 4000, 1, "", 0, "line 4"], [4, 4000, 1, "", 0, "same ms"], [5, 9000, 0, "", 0, "new"]],
    { sources: [sources[1], sources[0]], steps: [[0, [0, 0, 4, 0, 0]]] }));
  assert.deepEqual([self.follow, self.sel, self.marks.get("a")], [false, 3, 3]);
  L.resume(self.log);
  assert.deepEqual(self.log.lines.map((l) => (l.sep ? "—" : l.text)), ["line 1", "line 2", "line 3", "line 4", "—", "same ms", "new"]);
  assert.match(self.log.lines[4].sep, /^session resumed at [\d:]+$/);
  // a new session that starts after the last line here, or holds fewer lines: a hole is possible
  for (const more of [{ start: 5000 }, { from: 5000 }, { older: 1 }]) {
    const log = logOf([line(1), line(4)]);
    L.rejoin(log); L.take(log, answer([line(6)], more), true);
    assert.match(log.lines[2].sep, /lines may be missing/, JSON.stringify(more));
  }
  assert.ok(self.log.lines.every((l, i, a) => !i || l.seq > a[i - 1].seq), "in order");
  assert.equal(self.log.sources[self.log.lines.at(-1).src].pod, "web-2");
  assert.deepEqual(self.log.steps.get(0), [1, 0, 4, 0, 0], "counted once");
  // another search reads that session from its start: nothing taken for a repeat
  self.follow = true;
  self.cursor = null;
  V.receive(self, answer([[2, 3000, 1, "", 1, "line 3"]], { sources: [sources[1], sources[0]] }));
  assert.deepEqual(self.log.lines.map((l) => l.text), ["line 3"]);
});

test("a level filter says how many lines state no level", () => {
  const self = open();
  self.id = "s"; self.level = L.LEVELS[2];
  V.receive(self, answer([line(1, { level: "e" })], { left_out: { filters: [], level: 1, no_level: 40, search: 0 } }));
  V.receive(self, answer([line(5, { level: "e" })], { left_out: { filters: [], level: 0, no_level: 2, search: 0 } }));
  assert.equal(L.hiddenText(self.out).text, "43 lines hidden: 1 by the level, 42 with no known level");
});

test("out of sight, the session is only kept; forgotten all the same, the view goes on where it was", async () => {
  host.checking = () => false;
  host.exec = async () => ({ code: 0, stdout: "tok\n", stderr: "" });
  const asked = [], self = {};
  let visible = true, reads = 0, loop, ms = 0;
  host.window = () => ({ visible });
  globalThis.fetch = async (url, o) => {
    const path = new URL(url).pathname;
    asked.push(`${o.method} ${path}`);
    const reply = (status, body) => ({ ok: status < 300, status, text: async () => (body ? JSON.stringify(body) : "") });
    if (path.endsWith("/keep")) { if (asked.filter((a) => a.endsWith("/keep")).length < 4) return reply(204); visible = true; return reply(404, { message: "Log session ended" }); }
    if (o.method === "POST") return reply(200, { id: path === "/v1/logs" && reads ? "s2" : "s1" });
    if (++reads === 1) visible = false; else if (reads === 3) self.closed = true;
    return reply(200, answer([line(reads)]));
  };
  const c = { ...cx, spawn: (f) => { loop = f(c); }, timer: { every() {}, after: (n, f) => { if (n === 200 || n === 1000) { ms += n; setImmediate(() => f(c)); } } } };
  V.init(self, c);
  self.vscroll = open().vscroll;
  await loop;
  assert.deepEqual(asked, ["POST /v1/logs", "GET /v1/logs/s1", ...Array(4).fill("POST /v1/logs/s1/keep"), "POST /v1/logs", "GET /v1/logs/s2", "GET /v1/logs/s2"]);
  assert.ok(ms >= 120000 && ms < 125000, "every 30 s");
  assert.deepEqual(self.log.lines.map((l) => (l.sep ? "—" : l.text)), ["line 1", "—", "line 2"]);
});

test("the session: opened, read, reopened when kommandd forgot it, ended with the view", async () => {
  host.checking = () => false;
  host.exec = async () => ({ code: 0, stdout: "tok\n", stderr: "" });
  const asked = [], self = {};
  let opened = 0, reads = 0, loop;
  globalThis.fetch = async (url, o) => {
    asked.push(`${o.method} ${new URL(url).pathname}`);
    const reply = (status, body) => ({ ok: status < 300, status, text: async () => (body ? JSON.stringify(body) : "") });
    if (o.method === "POST") return reply(200, { id: `s${++opened}` });
    if (o.method === "DELETE") return reply(204);
    reads++;
    if (reads === 2) return reply(404, { message: "Log session ended" });
    if (reads === 4) self.closed = true;
    return reply(200, answer([line(reads)]));
  };
  const c = { ...cx, spawn: (f) => { loop = Promise.all([loop, f(c)]); }, timer: { every() {}, after: (ms, f) => { if (ms === 200) f(c); } } };
  V.init(self, c);
  self.vscroll = open().vscroll;
  for (let i = 0; i < 20 && !self.closed; i++) await new Promise((r) => setTimeout(r, 5));
  await loop;
  assert.equal(opened, 2);
  assert.equal(self.id, "s2");
  await V.close(self);
  assert.equal(asked.at(-1), "DELETE /v1/logs/s2");
});

test("the view lives in main.js beside what it keeps there", async () => {
  const { default: Kommand } = await import("../main.js");
  const self = new Kommand(), c = { ...cx, focus_handle: () => ({ focus() {} }) };
  self.init({}, c);
  for (let i = 1; i < 3; i++) { V.receive(self.tabs[0], answer([line(i)])); assert.match(stub.textOf(self.render(c)), new RegExp(`line ${i}`)); }
});

test("renders: loading, empty, lines, wrapped, searched, paused, error", () => {
  const self = open(), t = theme();
  const ok = (what) => assert.doesNotThrow(() => V.render(self, cx), what);
  ok("loading");
  V.receive(self, answer([], { pods: 0 })); ok("no pod");
  self.cursor = null;
  V.receive(self, answer([line(1, { level: "e", hit: true, text: "Boom" }), line(2, { src: 1 })], { steps: [[Math.floor(Date.now() / 60000), [1, 1, 0, 0, 0]]], sources: [{ ns: "s", pod: "web-1", container: "a" }, { ns: "s", pod: "web-2", container: "b" }], containers: ["a", "b"], missed: 3 }));
  ok("lines");
  self.query = { q: "boom", re: false }; self.filters = [{ on: "http", v: "500", not: true }];
  const drawn = () => { ok("rows"); for (const [i, r] of V.rowsOf(self).entries()) assert.doesNotThrow(() => V.rowEl(self, t, r, i)); };
  for (const times of L.TIMES) { self.times = times; for (const wrap of [false, true]) { self.wrap = wrap; drawn(); } }
  V.go(self, 1); self.open.add(1); self.marks.set("a", 1); self.anchor = 2; drawn();
  self.anchor = null;
  for (const k of ["?", "f", ".", "*", "ctrl-k", ":", "&", "!", "/"]) { type(self, k); assert.ok(self.mode, k); ok(k); V.back(self, cx); }
  self.follow = false; V.receive(self, answer([line(9)])); ok("paused");
  self.log = L.emptyLog(); self.log.version = 99; ok("nothing left by the filters");
  self.error = { message: "x", raw: "y" }; self.showRaw = true; ok("error");
});

test("the summary counts from the start asked for; what hides lines is said once when alone; a run of before read whole is no news", () => {
  const start = new Date().setUTCHours(10, 0, 0, 0); // today: another day is written with its date
  const s = L.barsSummary([{ from: start - 240000, to: start + 60000, error: 0, warn: 0, info: 2, debug: 0, other: 0, total: 2 }], { start }, true);
  assert.match(s.text, /^0 errors in 2 lines read since 10:00/);
  const out = (o) => L.hiddenText({ filters: [], level: 0, no_level: 0, search: 0, ...o }).text;
  assert.equal(out({ search: 610 }), "610 lines hidden not matching the search");
  assert.equal(out({ filters: [3], level: 2 }), "5 lines hidden: 3 by the filters, 2 by the level");
  assert.deepEqual(L.notesOf({ sources: [src({ previous: true, status: "ended" })] }), []);
  assert.equal(L.notesOf({ sources: [src({ status: "ended" })] }).length, 1);
  const view = { period: 900, level: L.LEVELS[0], filters: [], out: { filters: [], level: 7, no_level: 0, search: 0 }, last: null, log: L.emptyLog() };
  assert.ok(L.fileHead({ name: "web" }, view).includes("7 lines hidden by the level"));
});

test("a container still being read: no zero without saying so, on screen and in the file", () => {
  const start = Date.now() - 60000, bar = [{ from: start, to: start + 60000, error: 0, warn: 0, info: 1, debug: 0, other: 0, total: 1 }];
  for (const status of ["starting", "open"]) {
    const d = { start, sources: [src(), src({ pod: "web-2", status, reading: true })] }, s = L.barsSummary(bar, d);
    assert.equal(s.partial, true, status);
    assert.match(s.more, /1 container still being read/);
    const view = { period: 900, level: L.LEVELS[0], filters: [], out: null, last: d, log: L.emptyLog() };
    assert.match(L.fileHead({}, view).join("\n"), /lines are missing/);
  }
  assert.match(L.silentSources({ sources: [src({ status: "starting", reading: true })] })[0].text, /still being read/);
  assert.equal(L.barsSummary(bar, { start, sources: [src({ status: "starting" })] }).partial, false, "nothing to read yet");
});

test("the file says when kommandd was gone, or lines were still to come", () => {
  const view = { period: 900, level: L.LEVELS[0], filters: [], out: null, last: null, log: L.emptyLog() };
  const head = (o) => L.fileHead({}, { ...view, ...o }).join("\n");
  assert.doesNotMatch(head({}), /Attention/);
  assert.match(head({ error: { message: "kommandd is not answering" } }), /kommandd is not answering.*the rest is missing/);
  assert.match(head({ last: { more: true, sources: [] } }), /lines are missing/);
});

test("a level set while kommandd is away: the next session's lines replace those of before", () => {
  const self = open(); // its list and scroll are stubs
  self.id = "x"; V.receive(self, answer([line(1, { text: "INFO ok" })]), cx);
  L.rejoin(self.log); self.id = null; self.cursor = null; self.rejoined = true;
  type(self, "i");
  self.id = "y"; V.receive(self, answer([line(1, { level: "e", text: "ERROR new" })]), cx);
  assert.deepEqual(self.log.lines.filter((l) => !l.sep).map((l) => l.text), ["ERROR new"]);
});

test("a match after a tab: the letters found, not those before", () => {
  const self = open(), t = { foreground: "f", muted: "m", dim: "d", hover: "h", selected: "s" };
  V.receive(self, answer([[...line(1, { hit: true, text: "\t\tat Boom here" }), [[5, 9]]]]), cx);
  const marked = stub.textsOn(V.rowEl(self, t, V.rowsOf(self)[0], 0), "#cba6f7");
  assert.deepEqual(marked, ["Boom"]);
});

test("a level set while kommandd is down, its session forgotten after: no line of before stays", async () => {
  const now = Date.now(); let up = true, sessions = 0;
  const res = (status, d) => ({ ok: status < 400, status, text: async () => JSON.stringify(d) });
  globalThis.fetch = async (url, o) => {
    if (!up) throw new Error("refused");
    if (o.method === "POST" && url.endsWith("/v1/logs")) return res(200, { id: `s${++sessions}` });
    if (sessions === 2 && url.includes("/s1")) return res(404, {});
    if (sessions === 1 && up === "back") return res(404, {});
    if (sessions === 1) { up = false; return res(200, answer([line(1, { text: "INFO ok" })])); }
    return res(200, answer([line(1, { level: "e", text: "ERROR new" })]));
  };
  const real = { ...cx, spawn: (f) => f(real), timer: { every() {}, after: (_ms, f) => setTimeout(() => f(real), 5) } }, self = {};
  host.checking = () => false; host.props = () => ({ view: "logs", ctx: "c", kind: "Pod", name: "web", ns: "s" });
  host.exec = async () => ({ code: 0, stdout: "tok", stderr: "" });
  V.init(self, real);
  const until = async (ok) => { for (let i = 0; i < 200 && !ok(); i++) await new Promise((r) => setTimeout(r, 5)); };
  await until(() => self.error);
  assert.ok(self.id && self.error, "down, its session not known to be lost");
  V.onKey(self, key("i"), real);
  up = "back";
  await until(() => self.log.lines.some((l) => l.text === "ERROR new"));
  self.closed = true;
  assert.deepEqual(self.log.lines.map((l) => l.sep ?? l.text), ["ERROR new"]);
});

const POD = (ns, name, of, phase = "Running", kind = "Deployment") => ({ ns, name, of, kind, phase });
const PODS = [POD("argo", "server-1-a", "server"), POD("shop", "db-0", "db", "Pending", "StatefulSet"), POD("shop", "web-1-a", "web"), POD("shop", "web-1-b", "web"), POD("shop", "once", "")];

test("a scope's choices: a workload with its pods under it, one line when it has one pod, which then stays followed", () => {
  assert.deepEqual(L.choices(PODS, "namespaces").map((x) => [x.v, x.note]), [["argo", "1 pod"], ["shop", "4 pods"]]);
  const all = L.choices(PODS, "pods", ["shop"]), at = (name) => all.find((x) => x.name === name);
  assert.deepEqual(all.map((x) => x.name), ["db-0", "web", "web-1-a", "web-1-b", "once"]);
  assert.deepEqual([at("db-0").v, at("db-0").bad, at("web").v, at("web-1-a").in, at("once").v], ["shop/db", true, "shop/web", "shop/web", "shop/once"]);
  let picks = L.togglePick(new Set(["shop/web-1-a"]), at("web"), all);
  assert.deepEqual([...picks], ["shop/web"], "the workload takes the place of its pods");
  assert.ok(L.isPicked(picks, at("web-1-b")));
  picks = L.togglePick(picks, at("web-1-a"), all);
  assert.deepEqual([...picks], ["shop/web-1-b"], "one taken out leaves the others");
  assert.deepEqual([...L.togglePick(picks, at("web-1-b"), all)], []);
  assert.deepEqual([[], ["shop/web"], ["shop/web", "shop/db"]].map((pods) => L.tabName({}, { namespaces: [], pods })), ["All logs", "web", "web +1"]);
  assert.match(L.fileHead({ ctx: "c" }, { scope: { namespaces: ["shop"], pods: [] }, period: 300, level: L.LEVELS[0], filters: [] })[1], /namespace: shop/);
});

/** The dialog on every pod, nothing answered yet. */
async function wide(more = {}) {
  host.props = () => ({ view: "logs", ctx: "orbstack", wide: true, ns: "shop", overlay: "ov1", ...more });
  const T = await import("../views/logtabs.js"), self = { handle: { focus() {} } };
  T.init(self, cx);
  return { T, self, c: cx, tab: () => self.tabs[self.at], text: () => stub.textOf(T.render(self)) };
}

test("all the logs: from the namespace shown, over 5 minutes; a choice opens another session, a chip taken off widens it", async () => {
  const { T, self, c, tab, text } = await wide(), t = tab(), body = () => V.openBody(t, t.p);
  assert.deepEqual([body().scope, body().seconds, body().res], [{ namespaces: ["shop"], pods: [] }, 300, undefined]);
  t.choice = PODS;
  V.onKey(t, chord("ctrl-k"), c);
  assert.equal(t.mode, "pods");
  assert.match(text(), /web-1-b/);
  V.check(t, V.listed(t).find((x) => x.name === "web")); V.check(t, V.listed(t).find((x) => x.name === "db-0"));
  assert.deepEqual(body().scope.pods, [], "nothing changes before ↵");
  V.submit(t, c, "");
  assert.deepEqual(body().scope, { namespaces: ["shop"], pods: ["shop/web", "shop/db"] });
  stub.click(stub.find(T.render(self), "lg-pods-shop/web-x") && T.render(self), "lg-pods-shop/web-x", c);
  assert.deepEqual(body().scope.pods, ["shop/db"], "its ✕ takes one off");
  V.onKey(t, chord("ctrl-k"), c);
  stub.click(T.render(self), "lg-p-2", c); stub.click(T.render(self), "lg-apply", c);
  assert.deepEqual(body().scope.pods, ["shop/db", "shop/web"], "with the mouse too");
  V.setScope(t, c, { namespaces: ["argo"] });
  assert.deepEqual(body().scope, { namespaces: ["argo"], pods: [] }, "pods of other namespaces go");
  const run = t.run;
  for (const off of [() => V.onKey(t, key("backspace"), c), () => stub.click(T.render(self), "lg-namespaces-argo-x", c)]) {
    off();
    assert.deepEqual([body().scope.namespaces, t.mode, t.run], [["argo"], "namespaces", run], "the last one taken off: asked, never the whole cluster");
    V.back(t, c);
    assert.deepEqual([t.mode, body().scope.namespaces], [null, ["argo"]]);
  }
  V.onKey(t, key("backspace"), c); t.panel.at = 0; V.submit(t, c, "");
  assert.deepEqual(body().scope, { namespaces: [], pods: [] }, "all, once chosen");
  V.onKey(t, chord("ctrl-n"), c); // ↵ alone takes the line it is on; Esc takes nothing
  V.submit(t, c, "");
  assert.deepEqual(body().scope.namespaces, ["argo"]);
  V.onKey(t, chord("ctrl-n"), c); V.check(t, V.listed(t)[2]); V.back(t, c);
  assert.deepEqual(body().scope.namespaces, ["argo"]);
  assert.equal(self.tabs.length, 1);
});

test("all the logs: the namespace is on the line when there are several, and the limit is always said", async () => {
  const { tab, text, c } = await wide({ ns: "" }), t = tab(); t.choice = PODS; t.panel.changed = t.panel.all = true; V.submit(t, c, ""); const two = [src({ ns: "shop" }), src({ ns: "argo", pod: "server-1" })];
  V.receive(t, answer([line(1), line(2, { src: 1 })], { sources: two, streams: { open: 2, queued: 0, max: 200 } }), c);
  assert.match(text(), /2 containers · 200 at most/);
  assert.match(stub.textOf(V.rowEl(t, theme(), V.rowsOf(t)[1], 1)), /argo/);
  V.receive(t, answer([line(3)], { sources: [two[0], { ...two[1], status: "queued" }], streams: { open: 1, queued: 1, max: 1 } }), c);
  assert.match(text(), /1 of 2 containers followed, 1 at most/);
  assert.match(text(), /server-1/, "and which one waits");
});

test("tabs: a new one asks what to follow first; one not shown counts its errors; closing keeps the others", async () => {
  const { T, self, c, tab, text } = await wide(), first = tab();
  V.receive(first, answer([line(1)]), c);
  V.onKey(first, chord("cmd-t"), c);
  assert.deepEqual([self.tabs.length, tab().mode, tab().run, first.away], [2, "pods", 0, true]);
  tab().choice = PODS; tab().panel.items = L.choices(PODS, "pods");
  V.check(tab(), tab().panel.items[0]); V.submit(tab(), c, "");
  assert.deepEqual([tab().scope.pods, tab().run], [["argo/server"], 1], "read once, for what was chosen");
  V.receive(first, answer([line(2, { level: "e" }), line(3)]), c);
  assert.match(text(), /server.*shop.*✕ 1|shop.*✕ 1.*server/s);
  type(tab(), "g", "t");
  assert.deepEqual([tab() === first, first.unseen, first.away], [true, 0, false]);
  T.shut(self, first, c);
  assert.deepEqual([self.tabs.length, tab().scope.pods[0], tab().away, first.closed], [1, "argo/server", false, true]);
  for (let i = 0; i < 9; i++) T.add(self, c);
  assert.equal(self.tabs.length, T.MAX_TABS);
  T.shut(self, tab(), c);
  assert.equal(self.tabs.length, T.MAX_TABS - 1);
});

test("no namespace shown: which one is asked first, ↵ takes one, all only when said, Esc closes", async () => {
  const open = async () => { const w = await wide({ ns: "" }), t = w.tab(); t.choice = PODS; V.enter(t, cx, "namespaces"); w.text(); return { ...w, t }; };
  const { t, text } = await open();
  assert.deepEqual([t.defer, t.run, V.listed(t).map((x) => x.name)], ["namespaces", 0, ["All namespaces", "argo", "shop"]]);
  assert.match(text(), /Follow which namespaces/);
  V.start(t, cx, true);
  assert.equal(t.run, 0, "nothing is read before the choice");
  V.check(t, V.listed(t)[1]); V.check(t, V.listed(t)[1]); // checked, then not
  V.submit(t, cx, "");
  assert.deepEqual([t.scope.namespaces, t.run, t.defer], [["argo"], 1, null]);
  const all = (await open()).t;
  all.panel.at = 0; V.submit(all, cx, "");
  assert.deepEqual([all.scope, all.run], [{ namespaces: [], pods: [] }, 1]);
  const typed = (await open()).t;
  typed.panel.q = "a";
  assert.ok(!V.listed(typed).some((x) => x.all), "typing never lands on all");
  Object.assign(typed.panel, { items: null, error: "Access denied", typed: true, q: "shop", at: 0 });
  V.submit(typed, cx, "shop");
  assert.deepEqual(typed.scope.namespaces, ["shop"], "typed, when they can't be listed");
  const w = await open();
  V.back(w.t, cx);
  assert.deepEqual([w.t.run, host.closed.at(-1)], [0, "ov1"]);
  const two = await wide(); two.T.add(two.self, cx); V.back(two.tab(), cx);
  assert.deepEqual([two.self.tabs.length, two.tab().away], [1, false], "in a new tab, only the tab");
});

test("the Logs page: Esc closes nothing, and its first tab follows the cluster and namespace, but not over a scope chosen by hand", async () => {
  const T = await import("../views/logtabs.js"), { host, setShared } = await import("./stub-host.js");
  const c = { notify() {}, spawn() {}, stop_propagation() {}, bind_keys() {}, timer: { every: () => ({ cancel() {} }), after() {} } };
  host.props = () => ({ view: "logs" }); setShared("kommand.ctx", "dev"); setShared("kommand.ns", "shop");
  const self = { handle: { focus() {} } }; T.init(self, c);
  assert.deepEqual([self.tabs[0].p.ctx, self.tabs[0].scope.namespaces], ["dev", ["shop"]]);
  const closed = host.closed.length; V.back(self.tabs[0], c); T.shut(self, self.tabs[0], c);
  assert.deepEqual([host.closed.length, self.tabs.length], [closed, 1]);
  setShared("kommand.ns", "data"); T.follow(self, c); assert.deepEqual(self.tabs[0].scope.namespaces, ["data"]);
  self.tabs[0].scope = { namespaces: ["a", "b"], pods: [] };
  setShared("kommand.ns", "shop"); T.follow(self, c); assert.deepEqual(self.tabs[0].scope.namespaces, ["a", "b"]);
  setShared("kommand.ctx", "live"); T.follow(self, c); assert.deepEqual([self.tabs[0].p.ctx, self.tabs[0].scope.namespaces], ["live", ["shop"]]);
});

test("the page: g and ctrl-w lead out of the logs as on any page, their own pairs stay theirs; Esc gives up only that", async () => {
  const T = await import("../views/logtabs.js"), c = { ...cx }, self = { handle: { focus() {} } };
  host.props = () => ({ view: "logs" }); stub.setShared("kommand.ctx", "dev"); stub.setShared("kommand.ns", "shop"); T.init(self, c);
  const press = (...ks) => ks.forEach((k) => T.onKey(self, k.startsWith("ctrl-") ? chord(k) : key(k), c));
  host.runs = []; press("ctrl-w", "h");
  assert.deepEqual(host.runs, [["pane.go", { direction: "left" }]]);
  host.runs = []; press("g", "x");
  assert.deepEqual(host.runs, [["kommand.terminalpage", undefined]]);
  host.runs = []; press("g", "g", "ctrl-w");
  assert.equal(self.host.cancel(c), true); assert.equal(self.host.cancel(c), false);
  press("h"); assert.deepEqual(host.runs, []);
});

test("the host gives the page the keyboard: a chooser keeps its field; one tab alone, the next tab is the next page", async () => {
  const T = await import("../views/logtabs.js"), self = { handle: { focus() {} } }; let held = 0;
  host.props = () => ({ view: "logs" }); stub.setShared("kommand.ctx", "dev"); stub.setShared("kommand.ns", "shop"); T.init(self, { ...cx });
  const tab = self.tabs[0]; tab.input = { focus() { held++; } };
  T.command(self, "focus"); assert.equal(held, 0);
  tab.mode = "pods"; T.command(self, "focus"); assert.equal(held, 1);
  host.runs = []; self.host.turn(1, cx); assert.deepEqual(host.runs, [["kommand.next", undefined]]);
});
