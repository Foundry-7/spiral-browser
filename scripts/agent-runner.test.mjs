#!/usr/bin/env node
// Provenance (ADR-0009): copied from Miton (owner grant — docs/decisions/0009-miton-salvage.md), adapted for Spiral.
/**
 * Spiral-specific unit tests for the headless agent runner (scripts/agent/): the committed task
 * files, model tiers, the commit-header and task-Result checks, runner verification reporting and
 * the Windows tool PATH. (Miton's check/doctor/agents-sync CLIs are not ported: `just check` and
 * `scripts/doctor.sh` serve here.) The runner loop shared with Last Light/Miton is covered by
 * agent-runner-loop.test.mjs, spend logging by agent-spend.test.mjs and subscription usage by
 * agent-usage.test.mjs.
 *
 * Runs directly: `node --test scripts/agent-runner.test.mjs`.
 */
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { describe, it } from 'node:test';
import {
  commitHeaderProblem,
  frontmatter,
  resultProblem,
  REVIEW_RETRY_REMINDER,
  pickModel,
  promptLine,
  verifySection,
  mdCell,
} from './agent/agent.mjs';
import { gitUsrBin, harnessLaunchEnv, ROOT } from './agent/env.mjs';
import { parseToml } from './agent/toml.mjs';

const toolchain = () => parseToml(readFileSync(join(ROOT, 'agents', 'toolchain.toml'), 'utf8'));

const task = `---
id: MT-900
title: "Trivial runner test"
status: todo   # comment
agent:
branch:
depends_on: [MT-001, MT-002]
owns: [scripts/agent/, AGENTS.md]
needs: []
---
## Goal
`;

describe('task frontmatter', () => {
  it('parses lists, quoted values, empty values and comments', () => {
    const fm = frontmatter(task);
    assert.equal(fm.status, 'todo');
    assert.equal(fm.title, 'Trivial runner test');
    assert.equal(fm.agent, '');
    assert.deepEqual(fm.depends_on, ['MT-001', 'MT-002']);
    assert.deepEqual(fm.needs, []);
  });

  it('parses a committed Spiral task file', () => {
    const seed = frontmatter(
      readFileSync(join(ROOT, 'tasks', 'M1-01-wpt-parser-harness.md'), 'utf8'),
    );
    assert.equal(seed.id, 'M1-01');
    // Status moves as the task progresses; pinning one value made
    // this fixture rot (the task is done).
    assert.ok(['todo', 'claimed', 'blocked', 'done'].includes(seed.status));
    assert.ok(seed.owns.length > 0);
    assert.ok(seed.accept.length > 0);
  });

  it('unescapes double-quoted escapes in block-list items', () => {
    const fm = frontmatter(
      '---\n' +
        'id: TEST\n' +
        'accept:\n' +
        '  - "test -z \\"$(grep -L ADR-0009 crates/spiral-net/src/egress_policy.rs)\\""\n' +
        '---\n',
    );
    assert.deepEqual(fm.accept, [
      'test -z "$(grep -L ADR-0009 crates/spiral-net/src/egress_policy.rs)"',
    ]);
  });
});

describe('model tiers', () => {
  it('every usable harness names a model for each tier, and auto keeps heavy runs off OpenCode', () => {
    const h = toolchain().harnesses;
    for (const name of ['claude-code', 'codex-cli', 'opencode'])
      for (const tier of ['light', 'standard', 'heavy', 'review'])
        if (!(name === 'opencode' && tier === 'heavy'))
          assert.ok(h[name][`model_${tier}`], `${name} model_${tier}`);
    assert.equal(pickModel(h['claude-code'], 'light').model, 'claude-haiku-5-5');
    assert.deepEqual(h.opencode.auto_tiers, ['light', 'standard', 'review_docs', 'review']);
  });
});

describe('hand-in checks', () => {
  it('enforces the commitlint header shape', () => {
    assert.equal(commitHeaderProblem('feat(workflow): add agent runner\n\nbody'), undefined);
    assert.equal(commitHeaderProblem('fix(vortex): clamp the retry delay'), undefined);
    assert.equal(commitHeaderProblem('docs: update the plan'), undefined);
    assert.match(commitHeaderProblem('MT-001: do it'), /type\(scope\)/);
    assert.match(commitHeaderProblem('feat(workflow): add a thing.'), /full stop/);
    assert.match(commitHeaderProblem(`feat(workflow): ${'x'.repeat(95)}`), /max 100/);
    assert.match(commitHeaderProblem(''), /empty/);
  });

  it('requires a Result update for a done task', () => {
    assert.equal(resultProblem(['a.ts'], 'tasks/M0-01-x.md', 'blocked'), undefined);
    assert.equal(resultProblem(['a.ts', 'tasks/M0-01-x.md'], 'tasks/M0-01-x.md', 'done'), undefined);
    assert.match(resultProblem(['a.ts'], 'tasks/M0-01-x.md', 'done'), /Result/);
  });
});

