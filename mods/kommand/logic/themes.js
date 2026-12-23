// The theme gallery's list: order, search and the dark / light split. Pure (test/themes.test.js).
export const MODES = ["all", "dark", "light"];
export const half = (t) => (t.dark ? "dark" : "light");

// The host's localeCompare ignores its options, so: a lowercased key, runs of digits zero-padded.
const key = (s) => s.toLowerCase().replace(/\d+/g, (d) => d.padStart(8, "0"));
export const sortThemes = (list) => list.map((t) => [key(t.name), t]).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)).map(([, t]) => t);
export const matching = (list, text) => { const f = text.trim().toLowerCase(); return f ? list.filter((t) => t.name.toLowerCase().includes(f)) : list; };
export const inMode = (list, mode) => (mode === "all" ? list : list.filter((t) => half(t) === mode));
