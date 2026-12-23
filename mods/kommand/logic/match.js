/** Rows matching `filter`: exact names first (`po`, `pods`, `Pod`), then those starting with it, then the rest. */
export function matching(items, filter) {
  const f = filter.trim().toLowerCase();
  if (!f) return items;
  const rank = (i) => (i.exact?.includes(f) || i.label.toLowerCase() === f ? 0 : i.label.toLowerCase().startsWith(f) || i.words.startsWith(f) ? 1 : 2);
  return items.filter((i) => i.words.includes(f) || i.label.toLowerCase().includes(f))
    .map((i, n) => [rank(i), n, i]).sort((a, b) => a[0] - b[0] || a[1] - b[1]).map((x) => x[2]);
}
