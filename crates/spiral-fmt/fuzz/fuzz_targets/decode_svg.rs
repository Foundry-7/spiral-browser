//! cargo-fuzz target: SVG rasterisation (M3-52).
//!
//! Exercises `spiral_imagedecoder`'s SVG path on arbitrary
//! bytes gated by the SVG sniff, so fuzzing reaches the
//! `resvg` rasteriser (and its pre-allocation limits).
//!
//! Run (requires cargo-fuzz and a nightly toolchain):
//!   cargo fuzz run decode_svg

#![no_main]

use libfuzzer_sys::fuzz_target;
use spiral_imagedecoder::{ImageDecoder, ImageFormat};

fuzz_target!(|data: &[u8]| {
    let decoder = ImageDecoder::new();
    if decoder.detect_format(data) == Some(ImageFormat::Svg) {
        let _ = decoder.decode(data);
    }
});
