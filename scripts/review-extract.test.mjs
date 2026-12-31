// M3-67: the review bot workflow's extraction program must
// find the structured review message even when it is not
// the agent's last text message. The jq program is read
// out of .github/workflows/pr-review.yml itself, so this
// tests the shipped filter, not a copy of it.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { describe, it } from 'node:test';

const workflow = readFileSync(new URL('../.github/workflows/pr-review.yml', import.meta.url), 'utf8');
const marker = workflow.indexOf('"$RUNNER_TEMP/review-message.md"');
assert.notEqual(marker, -1, 'workflow writes review-message.md');
const start = workflow.lastIndexOf("jq -Rrs '", marker);
assert.notEqual(start, -1, 'extraction jq found');
const programStart = start + "jq -Rrs '".length;
const programEnd = workflow.indexOf("' \"$1\"", programStart);
assert.notEqual(programEnd, -1, 'extraction jq ends at $1 (parameterised for the fallback retry)');
const program = workflow.slice(programStart, programEnd);

function extract(events) {
  const input = events.map((e) => (typeof e === 'string' ? e : JSON.stringify(e))).join('\n');
  const run = spawnSync('jq', ['-Rrs', program], {
    input,
    encoding: 'utf8',
    env: { ...process.env, REVIEW_HEAD_SHA: 'abc123' },
  });
  assert.equal(run.status, 0, run.stderr);
  return run.stdout;
}

const text = (messageID, partText) => ({ type: 'text', part: { messageID, text: partText } });

const STRUCTURED = [
  '<h3>Spiral review</h3>',
  '',
  '**Verdict: PASS**',
  '**Bottom line:** merge it.',
  '',
  'Reviewed HEAD: `abc123`',
  '<!-- spiral-review-meta {"head":"abc123","verdict":"pass"} -->',
].join('\n');

describe('review bot extraction (M3-67)', () => {
  it('finds the structured review when it is not the last message', () => {
    const out = extract([
      text('msg_1', 'Working on it...'),
      text('msg_2', STRUCTURED),
      text('msg_3', 'Let me double-check one more file.'),
    ]);
    assert.match(out, /<h3>Spiral review<\/h3>/);
    assert.ok(workflow.includes('grep -qF "$marker_prefix$REVIEW_HEAD_SHA"'));
    assert.doesNotMatch(out, /double-check/);
  });

  it('joins a structured review split across text events of one message', () => {
    const [head, ...rest] = STRUCTURED.split('\n\n');
    const out = extract([
      text('msg_1', head),
      text('msg_1', rest.join('\n\n')),
      text('msg_2', 'trailing remark'),
    ]);
    assert.match(out, /<h3>Spiral review<\/h3>/);
    assert.match(out, /Bottom line/);
    assert.doesNotMatch(out, /trailing remark/);
  });

  it('takes the last structured message when there are several', () => {
    const later = STRUCTURED.replace('merge it', 'hold it');
    const out = extract([text('msg_1', STRUCTURED), text('msg_2', later)]);
    assert.match(out, /hold it/);
    assert.doesNotMatch(out, /merge it/);
  });

  it('ignores a later remark that merely names the two strings', () => {
    const remark =
      'The review above starts with `<h3>Spiral review</h3>` and ends with the `<!-- spiral-review-meta {...} -->` marker.';
    const out = extract([text('msg_1', STRUCTURED), text('msg_2', remark)]);
    assert.match(out, /Bottom line/);
    assert.doesNotMatch(out, /starts with/);
  });

  it('does not select a quoted review embedded in narration', () => {
    const quoted = `For reference, the format is:\n${STRUCTURED}\nThat was a quote.`;
    const out = extract([text('msg_1', quoted), text('msg_2', 'giving up')]);
    assert.equal(out.trim(), 'giving up');
    assert.doesNotMatch(out, /<h3>Spiral review<\/h3>/);
  });

  it('keeps a final blocked review over an earlier pass draft', () => {
    const blocked = [
      '<h3>Spiral review</h3>',
      '',
      '**Verdict: BLOCKED**',
      '**Bottom line:** hold it.',
      '',
      'Reviewed HEAD: `abc123`',
      '<!-- spiral-review-meta {"head": "abc123", "verdict": "blocked"} -->',
    ].join('\n');
    const out = extract([text('msg_1', STRUCTURED), text('msg_2', blocked)]);
    assert.match(out, /hold it/);
    assert.match(out, /blocked/);
    assert.doesNotMatch(out, /merge it/);
  });

  it('tolerates a preamble before the heading on the final message', () => {
    const out = extract([
      text('msg_1', 'Checking the last file...'),
      text('msg_2', `Final verdict below.\n${STRUCTURED}`),
    ]);
    assert.match(out, /<h3>Spiral review<\/h3>/);
    assert.match(out, /Bottom line/);
  });

  it('falls back to the last message when nothing is structured', () => {
    const out = extract([text('msg_1', 'first'), 'not json at all', text('msg_2', 'second')]);
    assert.equal(out.trim(), 'second');
    assert.doesNotMatch(out, /<h3>Spiral review<\/h3>/);
  });

  it('ignores non-text events interleaved in the stream', () => {
    const out = extract([
      text('msg_1', 'thinking aloud'),
      { type: 'tool_use', part: { messageID: 'msg_1', text: 'tool output' } },
      text('msg_2', STRUCTURED),
    ]);
    assert.match(out, /Spiral review/);
    assert.doesNotMatch(out, /tool output/);
  });
});

