import assert from "node:assert/strict";

function storage() {
  const data = new Map();
  return {
    getItem: (key) => data.get(key) ?? null,
    setItem: (key, value) => data.set(key, value),
  };
}

const shared = storage();
const tabA = storage();
Object.defineProperty(globalThis, "localStorage", { value: shared });
Object.defineProperty(globalThis, "sessionStorage", { value: tabA, writable: true });
const a = await import("../src/services/nodeConfig.ts?tab=A");
const nodes = ["a", "b"].map((id) => ({ id, name: id, token: id, baseUrl: "https://" + id + ".test" }));
shared.setItem(a.NODES_KEY, JSON.stringify(nodes));
shared.setItem("asv_active_node", "a");
assert.equal(a.getActiveNodeId(), "a");
globalThis.sessionStorage = storage();
const b = await import("../src/services/nodeConfig.ts?tab=B");
b.setActiveNodeId("b");
assert.equal(b.getApiBaseUrl(), nodes[1].baseUrl);
globalThis.sessionStorage = tabA;
assert.equal(a.getApiBaseUrl(), nodes[0].baseUrl);
assert.equal(a.getApiToken(), "a");
const reloaded = await import("../src/services/nodeConfig.ts?tab=A2");
assert.equal(reloaded.getActiveNodeId(), "a");
for (const next of [[{ ...nodes[0], baseUrl: nodes[1].baseUrl }], []]) {
  shared.setItem(a.NODES_KEY, JSON.stringify(next));
  assert.equal(a.activeNodeChanged(a.getViewerNodes()), true);
  assert.throws(() => a.getApiBaseUrl());
  assert.throws(() => a.getApiToken());
}
console.log("Node isolation checks passed.");
