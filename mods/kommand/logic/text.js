// Text from the cluster or from a model, made readable for what it is (test/text.test.js).

// an emoji's own joiners and selectors stay
const ODD = /(\p{Extended_Pictographic}\uFE0F?(?:\u200D\p{Extended_Pictographic}\uFE0F?)*)|[\p{Cc}\p{Cf}\p{Zs}\p{Zl}\p{Zp}\u034F\u115F\u1160\u17B4\u17B5\u180B-\u180F\u2800\u3164\uFE00-\uFE0F\uFFA0\u{E0100}-\u{E01EF}]/gu;

/**
 * A character that can't be seen, or that makes the text read otherwise (control, bidi, zero width), as
 * ⟨U+202E⟩: what is read is what is applied. `spaces`: the unusual ones too, for a diff; some languages use them.
 * kommandd does the same (ops::visible).
 */
export const visible = (text, spaces = false) => String(text ?? "").replace(ODD, (c, emoji) =>
  (emoji || c === " " || c === "\n" || c === "\t" || (!spaces && /\p{Zs}/u.test(c)) ? c : `⟨U+${c.codePointAt(0).toString(16).toUpperCase().padStart(4, "0")}⟩`));

/** 2026-12-22 19:57, local time. By hand: the app's engine ignores the options of toLocaleString. */
export const stamp = (when) => {
  const d = new Date(when), two = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())} ${two(d.getHours())}:${two(d.getMinutes())}`;
};