describe('review bot fallback retry wiring (M3-67 follow-up)', () => {
  it('extract_review is parameterised and the fallback reruns extraction on its own output', () => {
    assert.match(workflow, /extract_review\(\) \{ jq -Rrs /);
    assert.match(workflow, /extract_review "\$output\.fallback"/);
    // The jq input is the function's argument, never a hardcoded file.
    assert.ok(workflow.includes(`end)' "$1"`), 'jq input is the function argument');
    assert.ok(!workflow.includes(`end)' "$output"`), 'jq input is not hardcoded to $output');
  });

  it('retries only when no structured review for this head was produced, and reports the used model', () => {
    assert.match(workflow, /REVIEW_FALLBACK_MODEL/);
    assert.ok(workflow.includes('run_review_model "$REVIEW_FALLBACK_MODEL" "$output.fallback"'));
    assert.ok(workflow.includes('grep -qF "$marker_prefix$REVIEW_HEAD_SHA"'));
    assert.match(workflow, /used_model=/);
    assert.match(workflow, /steps\.review-run\.outputs\.used_model/);
  });
});

describe('review bot draft supersession (M3-68)', () => {
  it('suppresses an earlier pass draft when the final message is an unstructured correction', () => {
    const out = extract([text('msg_1', STRUCTURED), text('msg_2', 'Actually, this should be blocked.')]);
    assert.equal(out.trim(), 'Actually, this should be blocked.');
    assert.doesNotMatch(out, /<h3>Spiral review<\/h3>/);
    assert.doesNotMatch(out, /merge it/);
  });

  it('suppresses a draft for correction and replacement signals in the final message', () => {
    const signals = [
      'Correction: the verdict is needs-evidence.',
      'Scratch that, my previous review was wrong.',
      'The earlier review is wrong.',
      "Don't post that draft.",
      'Never mind, reject this PR.',
      'On second thought the review should be blocked.',
      'Hold on, the blocked path is untested.',
      'Please ignore the draft above.',
      "I'm blocking this PR.",
    ];
    for (const signal of signals) {
      const out = extract([text('msg_1', STRUCTURED), text('msg_2', signal)]);
      assert.equal(out.trim(), signal, signal);
      assert.doesNotMatch(out, /<h3>Spiral review<\/h3>/, signal);
    }
  });

  it('keeps an earlier pass draft when the final message is a plain trailing remark', () => {
    const out = extract([
      text('msg_1', STRUCTURED),
      text('msg_2', 'I read the remaining file; nothing else to add.'),
    ]);
    assert.match(out, /<h3>Spiral review<\/h3>/);
    assert.match(out, /Bottom line/);
    assert.doesNotMatch(out, /remaining file/);
  });
});
