// Run: node --test scripts/audit-contributor-ratchet.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";

import { execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

import {
  countFindings,
  findGrowth,
  gitExecutable,
  lineCount,
  runRatchet,
  sizeViolation,
  SIZE_LIMIT,
} from "./audit-contributor-ratchet.mjs";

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

test("a mid-file cfg(test) helper does not exempt the production code after it (review repro)", () => {
  const source = [
    "#[cfg(test)]",
    "fn helper() { g().unwrap(); }",
    "pub fn prod() { h().unwrap(); }",
    "#[cfg(test)]",
    "mod tests { fn t() { i().unwrap(); } }",
    "pub fn prod2() { j().unwrap(); }",
  ].join("\n");
  assert.equal(countFindings(source)["unwrap-lib"], 2);
});

test("braces inside strings and raw strings in a test module do not end it early", () => {
  const source = [
    "#[cfg(test)]",
    'mod tests { fn t() { let s = "}"; let r = r#"} "#; u().unwrap(); } }',
    "pub fn prod() { h().unwrap(); }",
  ].join("\n");
  assert.equal(countFindings(source)["unwrap-lib"], 1);
});

test("an indented cfg(test) method inside an impl is test code", () => {
  const source = [
    "impl X {",
    "    #[cfg(test)]",
    "    fn helper() { g().unwrap(); }",
    "    pub fn prod(&self) { h().unwrap(); }",
    "}",
  ].join("\n");
  assert.equal(countFindings(source)["unwrap-lib"], 1);
});

test("integration test files are test code, not library code", () => {
  const source = "fn f() { g().unwrap(); }\nconst S: &str = include_str!(\"../src/lib.rs\");";
  const counts = countFindings(source, "crates/spiral-fmt/tests/html.rs");
  assert.equal(counts["unwrap-lib"], 0);
  assert.equal(counts["source-text-test"], 1);
});

test("git resolves per platform instead of hardcoding one absolute path", () => {
  assert.equal(gitExecutable("win32", {}, () => true), "git");
  assert.equal(gitExecutable("linux", {}, () => true), "git");
  assert.equal(gitExecutable("darwin", {}, () => true), "/usr/bin/git");
  assert.equal(gitExecutable("darwin", {}, () => false), "git");
  assert.equal(gitExecutable("linux", { GIT_BIN: "/custom/git" }, () => true), "/custom/git");
});

test("endpoint comparison uses the merge-base, so main moving on does not charge the branch", () => {
  const root = mkdtempSync(path.join(tmpdir(), "ratchet-"));
  const git = (...args) => execFileSync(gitExecutable(), args, { cwd: root, encoding: "utf8" });
  const write = (text) => writeFileSync(path.join(root, "src/lib.rs"), text);
  try {
    mkdirSync(path.join(root, "src"));
    git("init", "-q", "-b", "main");
    write("pub fn a() { x().unwrap(); y().unwrap(); }\n");
    git("add", "-A");
    git("-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "base");
    // Contributor branch from the old base: no new findings.
    git("branch", "contrib");
    // Main cleans both unwraps up after the branch point.
    write("pub fn a() -> Result<(), E> { Ok(()) }\n");
    git("add", "-A");
    git("-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "cleanup");
    assert.deepEqual(runRatchet({ base: "main", head: "contrib", root }), []);
    // A branch that does add a finding still fails against the same base.
    git("checkout", "-q", "contrib");
    write("pub fn a() { x().unwrap(); y().unwrap(); z().unwrap(); }\n");
    git("add", "-A");
    git("-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "bad");
    const violations = runRatchet({ base: "main", head: "contrib", root });
    assert.equal(violations.length, 1);
    assert.equal(violations[0].rule, "unwrap-lib");
    assert.equal(violations[0].added, 1);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("lineCount ignores a single trailing newline", () => {
  assert.equal(lineCount(""), 0);
  assert.equal(lineCount("a\nb\n"), 2);
  assert.equal(lineCount("a\nb"), 2);
});
