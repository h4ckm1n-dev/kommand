// logic/keys.js: one key, one action, everywhere (spec §1b). Pure.
import { test } from "node:test";
import assert from "node:assert/strict";
import { actionFor, keyOf, HINTS } from "../logic/keys.js";

const POD = { hasPod: true, readOnly: false, ctx: "orbstack", hasRow: true };
const DEPLOY = { hasPod: false, readOnly: false, ctx: "orbstack", hasRow: true };

test("actionFor: the map (l s y d ctrl-d ↵ / : w [ ])", () => {
  assert.deepEqual(actionFor("l", POD), { cmd: "logs", label: "logs" });
  assert.deepEqual(actionFor("s", POD), { cmd: "shell", label: "shell" });
  assert.deepEqual(actionFor("y", POD), { cmd: "yaml", label: "YAML" });
  assert.deepEqual(actionFor("enter", POD), { cmd: "yaml", label: "YAML" });
  assert.deepEqual(actionFor("d", POD), { cmd: "describe", label: "describe" });
  assert.deepEqual(actionFor("ctrl-d", POD), { cmd: "delete", label: "delete" });
  assert.deepEqual(actionFor("/", POD), { cmd: "filter", label: "filter" });
  assert.deepEqual(actionFor(":", POD), { cmd: "resources", label: "resources" });
  assert.deepEqual(actionFor("w", POD), { cmd: "wide", label: "columns" });
  assert.deepEqual(actionFor("[", POD), { cmd: "page", dir: -1, label: "page" });
  assert.deepEqual(actionFor("]", POD), { cmd: "page", dir: 1, label: "page" });
  assert.equal(actionFor("q", POD), null);
  assert.equal(actionFor("ctrl-x", POD).na, true, "marks are the table's");
});

test("actionFor: shift-<letter> sorts by that column", () => {
  assert.deepEqual(actionFor("shift-a", POD), { cmd: "sort", letter: "a", label: "sort" });
  assert.deepEqual(actionFor("shift-n", DEPLOY), { cmd: "sort", letter: "n", label: "sort" });
  assert.equal(actionFor("shift-1", POD), null);
});

test("actionFor: shell and logs on a pod or a workload; kind-bound keys are `na` elsewhere", () => {
  assert.deepEqual(actionFor("s", { kind: "ConfigMap" }), { disabled: "Shell: pod or workload", na: true });
  assert.deepEqual(actionFor("s", { kind: "Deployment" }), { cmd: "shell", label: "shell" });
  assert.deepEqual(actionFor("l", { kind: "ConfigMap", hasRow: true }), { disabled: "Logs: pod or workload", na: true });
  assert.deepEqual(actionFor("l", { kind: "Deployment", hasRow: true }), { cmd: "logs", label: "logs" });
  assert.deepEqual(actionFor("d", DEPLOY), { cmd: "describe", label: "describe" });
});

test("actionFor: the day-to-day keys by kind (c ctrl-r u h e p f)", () => {
  const on = (k, kind) => actionFor(k, { kind, hasRow: true, ctx: "o" })?.cmd ?? null;
  assert.deepEqual(["Deployment", "StatefulSet", "ReplicaSet", "DaemonSet", "Pod"].map((k) => on("c", k)), ["scale", "scale", "scale", null, null]);
  assert.deepEqual(["Deployment", "StatefulSet", "DaemonSet", "ReplicaSet"].map((k) => on("ctrl-r", k)), ["restart", "restart", "restart", null]);
  assert.deepEqual(["Deployment", "Job"].map((k) => on("u", k)), ["undo", null]);
  assert.equal(on("h", "DaemonSet"), "history");
  assert.equal(on("e", "ConfigMap"), "edit");
  assert.deepEqual(["Pod", "Deployment"].map((k) => on("p", k)), ["previous", null]);
  assert.deepEqual(["Pod", "Service", "Deployment"].map((k) => on("f", k)), ["forward", "forward", "forward"]);
  const ro = { kind: "Deployment", hasRow: true, readOnly: true, ctx: "staging" };
  for (const k of ["e", "c", "ctrl-r", "u"]) assert.deepEqual(actionFor(k, ro), { disabled: "Read-only on staging" }, k);
  assert.equal(actionFor("h", ro).cmd, "history", "history is a read");
  assert.equal(actionFor("f", { kind: "Pod", hasRow: true, readOnly: true }).disabled, "Read-only on this cluster");
});

test("actionFor: read-only disables s and ctrl-d; l (a read) stays enabled", () => {
  const ro = { ...POD, readOnly: true, ctx: "staging" };
  assert.deepEqual(actionFor("s", ro), { disabled: "Read-only on staging" });
  assert.deepEqual(actionFor("ctrl-d", ro), { disabled: "Read-only on staging" });
  assert.deepEqual(actionFor("l", ro), { cmd: "logs", label: "logs" });
  assert.deepEqual(actionFor("y", ro), { cmd: "yaml", label: "YAML" });
  assert.deepEqual(actionFor("ctrl-d", { ...DEPLOY, readOnly: true, ctx: "staging" }), { disabled: "Read-only on staging" });
});

