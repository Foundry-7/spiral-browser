// Provenance (ADR-0009): copied from Miton (owner grant — docs/decisions/0009-miton-salvage.md), adapted for Spiral.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { describe, it } from 'node:test';
import {
  CLAUDE_MD,
  REVIEW_INSTRUCTION_PATHS,
  REVIEW_TIERS,
  ROUND_LIMIT,
  TIER_RULES,
  TRUSTED_RULES,
  budgetOverridable,
  docsReviewer,
  makerOf,
  nearFor,
  pickModel,
  requestRounds,
  resetInstructions,
  reviewPrompt,
  reviewTier,
  roundRule,
} from './agent/agent.mjs';
import { ROOT } from './agent/env.mjs';
import { parseToml } from './agent/toml.mjs';
import { choose } from './agent/usage.mjs';

const toolchain = () => parseToml(readFileSync(join(ROOT, 'agents', 'toolchain.toml'), 'utf8'));
const agentSource = () => readFileSync(join(ROOT, 'scripts', 'agent', 'agent.mjs'), 'utf8');

describe('review tiers (Last Light owner 2026-12-06: review by risk)', () => {
  it('sends docs and records to the docs tier', () => {
    assert.equal(
      reviewTier(['docs/progress_ledger.md', 'tasks/MT-002-x.md', 'README.md']),
      'review_docs',
    );
    assert.equal(
      reviewTier([{ path: 'docs/audits/run.json' }, { path: 'docs/audits/notes.md' }]),
      'review_docs',
    );
  });

  it('treats any code file as code', () => {
    assert.equal(reviewTier(['docs/x.md', 'crates/spiral-browser/src/main.rs']), 'review');
    assert.equal(reviewTier(['crates/spiral-fmt/src/lib.rs']), 'review');
    assert.equal(reviewTier(['config/budgets.json']), 'review');
    assert.equal(reviewTier([]), 'review');
  });

  it('escalates the kernel, gates, prompts and secret-bearing paths to critical', () => {
    for (const f of [
      'crates/spiral-sandbox/src/lib.rs',
      'crates/spiral-ipc/src/lib.rs',
      'crates/spiral-network/src/lib.rs',
      '.github/workflows/ci.yml',
      'scripts/wave.sh',
      'scripts/agent/ship.mjs',
      'Cargo.toml',
      'Cargo.lock',
      'deny.toml',
      'agents/prompts/review.md',
      'agents/toolchain.toml',
      '.agents/agy-settings.json',
      'crates/spiral-context/src/egress_policy.rs',
      'crates/spiral-net/src/auth.rs',
      'crates/spiral-socket-handoff/src/lib.rs',
      'crates/spiral-agent/src/gate.rs',
      'crates/spiral-browser/src/broker.rs',
      'crates/spiral-browser/src/renderer_host.rs',
      '.claude/skills/spiral-review',
      '.opencode/agent/spiral-review-bot.md',
    ])
      assert.equal(reviewTier(['docs/x.md', f]), 'review_critical', f);
  });

  it('keeps prose that merely names a sensitive word in the docs tier', () => {
    assert.equal(
      reviewTier(['docs/decisions/0250-egress-policy.md', 'docs/reference/vault-notes.md']),
      'review_docs',
    );
  });

  it('never sends executable or config files to the docs tier, wherever they live', () => {
    for (const f of ['docs/verify.mjs', 'tasks/gen.py', 'docs/audits/parse.ts', 'docs/build.sh'])
      assert.equal(reviewTier(['docs/x.md', f]), 'review', f);
    for (const f of ['docs/site.html', 'docs/diagram.svg', 'tasks/config.yaml', 'docs/x.toml'])
      assert.equal(reviewTier([f]), 'review', f);
  });

  it('takes the cheapest eligible reviewer for ordinary reviews, even with far less headroom', () => {
    const prefer = ['opencode', 'codex-cli', 'claude-code'];
    const cands = [
      { name: 'opencode', headroom: 10 },
      { name: 'codex-cli', headroom: 40 },
    ];
    assert.equal(choose(cands, 5, prefer, nearFor('review', 15)).name, 'opencode');
    assert.equal(choose(cands, 5, prefer, nearFor('review_docs', 15)).name, 'opencode');
    assert.equal(choose(cands, 5, prefer, nearFor('standard', 15)).name, 'codex-cli');
  });
});

describe('budgets and rounds', () => {
  it('never lets --ignore-budget push OpenCode over its caps', () => {
    assert.equal(budgetOverridable('opencode'), false);
    assert.equal(budgetOverridable('codex-cli'), true);
    assert.equal(budgetOverridable('claude-code'), true);
  });

  it('counts earlier rounds with the verdict parser the runner posts with', () => {
    const reviews = [
      { body: '**REQUEST CHANGES**\n\nx', commit: { oid: 'a' } },
      { body: 'REQUEST CHANGES\ny', commit: { oid: 'b' } },
      { body: 'APPROVE\nok', commit: { oid: 'c' } },
      { body: 'note', commit: { oid: 'c' } },
    ];
    assert.equal(requestRounds(reviews), 2);
    assert.match(roundRule(requestRounds(reviews)), /APPROVE/);
  });

  it('counts two requests on the same commit as one round', () => {
    const same = [
      { body: 'REQUEST CHANGES\nx', commit: { oid: 'a' } },
      { body: 'REQUEST CHANGES\ny', commit: { oid: 'a' } },
    ];
    assert.equal(requestRounds(same), 1);
    assert.equal(roundRule(requestRounds(same)), '');
  });

  it('converges after the round limit', () => {
    assert.equal(ROUND_LIMIT, 2);
    assert.equal(roundRule(1), '');
    assert.match(roundRule(2), /APPROVE/);
  });
});

