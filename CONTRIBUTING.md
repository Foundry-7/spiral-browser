# Contributing to Spiral

Spiral is a browser engine written from scratch in Rust. There is plenty of normal engineering work available: parser and layout bugs, JavaScript conformance, networking, storage, text handling and test tooling. Most changes are small, focused fixes based on a failing test or a specification detail.

## Getting started

You will need Rust, `just`, and `gh`. Rust is pinned by `rust-toolchain.toml`.

```bash
git clone https://github.com/Foundry-7/spiral-browser.git
cd spiral-browser

bash scripts/doctor.sh
just check
just test-fast spiral-fmt parse
cargo run -p spiral-browser -- --hello
```

`just check` runs formatting, Clippy, the test suite, a build and the repository audits. It is the main gate used by CI. `just test-fast <crate> [pattern]` is useful while working on one crate.

Scoped work items are recorded in [`tasks/`](tasks/). [`PLAN.md`](PLAN.md) explains the wider direction, and [`docs/architecture.md`](docs/architecture.md) describes what the crates do today, including unfinished parts.

## Making a change

Try to keep a pull request to one problem. A useful change normally includes:

1. A branch with a focused diff.
2. A regression test, ideally one that fails before the fix and passes after it.
3. The commands you ran and their results.
4. For conformance or performance work, the relevant harness numbers and how they were measured.

Please run `just check` before opening the pull request, and again if CI finds something. Do not claim that a check passed if you did not run it.

Every pull request needs an independent review before it can merge. Subtle engine changes often take a couple of rounds. Comments that include a concrete failing input are especially helpful.

AI-assisted contributions are fine, as they are common in this repository. Please say which tool or model was used, and check the result yourself. The person submitting the pull request is responsible for the tests and claims in it.

Maintenance changes, such as CI fixes, documentation and dependency updates, follow the same basic process. If a dependency update breaks because an API changed, include the small code fix needed for the new version rather than leaving the pull request red.

## Rules worth knowing

- Write in Australian English (`initialise`, `behaviour`, `organisation`). Use `snake_case` for functions and `PascalCase` for types.
- Do not add `unsafe` to engine crates. Prefer `?` to `.unwrap()` in library code; tests are exempt.
- Do not implement cryptography from scratch. Use `spiral-crypto`, which wraps maintained libraries.
- Cite the relevant specification section in code comments when implementing part of a standard.
- A new public item should have a real consumer outside its crate. The orphan-export audit will fail if public surface is left unused.
- Keep dependencies flowing towards `spiral-core`. If a change needs a dependency in the other direction, discuss it first and record the decision in an ADR under `docs/decisions/`.
- Use commit subjects in this form: `type(scope): description`. For example, `fix(vortex): honour block-function completion values in constructors`.

## Security problems

Do not open a public issue for a suspected vulnerability. Follow the private reporting process in [`SECURITY.md`](SECURITY.md).