describe('runner verification', () => {
  it('reports accept outcomes and points at CI for the full gate (no fabricated rows)', () => {
    const table = verifySection(
      [{ cmd: 'node --test scripts/x.test.mjs', code: 1, summary: '# fail 1' }],
      false,
    );
    assert.ok(table.includes('| `node --test scripts/x.test.mjs` | 1 | # fail 1 |'));
    assert.match(table, /Full gate.*runs in CI/);
    assert.doesNotMatch(table, /PASSED/);
    assert.match(verifySection([], true), /Skipped/);
  });

  it('asks agents for just check; reviewers read CI for the full check', () => {
    for (const name of ['task', 'review', 'fix']) {
      const line = promptLine(readFileSync(join(ROOT, 'agents', 'prompts', `${name}.md`), 'utf8'));
      // The review prompt carries the check instruction in its tier rules (reviewers read CI for the full check).
      if (name !== 'review') assert.match(line, /just check/, name);
      assert.doesNotMatch(line, /pnpm/, name);
      assert.doesNotMatch(line, /[%^&|<>`"]/, name);
      assert.ok(line.length < 8000, `${name} fits a cmd.exe command line`);
    }
  });
});

describe('headless launch env (M3-18)', () => {
  it('strips OPENCODE_CONFIG for opencode only', () => {
    const prev = process.env.OPENCODE_CONFIG;
    process.env.OPENCODE_CONFIG = '/managed/opencode.managed.json';
    try {
      const oc = harnessLaunchEnv({ name: 'opencode', env: [] }, {});
      assert.equal(oc.OPENCODE_CONFIG, undefined);
      const other = harnessLaunchEnv({ name: 'claude-code', env: [] }, {});
      assert.equal(other.OPENCODE_CONFIG, '/managed/opencode.managed.json');
    } finally {
      if (prev === undefined) delete process.env.OPENCODE_CONFIG;
      else process.env.OPENCODE_CONFIG = prev;
    }
  });

  it('retry reminder forbids global-config probing', () => {
    assert.match(REVIEW_RETRY_REMINDER, /never read ~\/\.config\/opencode/);
    assert.match(REVIEW_RETRY_REMINDER, /do not probe the rejected path/);
  });
});

describe('Windows tool PATH', () => {
  it("appends Git's usr/bin once on Windows, and nothing elsewhere", () => {
    const pf = join(tmpdir(), `mt-pf-${process.pid}`);
    const dir = join(pf, 'Git', 'usr', 'bin');
    mkdirSync(dir, { recursive: true });
    try {
      const win = join(pf, 'Windows');
      assert.deepEqual(gitUsrBin(win, true, pf), [dir]);
      assert.deepEqual(gitUsrBin([win, dir.toUpperCase()].join(delimiter), true, pf), []);
      assert.deepEqual(gitUsrBin('/usr/bin', false, pf), []);
      assert.deepEqual(gitUsrBin(win, true, join(pf, 'missing')), []);
    } finally {
      rmSync(pf, { recursive: true, force: true });
    }
  });
});

describe('markdown cells from untrusted text', () => {
  it('escapes backslashes before pipes and neutralises newlines and backticks', () => {
    assert.equal(mdCell('a|b'), 'a\\|b');
    assert.equal(mdCell('ends with \\|x'), 'ends with \\\\\\|x');
    assert.equal(mdCell('one\ntwo'), 'one two');
    assert.equal(mdCell('one\rtwo\r\nthree'), 'one two three');
    assert.equal(mdCell('run `x`'), "run 'x'");
    assert.equal(mdCell(undefined), '');
  });
  it('keeps a hostile command and summary inside one table row', () => {
    const out = verifySection([{ cmd: 'echo `x` | y', code: 1, summary: 'bad\\| row\n| injected |' }]);
    const rows = out.split('\n').filter((l) => l.startsWith('| `'));
    assert.equal(rows.length, 1);
    assert.doesNotMatch(rows[0], /(^|[^\\])\|\s*injected/);
  });
});
