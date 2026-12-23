//! cargo-fuzz target: WebP decode (M3-52).
//!
//! Exercises `spiral_imagedecoder`'s WebP path on arbitrary
//! bytes gated by the WebP magic, so fuzzing reaches the
//! decoder (and its pre-allocation dimension limits).
//!
//! Run (requires cargo-fuzz and a nightly toolchain):
//!   cargo fuzz run decode_webp

#![no_main]

use libfuzzer_sys::fuzz_target;
use spiral_imagedecoder::{ImageDecoder, ImageFormat};

fuzz_target!(|data: &[u8]| {
    let decoder = ImageDecoder::new();
    if decoder.detect_format(data) == Some(ImageFormat::WebP) {
        let _ = decoder.decode(data);
    }
});
