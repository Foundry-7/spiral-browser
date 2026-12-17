//! cargo-fuzz target: full-document HTML parse.
//!
//! Exercises `spiral_fmt::parse_html` (tokeniser + tree builder) on
//! arbitrary bytes. Invalid UTF-8 is lossy-converted so the fuzzer
//! spends its budget inside the parser rather than in the decoder.
//!
//! Run (requires cargo-fuzz and a nightly toolchain):
//!   cargo fuzz run parse_html
//!
//! The `fuzz_smoke` integration test under `crates/spiral-fmt/tests/`
//! drives the same entry point without cargo-fuzz.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let _ = spiral_fmt::parse_html(&text);
});
