// Run: node --test .github/scripts/pr-checks.test.cjs
const { test } = require("node:test");
const assert = require("node:assert/strict");

const checks = require("./pr-checks.cjs");

const pr = (body, extra = {}) => ({ body, draft: false, ...extra });
const files = (...names) => names.map((filename) => ({ filename, status: "modified" }));

const GOOD_BODY = `
## Summary

Fix the parser crash on a stray end tag.

## Affected surfaces

| Surface | What you ran and saw |
|---|---|
| Conformance and fuzz (Fmt, Vortex) | Ran the WPT parser harness; 43.2% unchanged, crash case passes. |
| Layout and rendering (Gyre, paint, render) | No code in this surface. |
| Shell and UI (browser, ui, theme) | No code in this surface. |
| Platform and trust boundary (sandbox, IPC, crypto, network) | No code in this surface. |
| Other crates, scripts and docs | Ran just check; green. |

## Known problems

None

## AI assistance

substantial_ai_assistance: yes
tools_or_models: example-tool 1.0, used to draft the fix
human_verification: Re-read every line; reproduced the crash, then ran the harness and just check myself.
`;

test("size label uses counted lines and falls back to total for test-only PRs", () => {
  assert.equal(checks.sizeLabelFor(5, 500), "size:XS");
  assert.equal(checks.sizeLabelFor(0, 42), "size:M");
  assert.equal(checks.sizeLabelFor(999, 999), "size:XL");
  assert.equal(checks.sizeLabelFor(1000, 1000), "size:XXL");
});

test("a complete body proves its surface", () => {
  const result = checks.evaluateSurfaceProof({
    pr: pr(GOOD_BODY),
    files: files("crates/spiral-fmt/src/html.rs"),
  });
  assert.deepEqual(result, { unproven: [], knownProblems: false });
});

test("a missing or not-run row is unproven", () => {
  const missing = GOOD_BODY.replace(/.*Conformance and fuzz.*\n/, "");
  assert.deepEqual(
    checks.evaluateSurfaceProof({ pr: pr(missing), files: files("crates/spiral-fmt/src/html.rs") }).unproven,
    ["Conformance and fuzz (Fmt, Vortex)"],
  );
  const notRun = GOOD_BODY.replace("Ran the WPT parser harness; 43.2% unchanged, crash case passes.", "Not run");
  assert.deepEqual(
    checks.evaluateSurfaceProof({ pr: pr(notRun), files: files("crates/spiral-fmt/src/html.rs") }).unproven,
    ["Conformance and fuzz (Fmt, Vortex)"],
  );
});

test("trust-boundary paths require their own row", () => {
  const result = checks.evaluateSurfaceProof({
    pr: pr(GOOD_BODY),
    files: files("crates/spiral-ipc/src/lib.rs"),
  });
  assert.deepEqual(result.unproven, []);
  const noRow = GOOD_BODY.replace(/.*Platform and trust boundary.*\n/, "");
  assert.deepEqual(
    checks.evaluateSurfaceProof({ pr: pr(noRow), files: files("crates/spiral-ipc/src/lib.rs") }).unproven,
    ["Platform and trust boundary (sandbox, IPC, crypto, network)"],
  );
});

test("drafts and docs-only changes skip surface proof", () => {
  assert.deepEqual(
    checks.evaluateSurfaceProof({ pr: pr("", { draft: true }), files: files("crates/spiral-fmt/src/html.rs") }),
    { unproven: [], knownProblems: false },
  );
  assert.deepEqual(
    checks.evaluateSurfaceProof({ pr: pr(""), files: files("CONTRIBUTING.md") }),
    { unproven: [], knownProblems: false },
  );
});

test("a listed known problem blocks readiness", () => {
  const body = GOOD_BODY.replace("## Known problems\n\nNone", "## Known problems\n\nCrashes on empty input.");
  assert.equal(
    checks.evaluateSurfaceProof({ pr: pr(body), files: files("crates/spiral-fmt/src/html.rs") }).knownProblems,
    true,
  );
});

