// Kommand opens on Resources. The layout can't do it alone: its main block shows the active tab, and the
// Resources pane has to be a tab's pane (shell and logs split under it). A fresh app home has no space
// (herdr makes none by itself) and a mod tab needs one, so at start, once this machine's layout has loaded:
// make a space if there is none (herdr starts it with a shell tab), show the Resources pane, then close
// the shell tab that came with that space: the kommand layout has no tab bar, so it would only be a
// forgotten shell. Pure (test/startup.test.js); views/resources.js openAtStart() runs it.
// "No space" must hold on EMPTY_TICKS checks in a row with the layout ready before a space is made, so a
// restart never adds a second "Kommand" space. (herdr 0.1.18 marks the layout "ready" in the same update
// that puts the restored spaces in the model, so one check would do; the margin costs half a second, once.)
// Until then, "loading" and "unavailable" (no core yet) both wait; after GIVE_UP_MS nothing more happens.

export const START = { phase: "wait", shellTabs: [], empty: 0 };
export const GIVE_UP_MS = 20000;
export const EMPTY_TICKS = 3;
const DONE = { phase: "done", shellTabs: [], empty: 0 };

/**
 * One step. `world`: { layout: this machine's layout document ("loading" | "ready" | "unavailable"),
 * spaces: spaces(), panes: panes(), elapsed: ms since start }.
 * Answers { state, runs: [[command, args]…] to run, show: whether to show the Resources pane now }.
 */
export function step(state, world) {
  const stay = { state, runs: [], show: false };
  if (state.phase === "done") return stay;
  if (world.elapsed > GIVE_UP_MS) return { state: DONE, runs: [], show: false };
  switch (state.phase) {
    case "wait": {
      if (world.layout !== "ready") return { state: { ...state, empty: 0 }, runs: [], show: false };
      if (world.spaces.length) return { state: DONE, runs: [], show: true };
      const empty = (state.empty ?? 0) + 1;
      if (empty < EMPTY_TICKS) return { state: { ...state, empty }, runs: [], show: false };
      return { state: { phase: "space", shellTabs: [], empty: 0 }, runs: [["space.new", { name: "Kommand" }]], show: false };
    }
    case "space": {
      const space = world.spaces.find((s) => s.tabs?.length);
      if (!space) return stay;
      return { state: { phase: "tidy", shellTabs: space.tabs.map((t) => t.id), empty: 0 }, runs: [], show: true };
    }
    case "tidy": {
      const shown = world.panes.some((p) => p.mod === "kommand" && !state.shellTabs.includes(p.tab));
      if (!shown) return stay;
      return { state: DONE, runs: state.shellTabs.map((id) => ["tab.close", { id, confirmed: true }]), show: false };
    }
    default:
      return { state: DONE, runs: [], show: false };
  }
}
