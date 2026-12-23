// The sizes of a page's sections (views/split.js), the pure parts (test/split.test.js).

export const HANDLE = 7; // the divider: a thin line in a strip wide enough to catch

/**
 * The first section's size in a room of `room` px: `share` of it once the person chose one, else `at`, in px or, up to 1, as a share. Each side keeps
 * its least size, [first, second]; in a room too small for both (isCramped), they share it as those do.
 */
export function sizeIn(room, share, at, [a, b]) {
  const free = Math.max(0, room - HANDLE);
  if (free < a + b) return Math.round((free * a) / (a + b));
  return Math.round(Math.max(a, Math.min(free - b, Number.isFinite(share) ? share * room : at <= 1 ? at * room : at)));
}

export const isCramped = (room, [a, b]) => room - HANDLE < a + b;

/** The section `space` enlarges next, null for all of them again. */
export const nextZoom = (ids, zoom) => ids[ids.indexOf(zoom) + 1] ?? null;

/** What a key does to the sections: {zoom}, {reset} or {axis, by} (by: a share of the room); null for any other key. */
export const layoutKey = (k) => ({
  space: { zoom: true }, "alt-backspace": { reset: true },
  "alt-left": { axis: "x", by: -0.04 }, "alt-right": { axis: "x", by: 0.04 }, "alt-up": { axis: "y", by: -0.04 }, "alt-down": { axis: "y", by: 0.04 },
})[k] ?? null;
