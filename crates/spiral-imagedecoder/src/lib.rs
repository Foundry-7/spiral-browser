//! Spiral Browser — Image Decoder
//!
//! Image decoding for the Spiral Browser (M3-52, ADR 0045):
//! PNG, JPEG, WebP and GIF (first frame) through the vetted
//! `image` crate, JPEG XL through the pure-Rust
//! `zenjxl-decoder`, AVIF through the pure-Rust `avif-rust`,
//! and SVG rasterised through `resvg` — browser-format
//! parity, plus JPEG XL where support is still uneven.
//!
//! Input bytes are untrusted (they arrive from pages inside
//! the sandboxed renderer). Every format is checked against
//! [`MAX_IMAGE_DIMENSION`] and [`MAX_IMAGE_PIXELS`] from its
//! header before any pixel buffer is allocated; the raster
//! decoders also get the same caps as allocator limits, and
//! the JXL/AVIF decoders get them as decode limits.

use std::io::Cursor;

use spiral_core::{Error, Result};

/// Supported image formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    WebP,
    Gif,
    JpegXl,
    Avif,
    Svg,
}

/// Largest image dimension (width or height, pixels) a
/// page image may declare.
pub const MAX_IMAGE_DIMENSION: u32 = 16_384;

/// Largest total pixel count (width × height) a page image
/// may declare.
pub const MAX_IMAGE_PIXELS: u64 = 16_777_216;

/// Decoded image (straight-alpha RGBA, row-major).
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedImage {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Image data (RGBA).
    pub data: Vec<u8>,
    /// Image format.
    pub format: ImageFormat,
}

fn parse_err(detail: impl Into<String>) -> Error {
    Error::Parse(detail.into())
}

/// The pre-allocation size gate every format passes through
/// (M3-52 goal 4): dimensions come from the file header,
/// never from a decoded buffer.
fn check_dimensions(width: u64, height: u64) -> Result<(u32, u32)> {
    if width == 0 || height == 0 {
        return Err(parse_err("image has a zero dimension"));
    }
    if width > u64::from(MAX_IMAGE_DIMENSION) || height > u64::from(MAX_IMAGE_DIMENSION) {
        return Err(parse_err(format!(
            "image dimension {width}x{height} exceeds the {MAX_IMAGE_DIMENSION}px limit"
        )));
    }
    if width.saturating_mul(height) > MAX_IMAGE_PIXELS {
        return Err(parse_err(format!(
            "image pixel count {width}x{height} exceeds the {MAX_IMAGE_PIXELS}px limit"
        )));
    }
    Ok((width as u32, height as u32))
}

/// Expand 1/2/3-channel pixel data to straight RGBA.
fn expand_to_rgba(
    data: &[u8],
    width: u32,
    height: u32,
    channels: usize,
    format: ImageFormat,
) -> Result<DecodedImage> {
    let expected = (u64::from(width) * u64::from(height) * channels as u64) as usize;
    if data.len() != expected {
        return Err(parse_err(format!(
            "decoded {} data has {} bytes, expected {expected}",
            format_name(format),
            data.len()
        )));
    }
    let rgba = match channels {
        4 => data.to_vec(),
        3 => data
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|px: &[u8; 3]| [px[0], px[1], px[2], 255])
            .collect(),
        2 => data
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|px: &[u8; 2]| [px[0], px[0], px[0], px[1]])
            .collect(),
        1 => data.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        other => {
            return Err(parse_err(format!(
                "unsupported channel count {other} for {}",
                format_name(format)
            )));
        }
    };
    Ok(DecodedImage {
        width,
        height,
        data: rgba,
        format,
    })
}

fn format_name(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "PNG",
        ImageFormat::Jpeg => "JPEG",
        ImageFormat::WebP => "WebP",
        ImageFormat::Gif => "GIF",
        ImageFormat::JpegXl => "JPEG XL",
        ImageFormat::Avif => "AVIF",
        ImageFormat::Svg => "SVG",
    }
}

