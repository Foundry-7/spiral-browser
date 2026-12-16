import pathlib, re, sys
def load(p): return pathlib.Path(p).read_text()
def save(p,t): pathlib.Path(p).write_text(t)
def rep(p, old, new, count=None, required=True):
    t = load(p); n = t.count(old)
    if required and count is not None and n != count: print(f"FAIL {p} count={n} exp={count} {old[:70]!r}"); sys.exit(1)
    if n: save(p, t.replace(old,new)); print(f"ok {p} x{n}: {old[:50]!r}")
    else: print(f"skip {p}: {old[:50]!r}")
def respan(p, pat, new):
    t = load(p); t2, n = re.subn(pat, lambda m: new, t, count=1, flags=re.S)
    if n != 1: print(f"FAIL span {p} {pat[:60]!r}"); sys.exit(1)
    save(p, t2); print(f"ok span {p}")

L = "scripts/agent-runner-loop.test.mjs"
rep(L, "npx vitest run tools/agent", "cargo test -p spiral-fmt")
rep(L, "npm run agents:sync -- --check", "just check")
rep(L, "readFileSync(join(ROOT, 'tasks', 'MT-001-agent-check-contract.md'), 'utf8'),",
"readFileSync(join(ROOT, 'tasks', 'M1-01-wpt-parser-harness.md'), 'utf8'),")
rep(L, "assert.deepEqual(real.accept, ['node --test scripts/agent-check-contract.test.mjs']);",
"assert.ok(real.accept.includes('cargo test -p spiral-fmt --test fuzz_smoke'));")
rep(L, "assert.equal(real.id, 'MT-001'); // scalar keys around a list still parse",
"assert.equal(real.id, 'M1-01'); // scalar keys around a list still parse")
rep(L, "    assert.equal(needsShell('npm', true), true);",
"    assert.equal(needsShell('npm', true), false); // Spiral: no .cmd shims on the macOS runner host\n    assert.equal(needsShell('pnpm', true), false);\n    assert.equal(needsShell('cargo', true), false);")
rep(L, "it('outOfScope allows owns prefixes/files, the task file and the ledger/active-context docs only', () => {",
"it('outOfScope allows owns prefixes/files and the task file only (no ledger allowance)', () => {")
t = load(L)
old_in = "          'docs/progress_ledger.md',\n          'docs/active_context.md',\n"
assert old_in in t, "ledger input lines"
t = t.replace(old_in, "", 1)
anchor = "assert.deepEqual(outOfScope(['STATE.md'], owns, f), ['STATE.md']);"
assert anchor in t
t = t.replace(anchor, anchor + "\n    assert.deepEqual(\n      outOfScope(['docs/progress_ledger.md', 'docs/active_context.md'], owns, f),\n      ['docs/progress_ledger.md', 'docs/active_context.md'],\n    );", 1)
save(L, t); print("ok loop outOfScope")
respan(L, r"it\('agent\.ps1 forwards -Effort/-Model/-AllowHeavyReview.*?\n  \}\);\n(?=\n  it\('opencode review)",
"""it('agent.sh forwards every flag verbatim to agent.mjs; wave.sh wraps ship', () => {
    const sh = readFileSync(join(ROOT, 'scripts', 'agent.sh'), 'utf8');
    assert.ok(sh.includes('exec node scripts/agent/agent.mjs "$@"'));
    const wave = readFileSync(join(ROOT, 'scripts', 'wave.sh'), 'utf8');
    assert.ok(wave.includes('A ship "$1" --wait'));
  });""")
rep("agents/toolchain.toml", 'env = ["OPENCODE_DISABLE_AUTOUPDATE=1"]',
'env = ["OPENCODE_DISABLE_AUTOUPDATE=1", "OPENCODE_ENABLE_EXA=1"]')
print("DONE")
