//! Provenance (ADR-0009): original Spiral work, written from
//! scratch for the M2-24 Tier 1 spike; no Miton source text is
//! reproduced.
//!
//! Build step for the advisory Tier 1 OS voice (ADR 0013): on
//! macOS, compile `swift/advisory_voice.swift` (Apple Foundation
//! Models guided generation) into the build output directory and
//! expose its path as `SPIRAL_ADVISORY_VOICE_SHIM`. The Rust side
//! (`advisory_voice::AppleFoundationVoice`) runs the shim as a
//! subprocess over a JSON stdin/stdout protocol, which keeps this
//! workspace free of `unsafe` FFI (AGENTS.md §6) exactly as
//! `spiral-sandbox` reaches Seatbelt through `sandbox-exec`.
//!
//! Failure policy: a missing or failing `swiftc` (for example a
//! macOS too old for FoundationModels, or a runner without Xcode)
//! emits a `cargo:warning` and leaves the env var unset; the Rust
//! voice then reports a typed `Unavailable` error at runtime.
//! The build itself never fails for the shim, and no other tier
//! is silently substituted.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=swift/advisory_voice.swift");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "macos" {
        return;
    }
    let out_dir = match std::env::var_os("OUT_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => {
            println!(
                "cargo:warning=OUT_DIR unset; advisory Tier 1 Swift shim not built, \
                 the OS voice will report unavailable"
            );
            return;
        }
    };
    let shim_out = out_dir.join("spiral-advisory-voice");
    match compile_shim(&shim_out) {
        Ok(()) => {
            println!(
                "cargo:rustc-env=SPIRAL_ADVISORY_VOICE_SHIM={}",
                shim_out.display()
            );
        }
        Err(reason) => {
            println!(
                "cargo:warning=advisory Tier 1 Swift shim not built ({reason}); \
                 the OS voice will report unavailable on this build"
            );
        }
    }
}

fn compile_shim(out: &PathBuf) -> Result<(), String> {
    let output = Command::new("swiftc")
        .args(["-O", "-parse-as-library", "-o"])
        .arg(out)
        .arg("swift/advisory_voice.swift")
        .output()
        .map_err(|e| format!("failed to run swiftc: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first_line = stderr.lines().next().unwrap_or("no stderr").trim();
        return Err(format!("swiftc exited {}: {first_line}", output.status));
    }
    Ok(())
}
