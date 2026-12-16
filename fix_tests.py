import pathlib, re, sys
def load(p): return pathlib.Path(p).read_text()
def save(p,t): pathlib.Path(p).write_text(t)
def rep(p, old, new, count=1, required=True):
    t = load(p); n = t.count(old)
    if required and n != count: print(f"FAIL {p} count={n} {old[:70]!r}"); sys.exit(1)
    if n: save(p, t.replace(old,new)); print(f"ok {p}: {old[:50]!r}")
    else: print(f"skip {p}: {old[:50]!r}")
def respan(p, start_pat, end_pat, new, required=True):
    t = load(p)
    m = re.search(start_pat + r".*?" + end_pat, t, flags=re.S)
    if required and not m: print(f"FAIL span {p} {start_pat[:60]!r}"); sys.exit(1)
    if m: save(p, t[:m.start()] + new + t[m.end():]); print(f"ok span {p}: {start_pat[:50]!r}")

R = "scripts/agent-runner.test.mjs"
# header comment
respan(R, r"/\*\*\n \* Miton-specific unit tests", r"directly: `node --test scripts/agent-runner\.test\.mjs`\.\n \*/",
"""/**
 * Spiral-specific unit tests for the headless agent runner (scripts/agent/): the committed task
 * files, model tiers, the commit-header and task-Result checks, runner verification reporting and
 * the Windows tool PATH. (Miton's check/doctor/agents-sync CLIs are not ported: `just check` and
 * `scripts/doctor.sh` serve here.) The runner loop shared with Last Light/Miton is covered by
 * agent-runner-loop.test.mjs, spend logging by agent-spend.test.mjs and subscription usage by
 * agent-usage.test.mjs.
 *
 * Runs directly: `node --test scripts/agent-runner.test.mjs`.
 */""")
rep(R, "  ledgerProblem,\n", "  resultProblem,\n")
rep(R, "import { STEPS } from './agent/check.mjs';\n", "")
rep(R, "import { atLeast, versionOf } from './agent/doctor.mjs';\n", "")
rep(R, "import { buildOutputs, CLAUDE_PERMISSIONS, diff, SKILL_MIRRORS } from './agents-sync.mjs';\n", "")
# commit header cases
respan(R, r"assert\.equal\(commitHeaderProblem\('toolchain: add agent runner", r"/empty/\);",
"""assert.equal(commitHeaderProblem('feat(workflow): add agent runner\\n\\nbody'), undefined);
    assert.equal(commitHeaderProblem('fix(vortex): clamp the retry delay'), undefined);
    assert.equal(commitHeaderProblem('docs: update the plan'), undefined);
    assert.match(commitHeaderProblem('MT-001: do it'), /type\\(scope\\)/);
    assert.match(commitHeaderProblem('feat(workflow): add a thing.'), /full stop/);
    assert.match(commitHeaderProblem(`feat(workflow): ${'x'.repeat(95)}`), /max 100/);
    assert.match(commitHeaderProblem(''), /empty/);""")
# resultProblem cases
respan(R, r"assert\.equal\(ledgerProblem\(\['a\.ts'\], \{\}, 'blocked'\)", r"/progress_ledger/\);",
"""assert.equal(resultProblem(['a.ts'], 'tasks/M0-01-x.md', 'blocked'), undefined);
    assert.equal(resultProblem(['a.ts', 'tasks/M0-01-x.md'], 'tasks/M0-01-x.md', 'done'), undefined);
    assert.match(resultProblem(['a.ts'], 'tasks/M0-01-x.md', 'done'), /Result/);""")
# drop doctor/check + agents:sync describes
t = load(R)
i = t.find("describe('doctor and check'")
assert i > 0
t = t[:i].rstrip() + "\n"
save(R, t); print("ok runner truncate sync/doctor blocks")

T = "scripts/agent-review-tiers.test.mjs"
rep(T, """      'apps/desktop/src-tauri/src/lib.rs',
      '.github/workflows/ci.yml',
      '.husky/pre-push',
      'scripts/gate-suite.mjs',
      'scripts/agent/ship.mjs',
      'package.json',
      'pnpm-lock.yaml',
      'agents/prompts/review.md',
      'agents/toolchain.toml',
      'apps/desktop/src/stores/aegisStore.ts',
      'apps/desktop/src/lib/vaultClient.ts',
      'apps/cli/src/lib/egressPolicy.ts',
      'apps/cli/src/lib/authentication.ts',""",
"""      'crates/spiral-sandbox/src/lib.rs',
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
      'crates/spiral-net/src/auth.rs',""")
