// Inside one log line: what an operator looks for (status, duration, address, keys…), its fields, and the
// pieces to draw it in. Pure (test/logline.test.js). The host's engine is slow: only shown lines come here.

// In this order: what a URL or a string holds isn't looked at again.
const TOKEN = new RegExp([
  String.raw`(?<url>\bhttps?:\/\/[^\s"'<>]+)`,
  String.raw`(?<time>\b\d{4}[-/]\d\d[-/]\d\d[T ]\d\d:\d\d:\d\d(?:[.,]\d+)?(?:Z\b|[+-]\d\d:?\d\d)?)`,
  String.raw`(?<key>"[^"\\]{1,80}"(?=\s*:)|\b[A-Za-z_][\w.-]*(?==[^=\s]))`,
  String.raw`(?<req>"(?:GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS) [^"]*")`, // an access log's: only its method stands out
  String.raw`(?<str>"(?:[^"\\]|\\.)*")`,
  String.raw`(?<method>\b(?:GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS)\b(?= ))`,
  String.raw`(?<ip>\b\d{1,3}(?:\.\d{1,3}){3}(?::\d{1,5})?\b)`,
  String.raw`(?<dur>\b\d+(?:\.\d+)?(?:ns|µs|us|ms|s|min|h)\b)`,
  String.raw`(?<id>\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b)`,
].join("|"), "g");
/** A number that is an HTTP status because of what stands before it. */
const STATUS = /(?:HTTP\/\d(?:\.\d)?"?\s+|\b(?:status|status_code|statusCode|http_status|code)"?\s*[=:]\s*"?|\|\s*)([1-5]\d\d)(?=$|[\s",}|])/g;
const LOOKED_AT = 4000; // characters of a line

/** [{at, end, kind}], in order, none over another. A status has `kind` "ok", "warn" (4xx) or "bad" (5xx). */
export function tokens(text) {
  const s = text.slice(0, LOOKED_AT), status = new Map();
  for (const m of s.matchAll(STATUS)) {
    const at = m.index + m[0].length - 3;
    status.set(at, { at, end: at + 3, kind: m[1] >= "500" ? "bad" : m[1] >= "400" ? "warn" : "ok" });
  }
  const out = [];
  for (const m of s.matchAll(TOKEN)) {
    const kind = Object.keys(m.groups).find((k) => m.groups[k] !== undefined);
    if (kind === "req") out.push({ at: m.index + 1, end: m.index + m[0].indexOf(" "), kind: "method" });
    else out.push({ at: m.index, end: m.index + m[0].length, kind });
  }
  for (const x of status.values()) if (!out.some((o) => o.at < x.end && o.end > x.at)) out.push(x);
  return out.sort((a, b) => a.at - b.at);
}

function flatten(v, path, out) {
  for (const [k, x] of Object.entries(v)) {
    if (out.length >= 80) return;
    const p = path ? `${path}.${k}` : k;
    if (x && typeof x === "object" && !Array.isArray(x)) flatten(x, p, out);
    else out.push({ k: p, v: typeof x === "string" ? x : JSON.stringify(x) });
  }
}

const PAIR = /(?:^|[\s,({[])([A-Za-z_][\w.-]*)=("(?:[^"\\]|\\.)*"|[^\s,;)}\]"]+)/g;

/** What can be filtered on in a line: [{k, v}], from JSON or key=value; else its bare values {k: null, v}. */
export function fields(text) {
  const out = [], t = text.trim();
  if (t.startsWith("{")) {
    try { flatten(JSON.parse(t), "", out); return out; } catch { /* cut, or not JSON */ }
  }
  for (const m of text.slice(0, LOOKED_AT).matchAll(PAIR)) {
    out.push({ k: m[1], v: m[2].startsWith('"') ? m[2].slice(1, -1).replace(/\\(.)/g, "$1") : m[2] });
  }
  for (const x of tokens(text)) {
    const v = text.slice(x.at, x.end);
    if (["ip", "id", "url"].includes(x.kind) && !out.some((f) => f.v.includes(v))) out.push({ k: null, v });
    if (["ok", "warn", "bad"].includes(x.kind) && !out.some((f) => f.v === v)) out.push({ k: "http", v });
  }
  return out;
}

/**
 * `text` from `from` to `to`, cut where its look changes: [{text, kind, style, on}]. `styles`: the application's own
 * colours, [[at, end, style]]; they win over `toks`. `marks`: [[at, end]] found by the search.
 */
export function pieces(text, from, to, toks, styles = [], marks = []) {
  const cuts = new Set([from, to]);
  const add = (a, b) => { if (b > from && a < to) { cuts.add(Math.max(a, from)); cuts.add(Math.min(b, to)); } };
  for (const x of toks) add(x.at, x.end);
  for (const [a, b] of styles) add(a, b);
  for (const [a, b] of marks) add(a, b);
  const at = [...cuts].sort((a, b) => a - b), out = [];
  const over = (list, p) => list.find(([a, b]) => a <= p && p < b);
  for (let i = 0; i + 1 < at.length; i++) {
    const p = at[i], style = over(styles, p)?.[2] ?? null;
    out.push({
      text: text.slice(p, at[i + 1]), style, on: over(marks, p) !== undefined,
      kind: style === null ? toks.find((x) => x.at <= p && p < x.end)?.kind ?? null : null,
    });
  }
  return out;
}
