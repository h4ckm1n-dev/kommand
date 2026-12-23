import { test } from "node:test";
import assert from "node:assert/strict";
import { replicasOf, parseReplicas, parsePorts, eventsFilter, diffLines } from "../logic/ops.js";

test("replicasOf: wanted replicas from READY or DESIRED, else unknown", () => {
  assert.equal(replicasOf([{ name: "Name" }, { name: "Ready" }], { cells: ["web", "1/3"] }), 3);
  assert.equal(replicasOf([{ name: "Name" }, { name: "Desired" }, { name: "Ready" }], { cells: ["web", 2, 1] }), 2);
  assert.equal(replicasOf([{ name: "Name" }], { cells: ["web"] }), null);
  assert.equal(replicasOf(null, null), null);
});

test("parseReplicas: whole numbers 0 to 1000 only", () => {
  assert.deepEqual(["0", " 3 ", "1000"].map(parseReplicas), [0, 3, 1000]);
  for (const bad of ["", "-1", "1.5", "1001", "abc", "1e2", null]) assert.equal(parseReplicas(bad), null, String(bad));
});

test("parsePorts: nothing, distant, local:distant", () => {
  assert.deepEqual(parsePorts(""), {});
  assert.deepEqual(parsePorts("8080"), { remote: 8080 });
  assert.deepEqual(parsePorts("9000:8080"), { local: 9000, remote: 8080 });
  for (const bad of ["0", "70000", "a", "1:2:3", ":80", "80:"]) assert.equal(parsePorts(bad), null, bad);
});

test("eventsFilter: a workload's own objects, not its neighbours'", () => {
  const re = new RegExp(eventsFilter("Deployment", "web", true), "i");
  for (const ok of ["deployment/web", "replicaset/web-7c5ddbdf54", "pod/web-7c5ddbdf54-x2x9z"]) assert.match(ok, re);
  for (const no of ["deployment/web-api", "pod/web-api-7c5ddbdf54-x2x9z", "pod/myweb", "deployment/web-2", "pod/web-2-0", "deployment/web-https", "replicaset/web-https-6d4cf56db6"]) assert.doesNotMatch(no, re);
  assert.match("pod/db-0", new RegExp(eventsFilter("StatefulSet", "db", true), "i"));
  const pod = new RegExp(eventsFilter("Pod", "a.b"), "i");
  assert.match("pod/a.b", pod);
  assert.doesNotMatch("pod/axb", pod);
});

test("diffLines: tones, file header dropped, a removed `-- x` line kept", () => {
  assert.deepEqual(diffLines("--- live\n+++ after\n@@ -1 +1 @@\n a\n-b\n+c\n--- x\n").map((l) => [l.text, l.tone]),
    [["@@ -1 +1 @@", "at"], [" a", null], ["-b", "del"], ["+c", "add"], ["--- x", "del"]]);
});

test("ports: an address to listen on, before both ports", async () => {
  const { parsePorts } = await import("../logic/ops.js");
  assert.deepEqual(parsePorts("0.0.0.0:9000:8080"), { address: "0.0.0.0", local: 9000, remote: 8080 });
  for (const bad of ["0.0.0.0:80", "300.0.0.1:1:2", "a:1:2"]) assert.equal(parsePorts(bad), null, bad);
});
