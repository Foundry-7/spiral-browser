//! cargo-fuzz target: GIF decode (M3-52).
//!
//! Exercises `spiral_imagedecoder`'s GIF path (first frame)
//! on arbitrary bytes gated by the GIF magic, so fuzzing
//! reaches the decoder (and its pre-allocation limits).
//!
//! Run (requires cargo-fuzz and a nightly toolchain):
//!   cargo fuzz run decode_gif

#![no_main]

use libfuzzer_sys::fuzz_target;
use spiral_imagedecoder::{ImageDecoder, ImageFormat};

fuzz_target!(|data: &[u8]| {
    let decoder = ImageDecoder::new();
    if decoder.detect_format(data) == Some(ImageFormat::Gif) {
        let _ = decoder.decode(data);
    }
});