/// Whether the bytes look like an SVG document: gzip
/// (svgz), or text whose first markup after any BOM,
/// processing instructions, comments and doctype is an
/// `<svg>` element. Applied only after every binary magic
/// has been ruled out.
fn looks_like_svg(data: &[u8]) -> bool {
    if data.starts_with(&[0x1f, 0x8b]) {
        return true;
    }
    let Ok(mut text) = std::str::from_utf8(data) else {
        return false;
    };
    text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for _ in 0..8 {
        text = text.trim_start();
        if let Some(rest) = text.strip_prefix("<?") {
            match rest.find("?>") {
                Some(end) => text = &rest[end + 2..],
                None => return false,
            }
        } else if let Some(rest) = text.strip_prefix("<!--") {
            match rest.find("-->") {
                Some(end) => text = &rest[end + 3..],
                None => return false,
            }
        } else if text
            .get(..9)
            .is_some_and(|p| p.eq_ignore_ascii_case("<!doctype"))
        {
            match text.find('>') {
                Some(end) => text = &text[end + 1..],
                None => return false,
            }
        } else {
            break;
        }
    }
    let text = text.trim_start();
    text.get(..4)
        .is_some_and(|p| p.eq_ignore_ascii_case("<svg"))
        && text[4..]
            .chars()
            .next()
            .is_some_and(|c| c.is_whitespace() || c == '>' || c == '/')
}

/// Whether any `<pattern>` in the SVG text declares a tile
/// over 1024px on a side or over the pixel cap (attributes
/// are read crudely and conservatively: a false positive
/// refuses the image, never admits an oversized tile).
fn svg_pattern_too_large(text: &str) -> bool {
    /// Raw attribute value (quotes stripped), if the
    /// attribute is present at a whitespace boundary.
    fn attr_value<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
        let mut search_from = 0;
        while let Some(pos) = tag[search_from..].find(name) {
            let start = search_from + pos;
            let boundary_ok = start == 0 || tag[..start].ends_with(|c: char| c.is_whitespace());
            if boundary_ok {
                let after = tag[start + name.len()..].trim_start();
                if let Some(after_eq) = after.strip_prefix('=') {
                    let v = after_eq.trim_start();
                    let quote = v.chars().next().filter(|c| *c == '"' || *c == '\'')?;
                    let body = &v[quote.len_utf8()..];
                    let close = body.find(quote)?;
                    return Some(&body[..close]);
                }
            }
            search_from = start + name.len();
        }
        None
    }

    /// Decode numeric XML character references (`&#123;`,
    /// `&#x1F600;`); anything else passes through unchanged
    /// (named entities cannot appear in a number).
    fn decode_char_refs(raw: &str) -> String {
        let mut out = String::with_capacity(raw.len());
        let mut rest = raw;
        while let Some(pos) = rest.find("&#") {
            out.push_str(&rest[..pos]);
            let after = &rest[pos + 2..];
            let (digits, radix, consumed) = if let Some(hex) = after.strip_prefix(['x', 'X']) {
                let digits: String = hex.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
                (digits, 16, 2)
            } else {
                let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
                (digits, 10, 0)
            };
            let terminator = pos + 2 + consumed + digits.len();
            if digits.is_empty() || !rest[terminator..].starts_with(';') {
                out.push_str("&#");
                rest = &rest[pos + 2..];
                continue;
            }
            match u32::from_str_radix(&digits, radix)
                .ok()
                .and_then(char::from_u32)
            {
                Some(c) => out.push(c),
                None => out.push_str(&rest[pos..=terminator]),
            }
            rest = &rest[terminator + 1..];
        }
        out.push_str(rest);
        out
    }

    /// Parsed attribute number, distinguishing absent
    /// (`None` outer) from present-but-unparsable
    /// (`Some(None)`): the latter refuses (fail closed).
    fn attr_number(tag: &str, name: &str) -> Option<Option<f64>> {
        let raw = attr_value(tag, name)?;
        let decoded = decode_char_refs(raw);
        Some(decoded.trim().parse::<f64>().ok())
    }

    let mut rest = text;
    while let Some(pos) = rest.find("<pattern") {
        let tag = &rest[pos..];
        let tag = &tag[..tag.find('>').unwrap_or(tag.len())];
        let width = attr_number(tag, "width");
        let height = attr_number(tag, "height");
        // Present but unparsable (character references,
        // whitespace, exponents the old scan missed) must
        // refuse, never admit (bot round 3).
        if matches!(width, Some(None)) || matches!(height, Some(None)) {
            return true;
        }
        if let (Some(Some(w)), Some(Some(h))) = (width, height) {
            if w > 1024.0 || h > 1024.0 || w * h > MAX_IMAGE_PIXELS as f64 {
                return true;
            }
        } else if let Some(Some(w)) = width {
            if w > 1024.0 {
                return true;
            }
        } else if let Some(Some(h)) = height {
            if h > 1024.0 {
                return true;
            }
        }
        rest = &rest[pos + "<pattern".len()..];
    }
    false
}

