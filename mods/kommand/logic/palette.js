// The accents every screen uses, taken from the theme shown. Red, yellow and green say a state, so they stay
// red, yellow and green even in a theme whose own are not (a grey one, a sepia one), and each is
// readable as text on that theme's background. Pure (test/palette.test.js); views/look.js keeps the result.

import { contrast, readable as blend } from "./contrast.js";

const rgb = (hex) => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16));
const hex = (c) => "#" + c.map((v) => Math.round(Math.min(255, Math.max(0, v))).toString(16).padStart(2, "0")).join("");
export const mix = (a, b, k) => { const y = rgb(b); return hex(rgb(a).map((v, i) => v + (y[i] - v) * k)); };

const luminance = (c) => contrast(c, "#000000") * 0.05 - 0.05;
export const isLight = (c) => luminance(c) > 0.18;

function hsl(c) {
  const [r, g, b] = rgb(c).map((v) => v / 255), max = Math.max(r, g, b), min = Math.min(r, g, b), d = max - min, l = (max + min) / 2;
  if (!d) return [0, 0, l];
  const h = max === r ? ((g - b) / d + 6) % 6 : max === g ? (b - r) / d + 2 : (r - g) / d + 4;
  return [h * 60, d / (1 - Math.abs(2 * l - 1)), l];
}
const fromHsl = ([h, s, l]) => { const a = s * Math.min(l, 1 - l), f = (n) => { const k = (n + h / 30) % 12; return 255 * (l - a * Math.max(-1, Math.min(k - 3, 9 - k, 1))); }; return hex([f(0), f(8), f(4)]); };

/** `c`, moved towards white or black until it reads on `bg`. */
export const readable = (c, bg) => blend(c, bg, isLight(bg) ? "#000000" : "#ffffff");

// each state's hues (degrees, from may be below 0), and the colour when the theme's own isn't one of them
const STATES = { RED: ["ansi1", -35, 22, "#f38ba8"], YELLOW: ["ansi3", 28, 68, "#f9e2af"], GREEN: ["ansi2", 75, 175, "#a6e3a1"] };
const ORANGE = 23;

// the colours of code: [the theme's, the one for a theme without that colour (a grey one)]
const CODE = { blue: ["ansi4", "#89b4fa"], green: ["ansi2", "#a6e3a1"], yellow: ["ansi3", "#f9e2af"], pink: ["ansi5", "#f5c2e7"], teal: ["ansi6", "#94e2d5"] };
export const codeHues = (t) => Object.fromEntries(Object.entries(CODE).map(([name, [key, fallback]]) => {
  const c = /^#[0-9a-f]{6}/i.test(t[key] ?? "") ? t[key].slice(0, 7) : fallback;
  return [name, readable(hsl(c)[1] >= 0.25 ? c : fallback, t.background)];
}));

/** { MAUVE (actions), PEACH (prod), RED, YELLOW, GREEN, INK (text on any of them) } for the colours of theme(). */
export function paletteOf(t) {
  const bg = t.background, out = {};
  for (const [name, [key, from, to, fallback]] of Object.entries(STATES)) {
    const c = /^#[0-9a-f]{6}/i.test(t[key] ?? "") ? t[key].slice(0, 7) : fallback, [h, s] = hsl(c), hue = h > 180 ? h - 360 : h;
    out[name] = readable(s >= 0.25 && hue >= from && hue <= to ? c : fallback, bg);
  }
  const [, rs, rl] = hsl(out.RED), [, ys, yl] = hsl(out.YELLOW);
  out.PEACH = readable(fromHsl([ORANGE, Math.max(0.6, (rs + ys) / 2), (rl + yl) / 2]), bg);
  out.MAUVE = readable(t.accent.slice(0, 7), bg);
  out.INK = isLight(bg) ? "#ffffff" : "#11111b";
  return out;
}
