# Security policy

Spiral is still pre-alpha. This page explains how to report a problem, how quickly we aim to respond, what is currently supported, and where our protections are still incomplete.

Please do not report suspected vulnerabilities in a public issue. A public report can give attackers time to exploit a problem before a fix is available.

## Reporting a vulnerability

Use GitHub's private vulnerability reporting: open a draft advisory from the repository's Security tab. That keeps the discussion private among the reporter, maintainers and anyone needed to coordinate a fix or disclosure.

It helps if you can include:

- What the problem is and what an attacker could do with it.
- Steps to reproduce it, or a proof of concept or failing test.
- The commit you tested.
- How you would like to be credited, or whether you prefer to remain anonymous.

We aim to acknowledge reports within three business days and complete an initial triage within ten business days. For confirmed high-priority issues, we aim to ship a fix on `main` within 90 days. We will agree a disclosure date with the reporter; normally we publish the advisory 14 days after the fix. These are aims, not guarantees. Fixes that depend on an upstream library may take longer.

Published advisories will appear at <https://github.com/Foundry-7/spiral-browser/security/advisories>.

## Supported versions

At this stage, fixes are made on `main`. Tagged releases before 1.0.0 are snapshots for reference and do not receive security fixes.

Once 1.0.0 is released, we expect to support the latest minor release. Until then, use `main` if you need a fix.

| Version | Supported |
|---|---|
| `main` | Yes |
| Releases `>= 1.0.0` | Yes, latest minor only |
| Releases `< 1.0.0` | No |

## Current protections and gaps

Some protections are already in place:

- The engine crates are written in safe Rust. A December 2026 audit found no `unsafe` in `crates/*/src`. CI also runs Clippy with warnings denied and the full test suite.
- Cryptography is not implemented from scratch. `spiral-crypto` wraps the `sha2` and `getrandom` crates, and other crates use that wrapper instead of calling the primitives directly.
- Messages between browser and renderer processes use length-prefixed Postcard framing. Lengths are checked before deserialisation, and received frames are limited to 64 MiB.
- Web storage is partitioned by origin. Third-party storage is also partitioned by embedding site, and partitions share quota rules so that one site's storage should not crowd out another's.
- Dependency licences, advisories and banned crates are checked with `cargo deny`. CI runs on GitHub-hosted ephemeral runners, GitHub Actions are pinned by commit SHA, and workflows do not use repository secrets for ordinary CI jobs. Secret scanning, push protection and CodeQL are enabled.

Some important protections are not there yet:

- `spiral-sandbox` does not apply OS restrictions.
- The capability types in `spiral-context` are compile-time types. They do not enforce anything at runtime and should not be treated as a security boundary.
- HTTPS is not wired up yet. The current networking path handles HTTP/1.1 and rejects HTTPS explicitly.
- The agent permission model and advisory copilot described in the README are designs, not shipped protections.

## What to report

Reports are particularly useful for:

- Memory-safety or correctness bugs in the parsers, layout engine or JavaScript engine that could be triggered by untrusted content.
- IPC bugs, especially missing length checks or other ways for a peer process to supply malformed input.
- Same-origin policy bypasses, cross-origin leaks, or disagreements between URL parsing in networking, origins and content policy.
- Storage partitioning or quota failures that let one site read, correlate or exhaust another site's storage.
- TLS or certificate-validation problems in current code or in the HTTPS design.
- CI configuration that would let pull-request code run with more privilege than intended.
- Designs or code that would let model output approve, block or cause an action in the planned agent features. The adviser is intended to have no authority; evidence that words from a page can cross into action would be serious.

Also useful, but lower priority: information leaks through logs, panics or crash output, and performance problems that suggest an algorithmic weakness.

The following are generally out of scope: bugs in third-party dependencies that cannot be reached through Spiral, speculative attacks without a working demonstration, resource exhaustion from opening an unbounded number of tabs while there is no shipped tabbed browser, and phishing or social-engineering content. For the adviser design, persuading it to produce a foolish answer is not by itself a vulnerability. It matters if that answer can cause a permission, an action or an unrecorded send.

## Acknowledgements

With permission, reporters are credited in the advisory for their report. Thank you to anyone who takes the time to report a problem responsibly.