/// Image decoder.
pub struct ImageDecoder;

impl ImageDecoder {
    /// Create a new image decoder.
    pub fn new() -> Self {
        Self
    }

    /// Detect image format from bytes.
    pub fn detect_format(&self, data: &[u8]) -> Option<ImageFormat> {
        if data.len() < 4 {
            return None;
        }

        // PNG signature
        if data[0] == 0x89 && data[1] == b'P' && data[2] == b'N' && data[3] == b'G' {
            return Some(ImageFormat::Png);
        }

        // JPEG signature
        if data[0] == 0xFF && data[1] == 0xD8 && data[2] == 0xFF {
            return Some(ImageFormat::Jpeg);
        }

        // GIF signature
        if data[..4] == *b"GIF8" {
            return Some(ImageFormat::Gif);
        }

        // JPEG XL: bare codestream signature, or the ISO-BMFF
        // container signature box.
        if data[..2] == [0xFF, 0x0A]
            || data
                .get(..12)
                .is_some_and(|s| s == b"\x00\x00\x00\x0CJXL \x0D\x0A\x87\x0A")
        {
            return Some(ImageFormat::JpegXl);
        }

        // WebP signature: RIFF container with the WEBP form type
        if data[..4] == *b"RIFF" && data.get(8..12).is_some_and(|fourcc| fourcc == b"WEBP") {
            return Some(ImageFormat::WebP);
        }

        // AVIF signature: an `ftyp` box whose major or
        // compatible brands name AVIF (`avif` still, `avis`
        // sequence) — many files are branded `mif1`/`miaf`
        // with `avif` only in the compatible list.
        if data.get(4..8) == Some(b"ftyp") {
            let box_end = u32::from_be_bytes(data[0..4].try_into().expect("len checked")) as usize;
            let limit = box_end.min(data.len());
            let mut offset = 8;
            while offset + 4 <= limit {
                if matches!(&data[offset..offset + 4], b"avif" | b"avis") {
                    return Some(ImageFormat::Avif);
                }
                offset += 4;
            }
        }

        if looks_like_svg(data) {
            return Some(ImageFormat::Svg);
        }

        None
    }

    /// Decode image data. Dimension limits are enforced
    /// from the header before pixel allocation (see the
    /// module docs); animated formats (GIF, animated
    /// WebP/AVIF/JXL) decode their first frame.
    pub fn decode(&self, data: &[u8]) -> Result<DecodedImage> {
        let format = self
            .detect_format(data)
            .ok_or_else(|| Error::Parse("Unsupported image format".to_string()))?;
        match format {
            ImageFormat::Svg => self.decode_svg(data),
            ImageFormat::JpegXl => self.decode_jpeg_xl(data),
            ImageFormat::Avif => self.decode_avif(data),
            ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP | ImageFormat::Gif => {
                self.decode_raster(data, format)
            }
        }
    }

