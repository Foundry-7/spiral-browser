# Contributing to Spiral

Spiral is an independent browser engine in safe Rust, covering parsers, layout, JavaScript, storage and networking. It is written from scratch against the specifications. If you want to implement part of the web platform properly, cite the spec section, check it against the standard test suites and land the result, this is a good place to do it.

**Where the interesting work is right now:**

- **Parsers vs. the Web Platform Tests.** Fmt's measured baseline is 43.2% on the WPT parser harness, and tree construction is the main remaining gap. Pick a failing cluster, fix the spec divergence, and watch the number move.
- **JavaScript vs. Test262.** Vortex sits at 45.4% on the smoke subset and climbing by failure cluster: language completion, builtins, the bytecode VM's next tier.
- **Layout.** Flex, grid, floats, positioning and the cascade are in behind a green test suite. The WPT layout harness is still to do, and layout fixes are wanted along with it.
- **Networking.** HTTP/1.1 dialling works. TLS, real DNS, cookies, redirects, pooling and WebSockets are the active work.
- **Storage, text, and measurement.** Hardening the partitioned storage suite, internationalisation, and the memory/performance harnesses that gate our architectural bets.

(Scoped work items live in [`tasks/`](tasks/); [`PLAN.md`](PLAN.md) explains the ethos and the three technical pillars behind them, and [`docs/architecture.md`](docs/architecture.md) is the honest current map, stubs included.)

## Get set up

```bash
git clone https://github.com/Foundry-7/spiral-browser.git
cd spiral-browser

bash scripts/doctor.sh            # environment check; fix what it names
just check                        # fmt + clippy + tests + build + audits (the CI gate)
just test-fast spiral-fmt parse   # one crate mid-work, no full build
cargo run -p spiral-browser -- --hello   # render the demo frame to a PNG
```

You need Rust (pinned by `rust-toolchain.toml`), `just`, `gh`, and Python 3 (the doc-drift audit's link check). `node` is only needed for the agent-runner scripts, not for building the browser. CI runs on GitHub-hosted runners: `check` on macOS, `deny`/`test-linux` on Linux and `test-windows` on Windows, so fork PRs are safe and run the same gate you'll run locally.

Platform notes: the gate scripts are POSIX shell, so on Windows run them in Git Bash (from Git for Windows) or WSL2 — not PowerShell or cmd — and install `just` with `cargo install just` so it is on PATH in that shell. Shell scripts are pinned to LF line endings by `.gitattributes`; if a script fails with `set: -\r: invalid option`, your checkout converted them (re-clone, or set `core.autocrlf=input` and re-checkout). In WSL2, clone into the Linux filesystem (`~/…`) rather than `/mnt/…` for build speed and correct file semantics. `bash scripts/doctor.sh` resolves tools per platform (system git on macOS, PATH git/python3 elsewhere) and prints the exact fix for anything missing.

## Making a change

1. **Pick a scoped slice.** One engine, one behaviour, one spec section is a good size. If it needs to sprawl, that's a design conversation first; open an issue.
2. **Branch and build in the open.** Work on a branch, keep the diff focused, and touch only what the change needs.
3. **Prove it.** Tests that fail without your change and pass with it. If you touch conformance, include the harness numbers (WPT, Test262, a bench) with how you measured them. *Never claim a check you didn't run.* We hold every number in this repo to that standard, including our own.
4. **Run the gate.** `just check` green locally, then CI green on the PR.
5. **Independent review before merge.** Every PR is reviewed by someone other than its author (maintainer or a different-maker reviewer) and merged only when the required checks, `check`, `deny`, and the cross-vendor review status, are green. Expect a few rounds on anything subtle; that's the process working, and probe-style reviews ("here's the input that breaks it") are the norm.

AI-assisted contributions are welcome and normal here, much of Spiral is agent-built under human direction. Disclose the tool/model in the PR, and you own the verification either way: run the checks yourself and describe what you actually ran.

Maintenance work, CI/tooling fixes, documentation, dependency bumps, follows the same path minus the task file: focused branch, green checks, independent review.

## House rules (the short version)

- **AU English** in code, docs, and commits (`initialise`, `behaviour`, `organisation`). `snake_case` functions, `PascalCase` types.
- **No `unsafe` in engine crates.** Prefer `?` over `.unwrap()` in library code (tests exempt).
- **Never hand-roll cryptography.** Wrap a vetted crate behind `spiral-crypto`.
- **Cite the spec.** If the code implements a standard, the comment names the section. Oracles (real browsers, upstream suites) are for testing against, not for copying.
- **A `pub` symbol needs a consumer** outside its crate, not just a test that names it, dead public surface is a wiring bug, and an audit fails the build on it.
- **Dependencies point down** toward `spiral-core`; an upward edge needs a short ADR in `docs/decisions/` first. New dependencies go through `cargo deny` (licences/advisories/bans) in CI.
- **Commits:** `type(scope): description`, `feat`, `fix`, `refactor`, `test`, `docs`, `chore` × crate short-name or `workflow`. Example: `fix(vortex): honour block-function completion values in constructors`.

## Security reports

Please don't open public issues for vulnerabilities, use the private process in [`SECURITY.md`](SECURITY.md). Everything else (bugs, spec divergences, harness results that contradict our baselines) is a welcome public issue or PR.
