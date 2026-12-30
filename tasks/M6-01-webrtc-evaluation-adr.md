---
id: M6-01
title: WebRTC evaluation and ADR
status: todo
branch:
agent:
depends_on:
  - M3-04
owns:
  - docs/research/
  - docs/decisions/
  - spikes/
  - crates/spiral-network/
  - tasks/M6-01-webrtc-evaluation-adr.md
  - CHANGELOG.md
accept:
  - "bash -c 'ls docs/decisions/*-webrtc*.md'"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M6-01 — WebRTC evaluation and ADR

## Goal

1. Per product map §6 and the M3-04 media ADR, evaluate WebRTC: which APIs (RTCPeerConnection, data channels, getUserMedia/getDisplayMedia, MediaStream, RTCRtpSender/Receiver, simulcast) are needed for real sites; codec/ICE/DTLS-SRTP options and vetted Rust crates/licence/fuzz gates.
2. Threat model ICE/STUN/TURN egress against the egress policy, broker/sandbox model and agent egress ledger (permission-gated mic/camera, IP-address leak controls, mDNS candidate privacy, no hidden UDP); design how NAT traversal runs without giving sandboxed renderers raw sockets.
3. Deliver `docs/decisions/NNNN-webrtc.md` with go/no-go and pre-registered kill criteria; if go, file implementation tasks with behavioural accept and integration sketches (signalling, media capture, UDP/TURN egress, DTLS-SRTP); if no-go, record the fallback kept (no WebRTC; upload/file sharing guidance).
4. Evaluation only; prototype under `spikes/`; no production changes.

## Integration sketch

Evaluation only; any green-lit implementation must route signalling/ICE/TURN through the browser's network policy/egress ledger, keep capture devices out of the sandboxed renderer, and carry an integration sketch before coding.

## Reachability

Evaluation only; deliverable is the ADR and follow-up tasks or no-go record.

## Result

_Not started._