test("actionFor: a row action with no row says so; table actions don't need one", () => {
  const none = { ...POD, hasRow: false };
  for (const k of ["l", "s", "y", "enter", "d", "ctrl-d"]) assert.deepEqual(actionFor(k, none), { disabled: "No row selected" }, k);
  assert.deepEqual(actionFor("/", none), { cmd: "filter", label: "filter" });
  assert.deepEqual(actionFor("]", none), { cmd: "page", dir: 1, label: "page" });
});

test("keyOf: a key event → the name actionFor takes (the typed character wins over the layout)", () => {
  const ev = (keystroke, key, key_char, mods = {}) => ({ keystroke, key, key_char, modifiers: { shift: false, control: false, alt: false, platform: false, ...mods } });
  assert.equal(keyOf(ev("l", "l", "l")), "l");
  assert.equal(keyOf(ev("ctrl-d", "d", undefined, { control: true })), "ctrl-d");
  assert.equal(keyOf(ev("shift-n", "n", "N", { shift: true })), "shift-n");
  assert.equal(keyOf(ev("shift-;", ";", ":", { shift: true })), ":"); // US layout
  assert.equal(keyOf(ev(":", ":", ":")), ":"); // AZERTY
  assert.equal(keyOf(ev("shift-:", ":", "/", { shift: true })), "/"); // AZERTY
  assert.equal(keyOf(ev("enter", "enter", "\n")), "enter");
  assert.equal(keyOf(ev("escape", "escape", undefined)), "escape");
  assert.equal(keyOf(ev("down", "down", undefined)), "down");
  assert.equal(keyOf(ev("cmd-k", "k", "k", { platform: true })), "cmd-k");
  assert.equal(keyOf(ev("alt-l", "l", "¬", { alt: true })), "alt-l");
  assert.equal(keyOf(ev("[", "[", "[")), "[");
});

test("HINTS: every hint names a key actionFor knows", () => {
  for (const h of HINTS) assert.ok(actionFor(h.key, { ...POD, table: true, res: "v1/pods" }), h.key);
});

test("↵ goes down only in the Resources table, only from a kind that leads somewhere; gu and go go up and to the node", () => {
  const on = (key, res, more = {}) => actionFor(key, { table: true, res, hasRow: true, ...more });
  assert.deepEqual(on("enter", "apps/v1/deployments"), { cmd: "into", label: "pods" });
  assert.deepEqual(on("enter", "autoscaling/v2/horizontalpodautoscalers"), { cmd: "into", label: "what it scales" });
  for (const res of ["v1/configmaps", "serving.knative.dev/v1/services"]) assert.equal(on("enter", res).cmd, "yaml", res);
  assert.equal(on("enter", "v1/pods").cmd, "containers");
  assert.equal(on("c", "example.com/v1/things").cmd, undefined);
  assert.equal(on("c", "example.com/v1/things", { scalable: true }).cmd, "scale", "what kommandd says can be scaled");
  assert.equal(on("y", "apps/v1/deployments").cmd, "yaml");
  assert.equal(on("enter", "apps/v1/deployments", { table: false }).cmd, "yaml", "in the other views");
  assert.equal(on("gu", "v1/pods").cmd, "up");
  assert.deepEqual([on("go", "v1/pods").cmd, on("go", "v1/services").na], ["node", true]);
  assert.equal(on("enter", "v1/nodes", { hasRow: false }).disabled, "No row selected");
  assert.equal(on("enter", "v1/nodes", { readOnly: true }).cmd, "into", "a read");
});

test("⌥ typing a sign, as on a French keyboard, is that sign; ⌥ with a letter stays a chord", () => {
  assert.equal(keyOf({ key: "5", keystroke: "alt-shift-5", key_char: "[", modifiers: { alt: true, shift: true } }), "[");
  assert.equal(keyOf({ key: "l", keystroke: "alt-l", key_char: "¬", modifiers: { alt: true } }), "alt-l");
  assert.equal(keyOf({ key: "left", keystroke: "alt-left", key_char: null, modifiers: { alt: true } }), "alt-left");
});

test("a jump of kommandd.toml gives ↵ to its kind, a pod included", () => {
  const on = (res, jumps) => actionFor("enter", { table: true, res, hasRow: true, jumps })?.cmd;
  assert.deepEqual([on("a.io/v1/things", ["a.io/v1/things"]), on("a.io/v1/things", []), on("v1/pods", ["v1/pods"])], ["into", "yaml", "into"]);
});
