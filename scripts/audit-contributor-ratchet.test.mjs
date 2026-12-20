// Run: node --test scripts/audit-contributor-ratchet.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";

import { countFindings, findGrowth, lineCount, sizeViolation, SIZE_LIMIT } from "./audit-contributor-ratchet.mjs";

test("clean library code counts zero on every rule", () => {
  assert.deepEqual(countFindings("pub fn f() -> Result<(), E> { Ok(()) }\n"), {
    "unwrap-lib": 0,
    "unsafe-block": 0,
    placeholder: 0,
    "primitive-as-cast": 0,
    "source-text-test": 0,
  });
});

test("unwrap counts in library code and not in the test module", () => {
  const source = "fn f() { g().unwrap(); }\n#[cfg(test)]\nmod t { fn x() { h().unwrap(); } }";
  assert.equal(countFindings(source)["unwrap-lib"], 1);
});

test("unsafe, placeholders and primitive casts count", () => {
  const counts = countFindings("pub fn f(x: u64) -> usize { // TODO\n unsafe { x as usize } }");
  assert.equal(counts["unsafe-block"], 1);
  assert.equal(counts.placeholder, 1);
  assert.equal(counts["primitive-as-cast"], 1);
});

test("include_str! of Rust source inside tests counts as a source-text test", () => {
  const source = "#[cfg(test)]\nmod t { const S: &str = include_str!(\"../src/lib.rs\"); }";
  assert.equal(countFindings(source)["source-text-test"], 1);
});

test("growth per rule is a violation; shrinkage is not", () => {
  assert.deepEqual(findGrowth({ "unwrap-lib": 1 }, { "unwrap-lib": 1 }), []);
  assert.deepEqual(findGrowth({ "unwrap-lib": 2 }, { "unwrap-lib": 1 }), []);
  const violations = findGrowth({ "unwrap-lib": 1 }, { "unwrap-lib": 3 });
  assert.equal(violations.length, 1);
  assert.equal(violations[0].added, 2);
});

test("files over the size limit may shrink but not grow; new files at the limit pass", () => {
  assert.equal(sizeViolation(SIZE_LIMIT + 100, SIZE_LIMIT + 101), true);
  assert.equal(sizeViolation(SIZE_LIMIT + 100, SIZE_LIMIT + 99), false);
  assert.equal(sizeViolation(0, SIZE_LIMIT), false);
  assert.equal(sizeViolation(0, SIZE_LIMIT + 1), true);
});

test("lineCount ignores a single trailing newline", () => {
  assert.equal(lineCount(""), 0);
  assert.equal(lineCount("a\nb\n"), 2);
  assert.equal(lineCount("a\nb"), 2);
});
