// Provenance (ADR-0009): copied from Miton (owner grant — docs/decisions/0009-miton-salvage.md), adapted for Spiral.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { describe, it } from 'node:test';
import { OWNER_LABEL, nextStep, shipBlockers, taskIdFromBranch, touchedPaths } from './agent/ship.mjs';

const ok = {
  labels: ['vendor:anthropic', 'owner:approved'],
  files: ['scripts/x.mjs'],
  headRefName: 'task/MT-002',
  taskStatus: 'done',
  reviewState: 'success',
};

describe('ship merge rules', () => {
  it('lets an approved, done task PR merge', () => {
    assert.deepEqual(shipBlockers(ok), []);
  });
  it('blocks without an approving cross-vendor review', () => {
    assert.match(shipBlockers({ ...ok, reviewState: 'failure' })[0], /review\/cross-vendor/);
    assert.match(shipBlockers({ ...ok, reviewState: undefined })[0], /missing/);
  });
  it('blocks a task PR whose task file is not done', () => {
    assert.match(shipBlockers({ ...ok, taskStatus: 'blocked' })[0], /status: blocked/);
    assert.deepEqual(shipBlockers({ ...ok, taskStatus: 'done' }), []);
  });
  it('does not need a task file for a PR on another branch', () => {
    assert.deepEqual(shipBlockers({ ...ok, headRefName: 'chore/x', taskStatus: undefined }), []);
  });
  it('derives the task id from follow-up branch slugs', () => {
    assert.equal(taskIdFromBranch('task/M2-13-windows'), 'M2-13');
    assert.equal(taskIdFromBranch('task/M3-14-contributor-gate'), 'M3-14');
    assert.equal(taskIdFromBranch('task/MT-002'), 'MT-002');
    assert.equal(taskIdFromBranch('task/M2-13'), 'M2-13');
  });
});

describe('owner approval', () => {
  it('blocks until the owner applies owner:approved', () => {
    assert.equal(OWNER_LABEL, 'owner:approved');
    assert.match(shipBlockers({ ...ok, labels: ['vendor:anthropic'] })[0], /owner has not approved/);
    assert.match(shipBlockers({ ...ok, labels: undefined })[0], /owner:approved/);
    assert.deepEqual(shipBlockers(ok), []);
  });
  it('agent tooling never applies the owner label', () => {
    // The dispatcher never names the label at all; ship and wave.sh
    // only read it. Any label-writing call in a line that mentions
    // it (gh pr edit/issue edit --add-label, the labels REST endpoint,
    // an addLabels call) fails here.
    const dispatcher = readFileSync(new URL('./agent/agent.mjs', import.meta.url), 'utf8');
    assert.doesNotMatch(dispatcher, /owner:approved|OWNER_LABEL/);
    const writes = /--add-label|addLabels|\/labels\b|-X\s*POST|--method\s+POST|-f\s+labels|-F\s+labels/;
    for (const file of ['./agent/ship.mjs', './wave.sh']) {
      const src = readFileSync(new URL(file, import.meta.url), 'utf8');
      assert.doesNotMatch(src, writes, file);
      for (const line of src.split('\n')) {
        if (/owner:approved|OWNER_LABEL/.test(line)) assert.doesNotMatch(line, writes, `${file}: ${line}`);
      }
    }
  });
});

describe('complete file list', () => {
  it('blocks when the changed-file list is incomplete or missing', () => {
    assert.match(
      shipBlockers({ ...ok, files: Array(100).fill('scripts/x.mjs'), changedFiles: 101 })[0],
      /100 of 101/,
    );
    assert.match(shipBlockers({ ...ok, files: undefined })[0], /could not list/);
    assert.deepEqual(shipBlockers({ ...ok, changedFiles: 1 }), []);
  });
});

describe('renames and base branch', () => {
  it('counts both ends of a rename', () => {
    assert.deepEqual(
      touchedPaths([
        ['docs/new.md', 'docs/old.md'],
        ['a.md', ''],
      ]),
      ['docs/new.md', 'docs/old.md', 'a.md'],
    );
    assert.equal(touchedPaths(undefined), undefined);
  });
  it('only ships PRs into main', () => {
    assert.match(shipBlockers({ ...ok, baseRefName: 'integration' })[0], /targets integration/);
    assert.deepEqual(shipBlockers({ ...ok, baseRefName: 'main' }), []);
  });
});

describe('merge step', () => {
  it('merges only when GitHub reports the merge state clean', () => {
    assert.equal(nextStep('CLEAN'), 'merge');
    assert.equal(nextStep('BEHIND'), 'update');
    for (const st of ['BLOCKED', 'UNSTABLE', 'UNKNOWN', undefined])
      assert.equal(nextStep(st), 'wait');
  });
  it('never queues a GitHub auto-merge that could outlive the gated head', () => {
    const src = readFileSync(new URL('./agent/ship.mjs', import.meta.url), 'utf8');
    assert.doesNotMatch(src, /'--auto'/);
    // Formatter-proof: the flag and the head it is bound to, whatever the line breaks.
    assert.match(src, /'--match-head-commit',\s*info\.headRefOid/);
  });
});

describe('draft and conflicted PRs', () => {
  it('blocks a draft: runner verification has not passed', () => {
    assert.match(shipBlockers({ ...ok, isDraft: true })[0], /draft/);
  });
  it('blocks a PR that conflicts with main', () => {
    assert.match(shipBlockers({ ...ok, mergeStateStatus: 'DIRTY' })[0], /conflicts with main/);
    assert.deepEqual(shipBlockers({ ...ok, mergeStateStatus: 'BEHIND' }), []);
  });
});