test("proof hidden in an HTML comment does not count", () => {
  const body = GOOD_BODY.replace("Ran the WPT parser harness; 43.2% unchanged, crash case passes.", "<!-- ran it -->");
  assert.deepEqual(
    checks.evaluateSurfaceProof({ pr: pr(body), files: files("crates/spiral-fmt/src/html.rs") }).unproven,
    ["Conformance and fuzz (Fmt, Vortex)"],
  );
});

test("committed evidence files are flagged, product assets are not", () => {
  const result = checks.evaluateVisualEvidence({
    pr: pr(GOOD_BODY),
    files: files("screenshots/after.png", "resources/logo.png", "crates/spiral-fmt/src/html.rs"),
  });
  assert.deepEqual(result.committedArtifacts, ["screenshots/after.png"]);
});

test("render changes need an image in the description", () => {
  const noImage = checks.evaluateVisualEvidence({
    pr: pr(GOOD_BODY),
    files: files("crates/spiral-gyre/src/lib.rs"),
  });
  assert.equal(noImage.missingVisual, true);
  const withImage = checks.evaluateVisualEvidence({
    pr: pr(`${GOOD_BODY}\n![after](https://github.com/user-attachments/assets/abc)`),
    files: files("crates/spiral-gyre/src/lib.rs"),
  });
  assert.equal(withImage.missingVisual, false);
});

test("trust-boundary paths are routed to human review", () => {
  const result = checks.evaluateSecurityPaths({
    files: files("crates/spiral-crypto/src/lib.rs", ".github/workflows/ci.yml", "crates/spiral-fmt/src/html.rs"),
  });
  assert.deepEqual(result.securityPaths, ["crates/spiral-crypto/src/lib.rs", ".github/workflows/ci.yml"]);
});

test("AI disclosure must be a typed yes or no with the fields filled", () => {
  assert.deepEqual(checks.evaluateAiDisclosure({ pr: pr(GOOD_BODY) }).problems, []);
  assert.equal(checks.evaluateAiDisclosure({ pr: pr("") }).problems.length, 1);
  const yesButEmpty = GOOD_BODY.replace("tools_or_models: example-tool 1.0, used to draft the fix", "tools_or_models:");
  assert.equal(checks.evaluateAiDisclosure({ pr: pr(yesButEmpty) }).problems.length, 1);
  const no = GOOD_BODY.replace(/substantial_ai_assistance: yes[\s\S]*human_verification:.*\n/, "substantial_ai_assistance: no\n");
  assert.deepEqual(checks.evaluateAiDisclosure({ pr: pr(no) }).problems, []);
});

test("a multi-line comment under Known problems does not read as a problem (review repro)", () => {
  const body = GOOD_BODY.replace(
    "## Known problems\n\nNone",
    "## Known problems\n\nNone\n\n<!-- A problem you noticed while building is checked and fixed in this PR,\n     or listed here and the PR is not ready. Keep `None` when there are none. -->",
  );
  const result = checks.evaluateSurfaceProof({ pr: pr(body), files: files("crates/spiral-fmt/src/html.rs") });
  assert.deepEqual(result, { unproven: [], knownProblems: false });
});

test("proof hidden across a multi-line comment does not count", () => {
  const body = GOOD_BODY.replace(
    "Ran the WPT parser harness; 43.2% unchanged, crash case passes.",
    "<!--\nRan the WPT parser harness.\n-->",
  );
  assert.deepEqual(
    checks.evaluateSurfaceProof({ pr: pr(body), files: files("crates/spiral-fmt/src/html.rs") }).unproven,
    ["Conformance and fuzz (Fmt, Vortex)"],
  );
});

test("a removed label with its marker present reads as waived", () => {
  const check = checks.MISSING_VISUAL;
  const comments = [{ user: { type: "Bot" }, body: `${check.marker}\nPlease add one.` }];
  assert.equal(checks.isWaived(comments, [], check), true);
  assert.equal(checks.isWaived(comments, [check.label], check), false);
  assert.equal(checks.isWaived([], [], check), false);
});