    /// PNG/JPEG/WebP/GIF through the `image` crate, with
    /// header dimensions checked before decoding.
    fn decode_raster(&self, data: &[u8], format: ImageFormat) -> Result<DecodedImage> {
        let probe = image::ImageReader::new(Cursor::new(data))
            .with_guessed_format()
            .map_err(|e| parse_err(e.to_string()))?;
        let (width, height) = probe
            .into_dimensions()
            .map_err(|e| parse_err(e.to_string()))?;
        check_dimensions(u64::from(width), u64::from(height))?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
        limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
        limits.max_alloc = Some(MAX_IMAGE_PIXELS * 4);
        let mut reader = image::ImageReader::new(Cursor::new(data))
            .with_guessed_format()
            .map_err(|e| parse_err(e.to_string()))?;
        reader.limits(limits);
        let dynamic = reader.decode().map_err(|e| parse_err(e.to_string()))?;
        let rgba = dynamic.to_rgba8();
        let (width, height) = check_dimensions(u64::from(rgba.width()), u64::from(rgba.height()))?;
        Ok(DecodedImage {
            width,
            height,
            data: rgba.into_raw(),
            format,
        })
    }

    /// JPEG XL through `zenjxl-decoder`: header dimensions
    /// first, then decode under matching resource limits.
    fn decode_jpeg_xl(&self, data: &[u8]) -> Result<DecodedImage> {
        fn limits() -> zenjxl_decoder::JxlDecoderLimits {
            zenjxl_decoder::JxlDecoderLimits::restrictive()
                .with_max_pixels(MAX_IMAGE_PIXELS as usize)
                .with_max_memory_bytes(MAX_IMAGE_PIXELS * 16)
        }
        let info = zenjxl_decoder::read_header_with(data, limits())
            .map_err(|e| parse_err(e.to_string()))?;
        let (width, height) = info.info.size;
        check_dimensions(width as u64, height as u64)?;
        let options = zenjxl_decoder::JxlDecoderOptions::default().with_limits(limits());
        let image =
            zenjxl_decoder::decode_with(data, options).map_err(|e| parse_err(e.to_string()))?;
        let (width, height) = check_dimensions(image.width as u64, image.height as u64)?;
        expand_to_rgba(
            &image.data,
            width,
            height,
            image.channels,
            ImageFormat::JpegXl,
        )
    }

    /// AVIF through `avif-rust` (pure Rust, MIT): the
    /// container-declared size is checked before decode,
    /// and the decoded buffer is checked again after.
    fn decode_avif(&self, data: &[u8]) -> Result<DecodedImage> {
        let info = avif_rust::container::parse_avif(data).map_err(|e| parse_err(e.to_string()))?;
        match (info.width, info.height) {
            (Some(w), Some(h)) => {
                check_dimensions(u64::from(w), u64::from(h))?;
            }
            _ => return Err(parse_err("AVIF has no declared dimensions")),
        }
        let image = avif_rust::image_from_bytes(data).map_err(|e| parse_err(e.to_string()))?;
        let (width, height) = check_dimensions(image.width as u64, image.height as u64)?;
        expand_to_rgba(&image.rgba, width, height, 4, ImageFormat::Avif)
    }

