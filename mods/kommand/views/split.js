// Sections one can resize and enlarge, the same on every page. A page exports sections(self) → [[id, label]], those it draws now,
// in the order `space` enlarges them, draws each pair with split(), and may bring its selection back into view with resized(self). A divider is dragged, or moved by ⌥ and an arrow; a double
// click, or ⌥⌫ for the whole page, gives the usual sizes back. Sizes are shares of the page, kept in the shared "kommand.layout"; an
// enlarged section (self.zoom) is not kept. The keys come from views/frame.js. Not the host's h_resizable: it keeps its sizes to
// itself, so no key could move them.
import { div } from "gpui-kit";
import { h_flex, v_flex } from "gpui-base";
import { shared, setShared, settings } from "herdr";
import { HANDLE, sizeIn, isCramped, nextZoom, layoutKey } from "../logic/split.js";
import { MAUVE, SIZE, keyCap } from "./look.js";

const STORE = "kommand.layout";
const sectionsOf = (self) => self.copy?.view?.sections?.(self) ?? [];
const nameOf = (self, id) => `${self.copy?.name ?? "page"}.${id}`;
const kept = () => { const v = shared(STORE); return v && typeof v === "object" ? v : {}; };
const shareOf = (self, id) => (self.drag?.id === id ? self.drag.share : kept()[nameOf(self, id)]);
const keep = (self, id, share) => { const all = { ...kept() }; if (share === null) delete all[nameOf(self, id)]; else all[nameOf(self, id)] = share; setShared(STORE, all); };

/** The enlarged section, null when all are shown or when it is no longer drawn. */
export const zoomOf = (self) => (self.zoom && sectionsOf(self).some(([id]) => id === self.zoom) ? self.zoom : null);
export const unzoom = (self) => { const was = zoomOf(self); self.zoom = null; if (was) resized(self); return Boolean(was); };

const roomOf = (self, s) => self.rooms?.[s.id] ?? s.room;
/** The first section's size, in px: `s` as split() takes it. */
export const sizeOf = (self, s) => sizeIn(roomOf(self, s), shareOf(self, s.id), s.at, s.min);

/**
 * Two sections and their divider. `s`: {id, axis: "x" side by side or "y" one over the other, room: px there is until it is
 * measured, at: the first one's usual px or share, min: [px, px]}; `a` and `b`: {ids: the sections inside, el(): the element, which fills its place}.
 */
export function split(self, t, s, a, b) {
  const zoom = zoomOf(self), whole = zoom && [a, b].find((x) => x.ids.includes(zoom));
  if (whole) return whole.ids.length > 1 ? whole.el() : side(self, t, whole, true).size_full();
  const x = s.axis === "x", size = sizeOf(self, s), dragged = self.drag?.id === s.id;
  (self.splits ??= []).push(s);
  const first = side(self, t, a), second = side(self, t, b).flex_1().min_w(0).min_h(0);
  const line = div().bg(dragged ? MAUVE : t.border), grip = div().id(`split-${s.id}`).flex_none().flex().items_center().justify_center()
    .hover((st) => st.bg(`${MAUVE}4d`))
    .on_mouse_down("left", (e, cx) => {
      cx.stop_propagation(); self.handle?.focus();
      if (e.click_count === 2) { self.drag = null; keep(self, s.id, null); resized(self); } else if (!isCramped(roomOf(self, s), s.min)) self.drag = { id: s.id, share: size / roomOf(self, s) };
      cx.notify();
    });
  return (x ? h_flex().items_stretch() : v_flex()).id(`split-in-${s.id}`).size_full().min_h(0).min_w(0)
    .on_size_change((box, cx) => { const px = (x ? box.width : box.height) / (settings()?.zoom || 1); if (self.rooms?.[s.id] !== px) { self.rooms = { ...self.rooms, [s.id]: px }; cx.notify(); } })
    .when(dragged, (el) => (x ? el.cursor_col_resize() : el.cursor_row_resize())
      .on_window_mouse_move((e, cx) => {
        if (!self.drag) return;
        if (e.pressed_button !== "left") { drop(self); cx.notify(); return; } // released where no one heard it
        const share = x ? e.local_position.x / e.bounds.width : e.local_position.y / e.bounds.height, room = roomOf(self, s);
        self.drag = { id: s.id, moved: true, share: sizeIn(room, share, s.at, s.min) / room };
        cx.notify();
      })
      .on_window_mouse_up("left", (_e, cx) => { drop(self); cx.notify(); }))
    .child(x ? first.w(size).h_full().flex_none() : first.h(size).w_full().flex_none())
    .child(x ? grip.w(HANDLE).h_full().cursor_col_resize().child(line.w(1).h_full()) : grip.h(HANDLE).w_full().cursor_row_resize().child(line.h(1).w_full()))
    .child(second);
}
/** The end of a drag: a mere click on the divider keeps nothing. */
function drop(self) {
  if (self.drag?.moved) keep(self, self.drag.id, self.drag.share);
  self.drag = null;
  resized(self);
}
const resized = (self) => self.copy?.view?.resized?.(self);

