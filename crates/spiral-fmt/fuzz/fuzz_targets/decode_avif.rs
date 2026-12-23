//! cargo-fuzz target: AVIF decode (M3-52).
//!
//! Exercises `spiral_imagedecoder`'s AVIF path on arbitrary
//! bytes gated by the AVIF `ftyp` box, so fuzzing reaches
//! the decoder (and its pre-allocation limits).
//!
//! Run (requires cargo-fuzz and a nightly toolchain):
//!   cargo fuzz run decode_avif

#![no_main]

use libfuzzer_sys::fuzz_target;
use spiral_imagedecoder::{ImageDecoder, ImageFormat};

fuzz_target!(|data: &[u8]| {
    let decoder = ImageDecoder::new();
    if decoder.detect_format(data) == Some(ImageFormat::Avif) {
        let _ = decoder.decode(data);
    }
});
