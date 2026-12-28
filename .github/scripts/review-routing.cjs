// Who reviews a pull request, and which required status the bot may post.
// pr-review.yml runs this from the base checkout, never the PR head.
// See ADR 0029 (amendment 2026-12-22).
//
// status_mode:
//   full           post review/cross-vendor for any verdict
//   blocking-only  post a failure, never a success: this bot only reads
//                  files, so a critical-tier pass needs a review that can
//                  run the tests (scripts/wave.sh review <pr>)
//   none           labels only

// Tracks the latest Flash iteration via the tilde alias (owner
// 2026-12-22: the dated 1214 variant's provider pool intermittently
// server-errors in the bot; availability over snapshot reproducibility).
const DEEPSEEK = { review_model: "openrouter/~deepseek/deepseek-flash-latest", review_maker: "deepseek" };
const EMBER = { review_model: "openrouter/meta/muse-ember-1.1", review_maker: "meta" };
const MISTRAL = { review_model: "openrouter/mistralai/mistral-5-flash", review_maker: "mistral" };

function routeReview({ role, vendor: label, tier }) {
  const vendor = (label || "").trim().toLowerCase();
  const maintainer = role === "admin" || role === "maintain";
  const author_maker = vendor || (maintainer ? "unknown" : "contributor");
  const reviewer = author_maker === "deepseek" ? EMBER : DEEPSEEK;

  let status_mode = "full";
  let reason = "";
  if (!maintainer) {
    status_mode = "none";
    reason = "contributor PR: a maintainer posts the status";
  } else if (!vendor) {
    status_mode = "none";
    reason = "no vendor: label, so a cross-vendor review cannot be proved; add the label, then comment /review";
  } else if (reviewer.review_maker === author_maker) {
    status_mode = "none";
    reason = "the reviewer and the author have the same maker";
  } else if (tier !== "review" && tier !== "review_docs") {
    status_mode = "blocking-only";
    reason = "critical tier: the hourly review sweep (scripts/wave.sh sweep) gives the pass";
  }
  // Fallback for a primary run that yields no structured review:
  // the first of Ember/Mistral/DeepSeek whose maker is neither the
  // author's nor the primary reviewer's (owner 2026-12-27: OpenCode/
  // OpenRouter models only — Ember, DeepSeek, Mistral).
  const fallback = [EMBER, MISTRAL, DEEPSEEK].find(
    (c) => c.review_maker !== author_maker && c.review_maker !== reviewer.review_maker,
  );
  return {
    author_maker,
    ...reviewer,
    fallback_model: fallback?.review_model ?? "",
    fallback_maker: fallback?.review_maker ?? "",
    status_mode,
    reason,
  };
}

module.exports = { routeReview };

if (require.main === module) {
  const [role = "", vendor = "", tier = ""] = process.argv.slice(2);
  for (const [key, value] of Object.entries(routeReview({ role, vendor, tier }))) console.log(`${key}=${value}`);
}