rep(T, "'apps/desktop/src/App.tsx'", "'crates/spiral-browser/src/main.rs'")
rep(T, "'apps/cli/src/lib/format.ts'", "'crates/spiral-fmt/src/lib.rs'")
rep(T, "Run pnpm agent:check. Post as {reviewer}.", "Run just check. Post as {reviewer}.")
rep(T, r"/override anything above about running pnpm agent:check/", r"/override anything above about running just check/")
rep(T, "'.agent/trusted/mt-review.md'", "'.agent/trusted/spiral-review.md'")
rep(T, r"/Read CI .* instead of re-running the full check/", r"/instead of re-running just check/")
rep(T, r"/Do not run pnpm agent:check/", r"/Do not run just check/")
rep(T, r"/Do not run the full pnpm agent:check/", r"/Do not run the full just check/")
respan(T, r"it\('wraps ship and the risk tiers in agent\.ps1'", r"\}\);\n\}\);",
"""it('wraps ship and the risk tiers in wave.sh and agent.sh', () => {
    const wave = readFileSync(join(ROOT, 'scripts', 'wave.sh'), 'utf8');
    assert.ok(wave.includes('A ship "$1" --wait'));
    assert.ok(wave.includes('--agent opencode --model opencode-go/deepseek-v4.1-flash'));
    const sh = readFileSync(join(ROOT, 'scripts', 'agent.sh'), 'utf8');
    assert.ok(sh.includes('exec node scripts/agent/agent.mjs "$@"'));
  });
});""")

L = "scripts/agent-runner-loop.test.mjs"
rep(L, "'  - npx vitest run tools/agent',", "'  - cargo test -p spiral-fmt',")
rep(L, "'  - npm run agents:sync -- --check',", "'  - just check',")
rep(L, "assert.deepEqual(fm.accept, ['npx vitest run tools/agent', 'npm run agents:sync -- --check']);",
"assert.deepEqual(fm.accept, ['cargo test -p spiral-fmt', 'just check']);")
rep(L, "readFileSync(join(ROOT, 'tasks', 'MT-001-agent-check-contract.md'), 'utf8'),",
"readFileSync(join(ROOT, 'tasks', 'M1-01-wpt-parser-harness.md'), 'utf8'),")
rep(L, "assert.deepEqual(real.accept, ['node --test scripts/agent-check-contract.test.mjs']);",
"assert.ok(real.accept.includes('cargo test -p spiral-fmt --test fuzz_smoke'));")
rep(L, "assert.equal(real.id, 'MT-001'); // scalar keys around a list still parse",
"assert.equal(real.id, 'M1-01'); // scalar keys around a list still parse")
rep(L, "    assert.equal(needsShell('npm', true), true);",
"    assert.equal(needsShell('npm', true), false); // Spiral: no .cmd shims on the macOS runner host")
rep(L, "it('outOfScope allows owns prefixes/files, the task file and the ledger/active-context docs only', () => {",
"it('outOfScope allows owns prefixes/files and the task file only (no ledger allowance)', () => {")
t = load(L)
t = t.replace("          'docs/progress_ledger.md',\n          'docs/active_context.md',\n", "", 1)
t = t.replace("assert.deepEqual(outOfScope(['STATE.md'], owns, f), ['STATE.md']);",
"assert.deepEqual(outOfScope(['STATE.md'], owns, f), ['STATE.md']);\n    assert.deepEqual(outOfScope(['docs/progress_ledger.md', 'docs/active_context.md'], owns, f), [\n      'docs/progress_ledger.md',\n      'docs/active_context.md',\n    ]);", 1)
save(L, t); print("ok loop outOfScope")
respan(L, r"it\('agent\.ps1 forwards -Effort/-Model/-AllowHeavyReview.*?\{", r"\}\);\n(?=\n  it\('opencode review)",
"""it('agent.sh forwards every flag verbatim to agent.mjs; wave.sh wraps ship', () => {
    const sh = readFileSync(join(ROOT, 'scripts', 'agent.sh'), 'utf8');
    assert.ok(sh.includes('exec node scripts/agent/agent.mjs "$@"'));
    const wave = readFileSync(join(ROOT, 'scripts', 'wave.sh'), 'utf8');
    assert.ok(wave.includes('A ship "$1" --wait'));
  });""")

# toolchain: restore EXA for parity with Miton/LL runner setup (test asserts it)
rep("agents/toolchain.toml", 'env = ["OPENCODE_DISABLE_AUTOUPDATE=1"]',
'env = ["OPENCODE_DISABLE_AUTOUPDATE=1", "OPENCODE_ENABLE_EXA=1"]')
print("DONE test fixes")
