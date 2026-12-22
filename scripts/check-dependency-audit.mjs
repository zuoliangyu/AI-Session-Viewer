import assert from "node:assert/strict";
import { parseCargoLock, validateExceptions, classifyFinding, queryRustPackages, reviewNpmReport } from "./audit-dependencies.mjs";

const pkg = { name: "example", version: "1.2.3" };
const lock = 'version = 4\n\n[[package]]\nname = "example"\nversion = "1.2.3"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\n';
assert.deepEqual(parseCargoLock(lock), [pkg]);
assert.deepEqual(parseCargoLock(lock + lock.slice(lock.indexOf("[[package]]")).replace("[[package]]", " [[package]] # second").replace('"example"', '"second"')), [pkg, { ...pkg, name: "second" }]);
assert.throws(() => parseCargoLock(lock + 'name = "duplicate"\n'), /duplicate/);
assert.throws(() => parseCargoLock(lock.replace("registry+https://github.com/rust-lang/crates.io-index", "git+https://example.test/pkg")), /Unreviewed/);
assert.throws(() => parseCargoLock("version = 4\n"), /No registry/);
assert.throws(() => parseCargoLock(lock, [{ package: pkg.name, version: pkg.version }]), /does not use/);
const exception = { ...pkg, advisory: "RUSTSEC-2026-0001", reason: "Specific documented upstream blocker", expires: "2026-12-15" };
validateExceptions([exception], new Date("2026-11-15"));
assert.throws(() => validateExceptions([exception], new Date("2026-12-16")), /Expired/);
assert.throws(() => validateExceptions([{ ...exception, version: "*" }]), /Invalid/);
const advisory = { id: "GHSA-abcd-abcd-abcd", aliases: [exception.advisory] };
assert.equal(classifyFinding(pkg, advisory, [exception]).kind, "exception");
assert.equal(classifyFinding({ ...pkg, version: "1.2.4" }, advisory, [exception]).kind, "vulnerability");
const patch = { package: pkg.name, version: pkg.version, advisories: [exception.advisory] };
assert.equal(classifyFinding(pkg, advisory, [], [patch]).kind, "remediated");
assert.equal(classifyFinding(pkg, { id: "RUSTSEC-2026-9999" }, [], [patch]).kind, "vulnerability");
assert.equal(classifyFinding(pkg, { ...advisory, withdrawn: "2026-11-01" }, []).kind, "withdrawn");
assert.equal(classifyFinding(pkg, { ...advisory, database_specific: { informational: "unmaintained" } }, []).kind, "maintenance");
assert.equal(classifyFinding(pkg, { ...advisory, database_specific: { informational: "unsound" } }, []).kind, "vulnerability");
assert.equal(classifyFinding(pkg, { ...advisory, affected: [{ package: { name: pkg.name, ecosystem: "crates.io" }, database_specific: { informational: "unmaintained" } }] }, []).kind, "maintenance");
let batches = 0;
const results = await queryRustPackages([pkg], async (path, body) => {
  if (path === "querybatch") {
    batches++;
    if (batches === 1) return { results: [{ vulns: [{ id: advisory.id }], next_page_token: "more" }] };
    assert.equal(body.queries[0].page_token, "more");
    return { results: [{}] };
  }
  return advisory;
});
assert.equal(batches, 2);
assert.equal(results.length, 1);
await assert.rejects(queryRustPackages([pkg], async () => ({ results: [] })), /Incomplete/);
for (const result of ["upstream error", [], { error: "upstream error" }, { next_page_token: 1 }, { vulns: [null] }]) {
  await assert.rejects(queryRustPackages([pkg], async () => ({ results: [result] })), /Invalid|Missing/);
}
await assert.rejects(queryRustPackages([pkg], async () => { throw new Error("offline"); }), /offline/);

// npm: exceptions match one advisory of one installed version, never a package.
const ghsa = (id) => `https://github.com/advisories/${id}`;
const npmReport = (vulnerabilities) => ({ vulnerabilities, metadata: { vulnerabilities: { total: Object.keys(vulnerabilities).length } } });
const via = (id) => ({ source: 1, name: "vite", url: ghsa(id), severity: "critical", title: "Dev server issue" });
const known = "GHSA-aaaa-aaaa-aaaa";
const vulnerable = npmReport({
  vite: { via: [via(known), "esbuild"], nodes: ["node_modules/vite"] },
  esbuild: { via: [{ ...via("GHSA-bbbb-bbbb-bbbb"), name: "esbuild" }], nodes: ["node_modules/esbuild"] },
  vitepress: { via: ["vite"], nodes: ["node_modules/vitepress"] },
});
const npmLock = (vite) => ({ packages: { "node_modules/vite": { version: vite }, "node_modules/esbuild": { version: "0.21.5" } } });
const npmException = { name: "vite", version: "5.4.21", advisory: known };
const review = (report, lock, exceptions, used = new Set()) => {
  const { log, error } = console;
  console.log = console.error = () => {};
  try {
    return [reviewNpmReport("website", report, lock, exceptions, used), used.size];
  } finally {
    Object.assign(console, { log, error });
  }
};
assert.deepEqual(review(npmReport({}), { packages: {} }, []), [0, 0]);
assert.deepEqual(review(vulnerable, npmLock("5.4.21"), []), [2, 0]);
assert.deepEqual(review(vulnerable, npmLock("5.4.21"), [npmException]), [1, 1]);
assert.deepEqual(review(vulnerable, npmLock("5.4.22"), [npmException]), [2, 0]);
assert.deepEqual(review(vulnerable, npmLock("5.4.21"), [{ ...npmException, advisory: "GHSA-cccc-cccc-cccc" }]), [2, 0]);
assert.throws(() => review({ ...vulnerable, metadata: { vulnerabilities: { total: 1 } } }, npmLock("5.4.21"), []), /inconsistent/);
assert.throws(() => review(npmReport({ a: { via: ["missing"], nodes: [] } }), { packages: {} }, []), /Unresolved/);
assert.throws(() => review(npmReport({ a: { via: ["a"], nodes: [] } }), { packages: {} }, []), /without advisories/);
console.log("Dependency audit failure, pagination and exception checks passed");