    /// SVG rasterised at its intrinsic size through
    /// `resvg` (ADR 0045): external resources are not
    /// resolved (both href resolvers refuse every href, so
    /// an `<image href="/local/path">` in a web SVG cannot
    /// read local files and nested rasters never decode),
    /// gzip-compressed SVG (.svgz) is decompressed under
    /// an 8 MiB cap before parsing, and the intrinsic
    /// dimensions pass the same pre-allocation gate as
    /// raster formats.
    fn decode_svg(&self, data: &[u8]) -> Result<DecodedImage> {
        use std::io::Read as _;
        use std::sync::OnceLock;

        /// Cap on (decompressed) SVG text size.
        const MAX_SVG_TEXT_BYTES: usize = 8 * 1024 * 1024;

        let decompressed: Vec<u8>;
        let text_bytes: &[u8] = if data.starts_with(&[0x1f, 0x8b]) {
            let mut out = Vec::new();
            flate2::read::GzDecoder::new(data)
                .take(MAX_SVG_TEXT_BYTES as u64 + 1)
                .read_to_end(&mut out)
                .map_err(|e| parse_err(e.to_string()))?;
            decompressed = out;
            &decompressed
        } else {
            data
        };
        if text_bytes.len() > MAX_SVG_TEXT_BYTES {
            return Err(parse_err(format!(
                "SVG text exceeds the {MAX_SVG_TEXT_BYTES}-byte cap"
            )));
        }
        // A second gzip layer would be inflated by usvg's
        // own unbounded gunzip path: refuse outright
        // (review round 2 — single-layer .svgz is the
        // supported form).
        if text_bytes.starts_with(&[0x1f, 0x8b]) {
            return Err(parse_err("nested gzip SVG refused"));
        }

        static FONTDB: OnceLock<std::sync::Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
        let fontdb = FONTDB.get_or_init(|| {
            let mut db = resvg::usvg::fontdb::Database::new();
            db.load_system_fonts();
            std::sync::Arc::new(db)
        });
        let options = resvg::usvg::Options {
            fontdb: std::sync::Arc::clone(fontdb),
            image_href_resolver: resvg::usvg::ImageHrefResolver {
                resolve_data: Box::new(|_, _, _| None),
                resolve_string: Box::new(|_, _| None),
            },
            ..Default::default()
        };
        let tree = resvg::usvg::Tree::from_data(text_bytes, &options)
            .map_err(|e| parse_err(format!("SVG parse failed: {e}")))?;
        // Pattern tiles are allocated at their declared
        // size during rendering, outside the canvas gate;
        // refuse oversized pattern declarations up front
        // (review round 2 note).
        let text = std::str::from_utf8(text_bytes).unwrap_or_default();
        if svg_pattern_too_large(text) {
            return Err(parse_err("SVG pattern tile exceeds image limits"));
        }
        let size = tree.size().to_int_size();
        let (width, height) = check_dimensions(u64::from(size.width()), u64::from(size.height()))?;
        let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height).ok_or_else(|| {
            parse_err(format!("SVG size {width}x{height} too large to rasterise"))
        })?;
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::default(),
            &mut pixmap.as_mut(),
        );
        // tiny-skia Pixmap data is premultiplied-alpha RGBA;
        // the rest of the engine consumes straight alpha.
        let mut rgba = pixmap.take();
        for px in rgba.as_chunks_mut::<4>().0 {
            let alpha = px[3];
            if alpha == 0 {
                *px = [0, 0, 0, 0];
            } else if alpha != 255 {
                for channel in &mut px[..3] {
                    *channel = ((*channel as u32 * 255) / u32::from(alpha)) as u8;
                }
            }
        }
        Ok(DecodedImage {
            width,
            height,
            data: rgba,
            format: ImageFormat::Svg,
        })
    }
}

