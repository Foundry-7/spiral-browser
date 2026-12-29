const { execFileSync } = require("node:child_process");

const THROTTLE_MS = 15 * 60 * 1000;
const VERDICTS = new Set(["pass", "needs-evidence", "blocked", "human-review-required"]);
const META_MARKER = "<!-- spiral-review-meta ";
const META_PATTERN = /<!-- spiral-review-meta (\{[^\n]+\}) -->/;

const result = (decision, verdict = null) => ({ decision, verdict });

function timestamp(value) {
  if (value instanceof Date) return value.getTime();
  if (typeof value === "number") return Number.isFinite(value) ? value : null;
  if (typeof value !== "string" || value.trim() === "") return null;
  const parsed = Date.parse(value);
  return Number.isNaN(parsed) ? null : parsed;
}

function decideReviewThrottle(input = {}) {
  const eventName = input.eventName ?? input.event?.name;
  const eventAction = input.eventAction ?? input.action ?? input.event?.action;
  const lastReview = input.lastReview ?? input.lastBotMeta ?? input.lastMeta ?? null;
  const currentHead = input.currentHead ?? input.currentHeadSha ?? input.head ?? "";
  const currentTreeSha = input.currentTreeSha ?? input.currentTree ?? "";
  const lastReviewedTreeSha =
    input.lastReviewedTreeSha ?? input.lastReviewedTree ?? input.lastTreeSha ?? input.lastTree ?? "";
  const now = input.now === undefined ? Date.now() : input.now;

  if (eventName !== "pull_request_target" || eventAction !== "synchronize") return result("review");
  if (!lastReview || typeof lastReview !== "object" || Array.isArray(lastReview)) return result("review");
  if (typeof currentHead !== "string" || currentHead === "") return result("review");

  const lastHead = lastReview.head;
  const verdict = lastReview.verdict;
  if (typeof lastHead !== "string" || lastHead === "" || !VERDICTS.has(verdict)) return result("review");

  const createdAt = timestamp(lastReview.created_at ?? lastReview.createdAt);
  const currentTime = timestamp(now);
  if (createdAt === null || currentTime === null) return result("review");
  const age = currentTime - createdAt;
  if (age < 0 || age >= THROTTLE_MS) return result("review");

  if (lastHead === currentHead) return result("skip");
  if (
    typeof currentTreeSha === "string" &&
    currentTreeSha !== "" &&
    typeof lastReviewedTreeSha === "string" &&
    currentTreeSha === lastReviewedTreeSha
  ) {
    return result("reuse", verdict);
  }
  return result("review");
}

function parseReviewMeta(comment) {
  if (comment?.user?.login !== "spiral-bot[bot]" || typeof comment.body !== "string") return null;
  const match = META_PATTERN.exec(comment.body);
  if (!match) return null;
  try {
    const meta = JSON.parse(match[1]);
    if (!meta || typeof meta !== "object" || Array.isArray(meta)) return null;
    return {
      head: meta.head,
      verdict: meta.verdict,
      created_at: comment.created_at ?? meta.created_at,
    };
  } catch {
    return null;
  }
}

function latestReviewMeta(comments) {
  if (!Array.isArray(comments)) return null;
  for (let index = comments.length - 1; index >= 0; index -= 1) {
    const comment = comments[index];
    if (comment?.user?.login !== "spiral-bot[bot]" || typeof comment.body !== "string" || !comment.body.includes(META_MARKER)) continue;
    return parseReviewMeta(comment);
  }
  return null;
}

function ghJson(endpoint) {
  const output = execFileSync("gh", ["api", endpoint], {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
    stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(output);
}

function listComments(repository, prNumber) {
  const comments = [];
  for (let page = 1; ; page += 1) {
    const batch = ghJson(`repos/${repository}/issues/${prNumber}/comments?per_page=100&page=${page}`);
    if (!Array.isArray(batch)) throw new Error("GitHub returned a non-array comments response");
    comments.push(...batch);
    if (batch.length < 100) return comments;
  }
}

function treeSha(repository, sha) {
  if (typeof sha !== "string" || !/^[0-9a-f]{40,64}$/i.test(sha)) return null;
  const commit = ghJson(`repos/${repository}/commits/${sha}`);
  return commit?.commit?.tree?.sha ?? null;
}

function writeOutput(decision, reuseFrom = "") {
  const values = {
    decision: decision.decision,
    skip: decision.decision === "skip" ? "true" : "false",
    verdict: decision.verdict ?? "",
    reuse_from: reuseFrom,
  };
  for (const [key, value] of Object.entries(values)) {
    process.stdout.write(`${key}=${String(value).replace(/[\r\n]/g, " ")}\n`);
  }
}

function liveDecision() {
  const eventName = process.env.EVENT_NAME ?? "";
  const eventAction = process.env.EVENT_ACTION ?? "";
  const currentHead = process.env.CURRENT_HEAD_SHA ?? "";
  const base = { eventName, eventAction, currentHead, now: process.env.NOW ?? Date.now() };
  if (eventName !== "pull_request_target" || eventAction !== "synchronize") {
    writeOutput(decideReviewThrottle(base));
    return;
  }

  const repository = process.env.GITHUB_REPOSITORY ?? "";
  const prNumber = process.env.PR_NUMBER ?? "";
  if (!repository || !prNumber || !currentHead) {
    console.error("Review throttle context is incomplete; running a fresh review.");
    writeOutput(result("review"));
    return;
  }

  let lastReview = null;
  try {
    lastReview = latestReviewMeta(listComments(repository, prNumber));
  } catch (error) {
    console.error(`Could not read review metadata; running a fresh review: ${error.message}`);
  }

  let currentTreeSha = "";
  let lastReviewedTreeSha = "";
  if (lastReview?.head && lastReview.head !== currentHead) {
    try {
      currentTreeSha = treeSha(repository, currentHead) ?? "";
    } catch (error) {
      console.error(`Could not read the current tree; running a fresh review: ${error.message}`);
    }
    try {
      lastReviewedTreeSha = treeSha(repository, lastReview.head) ?? "";
    } catch (error) {
      console.error(`Could not read the last-reviewed tree; running a fresh review: ${error.message}`);
    }
  }

  const decision = decideReviewThrottle({
    ...base,
    lastReview,
    currentTreeSha,
    lastReviewedTreeSha,
  });
  writeOutput(decision, decision.decision === "reuse" ? lastReview.head : "");
}

function main() {
  const direct = process.env.REVIEW_THROTTLE_INPUT ?? process.argv[2];
  if (direct) {
    const input = JSON.parse(direct);
    const decision = decideReviewThrottle(input);
    const lastReview = input.lastReview ?? input.lastBotMeta ?? input.lastMeta ?? null;
    writeOutput(decision, decision.decision === "reuse" ? lastReview?.head ?? "" : "");
    return;
  }
  liveDecision();
}

if (require.main === module) {
  try {
    main();
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}

module.exports = {
  THROTTLE_MS,
  VERDICTS,
  decideReviewThrottle,
  latestReviewMeta,
  parseReviewMeta,
};
