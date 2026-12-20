#!/usr/bin/env node
// Contributor anti-slop ratchet: low-evidence Rust patterns, counted per
// rule over the files a change touches, compared with the base version
// of the same files. A change may leave old findings alone; it may not
// add new ones. Renames compare against the old path and deletions
// count at the base, so moving code is not new either. A source file
// over the size limit cannot be added and cannot grow.
//
// Rules (each names what to do instead, per ADR 0027):
//   unwrap-lib        `.unwrap()` outside #[cfg(test)]. Return a typed
//                     error with `?`; tests are exempt.
//   unsafe-block      any `unsafe` block, fn or impl. Spiral engine
//                     code carries no unsafe (AGENTS.md §6).
//   placeholder       TODO/FIXME/XXX/todo!/unimplemented!. Finish the
//                     work or name the gap in Known problems.
//   primitive-as-cast `as` casts to primitive numeric types. Widen and
//                     narrow through checked conversions that can fail
//                     visibly (try_from, checked_*), never by assertion.
//   source-text-test  include_str! of a .rs file. A test that reads
//                     source as text proves the source spells itself,
//                     nothing else; test the behaviour instead.
//
// Usage: node scripts/audit-contributor-ratchet.mjs [--base <ref>] [--head <ref|WORKTREE>]
//        node scripts/audit-contributor-ratchet.mjs --self-test
// Exit 0 = no growth, 1 = growth found (or self-test failure), 2 = usage/git error.

import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, realpathSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const SIZE_LIMIT = 800;

const stripTestModule = (content) => {
  const marker = content.indexOf("#[cfg(test)]");
  return marker === -1 ? content : content.slice(0, marker);
};

const isTestPath = (filename) => /(^|\/)tests?\//.test(filename ?? "");