impl Default for ImageDecoder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(image: &DecodedImage, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * image.width + x) * 4) as usize;
        image.data[at..at + 4].try_into().expect("pixel in range")
    }

    #[test]
    fn test_detect_png() {
        let decoder = ImageDecoder::new();
        let data = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        assert_eq!(decoder.detect_format(&data), Some(ImageFormat::Png));
    }

    #[test]
    fn test_detect_jpeg() {
        let decoder = ImageDecoder::new();
        let data = [0xFF, 0xD8, 0xFF, 0xE0];
        assert_eq!(decoder.detect_format(&data), Some(ImageFormat::Jpeg));
    }

    #[test]
    fn test_detect_webp() {
        let decoder = ImageDecoder::new();
        let data = [
            b'R', b'I', b'F', b'F', 0x00, 0x00, 0x00, 0x00, b'W', b'E', b'B', b'P',
        ];
        assert_eq!(decoder.detect_format(&data), Some(ImageFormat::WebP));
    }

    #[test]
    fn test_detect_gif_and_jxl_and_svg() {
        let decoder = ImageDecoder::new();
        assert_eq!(
            decoder.detect_format(b"GIF89a........"),
            Some(ImageFormat::Gif)
        );
        assert_eq!(
            decoder.detect_format(&[0xFF, 0x0A, 0x00, 0x00]),
            Some(ImageFormat::JpegXl)
        );
        assert_eq!(
            decoder.detect_format(
                b"<?xml version=\"1.0\"?><!-- c --><svg xmlns=\"http://www.w3.org/2000/svg\"/>"
            ),
            Some(ImageFormat::Svg)
        );
    }

    #[test]
    fn decode_png_fixture() {
        let image = ImageDecoder::new()
            .decode(include_bytes!("../tests/fixtures/red.png"))
            .expect("png decodes");
        assert_eq!(image.format, ImageFormat::Png);
        assert_eq!((image.width, image.height), (8, 8));
        assert_eq!(pixel(&image, 4, 4), [255, 0, 0, 255]);
    }

    #[test]
    fn decode_jpeg_fixture() {
        let image = ImageDecoder::new()
            .decode(include_bytes!("../tests/fixtures/red.jpg"))
            .expect("jpeg decodes");
        assert_eq!(image.format, ImageFormat::Jpeg);
        assert_eq!((image.width, image.height), (8, 8));
        let [r, g, b, a] = pixel(&image, 4, 4);
        assert!(
            r > 200 && g < 80 && b < 80 && a == 255,
            "centre is red-ish: r={r} g={g} b={b} a={a}"
        );
    }

    #[test]
    fn decode_gif_fixture() {
        let image = ImageDecoder::new()
            .decode(include_bytes!("../tests/fixtures/red.gif"))
            .expect("gif decodes");
        assert_eq!(image.format, ImageFormat::Gif);
        assert_eq!((image.width, image.height), (8, 8));
        assert_eq!(pixel(&image, 4, 4), [255, 0, 0, 255]);
    }

    #[test]
    fn decode_webp_fixture() {
        let image = ImageDecoder::new()
            .decode(include_bytes!("../tests/fixtures/red.webp"))
            .expect("webp decodes");
        assert_eq!(image.format, ImageFormat::WebP);
        assert_eq!((image.width, image.height), (8, 8));
        assert_eq!(pixel(&image, 4, 4), [255, 0, 0, 255]);
    }

    #[test]
    fn decode_jpeg_xl_fixture() {
        let image = ImageDecoder::new()
            .decode(include_bytes!("../tests/fixtures/red.jxl"))
            .expect("jpeg xl decodes");
        assert_eq!(image.format, ImageFormat::JpegXl);
        assert_eq!((image.width, image.height), (8, 8));
        assert_eq!(pixel(&image, 4, 4), [255, 0, 0, 255]);
    }

    #[test]
    fn decode_avif_fixture() {
        let image = ImageDecoder::new()
            .decode(include_bytes!("../tests/fixtures/red.avif"))
            .expect("avif decodes");
        assert_eq!(image.format, ImageFormat::Avif);
        assert_eq!((image.width, image.height), (8, 8));
        let [r, g, b, _] = pixel(&image, 4, 4);
        assert!(
            r > 200 && g < 80 && b < 80,
            "centre is red-ish: r={r} g={g} b={b}"
        );
    }

    #[test]
    fn decode_svg_rasterises() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#ff0000"/></svg>"##;
        let image = ImageDecoder::new().decode(svg).expect("svg rasterises");
        assert_eq!(image.format, ImageFormat::Svg);
        assert_eq!((image.width, image.height), (8, 8));
        assert_eq!(pixel(&image, 4, 4), [255, 0, 0, 255]);
    }

    #[test]
    fn svgz_bomb_is_refused_at_the_text_cap() {
        use std::io::Write as _;
        // >8 MiB of SVG text (a long comment) gzip-compressed
        // to almost nothing: decompression must stop at the
        // cap instead of inflating unboundedly (review
        // round 1: usvg's own gunzip had no output limit).
        let mut text =
            String::from("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\"><!--");
        text.push_str(&"x".repeat(9 * 1024 * 1024));
        text.push_str("--></svg>");
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        encoder.write_all(text.as_bytes()).expect("compress");
        let bomb = encoder.finish().expect("finish");
        assert!(
            bomb.len() < 64 * 1024,
            "fixture is actually small: {} bytes",
            bomb.len()
        );
        let err = ImageDecoder::new().decode(&bomb).expect_err("refused");
        assert!(err.to_string().contains("cap"), "unexpected error: {err}");
    }

    #[test]
    fn svg_local_image_href_is_not_read() {
        // A web SVG must not be able to make the renderer
        // read local files through `<image href>` (review
        // round 1): the href points at a real fixture file
        // on this machine and must NOT be painted.
        let href = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/red.png");
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\">\
             <image href=\"{href}\" width=\"8\" height=\"8\"/></svg>"
        );
        let image = ImageDecoder::new()
            .decode(svg.as_bytes())
            .expect("svg rasterises");
        assert_eq!(
            pixel(&image, 4, 4),
            [0, 0, 0, 0],
            "the local file was not read into the SVG"
        );
    }

    #[test]
    fn double_gzipped_svg_is_refused() {
        use std::io::Write as _;
        fn gz(data: &[u8]) -> Vec<u8> {
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
            encoder.write_all(data).expect("compress");
            encoder.finish().expect("finish")
        }
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#ff0000"/></svg>"##;
        let twice = gz(&gz(svg));
        let err = ImageDecoder::new().decode(&twice).expect_err("refused");
        assert!(
            err.to_string().contains("nested gzip"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn oversized_svg_pattern_is_refused() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><defs><pattern id="p" width="20000" height="20000" patternUnits="userSpaceOnUse"><rect width="20000" height="20000" fill="#ff0000"/></pattern></defs><rect width="8" height="8" fill="url(#p)"/></svg>"##;
        let err = ImageDecoder::new().decode(svg).expect_err("refused");
        assert!(
            err.to_string().contains("pattern"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn svg_pattern_char_ref_and_exponent_sizes_are_refused() {
        // `&#50;` is "2": the raw text scan must decode
        // character references (and tolerate whitespace /
        // scientific notation) instead of admitting values
        // it cannot parse (bot round 3).
        for svg in [
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><defs><pattern id="p" width="&#50;0000" height="&#50;0000" patternUnits="userSpaceOnUse"><rect width="8" height="8" fill="#ff0000"/></pattern></defs><rect width="8" height="8" fill="url(#p)"/></svg>"##.as_slice(),
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><defs><pattern id="p" width=" 2e4" height="20000" patternUnits="userSpaceOnUse"><rect width="8" height="8" fill="#ff0000"/></pattern></defs><rect width="8" height="8" fill="url(#p)"/></svg>"##.as_slice(),
        ] {
            let err = ImageDecoder::new().decode(svg).expect_err("refused");
            assert!(err.to_string().contains("pattern"), "unexpected error: {err}");
        }
    }

    #[test]
    fn oversized_png_header_is_refused_before_decode() {
        // Signature + IHDR declaring 100000x100000 (over both
        // the dimension and pixel caps), no image data.
        let mut data = Vec::new();
        data.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        data.extend_from_slice(&13u32.to_be_bytes());
        data.extend_from_slice(b"IHDR");
        data.extend_from_slice(&100_000u32.to_be_bytes());
        data.extend_from_slice(&100_000u32.to_be_bytes());
        // Rest of IHDR (bit depth, colour type, compression,
        // filter, interlace) + CRC placeholder, so the
        // header itself parses and the dimension gate is
        // what refuses it.
        data.extend_from_slice(&[8, 2, 0, 0, 0, 0x27, 0x30, 0x9C, 0x9F]);
        // An empty IDAT chunk (so the header reader reaches
        // the image data boundary) and a complete IEND, so
        // the reader reports the IHDR dimensions instead of
        // running out of input.
        data.extend_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(b"IDAT");
        data.extend_from_slice(&[0x35, 0xAF, 0x06, 0x1E]);
        data.extend_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(b"IEND");
        data.extend_from_slice(&[0xAE, 0x42, 0x60, 0x82]);
        let err = ImageDecoder::new().decode(&data).expect_err("refused");
        assert!(err.to_string().contains("limit"), "unexpected error: {err}");
    }

    #[test]
    fn garbage_is_refused() {
        let err = ImageDecoder::new()
            .decode(b"this is not an image at all")
            .expect_err("refused");
        assert!(
            err.to_string().contains("Unsupported"),
            "unexpected error: {err}"
        );
    }
}
