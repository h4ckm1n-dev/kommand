// Small text reads from 4.5:1 up (WCAG AA).
const parse = (hex) => (/^#[0-9a-f]{6}/i.test(hex ?? "") ? [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16)) : null);
const light = (c) => c.map((v) => v / 255).map((v) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4)).reduce((sum, v, i) => sum + v * [0.2126, 0.7152, 0.0722][i], 0);
export const contrast = (a, b) => { const [x, y] = [light(parse(a)), light(parse(b))]; return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05); };

/** `color`, moved towards `ink` just enough to read on `paper`; as it is when it does, or isn't a plain hex. */
export function readable(color, paper, ink) {
  const [c, i] = [parse(color), parse(ink)];
  if (!c || !i || !parse(paper)) return color;
  for (let k = 0; k <= 20; k++) {
    const mixed = `#${c.map((v, n) => Math.round(v + ((i[n] - v) * k) / 20).toString(16).padStart(2, "0")).join("")}`;
    if (contrast(mixed, paper) >= 4.5) return k ? mixed : color;
  }
  return ink;
}