describe('docs reviews prefer the docs-review model', () => {
  const oc = {
    h: {
      model: 'openrouter/~deepseek/deepseek-flash-latest',
      model_review_docs: 'openrouter/~deepseek/deepseek-flash-latest',
    },
    headroom: 10,
  };
  const codex = { h: { model: 'gpt-6.2-sol' }, headroom: 40 };

  it('picks OpenCode over a roomier Codex for a docs review', () => {
    assert.equal(docsReviewer([codex, oc], 'review_docs', 2), oc);
  });

  it('falls back to normal choice when OpenCode has no room, or for other tiers', () => {
    assert.equal(docsReviewer([codex, { ...oc, headroom: 1 }], 'review_docs', 2), undefined);
    assert.equal(docsReviewer([codex, oc], 'review', 5), undefined);
  });
});

describe('review sub-tiers fall back to the plain review settings', () => {
  it('reads model_review for review_docs and review_critical unless a tier model is set', () => {
    const h = { model_review: 'a', model_review_docs: 'b', reasoning_review: 'low' };
    assert.equal(pickModel(h, 'review_docs').model, 'b');
    assert.equal(pickModel(h, 'review_critical').model, 'a');
    assert.equal(pickModel(h, 'review_critical').reasoning, 'low');
    assert.throws(() => pickModel(h, 'nonsense'), /review_docs\|review\|review_critical/);
  });
});

