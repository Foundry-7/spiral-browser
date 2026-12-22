// Run: node --test .github/scripts/review-routing.test.cjs
const test = require("node:test");
const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const { routeReview } = require("./review-routing.cjs");

const route = (over) => routeReview({ role: "admin", vendor: "anthropic", tier: "review", ...over });

test("a labelled maintainer PR below the critical tier gets the full status", () => {
  for (const tier of ["review", "review_docs"]) assert.equal(route({ tier }).status_mode, "full");
  assert.equal(route({ role: "maintain" }).status_mode, "full");
});

test("a critical PR can be blocked by the bot but never passed", () => {
  assert.equal(route({ tier: "review_critical" }).status_mode, "blocking-only");
});

test("an unreadable or unknown tier counts as critical", () => {
  for (const tier of ["", undefined, "review_new"]) assert.equal(route({ tier }).status_mode, "blocking-only");
});

test("an unlabelled maintainer PR is not assumed to be Meta's", () => {
  const r = route({ vendor: "" });
  assert.equal(r.author_maker, "unknown");
  assert.equal(r.status_mode, "none");
  assert.match(r.reason, /vendor: label/);
});

test("a contributor never gets the status, even with a vendor label (audit D1)", () => {
  assert.equal(route({ role: "write" }).status_mode, "none");
  assert.equal(route({ role: "none", vendor: "" }).author_maker, "contributor");
});

test("DeepSeek work goes to Ember and everything else to DeepSeek", () => {
  assert.equal(route({ vendor: "deepseek" }).review_maker, "meta");
  for (const vendor of ["anthropic", "meta", "google", ""]) assert.equal(route({ vendor }).review_maker, "deepseek");
});

test("label casing does not hide a shared maker", () => {
  const r = route({ vendor: "DeepSeek" });
  assert.equal(r.author_maker, "deepseek");
  assert.equal(r.review_maker, "meta");
});

test("the bot agent's default model is the one routing picks", () => {
  const agent = readFileSync(join(__dirname, "..", "..", ".opencode", "agent", "spiral-review-bot.md"), "utf8");
  assert.ok(agent.includes(`\nmodel: ${route({}).review_model}\n`));
});

test("the command line prints key=value lines for GITHUB_OUTPUT", () => {
  const out = execFileSync(process.execPath, [join(__dirname, "review-routing.cjs"), "admin", "", "review"], { encoding: "utf8" });
  assert.match(out, /^author_maker=unknown$/m);
  assert.match(out, /^status_mode=none$/m);
});
