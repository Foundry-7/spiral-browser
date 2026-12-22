// Checks every contributor pull request goes through. The contributor
// intake workflow acts on them (labels, comments, one commit status);
// workflows load this file from the base checkout, never the PR head.
//
// Scope: outside contributors only. The workflow detects a maintainer
// author (admin/maintain permission) and skips every check here, so the
// owner's internal task loop is untouched. Contributor PRs that fail a
// check are not reviewed until the check passes or a maintainer waives
// it by removing its label (the marker comment stays as the record).
//
// Modelled on OpenChamber's pr-intake/pr-checks. See ADR 0027.

const SIZE_LABELS = [
  { name: "size:XS", limit: 10, color: "0e8a16", description: "Under 10 counted lines (tests, fixtures and lockfiles excluded)." },
  { name: "size:S", limit: 30, color: "5ebd3e", description: "10-29 counted lines (tests, fixtures and lockfiles excluded)." },
  { name: "size:M", limit: 100, color: "fbca04", description: "30-99 counted lines (tests, fixtures and lockfiles excluded)." },
  { name: "size:L", limit: 500, color: "fe7d37", description: "100-499 counted lines (tests, fixtures and lockfiles excluded)." },
  { name: "size:XL", limit: 1000, color: "d93f0b", description: "500-999 counted lines (tests, fixtures and lockfiles excluded)." },
  { name: "size:XXL", limit: Number.POSITIVE_INFINITY, color: "b60205", description: "1,000+ counted lines (tests, fixtures and lockfiles excluded). Split it if it can ship in parts." },
];

function sizeLabelFor(countedLines, totalLines) {
  const effective = countedLines === 0 ? totalLines : countedLines;
  return SIZE_LABELS.find((label) => effective < label.limit).name;
}

const COMMITTED_ARTIFACTS = {
  label: { name: "evidence-in-branch", color: "e99695", description: "Screenshots, recordings, logs or traces committed to the branch. Evidence goes in the PR description." },
  marker: "<!-- contributor-intake:evidence-in-branch -->",
};

const MISSING_VISUAL = {
  label: { name: "needs-visual-evidence", color: "fbca04", description: "Changes rendered output with no image in the PR description. Not reviewed until one is there." },
  marker: "<!-- contributor-intake:needs-visual-evidence -->",
};

const UNPROVEN_SURFACE = {
  label: { name: "needs-surface-proof", color: "fbca04", description: "Touches a surface its proof table does not cover, or lists a known problem. Not reviewed until fixed." },
  marker: "<!-- contributor-intake:needs-surface-proof -->",
};

const MISSING_AI_DISCLOSURE = {
  label: { name: "needs-ai-disclosure", color: "fbca04", description: "AI-assistance disclosure missing or incomplete. Not reviewed until the PR template fields are filled." },
  marker: "<!-- contributor-intake:needs-ai-disclosure -->",
};

const RATCHET_FAILURE = {
  label: { name: "needs-ratchet-fix", color: "d93f0b", description: "Adds new low-evidence findings over the base. The anti-slop ratchet failed; see the intake comment." },
  marker: "<!-- contributor-intake:needs-ratchet-fix -->",
};

const HUMAN_REVIEW = {
  label: { name: "human-review-required", color: "d93f0b", description: "Touches a trust-boundary path. A maintainer must clear this label before the intake status can pass." },
  marker: "<!-- contributor-intake:human-review-required -->",
};

// The surfaces a change must prove, by the paths it touches. The row
// names are the exact first cells of the PR template's proof table.
const SURFACE_PATHS = [
  {
    surface: "Conformance and fuzz (Fmt, Vortex)",
    paths: /^crates\/spiral-(fmt|vortex)\//,
  },
  {
    surface: "Layout and rendering (Gyre, paint, render)",
    paths: /^crates\/spiral-(gyre|paint|render)\//,
  },
  {
    surface: "Shell and UI (browser, ui, theme)",
    paths: /^crates\/spiral-(browser|ui|theme)\//,
  },
  {
    surface: "Platform and trust boundary (sandbox, IPC, crypto, network)",
    paths: /^crates\/spiral-(sandbox|ipc|crypto|network|net|context|filter)\//,
  },
];

const OTHER_SURFACE = "Other crates, scripts and docs";

// Paths whose change produces rendered output a reviewer must see.
const VISUAL_PATH = /^crates\/spiral-(browser|ui|theme|gyre|paint|render)\//;

