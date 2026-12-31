---
id: M4-49
title: URL, URLSearchParams and web event constructors
status: todo
branch:
agent:
depends_on:
  - M3-45
  - M4-21
owns:
  - crates/spiral-vortex/
  - crates/spiral-core/src/lib.rs
  - crates/spiral-browser/tests/page_web_apis.rs
  - tasks/M4-49-url-event-constructors.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-vortex url_"
  - "cargo test -p spiral-vortex event_"
  - "cargo test -p spiral-browser --test page_web_apis events"
  - "just check"
---

# M4-49 — URL, URLSearchParams and web event constructors

## Goal

1. JS `URL` and `URLSearchParams` backed by `spiral_core::Url`: constructor/base resolution, getters/setters (`href`, `origin`, `protocol`, `username`, `password`, `host`, `hostname`, `port`, `pathname`, `search`, `hash`), `searchParams` live iteration/sort/append/delete/set, `toJSON`/`toString`, `canParse`/`parse` statics; invalid URLs throw `TypeError`.
2. Web event constructors and properties: `Event`, `CustomEvent`, `UIEvent`, `MouseEvent` (coordinates/buttons/modifiers/relatedTarget), `KeyboardEvent` (key/code/location/repeat/modifiers), `WheelEvent`, `FocusEvent`, `InputEvent`, `MessageEvent` (origin/source/ports), `document.createEvent()` legacy aliases; `dispatchEvent`/`EventTarget` from M4-21.
3. Constructors validate required args and initialize `isTrusted=false`; properties match spec defaults/read-only semantics; `structuredClone` compatibility for events is not claimed (spec throws).
4. Prove URL/URLSearchParams round-trips and each event constructor/property via Vortex tests and `page_web_apis` events case.

## Reachability

Renderer page script → Vortex URL/URLSearchParams/Event built-ins → DOM event dispatch (M4-21) / fetch (M3-103). No new network/file boundary. Prove with tests.

## Result

_Not started._