export function countFindings(content, filename = "") {
  // Integration-test files are test code wherever their #[cfg(test)]
  // modules sit: library rules never apply to them, and the
  // source-text rule applies to the whole file.
  const library = isTestPath(filename) ? "" : stripTestModule(content);
  const testPart = isTestPath(filename) ? content : content.slice(library.length);
  return {
    "unwrap-lib": (library.match(/\.unwrap\(\)/g) ?? []).length,
    "unsafe-block": (library.match(/\bunsafe\s*(\{|fn\b|impl\b)/g) ?? []).length,
    placeholder: (library.match(/\b(TODO|FIXME|XXX)\b|todo!\(|unimplemented!\(/g) ?? []).length,
    "primitive-as-cast": (
      library.match(/\s+as\s+(u8|u16|u32|u64|u128|usize|i8|i16|i32|i64|i128|isize|f32|f64)\b/g) ?? []
    ).length,
    "source-text-test": (testPart.match(/include_str!\([^)]*\.rs["`]/g) ?? []).length,
  };
}

export const lineCount = (content) => (content === "" ? 0 : content.replace(/\n$/, "").split("\n").length);

export function sizeViolation(baseLines, currentLines) {
  return currentLines > SIZE_LIMIT && currentLines > baseLines;
}

// Totals per rule over the whole change: code moved between files is
// not new, code added anywhere in the changed set is.
export function findGrowth(baseTotals, currentTotals) {
  const violations = [];
  for (const rule of Object.keys(currentTotals)) {
    const base = baseTotals[rule] ?? 0;
    if (currentTotals[rule] > base) {
      violations.push({ rule, base, current: currentTotals[rule], added: currentTotals[rule] - base });
    }
  }
  return violations;
}

const RULE_HINTS = {
  "unwrap-lib": "return a typed error with `?` (tests are exempt)",
  "unsafe-block": "engine code carries no unsafe; restructure in safe Rust",
  placeholder: "finish the work, or list the gap under Known problems",
  "primitive-as-cast": "use a checked conversion that can fail visibly",
  "source-text-test": "test the behaviour, not the spelling of the source",
};

// macOS agent bin/ folders can shadow `git` with a broken shim (see
// AGENTS.md §1), so prefer the system git there; elsewhere PATH git is
// correct, including Git Bash on Windows where /usr/bin/git may not be
// the git that understands the checkout.
export function gitExecutable(platform = process.platform, env = process.env, exists = existsSync) {
  if (env.GIT_BIN) return env.GIT_BIN;
  if (platform === "darwin" && exists("/usr/bin/git")) return "/usr/bin/git";
  return "git";
}

const GIT = gitExecutable();

const git = (args, root) =>
  execFileSync(GIT, args, { cwd: root, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 });

const gitOrNull = (args, root) => {
  try {
    return git(args, root);
  } catch {
    return null;
  }
};

function changedRustFiles(base, head, root) {
  // name-status -z: R100\0old\0new\0 ... entries. WORKTREE compares the
  // base with the checked-out files; any other head compares endpoints
  // (the intake workflow passes a fetched pull ref and runs no head code).
  const diffArgs = ["diff", "--name-status", "-z", "--find-renames", base];
  if (head !== "WORKTREE") diffArgs.push(head);
  const raw = execFileSync(GIT, diffArgs, {
    cwd: root,
    maxBuffer: 64 * 1024 * 1024,
  }).toString("utf8");
  const parts = raw.split("\0").filter((part) => part !== "");
  const entries = [];
  for (let i = 0; i < parts.length; i += 1) {
    const status = parts[i];
    if (/^[RC]/.test(status)) {
      entries.push({ status: status[0], from: parts[i + 1], to: parts[i + 2] });
      i += 2;
    } else {
      entries.push({ status: status[0], from: parts[i + 1], to: parts[i + 1] });
      i += 1;
    }
  }
  return entries.filter(({ from, to }) => /\.rs$/.test(to) || /\.rs$/.test(from ?? ""));
}

export function runRatchet({ base, head, root }) {
  // Compare against the merge-base, not the endpoint: a base that has
  // moved on since the branch point carries cleanups the branch never
  // made, and endpoint comparison would charge them to the branch.
  const headRef = head === "WORKTREE" ? "HEAD" : head;
  const effectiveBase = gitOrNull(["merge-base", base, headRef], root)?.trim() || base;
  const totals = (side) => {
    const sums = { "unwrap-lib": 0, "unsafe-block": 0, placeholder: 0, "primitive-as-cast": 0, "source-text-test": 0 };
    const sizes = [];
    for (const entry of changedRustFiles(effectiveBase, head, root)) {
      let content = null;
      if (side === "base") {
        if (entry.status !== "A") content = gitOrNull(["show", `${effectiveBase}:${entry.from}`], root);
      } else if (entry.status === "D") {
        content = null;
      } else if (head === "WORKTREE") {
        const target = path.join(root, entry.to);
        content = existsSync(target) ? readFileSync(target, "utf8") : null;
      } else {
        content = gitOrNull(["show", `${head}:${entry.to}`], root);
      }
      if (content === null) continue;
      const counts = countFindings(content, side === "base" ? entry.from : entry.to);
      for (const rule of Object.keys(sums)) sums[rule] += counts[rule];
      sizes.push({ file: side === "base" ? entry.from : entry.to, lines: lineCount(content), side });
    }
    return { sums, sizes };
  };
  const baseSide = totals("base");
  const currentSide = totals("head");
  const violations = findGrowth(baseSide.sums, currentSide.sums);
  for (const current of currentSide.sizes.filter((entry) => entry.lines > SIZE_LIMIT)) {
    const renamed = changedRustFiles(effectiveBase, head, root).find((entry) => entry.to === current.file);
    const baseEntry = baseSide.sizes.find((entry) => entry.file === (renamed?.from ?? current.file));
    if (sizeViolation(baseEntry?.lines ?? 0, current.lines)) {
      violations.push({ rule: "file-size", file: current.file, base: baseEntry?.lines ?? 0, current: current.lines });
    }
  }
  return violations;
}

function selfTest() {
  const cases = [];
  const check = (name, actual, expected) => cases.push({ name, ok: JSON.stringify(actual) === JSON.stringify(expected) });
  check("clean code counts zero", countFindings("pub fn f() -> Result<(), E> { Ok(()) }\n"), {
    "unwrap-lib": 0, "unsafe-block": 0, placeholder: 0, "primitive-as-cast": 0, "source-text-test": 0,
  });
  check(
    "library unwrap counts, test unwrap does not",
    countFindings("fn f() { g().unwrap(); }\n#[cfg(test)]\nmod t { fn x() { h().unwrap(); } }")["unwrap-lib"],
    1,
  );
  check(
    "unsafe and cast count in library code",
    countFindings("pub fn f(x: u64) -> usize { unsafe { x as usize } }")["unsafe-block"] +
      countFindings("pub fn f(x: u64) -> usize { x as usize }")["primitive-as-cast"],
    2,
  );
  check(
    "growth is detected per rule",
    findGrowth({ "unwrap-lib": 1 }, { "unwrap-lib": 3 }).map((v) => v.added),
    [2],
  );
  check("no growth, no violation", findGrowth({ "unwrap-lib": 2 }, { "unwrap-lib": 1 }), []);
  check("oversized file may not grow", sizeViolation(900, 901), true);
  check("oversized file may shrink", sizeViolation(900, 899), false);
  check("new file at the limit is allowed", sizeViolation(0, SIZE_LIMIT), false);
  const failed = cases.filter((c) => !c.ok);
  for (const c of cases) console.log(`${c.ok ? "ok" : "FAIL"} - ${c.name}`);
  if (failed.length > 0) {
    console.error(`self-test: ${failed.length} case(s) failed`);
    process.exit(1);
  }
  console.log("self-test: all cases pass");
}

const isMain =
  process.argv[1] &&
  realpathSync(path.resolve(process.argv[1])) === realpathSync(fileURLToPath(import.meta.url));
if (isMain) {
  const args = process.argv.slice(2);
  if (args.includes("--self-test")) {
    selfTest();
  } else {
    const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
    const valueAfter = (flag) => {
      const index = args.indexOf(flag);
      return index === -1 ? null : args[index + 1];
    };
    let base = valueAfter("--base");
    if (!base) {
      base =
        gitOrNull(["merge-base", "HEAD", "origin/main"], root)?.trim() ??
        gitOrNull(["merge-base", "HEAD", "origin/HEAD"], root)?.trim() ??
        gitOrNull(["rev-parse", "origin/main"], root)?.trim();
    }
    const head = valueAfter("--head") ?? "WORKTREE";
    if (!base) {
      console.error("ratchet: could not resolve a base ref; pass --base <ref>");
      process.exit(2);
    }
    let violations;
    try {
      violations = runRatchet({ base, head, root });
    } catch (error) {
      console.error(`ratchet: ${error.message}`);
      process.exit(2);
    }
    if (violations.length === 0) {
      console.log(`ratchet: no new findings against the merge-base of ${base} and ${head}`);
      process.exit(0);
    }
    for (const v of violations) {
      if (v.rule === "file-size") {
        console.log(`file-size: ${v.file} grew ${v.base} -> ${v.current} lines (limit ${SIZE_LIMIT})`);
      } else {
        console.log(`${v.rule}: ${v.base} -> ${v.current} (+${v.added}) — ${RULE_HINTS[v.rule]}`);
      }
    }
    process.exit(1);
  }
}