// Trust-boundary paths: a contributor diff here needs a maintainer's
// explicit clearance (label removal), whatever the review automation
// says. Mirrors CRITICAL in scripts/agent/agent.mjs.
const SECURITY_PATH =
  /^crates\/spiral-(sandbox|sandbox-winlaunch|socket-handoff|agent|ipc|crypto|network|net|context)\/|^crates\/spiral-browser\/src\/(agent|broker|local_network|mcp|renderer_host)\.rs$|^(\.github\/|\.agents\/|\.claude\/|\.opencode\/|scripts\/|agents\/|Cargo\.(toml|lock)$|deny\.toml$|rust-toolchain\.toml$)/;

const isTestFile = (file) =>
  /(^|\/)tests?\//.test(file) || /\.(test|spec)\.[^/]+$/.test(file) || /\.snap$/.test(file) || file === "Cargo.lock";

const isDocsFile = (file) => /\.md$/i.test(file) && !/^\.github\//.test(file);

// Rendered or captured output belongs in the PR description, never the
// branch, except where the product itself ships assets.
const ASSET_ROOTS = ["resources/", "crates/spiral-browser/assets/", "crates/spiral-render/assets/"];
const isMediaFile = (file) => /\.(png|jpe?g|gif|webp|bmp|mp4|mov|webm|har|trace|log)$/i.test(file);
const isEvidenceFile = (file) =>
  file.split("/").some((segment) => segment === "evidence" || segment === "pr-evidence") ||
  (isMediaFile(file) && !ASSET_ROOTS.some((root) => file.startsWith(root)));