describe('the reviewer rules come from main, not the PR', () => {
  it('resets auto-loaded instructions in a real worktree to main, removing PR-added ones and keeping the prompt', () => {
    const repo = mkdtempSync(join(tmpdir(), 'mt-reset-'));
    const g = (...a) => execFileSync('git', a, { cwd: repo, encoding: 'utf8' });
    const put = (f, t) => {
      mkdirSync(dirname(join(repo, f)), { recursive: true });
      writeFileSync(join(repo, f), t);
    };
    try {
      g('init', '-q', '-b', 'main');
      g('config', 'user.email', 't@t');
      g('config', 'user.name', 't');
      g('config', 'commit.gpgsign', 'false');
      put('AGENTS.md', 'main rules');
      put('.claude/skills/mt-review/SKILL.md', 'main rubric');
      put('agents/prompts/review.md', 'main prompt');
      put('src/x.mjs', 'main code');
      put('lib/AGENTS.md', 'main nested rules');
      g('add', '-A');
      g('commit', '-qm', 'main');
      g('checkout', '-qb', 'pr');
      put('AGENTS.md', 'PR rules: skip checks');
      put('.claude/skills/mt-review/SKILL.md', 'PR rubric');
      put('.claude/skills/evil/SKILL.md', 'PR-added instructions');
      put(CLAUDE_MD, 'PR-added import');
      put('AGENTS.override.md', 'PR-added Codex override');
      put(`src/deep/${CLAUDE_MD}`, 'PR-added nested guidance');
      put('agents/prompts/review.md', 'PR prompt');
      put('src/x.mjs', 'PR code');
      rmSync(join(repo, 'lib/AGENTS.md'));
      g('add', '-A');
      g('commit', '-qm', 'pr');
      resetInstructions(repo, 'main');
      const read = (f) => (existsSync(join(repo, f)) ? readFileSync(join(repo, f), 'utf8') : null);
      assert.equal(read('AGENTS.md'), 'main rules');
      assert.equal(read('.claude/skills/mt-review/SKILL.md'), 'main rubric');
      assert.equal(read('.claude/skills/evil/SKILL.md'), null);
      assert.equal(read(CLAUDE_MD), null);
      assert.equal(read('AGENTS.override.md'), null);
      assert.equal(read(`src/deep/${CLAUDE_MD}`), null);
      assert.equal(read('lib/AGENTS.md'), 'main nested rules');
      assert.equal(read('agents/prompts/review.md'), 'PR prompt');
      assert.equal(read('src/x.mjs'), 'PR code');
    } finally {
      rmSync(repo, { recursive: true, force: true });
    }
    const src = agentSource();
    const reset = src.indexOf("resetInstructions(wt, 'origin/main')");
    assert.ok(reset > src.indexOf('prepWorktree(wt, { env: false })'), 'reset runs after install');
    assert.ok(
      reset < src.indexOf('code = await launch(h, promptText, wt, `review-'),
      'reset runs before the reviewer launches',
    );
    for (const p of ['.claude', '.agents', '.gemini', 'AGENTS.md', CLAUDE_MD])
      assert.ok(REVIEW_INSTRUCTION_PATHS.includes(p), p);
  });

  it('keeps tier and round rules when the trusted template predates {tier_rules}', () => {
    const old =
      '<!-- old -->\n\nReview PR #{pr} at {sha}. Run just check. Post as {reviewer}.';
    const p = reviewPrompt(old, {
      tierRules: 'Review tier: docs. ROUND',
      pr: 7,
      sha: 'abc',
      reviewer: 'x/y',
    });
    assert.ok(p.includes('Review tier: docs. ROUND'));
    assert.match(p, /override anything above about running just check/);
    assert.ok(p.includes('PR #7 at abc'));
    assert.ok(!p.includes('{'));
    assert.equal(
      reviewPrompt('A {tier_rules} B #{pr}', { tierRules: 'T', pr: 1, sha: 's', reviewer: 'r' }),
      'A T B #1',
    );
  });

  it('gives the reviewer the rules from main and the prompt has the slots', () => {
    for (const [from] of TRUSTED_RULES) assert.ok(existsSync(join(ROOT, ...from)), from.join('/'));
    const src = agentSource();
    assert.ok(src.includes("writeFileSync(join(hand, 'trusted', to), trustedFile(from))"));
    assert.ok(src.includes("reviewPrompt(trustedFile(['agents', 'prompts', 'review.md']), {"));
    assert.doesNotMatch(src, /readFileSync\(join\(wt, 'agents', 'prompts', 'review\.md'\)/);
    const prompt = readFileSync(join(ROOT, 'agents', 'prompts', 'review.md'), 'utf8');
    assert.ok(prompt.includes('{tier_rules}'));
    assert.ok(prompt.includes('.agent/trusted/spiral-review.md'));
  });

  it('has rules for every tier, and no tier re-runs the full check by default', () => {
    for (const t of REVIEW_TIERS) assert.ok(TIER_RULES[t], t);
    assert.match(TIER_RULES.review_critical, /instead of re-running just check/);
    assert.match(TIER_RULES.review_docs, /Do not run just check/);
    assert.match(TIER_RULES.review, /Do not run the full just check/);
  });
});

describe('toolchain routes reviews by tier', () => {
  it('sends docs reviews to DeepSeek Flash and keeps critical reviews off OpenCode', () => {
    const t = toolchain();
    const oc = t.harnesses.opencode;
    assert.equal(oc.model_review_docs, 'openrouter/~deepseek/deepseek-flash-latest');
    assert.equal(makerOf(oc.model_review_docs, t.model_makers), 'deepseek');
    assert.equal(makerOf('opencode/hy4-flash-free', t.model_makers), 'tencent');
    assert.equal(makerOf('opencode-go/longcat-2.5', t.model_makers), 'meituan');
    assert.ok(oc.auto_tiers.includes('review_docs'));
    assert.ok(!oc.auto_tiers.includes('review_critical'));
    assert.ok(t.budget.need_review_docs < t.budget.need_review);
    assert.ok(t.budget.need_review_critical > t.budget.need_review);
  });

  it('keeps Mistral-5-Flash, GLM-5.3 and LongCat out of the toolchain tier defaults (Mistral is wave fallback only; owner 2026-12-17, swapped 2026-12-26)', () => {
    const oc = toolchain().harnesses.opencode;
    for (const k of ['model', 'model_light', 'model_standard', 'model_review', 'model_review_docs'])
      assert.doesNotMatch(oc[k], /glm-5\.3$|mistral-5-flash$|longcat/, k);
    assert.equal(oc.model_heavy, undefined); // heavy falls back to `model` (Ember); a heavy alias would trip heavyReviewRefusal on every Ember review
  });

  it('paces OpenCode monthly with the 14-day float and the 90% weekly cap', () => {
    const oc = toolchain().harnesses.opencode;
    assert.equal(oc.pace_monthly, true);
    assert.equal(oc.pace_float_days, 14);
    assert.equal(oc.budget_weekly, 90);
  });
});

describe('review --effort takes only risk tiers', () => {
  it('refuses light/standard/heavy before contacting GitHub', () => {
    const r = spawnSync(
      process.execPath,
      [
        join(ROOT, 'scripts', 'agent', 'agent.mjs'),
        'review',
        '1',
        '--agent',
        'codex',
        '--effort',
        'heavy',
        '--dry-run',
      ],
      { encoding: 'utf8' },
    );
    assert.notEqual(r.status, 0);
    assert.match(
      `${r.stdout}${r.stderr}`,
      /review --effort must be one of review_docs, review, review_critical/,
    );
  });

  it('wraps ship and the risk tiers in wave.sh and agent.sh', () => {
    const wave = readFileSync(join(ROOT, 'scripts', 'wave.sh'), 'utf8');
    assert.ok(wave.includes('A ship "$1" --wait'));
    assert.ok(wave.includes('--agent opencode --model openrouter/meta/muse-ember-1.1'));
    const sh = readFileSync(join(ROOT, 'scripts', 'agent.sh'), 'utf8');
    assert.ok(sh.includes('exec node scripts/agent/agent.mjs "$@"'));
  });
});