/** A section, with what enlarges it while the pointer is over it; enlarged, a line on top says which one it is and gives the others back. */
function side(self, t, x, zoomed = false) {
  const list = sectionsOf(self), id = x.ids[0], at = list.findIndex(([i]) => i === id), one = x.ids.length === 1 && at >= 0;
  const press = (zoom) => (_e, cx) => { self.zoom = zoom; self.over = null; self.handle?.focus(); cx.notify(); };
  if (zoomed && list.length > 1) {
    const hint = (glyph, text) => h_flex().gap(5).items_center().child(keyCap(t, glyph)).child(text);
    return v_flex().child(h_flex().id(`zoom-${id}`).h(34).flex_none().px(20).gap(14).items_center().border_b_1().border_color(t.border).text_size(SIZE.small).text_color(t.dim)
      .cursor_pointer().hover((s) => s.bg(t.hover)).tooltip("Show every section").accessibility_label("Show every section").on_click(press(null))
      .child(div().text_color(t.foreground).font_semibold().child(list[at][1])).child(`${at + 1} of ${list.length}`).child(div().flex_1()).child(hint("space", "next section")).child(hint("Esc", "all of them")))
      .child(div().flex_1().min_h(0).child(x.el()));
  }
  const el = div().relative().overflow_hidden().child(x.el());
  if (!one || zoomed) return el;
  return el.id(`section-${id}`).on_hover((on, cx) => { if (on) self.over = id; else if (self.over === id) self.over = null; else return; cx.notify(); })
    .when(self.over === id && !self.drag, (e) => e.child(div().id(`zoom-${id}`).absolute().bottom(6).left("50%").size(24).flex().items_center().justify_center().rounded(5).border_1().border_color(t.border).bg(t.popover)
      .text_size(SIZE.small).text_color(t.muted).cursor_pointer().hover((s) => s.text_color(t.foreground)).on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .tooltip(`Enlarge ${list[at][1]} (space)`).accessibility_label(`Enlarge ${list[at][1]}`).on_click(press(id)).child("⤢")));
}

/** After a key moved into the objects of what is selected: they must be on screen (a page keeps its list as "list"). */
export const follow = (self) => { if (self.inside && zoomOf(self) === "list") self.zoom = sectionsOf(self)[0][0]; };

/** The keys of the sections: true when done, a sentence when there is nothing to do, false for another key. */
export function onKey(self, k) {
  const a = layoutKey(k), list = sectionsOf(self);
  if (!a || !list.length) return false;
  if (a.zoom) { self.zoom = nextZoom(list.map(([id]) => id), zoomOf(self)); resized(self); return true; }
  if (a.reset) {
    const own = nameOf(self, "");
    setShared(STORE, Object.fromEntries(Object.entries(kept()).filter(([key]) => !key.startsWith(own))));
    self.zoom = null;
    resized(self);
    return true;
  }
  const s = self.divided?.find((x) => x.axis === a.axis);
  if (!s) return zoomOf(self) ? "One section is enlarged: Esc shows them all" : a.axis === "x" ? "No width to change here" : "No height to change here";
  const room = roomOf(self, s);
  if (isCramped(room, s.min)) return "The window is too small to move this divider"; // and the size chosen in a larger one stays
  keep(self, s.id, sizeIn(room, sizeOf(self, s) / room + a.by, s.at, s.min) / room);
  resized(self);
  return true;
}
/** Called once the page is drawn: the dividers it has now. */
export const settle = (self) => { self.divided = self.splits ?? []; self.splits = []; };

/** `space` in a page's footer: nothing where there is nothing to enlarge. */
export const hintEl = (self, t) => (sectionsOf(self).length ? [h_flex().id("split-hint").h(28).gap(6).items_center().flex_none().tooltip(`${zoomOf(self) ? "Esc shows every section" : "Enlarges a section, then the next"}\n⌥ and an arrow, or the mouse, move the dividers; a double click gives the usual size back`)
  .child(keyCap(t, "space")).child(div().text_size(SIZE.small).text_color(t.dim).child(!zoomOf(self) ? "enlarge" : sectionsOf(self).length > 1 ? "next" : "back"))] : []);
/** Their lines in `?` and ⌘K. */
export function keys(self) {
  const list = sectionsOf(self), axes = new Set(self.divided?.map((s) => s.axis));
  if (!list.length) return [];
  return [{ key: "space", glyph: "space", label: list.length > 1 ? "enlarge a section, then the next" : `enlarge ${list[0][1]}, or not` },
    ...(axes.has("x") ? [{ key: "alt-left", glyph: "⌥←", label: "divider to the left" }, { key: "alt-right", glyph: "⌥→", label: "divider to the right" }] : []),
    ...(axes.has("y") ? [{ key: "alt-up", glyph: "⌥↑", label: "divider up" }, { key: "alt-down", glyph: "⌥↓", label: "divider down" }] : []),
    ...(axes.size ? [{ key: "alt-backspace", glyph: "⌥⌫", label: "usual sizes" }] : [])];
}