const DESCRIPTION_IMAGE = /!\[[^\]]*\]\(\s*https?:\/\/|<img\s[^>]*src=["']?https?:\/\/|https:\/\/github\.com\/user-attachments\/assets\//i;

// The text of a PR description a reader sees: HTML comments outside
// code fences and code spans are removed in one left-to-right pass, so
// removing one never joins its neighbours into an image or a number.
const stripComments = (text) => {
  const lines = String(text).split("\n");
  let fence = null;
  let inComment = false;
  return lines
    .map((line) => {
      if (!inComment) {
        const fenceMatch = /^ {0,3}(`{3,}|~{3,})/.exec(line);
        if (fenceMatch) {
          if (fence === null) fence = fenceMatch[1][0];
          else if (fenceMatch[1][0] === fence) fence = null;
          return line;
        }
      }
      if (fence !== null && !inComment) return line;
      let out = "";
      let i = 0;
      while (i < line.length) {
        if (inComment) {
          const close = line.indexOf("-->", i);
          if (close === -1) return out.trimEnd();
          inComment = false;
          i = close + 3;
          continue;
        }
        if (line.startsWith("<!--", i)) {
          const close = line.indexOf("-->", i + 4);
          if (close === -1) {
            inComment = true;
            return out.trimEnd();
          }
          i = close + 3;
          continue;
        }
        if (line[i] === "`") {
          const run = /^`+/.exec(line.slice(i))[0].length;
          const close = line.indexOf("`".repeat(run), i + run);
          const end = close === -1 ? line.length : close + run;
          out += line.slice(i, end);
          i = end;
          continue;
        }
        out += line[i];
        i += 1;
      }
      return out;
    })
    .join("\n");
};

const NOT_RUN =
  /\b(not\s+(yet\s+)?(run|ran|tested|verified|checked|exercised|applicable|n\/a|untested)\b|(could|can|did|was|were)n['’]?t\s+(be\s+)?(run|ran|test|tested|verify|verified|checked|built)|same\s+code\s+as\b|no\s+way\s+to\s+run|unable\s+to\s+run)/i;

const surfaceRow = (body, surface) => {
  const escaped = surface.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = new RegExp(`^\\|\\s*${escaped}\\s*\\|(.*)\\|\\s*$`, "m").exec(body);
  return match ? match[1].trim() : null;
};

const sectionText = (body, heading) => {
  const match = new RegExp(`^##\\s+${heading}\\s*$([\\s\\S]*?)(?=^##\\s|(?![\\s\\S]))`, "m").exec(body);
  return match ? match[1].trim() : null;
};

const changedCodeFiles = (files) =>
  files.filter(({ filename }) => !isDocsFile(filename) && !isTestFile(filename));

// A change is proven when every surface its paths require has a proof
// row that does not say "not run", and the Known problems section
// reads None. Drafts are still being worked on.
function evaluateSurfaceProof({ pr, files }) {
  const body = stripComments(pr.body ?? "");
  const changed = changedCodeFiles(files).map(({ filename }) => filename);
  if (pr.draft || changed.length === 0) return { unproven: [], knownProblems: false };
  const required = SURFACE_PATHS.filter(({ paths }) => changed.some((file) => paths.test(file))).map(
    ({ surface }) => surface,
  );
  if (changed.some((file) => !SURFACE_PATHS.some(({ paths }) => paths.test(file)))) required.push(OTHER_SURFACE);
  const unproven = required.filter((surface) => {
    const row = surfaceRow(body, surface);
    return row === null || row === "" || NOT_RUN.test(row);
  });
  const known = sectionText(body, "Known problems");
  return {
    unproven,
    knownProblems: known !== null && !/^none(\s+(identified|known))?\.?$/i.test(known),
  };
}

function evaluateVisualEvidence({ pr, files }) {
  const body = stripComments(pr.body ?? "");
  return {
    committedArtifacts: files
      .filter(({ status }) => status !== "removed")
      .map(({ filename }) => filename)
      .filter(isEvidenceFile),
    missingVisual:
      !pr.draft &&
      files.some(({ filename }) => VISUAL_PATH.test(filename) && !isTestFile(filename)) &&
      !DESCRIPTION_IMAGE.test(body),
  };
}

function evaluateSecurityPaths({ files }) {
  return {
    securityPaths: files
      .map(({ filename }) => filename)
      .filter((file) => SECURITY_PATH.test(file)),
  };
}

// The disclosure block is machine-readable on purpose: three fields,
// typed by the contributor, parsed here. Substantial assistance means
// a tool wrote or rewrote non-trivial code or tests, or shaped an API,
// security or architecture decision (ADR 0027). Line completion and
// spelling tools do not count.
function evaluateAiDisclosure({ pr }) {
  const body = stripComments(pr.body ?? "");
  const field = (name) => {
    const match = new RegExp(`^${name}:[ \\t]*(\\S.*)$`, "m").exec(body);
    return match ? match[1].trim() : null;
  };
  const substantial = field("substantial_ai_assistance");
  const problems = [];
  if (substantial === null || !/^(yes|no)\b/i.test(substantial)) {
    problems.push("substantial_ai_assistance is missing or not yes/no");
  } else if (/^yes\b/i.test(substantial)) {
    for (const name of ["tools_or_models", "human_verification"]) {
      const value = field(name);
      if (value === null || value.length < 3) {
        problems.push(`${name} is empty`);
      }
    }
  }
  return { problems, substantial };
}

const hasMarkerComment = (comments, marker) =>
  comments.some((comment) => comment.user?.type === "Bot" && (comment.body ?? "").includes(marker));

// Waiver semantics: the bot posts its marker comment when it labels.
// A maintainer removing the label therefore waives the check for this
// PR, and the check stays waived until it passes cleanly and the
// marker is retired by the workflow.
const isWaived = (comments, labels, check) =>
  hasMarkerComment(comments, check.marker) && !labels.some((label) => label.name === check.label.name);

// `role_name` tells maintain from write, which `permission` reports alike.
const isMaintainer = async ({ github, owner, repo, username }) => {
  try {
    const { data } = await github.rest.repos.getCollaboratorPermissionLevel({ owner, repo, username });
    return ["admin", "maintain"].includes(data.role_name);
  } catch (error) {
    if (error.status === 404) return false;
    throw error;
  }
};

const listPullFiles = ({ github, owner, repo, pr }) =>
  github.paginate(github.rest.pulls.listFiles, { owner, repo, pull_number: pr.number, per_page: 100 });

module.exports = {
  SIZE_LABELS,
  sizeLabelFor,
  COMMITTED_ARTIFACTS,
  MISSING_VISUAL,
  UNPROVEN_SURFACE,
  MISSING_AI_DISCLOSURE,
  RATCHET_FAILURE,
  HUMAN_REVIEW,
  SURFACE_PATHS,
  OTHER_SURFACE,
  SECURITY_PATH,
  VISUAL_PATH,
  isTestFile,
  isDocsFile,
  isEvidenceFile,
  stripComments,
  evaluateSurfaceProof,
  evaluateVisualEvidence,
  evaluateSecurityPaths,
  evaluateAiDisclosure,
  hasMarkerComment,
  isWaived,
  isMaintainer,
  listPullFiles,
};
