//! cargo-fuzz target: JPEG XL decode (M3-52).
//!
//! Exercises `spiral_imagedecoder`'s JPEG XL path on
//! arbitrary bytes gated by the JXL signatures, so fuzzing
//! reaches the decoder (and its pre-allocation limits).
//!
//! Run (requires cargo-fuzz and a nightly toolchain):
//!   cargo fuzz run decode_jpeg_xl

#![no_main]

use libfuzzer_sys::fuzz_target;
use spiral_imagedecoder::{ImageDecoder, ImageFormat};

fuzz_target!(|data: &[u8]| {
    let decoder = ImageDecoder::new();
    if decoder.detect_format(data) == Some(ImageFormat::JpegXl) {
        let _ = decoder.decode(data);
    }
});
