//! cargo-fuzz target: CSS stylesheet parse.
//!
//! Exercises `spiral_fmt::parse_css` on arbitrary bytes (lossy UTF-8
//! decoding, same rationale as the HTML targets).
//!
//! Run (requires cargo-fuzz and a nightly toolchain):
//!   cargo fuzz run parse_css
//!
//! The `fuzz_smoke` integration test under `crates/spiral-fmt/tests/`
//! drives the same entry point without cargo-fuzz.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let _ = spiral_fmt::parse_css(&text);
});
