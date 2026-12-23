// The ✕ of a terminal under or beside a page, while the pointer is on it (layouts/kommand.json, the pane's header). The host draws this over
// every pane, pages included: nothing for those, and nowhere anything but the button that would take a click from what is below.
import { div, svg } from "gpui-kit";
import { h_flex } from "gpui-base";
import { props, run, keys as hostKeys } from "herdr";
import { chordText } from "../logic/commands.js";
import { theme } from "./look.js";

/** Drawn alone: no keys, no focus of its own (main.js). */
export const bare = true;

export function render() {
  const { pane, terminal } = props() ?? {}, t = theme();
  if (!terminal) return div();
  const chord = (hostKeys() ?? []).find((k) => k.action === "kommand.end");
  // In the terminal's top margin and left of its scrollbar: a press meant for that, or for the ✕ of its search (⌘F), must not end the shell
  return h_flex().size_full().items_start().justify_end().pt(1).pr(14)
    .child(div().id(`pane-x-${pane}`).flex_none().p(1).rounded(3).cursor_pointer().text_color(t.dim).hover((s) => s.bg(t.hover).text_color(t.foreground))
      .tooltip(`Close this terminal${chord ? ` (${chordText(chord.keys)})` : ""}`).accessibility_label("Close this terminal")
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation()) // else the terminal below takes the press, and no click comes
      .on_click((_e, cx) => { cx.stop_propagation(); run("pane.close", { pane }); }).child(svg("mods/kommand/icons/close.svg").size(12))); // herdr-app's own
}
