// Runs scripts/wave.sh against a fake gh and fake reviewers: no network, no CLI, no spend.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, it } from 'node:test';
import { ROOT } from './agent/env.mjs';

const CRITICAL = 'crates/spiral-ipc/src/lib.rs';
const CODE = 'crates/spiral-gyre/src/lib.rs';

/** verdicts: harness or model substring -> success | failure; a reviewer not listed posts nothing. */
function wave(args, { labels = [], files = [CODE], verdicts = {}, status = '', prs = ['7'], ci = 'ok', maker = '', tries = 0 }) {
  const dir = mkdtempSync(join(tmpdir(), 'spiral-wave-'));
  try {
    const at = (f) => join(dir, f);
    writeFileSync(at('labels'), labels.map((l) => `${l}\n`).join(''));
    writeFileSync(at('files'), files.map((f) => `${f}\n`).join(''));
    writeFileSync(at('status'), status);
    writeFileSync(at('prs'), prs.join('\n'));
    writeFileSync(at('ci'), ci);
    writeFileSync(at('maker'), maker);
    mkdirSync(at('logs'));
    writeFileSync(at('logs/sweep-tries.txt'), '7 abc123\n'.repeat(tries));
    writeFileSync(at('verdicts'), Object.entries(verdicts).map((e) => `${e.join(' ')}\n`).join(''));
    writeFileSync(
      at('gh'),
      `#!/usr/bin/env bash
case "$*" in
  *"[0].state"*) cut -d' ' -f2 "$FAKE/status" ;;
  *"[0].id"*) cut -d' ' -f1 "$FAKE/status" ;;
  *pulls/*/files*) [ -s "$FAKE/files" ] || exit 1; cat "$FAKE/files" ;;
  "pr list"*) cat "$FAKE/prs" ;;
  "pr comment"*) echo x >> "$FAKE/comments" ;;
  *"--json state "*) [ -e "$FAKE/shipped" ] && echo MERGED || echo OPEN ;;
  *'"deny"'*) cat "$FAKE/ci" ;;
  *"--json labels"*) cat "$FAKE/labels" ;;
  *headRefOid*) echo abc123 ;;
  *isDraft*) echo false ;;
  *statusCheckRollup*) echo 0 ;;
esac
`,
    );
    writeFileSync(
      at('node'),
      `#!/usr/bin/env bash
case "$1 $2" in
  "scripts/agent/agent.mjs review")
    echo "$*" >> "$FAKE/calls"
    while read -r who verdict; do
      case "$*" in *"$who"*) echo "$RANDOM$RANDOM $verdict" > "$FAKE/status"; exit 0 ;; esac
    done < "$FAKE/verdicts"
    exit 1 ;;
  "scripts/agent/agent.mjs label") [ -s "$FAKE/maker" ] && echo "vendor:$(cat "$FAKE/maker")" >> "$FAKE/labels" ;;
  "scripts/agent/agent.mjs ship") echo "$*" >> "$FAKE/calls"; touch "$FAKE/shipped" ;;
  *) exec "$REAL_NODE" "$@" ;;
esac
`,
    );
    for (const f of ['gh', 'node']) chmodSync(at(f), 0o755);
    const r = spawnSync('bash', [join(ROOT, 'scripts', 'wave.sh'), ...args], {
      encoding: 'utf8',
      env: {
        ...process.env,
        PATH: `${dir}:${process.env.PATH}`,
        FAKE: dir,
        REAL_NODE: process.execPath,
        SPIRAL_WAVE_LOGS: at('logs'),
      },
    });
    const calls = existsSync(at('calls')) ? readFileSync(at('calls'), 'utf8').trim().split('\n') : [];
    const comments = existsSync(at('comments')) ? readFileSync(at('comments'), 'utf8').trim().split('\n').length : 0;
    return { out: r.stdout.trim(), calls, comments };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

const skip = process.platform === 'win32' ? 'needs POSIX fake commands' : false;

describe('wave.sh reviewer routing', { skip }, () => {
  it('sends a critical PR to the cheap OpenRouter models first while Gemini/Claude are held out (owner 2026-12-26/27)', () => {
    const r = wave(['review', '7'], {
      labels: ['vendor:anthropic'],
      files: ['docs/x.md', CRITICAL],
      verdicts: { 'muse-ember': 'success' },
    });
    assert.match(r.out, /^#7: review success \[critical PR, but only a fallback model/);
    assert.equal(r.calls.length, 1);
    assert.match(r.calls[0], /--agent opencode .*--effort review_critical/);
    assert.ok(r.calls.every((c) => !c.includes('--agent antigravity') && !c.includes('--agent claude')));
  });

  it('says so when only a cheap model passed a critical PR', () => {
    const r = wave(['pr', '7'], {
      labels: ['vendor:anthropic'],
      files: [CRITICAL],
      verdicts: { deepseek: 'success' },
    });
    assert.match(r.out, /^#7: OWNER review passed \[critical PR, but only a fallback model/);
    assert.match(r.calls[0], /muse-ember/);
  });

  it('never asks Claude to review an Anthropic PR', () => {
    for (const files of [[CRITICAL], [CODE]]) {
      const r = wave(['review', '7'], { labels: ['vendor:anthropic'], files });
      assert.equal(r.out, '#7: review none');
      assert.ok(r.calls.length >= 3);
      assert.ok(r.calls.every((c) => !c.includes('--agent claude')));
    }
  });

  it('never routes a vendor:mistral PR to mistral-5-flash (either tier), and reaches it as fallback for zhipu', () => {
    for (const files of [[CRITICAL], [CODE]]) {
      const r = wave(['review', '7'], { labels: ['vendor:mistral'], files });
      assert.ok(
        r.calls.every((c) => !c.includes('mistral-5-flash')),
        `mistral calls: ${JSON.stringify(r.calls)}`,
      );
    }
    const r = wave(['review', '7'], {
      labels: ['vendor:zhipu'],
      verdicts: { 'mistral-5-flash': 'success' },
    });
    assert.equal(r.out, '#7: review success');
    assert.ok(r.calls.some((c) => c.includes('mistral-5-flash')));
  });

  it('keeps ordinary code on the cheap reviewers, with no fallback note', () => {
    const r = wave(['review', '7'], {
      labels: ['vendor:anthropic'],
      verdicts: { 'muse-ember': 'success' },
    });
    assert.equal(r.out, '#7: review success');
    assert.match(r.calls[0], /muse-ember.*--effort review$/);
  });

  it('uses OpenCode Go when every OpenRouter model fails', () => {
    const verdicts = { 'opencode-go/deepseek': 'success' };
    const r = wave(['review', '7'], { labels: ['vendor:anthropic'], files: [CRITICAL], verdicts });
    assert.match(r.out, /^#7: review success \[critical PR, but only a fallback model/);
    const own = wave(['review', '7'], { labels: ['vendor:deepseek'], verdicts });
    assert.ok(own.calls.every((c) => !c.includes('model openrouter/deepseek') && !c.includes('opencode-go')));
  });

  it('treats an unreadable file list as critical', () => {
    // Gemini/Claude are held out of the runners (owner 2026-12-26/27),
    // so the critical chain starts at the OpenRouter models.
    const r = wave(['review', '7'], {
      labels: ['vendor:meta'],
      files: [],
      verdicts: { deepseek: 'failure' },
    });
    assert.equal(r.out, '#7: review failure');
    assert.match(r.calls[0], /deepseek.*--effort review_critical/);
    assert.ok(r.calls.every((c) => !c.includes('--agent claude') && !c.includes('--agent antigravity')));
  });

  it('does not credit a crashed critical reviewer with an earlier status', () => {
    const old = { labels: ['vendor:anthropic'], status: '41 success' };
    assert.equal(wave(['review', '7'], { ...old, files: [CRITICAL] }).out, '#7: review none');
    assert.equal(wave(['review', '7'], old).out, '#7: review success');
  });

  it('refuses an unlabelled PR without starting a reviewer', () => {
    const r = wave(['review', '7'], { verdicts: { deepseek: 'success' } });
    assert.match(r.out, /ERROR has no vendor:<maker> label/);
    assert.deepEqual(r.calls, []);
  });
});

describe('wave.sh sweep', { skip }, () => {
  const ok = { labels: ['vendor:anthropic'], verdicts: { 'muse-ember': 'success' } };

  it('reviews a head without a verdict and leaves the merge to the owner', () => {
    const r = wave(['sweep'], ok);
    assert.match(r.out, /^#7: READY for the owner/);
    assert.equal(r.calls.length, 1);
  });

  it('merges only what the owner labelled', () => {
    const r = wave(['sweep'], { labels: ['vendor:anthropic', 'owner:approved'], status: '41 success' });
    assert.equal(r.out, '#7: MERGED');
    assert.deepEqual(r.calls, ['scripts/agent/agent.mjs ship 7 --wait']);
    const failed = wave(['sweep'], { labels: ['vendor:anthropic', 'owner:approved'], status: '41 failure' });
    assert.match(failed.out, /NEEDS a fix; the reviewer/);
    assert.deepEqual(failed.calls, []);
  });

  it('lets the dispatcher label a PR, and tells the owner when it cannot', () => {
    assert.match(wave(['sweep'], { ...ok, labels: [], maker: 'openai' }).out, /READY/);
    const r = wave(['sweep'], { ...ok, labels: [] });
    assert.match(r.out, /NEEDS a vendor/);
    assert.equal(r.comments, 1);
    assert.deepEqual(r.calls, []);
  });

  it('spends nothing while CI is running or failed, or after three tries', () => {
    for (const [extra, want] of [[{ ci: 'waiting' }, /WAITING/], [{ ci: 'failed' }, /CI failed/], [{ tries: 3 }, /STUCK/]]) {
      const r = wave(['sweep'], { ...ok, ...extra });
      assert.match(r.out, want);
      assert.deepEqual(r.calls, []);
    }
  });

  it('keeps the usage caps', () => {
    const r = wave(['sweep'], { labels: ['vendor:meta'], files: [CRITICAL] });
    // Claude/Gemini held out (owner 2026-12-26/27): no sweep call may
    // route to them while their toolchain entries are unavailable.
    assert.ok(r.calls.every((c) => !c.includes('--agent claude') && !c.includes('--agent antigravity')));
    assert.ok(r.calls.every((c) => !c.includes('--ignore-budget')));
  });

  it('says so when nothing is open', () => {
    assert.equal(wave(['sweep'], { prs: [] }).out, 'sweep: nothing open');
  });
});

describe('sweep-timer.sh', { skip }, () => {
  it('starts the sweep directly, with no agent in the job', () => {
    const r = spawnSync('bash', [join(ROOT, 'scripts', 'sweep-timer.sh'), 'plist'], { encoding: 'utf8' });
    assert.equal(r.status, 0, r.stderr);
    assert.match(r.stdout, /spiral-wt\/_sweep\/scripts\/sweep-timer\.sh<\/string><string>run</);
    assert.doesNotMatch(r.stdout, /claude|opencode|codex|gemini/i);
  });

  it('refuses to move any checkout but its own', () => {
    const r = spawnSync('bash', [join(ROOT, 'scripts', 'sweep-timer.sh'), 'run'], { encoding: 'utf8' });
    assert.equal(r.status, 1);
    assert.match(r.stdout, /run only works from/);
  });
});
