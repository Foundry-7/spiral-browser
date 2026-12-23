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
const programEnd = workflow.indexOf("' \"$output\"", programStart);
assert.notEqual(programEnd, -1, 'extraction jq ends at $output');
const program = workflow.slice(programStart, programEnd);

function extract(events) {
  const input = events.map((e) => (typeof e === 'string' ? e : JSON.stringify(e))).join('\n');
  const run = spawnSync('jq', ['-Rrs', program], { input, encoding: 'utf8' });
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
    assert.match(out, /spiral-review-meta/);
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
    const later = STRUCTURED.replaceAll('abc123', 'def456');
    const out = extract([text('msg_1', STRUCTURED), text('msg_2', later)]);
    assert.match(out, /def456/);
    assert.doesNotMatch(out, /abc123/);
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
