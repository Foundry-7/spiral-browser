---
id: M3-49
title: A form on one site must not carry another site's Strict cookies
status: done
branch: task/M3-49
agent: claude-code/claude-opus-5-6
depends_on:
  - M3-07
  - M3-27
owns:
  - crates/spiral-core/src/lib.rs
  - crates/spiral-ipc/src/lib.rs
  - crates/spiral-network/
  - crates/spiral-browser/src/
  - crates/spiral-browser/tests/agent_form_cookies.rs
  - docs/decisions/0042-agent-sessions-in-renderer.md
  - docs/decisions/README.md
  - tasks/M3-49-strict-cookies-on-form-navigation.md
accept:
  - "cargo test -p spiral-browser --test agent_form_cookies"
  - "cargo test -p spiral-network --test cookies_client"
  - "just check"
---

# M3-49 — A form on one site must not carry another site's Strict cookies

Raised in the review of PR #153; older than that PR (M3-27). A GET
form is followed as a browser navigation, and a navigation did not
say which page started it. The network client then treated it like a
typed address and sent every cookie. A page could therefore send a
request to another site carrying the `SameSite=Strict` cookies that
site relies on to refuse exactly that. POST forms were already right.

## Goal

1. The browser names the page that started a navigation.
2. `SameSite=Strict` cookies are withheld on every hop whose site
   differs from that page's. `Lax` cookies still go on a top-level
   GET, as the standard says.
3. A typed address still sends all of the site's cookies.

## Integration sketch

`submit_form` (MCP) → `AgentPageSession` → `RendererHost::
ensure_renderer_from` → `BrowserToRenderer::Navigate { initiator }`
→ renderer `navigate` → `SecurityContext::navigation_initiator` →
`Client::prepare` → cookie jar. The boundary is browser to renderer.
The initiator comes from the browser's record of the committed page,
not from the submit plan the renderer returns.

## Reachability

The MCP `submit_form` tool, through the path above. Clicking a link
does not navigate yet, so forms are the only page-started navigation.

## Result

Done 2026-12-23.

- **Reproduced first:** on `main` at a76594d the new end-to-end test
  saw `strict=1; lax=1` arrive from another site's form. It now sees
  `lax=1`.
- `Navigate` carries `initiator`, so the IPC protocol is version 6.
  An initiator that does not parse fails the navigation rather than
  sending more cookies.
- Reloading a page, or restoring it after a failed navigation,
  repeats its original initiator.
- A page cannot open a shared-trusted URL: no renderer would apply the
  initiator there, so the host refuses instead of dropping it.
- `RequestNavigate`, which nothing sends yet, names the page last
  drawn in the tab. It used the tab's address, which already points at
  the destination after a first request or a failed load, so a repeat
  would have sent Strict cookies. With no known page, or for a
  shared-trusted URL, the request is refused.
- An agent calling the `navigate` tool counts as a typed address,
  even if a page suggested the URL.
- The in-process `PageSession` is unchanged: it serves only the
  shell's built-in pages.
- `cargo test -p spiral-browser --test agent_form_cookies`: 3 passed.
  Covers the cross-site form, a same-site form, a typed address, a
  restore after failure, a reload, an initiator that is not a URL, and
  a page opening a shared-trusted URL.
- `cargo test -p spiral-network --test cookies_client`: 9 passed,
  including a redirect that crosses from the starting site to another.
- `just check` on macOS: ALL GREEN.
