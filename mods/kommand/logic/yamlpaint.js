// YAML as coloured pieces, for the texts only read (views/reader.js): the editor's own grammar gives keys and
// values one colour. Line by line, by what kubectl, helm and kubeseal write; what it doesn't know stays plain.
// The pieces of a line, joined, are always that line. Pure (test/yamlpaint.test.js).

const KEY = /^("(?:[^"\\]|\\.)*"|'(?:[^']|'')*'|[^\s"'[\]{},#&*!|>%@`-](?:[^:#]|:(?!\s|$)|(?<!\s)#)*|-(?!\s)(?:[^:#]|:(?!\s|$))*)(\s*:)(?=\s|$)/;
const FLOW = /("(?:[^"\\]|\\.)*"|'(?:[^']|'')*')|([[\]{},]|(?<=["']):|:(?=\s|$))|(\s+)|((?:[^\s[\]{},:"']|:(?!\s|$)|["'])(?:[^[\]{},:]|:(?!\s|$))*)/g;

function plain(text, key) {
  if (/^[-+]?(\d[\d_]*(\.\d+)?|\.\d+)(e[-+]?\d+)?$/i.test(text)) return "number";
  if (/^(true|false|yes|no|on|off)$/i.test(text)) return "bool";
  if (/^(null|~)$/i.test(text)) return "bool";
  if (/^<masked\b/.test(text)) return "mask";
  return key === "kind" ? "type" : "text";
}

/** Where the quoted text that starts at 0 (or goes on, when `on`) ends; -1 when it goes on under this line. */
function endOf(s, q, on) {
  for (let i = on ? 0 : 1; i < s.length; i++) {
    if (q === '"' && s[i] === "\\") i++;
    else if (s[i] === q) { if (q === "'" && s[i + 1] === "'") i++; else return i + 1; }
  }
  return -1;
}

function flow(s, out) {
  const parts = [...s.matchAll(FLOW)];
  parts.forEach(([all, quoted, punct, space], i) => {
    if (punct || space) { out.push([punct ? "punct" : "text", all]); return; }
    const next = parts[i + 1]?.[2] ? parts[i + 1] : parts[i + 2], isKey = next?.[0] === ":" && (parts[i + 1] === next || Boolean(parts[i + 1]?.[3]));
    out.push([isKey ? "key" : quoted ? "text" : plain(all.trim()), all]);
  });
}

/** What follows the key or the dash; returns what goes on under this line: {quote} or {block: true}. */
function value(s, key, out) {
  const [lead] = /^\s*/.exec(s);
  if (lead) out.push(["text", lead]);
  s = s.slice(lead.length);
  if (!s) return null;
  if (s[0] === "#") { out.push(["comment", s]); return null; }
  const mark = /^[&*!]\S*/.exec(s);
  if (mark) { out.push(["mark", mark[0]]); return value(s.slice(mark[0].length), key, out); }
  const block = /^[|>][-+\d]*(?=\s|$)/.exec(s);
  if (block) { out.push(["punct", block[0]]); value(s.slice(block[0].length), key, out); return { block: true }; }
  if (s[0] === '"' || s[0] === "'") {
    const end = endOf(s, s[0]);
    out.push(["text", end < 0 ? s : s.slice(0, end)]);
    if (end < 0) return { quote: s[0] };
    return value(s.slice(end), key, out);
  }
  const at = s.search(/\s#/), body = at < 0 ? s : s.slice(0, at);
  if (/^[[{]/.test(body)) flow(body, out); else out.push([plain(body.trim(), key), body]);
  if (at >= 0) value(s.slice(at), key, out);
  return null;
}

/** Each line of `text` as [[kind, piece]…]; kinds: key, text, number, bool, type, mask, mark, punct, comment, block. */
export function paint(text) {
  let open = null; // what the lines under belong to: {quote}, or {block, indent}
  return text.split("\n").map((line) => {
    const out = [], indent = /^ */.exec(line)[0].length;
    if (open?.block) {
      if (!line.trim() || indent > open.indent) {
        if (!/^\s*[{[]"/.test(line)) return [["block", line]];
        out.push(["text", line.slice(0, indent)]); flow(line.slice(indent), out); // JSON kept in a text, as kubectl does
        return out;
      }
      open = null;
    }
    if (open?.quote) {
      const end = endOf(line, open.quote, true);
      out.push(["text", end < 0 ? line : line.slice(0, end)]);
      if (end >= 0) { open = null; value(line.slice(end), "", out); }
      return out;
    }
    let rest = line.slice(indent), at = indent;
    if (indent) out.push(["text", line.slice(0, indent)]);
    if (/^(---|\.\.\.)(\s|$)/.test(line)) { out.push(["punct", line]); return out; }
    for (let m; (m = /^-(\s+|$)/.exec(rest));) { out.push(["punct", m[0]]); if (rest.length > m[0].length) at += m[0].length; rest = rest.slice(m[0].length); }
    const k = KEY.exec(rest);
    if (k) { out.push(["key", k[1]], ["punct", k[2]]); rest = rest.slice(k[0].length); }
    const next = value(rest, k?.[1] ?? "", out);
    // under `- |` the text is indented from the dash, under `- key: |` from the key
    open = next?.block ? { block: true, indent: k ? at : indent } : next;
    return out;
  });
}

/** A line's pieces cut in rows of `cols` characters. */
export function wrap(pieces, cols) {
  const rows = [[]];
  let left = cols;
  for (let [kind, s] of pieces) {
    while (s.length > left) { if (left) rows.at(-1).push([kind, s.slice(0, left)]); s = s.slice(left); rows.push([]); left = cols; }
    if (s) { rows.at(-1).push([kind, s]); left -= s.length; }
  }
  return rows;
}

/** A text to read, not YAML: its headings stand out, the rest is plain. Same pieces as `paint`. */
export const prose = (text) => text.split("\n").map((l) => [[/^#{1,6} /.test(l) ? "key" : /^<\/?cluster-data/.test(l) ? "comment" : "block", l]]);
/** `wrap` for it: between words; one longer than a row is cut. */
export function wrapWords([[kind, s]], cols) {
  const rows = [];
  while (s.length > cols) {
    const at = s.lastIndexOf(" ", cols - 1) + 1, n = at > 0 && s.slice(0, at).trim() ? at : cols;
    rows.push([[kind, s.slice(0, n)]]); s = s.slice(n);
  }
  return [...rows, s ? [[kind, s]] : []];
}

/** Pieces with a third item where a match falls: 1, or 2 for the current one. `from` is their place in the text. */
export function marked(pieces, from, list, current) {
  const out = [];
  for (const [kind, s] of pieces) {
    const end = from + s.length;
    let at = from;
    for (const m of list) {
      if (m[1] <= at || m[0] >= end) continue;
      const a = Math.max(at, m[0]), b = Math.min(end, m[1]);
      if (a > at) out.push([kind, s.slice(at - from, a - from)]);
      out.push([kind, s.slice(a - from, b - from), m === current ? 2 : 1]);
      at = b;
    }
    if (at < end) out.push([kind, s.slice(at - from)]);
    from = end;
  }
  return out;
}
