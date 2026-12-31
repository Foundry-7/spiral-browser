//! WOFF 1.0 and WOFF 2.0 decoding (M3-128): page-supplied
//! compressed web-font containers decoded to sfnt faces in
//! process. WOFF 1.0 wraps zlib-compressed sfnt tables; WOFF
//! 2.0 wraps a Brotli stream with the glyf/loca and hmtx
//! transforms. Decoding is bounded by
//! [`MAX_DECODED_FONT_BYTES`] and every refusal is a named
//! [`FontDecodeError`] variant; no file or network access is
//! added (the bytes arrive from the renderer's subresource
//! loader or the page's `data:` URL).

use std::borrow::Cow;

use crate::fonts::validate_sfnt_face;

/// Upper bound on the decoded sfnt size produced from one
/// page-supplied WOFF or WOFF2 payload. The subresource
/// loader already caps the downloaded container at 2 MiB;
/// this cap stops a small compressed payload from expanding
/// without bound in the renderer (zip-bomb defence).
pub const MAX_DECODED_FONT_BYTES: usize = 16 * 1024 * 1024;

const WOFF_SIGNATURE: &[u8; 4] = b"wOFF";
const WOFF2_SIGNATURE: &[u8; 4] = b"wOF2";
const WOFF_HEADER_LEN: usize = 44;
const WOFF2_HEADER_LEN: usize = 48;
const WOFF_TABLE_RECORD_LEN: usize = 20;

/// A WOFF, WOFF2 or sfnt request the decoder refused. Each
/// variant names the reason so the renderer log identifies
/// why a candidate was skipped instead of falling through
/// silently.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FontDecodeError {
    /// The input is neither a WOFF/WOFF2 container nor an
    /// sfnt font (bad or missing signature).
    #[error("not a WOFF, WOFF2 or sfnt font")]
    UnsupportedFormat,
    /// The payload ended before a declared header, directory
    /// entry, table or stream was complete.
    #[error("font data is truncated")]
    Truncated,
    /// Decoded bytes would exceed [`MAX_DECODED_FONT_BYTES`].
    #[error("decoded font exceeds the size cap")]
    Oversized,
    /// A WOFF or WOFF2 header field is inconsistent with the
    /// file (length, table count or table offsets).
    #[error("font header or table directory is invalid")]
    InvalidHeader,
    /// A table directory or compressed table is malformed.
    #[error("font table data is malformed: {0}")]
    Malformed(&'static str),
    /// A zlib or Brotli stream failed to decompress to the
    /// size the directory declared.
    #[error("font decompression failed")]
    DecompressionFailed,
    /// A WOFF2 table entry names a transformation version
    /// this decoder does not implement.
    #[error("unsupported WOFF2 transform version {version} for table {tag:?}")]
    UnsupportedTransform {
        /// The four-byte table tag.
        tag: [u8; 4],
        /// The transformation version from the flags byte.
        version: u8,
    },
    /// Font collections (`ttcf`) are not decoded by the web
    /// font path.
    #[error("font collections are not supported")]
    UnsupportedCollection,
    /// The decoded bytes do not parse as an sfnt face with a
    /// character map.
    #[error("decoded bytes are not a valid sfnt face with a character map")]
    InvalidSfnt,
}

/// Decode `bytes` into sfnt font bytes (M3-128).
///
/// WOFF 1.0 and WOFF 2.0 payloads are decoded to an owned
/// sfnt buffer; sfnt bytes are validated and returned
/// borrowed. Every output is checked to parse as a font with
/// a character map, so `Ok(_)` means the bytes are usable by
/// the face parser. Decoded size is bounded by
/// [`MAX_DECODED_FONT_BYTES`].
pub fn decode_font_bytes(bytes: &[u8]) -> Result<Cow<'_, [u8]>, FontDecodeError> {
    if bytes.starts_with(WOFF_SIGNATURE) {
        let decoded = decode_woff(bytes)?;
        validate_sfnt_face(&decoded).map_err(|_| FontDecodeError::InvalidSfnt)?;
        return Ok(Cow::Owned(decoded));
    }
    if bytes.starts_with(WOFF2_SIGNATURE) {
        let decoded = decode_woff2(bytes)?;
        validate_sfnt_face(&decoded).map_err(|_| FontDecodeError::InvalidSfnt)?;
        return Ok(Cow::Owned(decoded));
    }
    if bytes.starts_with(b"ttcf") {
        return Err(FontDecodeError::UnsupportedCollection);
    }
    if is_sfnt_signature(bytes) {
        validate_sfnt_face(bytes).map_err(|_| FontDecodeError::InvalidSfnt)?;
        return Ok(Cow::Borrowed(bytes));
    }
    Err(FontDecodeError::UnsupportedFormat)
}

fn is_sfnt_signature(bytes: &[u8]) -> bool {
    let Some(sig) = bytes.get(..4) else {
        return false;
    };
    sig == [0x00, 0x01, 0x00, 0x00] || sig == b"OTTO" || sig == b"true" || sig == b"typ1"
}

fn decode_woff(bytes: &[u8]) -> Result<Vec<u8>, FontDecodeError> {
    if bytes.len() < WOFF_HEADER_LEN {
        return Err(FontDecodeError::Truncated);
    }
    let mut cursor = Cursor::new(bytes);
    cursor.skip(4)?;
    let flavor = cursor.read_bytes(4)?;
    let length = cursor.read_u32()? as usize;
    let num_tables = cursor.read_u16()? as usize;
    let _reserved = cursor.read_u16()?;
    let _total_sfnt_size = cursor.read_u32()?;
    let _major = cursor.read_u16()?;
    let _minor = cursor.read_u16()?;
    let _meta_offset = cursor.read_u32()?;
    let _meta_length = cursor.read_u32()?;
    let _meta_orig_length = cursor.read_u32()?;
    let _priv_offset = cursor.read_u32()?;
    let _priv_length = cursor.read_u32()?;

    let mut flavor_bytes = [0u8; 4];
    flavor_bytes.copy_from_slice(flavor);
    if &flavor_bytes == b"ttcf" {
        return Err(FontDecodeError::UnsupportedCollection);
    }
    if num_tables == 0 || num_tables > 4096 {
        return Err(FontDecodeError::InvalidHeader);
    }
    if length != bytes.len() {
        return Err(FontDecodeError::InvalidHeader);
    }
    let directory_end = WOFF_HEADER_LEN
        .checked_add(
            num_tables
                .checked_mul(WOFF_TABLE_RECORD_LEN)
                .ok_or(FontDecodeError::InvalidHeader)?,
        )
        .ok_or(FontDecodeError::InvalidHeader)?;
    if directory_end > bytes.len() {
        return Err(FontDecodeError::Truncated);
    }

    let mut records = Vec::with_capacity(num_tables);
    let mut total_tables_size = 0usize;
    for _ in 0..num_tables {
        let tag = cursor.read_bytes(4)?;
        let tag: [u8; 4] = tag.try_into().map_err(|_| FontDecodeError::Truncated)?;
        let offset = cursor.read_u32()? as usize;
        let comp_length = cursor.read_u32()? as usize;
        let orig_length = cursor.read_u32()? as usize;
        let _orig_checksum = cursor.read_u32()?;
        if comp_length > orig_length {
            return Err(FontDecodeError::Malformed(
                "WOFF table compressed length exceeds original length",
            ));
        }
        if orig_length > MAX_DECODED_FONT_BYTES {
            return Err(FontDecodeError::Oversized);
        }
        let end = offset
            .checked_add(comp_length)
            .ok_or(FontDecodeError::InvalidHeader)?;
        if end > bytes.len() {
            return Err(FontDecodeError::Truncated);
        }
        total_tables_size = total_tables_size
            .checked_add(orig_length)
            .ok_or(FontDecodeError::Oversized)?;
        if total_tables_size > MAX_DECODED_FONT_BYTES {
            return Err(FontDecodeError::Oversized);
        }
        records.push((tag, offset, comp_length, orig_length));
    }

    let mut seen: Vec<[u8; 4]> = Vec::with_capacity(records.len());
    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::with_capacity(records.len());
    for (tag, offset, comp_length, orig_length) in records {
        if seen.contains(&tag) {
            return Err(FontDecodeError::Malformed("duplicate WOFF table tag"));
        }
        seen.push(tag);
        let raw = &bytes[offset..offset + comp_length];
        let decoded = if comp_length == orig_length {
            raw.to_vec()
        } else {
            decompress_zlib(raw, orig_length)?
        };
        if decoded.len() != orig_length {
            return Err(FontDecodeError::DecompressionFailed);
        }
        tables.push((tag, decoded));
    }
    build_sfnt(flavor_bytes, tables)
}

fn decompress_zlib(data: &[u8], expected: usize) -> Result<Vec<u8>, FontDecodeError> {
    use std::io::Read;
    let mut decoder = flate2::read::ZlibDecoder::new(data);
    let mut out = Vec::with_capacity(expected.min(MAX_DECODED_FONT_BYTES));
    let mut limited = (&mut decoder).take((expected as u64).saturating_add(1));
    limited
        .read_to_end(&mut out)
        .map_err(|_| FontDecodeError::DecompressionFailed)?;
    if out.len() != expected {
        return Err(FontDecodeError::DecompressionFailed);
    }
    Ok(out)
}

fn known_woff2_tag(index: u8) -> Option<[u8; 4]> {
    const TAGS: [&[u8; 4]; 63] = [
        b"cmap", b"head", b"hhea", b"hmtx", b"maxp", b"name", b"OS/2", b"post", b"cvt ", b"fpgm",
        b"glyf", b"loca", b"prep", b"CFF ", b"VORG", b"EBDT", b"EBLC", b"gasp", b"hdmx", b"kern",
        b"LTSH", b"PCLT", b"VDMX", b"vhea", b"vmtx", b"BASE", b"GDEF", b"GPOS", b"GSUB", b"EBSC",
        b"JSTF", b"MATH", b"CBDT", b"CBLC", b"COLR", b"CPAL", b"SVG ", b"sbix", b"acnt", b"avar",
        b"bdat", b"bloc", b"bsln", b"cvar", b"fdsc", b"feat", b"fmtx", b"fvar", b"gvar", b"hsty",
        b"just", b"lcar", b"mort", b"morx", b"opbd", b"prop", b"trak", b"Zapf", b"Silf", b"Glat",
        b"Gloc", b"Feat", b"Sill",
    ];
    TAGS.get(usize::from(index)).copied().copied()
}

struct Woff2Entry {
    tag: [u8; 4],
    stream_length: usize,
    transformed: bool,
}

fn decode_woff2(bytes: &[u8]) -> Result<Vec<u8>, FontDecodeError> {
    if bytes.len() < WOFF2_HEADER_LEN {
        return Err(FontDecodeError::Truncated);
    }
    let mut cursor = Cursor::new(bytes);
    cursor.skip(4)?;
    let flavor = cursor.read_bytes(4)?;
    let mut flavor_bytes = [0u8; 4];
    flavor_bytes.copy_from_slice(flavor);
    if &flavor_bytes == b"ttcf" {
        return Err(FontDecodeError::UnsupportedCollection);
    }
    let length = cursor.read_u32()? as usize;
    let num_tables = cursor.read_u16()? as usize;
    let _reserved = cursor.read_u16()?;
    let _total_sfnt_size = cursor.read_u32()?;
    let total_compressed_size = cursor.read_u32()? as usize;
    let _major = cursor.read_u16()?;
    let _minor = cursor.read_u16()?;
    let _meta_offset = cursor.read_u32()?;
    let _meta_length = cursor.read_u32()?;
    let _meta_orig_length = cursor.read_u32()?;
    let _priv_offset = cursor.read_u32()?;
    let _priv_length = cursor.read_u32()?;

    if num_tables == 0 || num_tables > 4096 {
        return Err(FontDecodeError::InvalidHeader);
    }
    if length != bytes.len() {
        return Err(FontDecodeError::InvalidHeader);
    }

    let mut entries: Vec<Woff2Entry> = Vec::with_capacity(num_tables);
    let mut total_stream_size = 0usize;
    for _ in 0..num_tables {
        let flags = cursor.read_u8()?;
        let tag_index = flags & 0x3F;
        let version = flags >> 6;
        let tag = if tag_index == 0x3F {
            let raw = cursor.read_bytes(4)?;
            let mut tag = [0u8; 4];
            tag.copy_from_slice(raw);
            tag
        } else {
            known_woff2_tag(tag_index).ok_or(FontDecodeError::InvalidHeader)?
        };
        let orig_length = read_base128(&mut cursor)? as usize;
        let is_glyf_or_loca = &tag == b"glyf" || &tag == b"loca";
        let is_hmtx = &tag == b"hmtx";
        let transformed = if is_glyf_or_loca {
            match version {
                0 => true,
                3 => false,
                _ => return Err(FontDecodeError::UnsupportedTransform { tag, version }),
            }
        } else if is_hmtx {
            match version {
                0 => false,
                1 => true,
                _ => return Err(FontDecodeError::UnsupportedTransform { tag, version }),
            }
        } else {
            if version != 0 {
                return Err(FontDecodeError::UnsupportedTransform { tag, version });
            }
            false
        };
        let stream_length = if transformed {
            read_base128(&mut cursor)? as usize
        } else {
            orig_length
        };
        if &tag == b"loca" && transformed && stream_length != 0 {
            return Err(FontDecodeError::Malformed(
                "transformed WOFF2 loca table has non-zero length",
            ));
        }
        if orig_length > MAX_DECODED_FONT_BYTES || stream_length > MAX_DECODED_FONT_BYTES {
            return Err(FontDecodeError::Oversized);
        }
        total_stream_size = total_stream_size
            .checked_add(stream_length)
            .ok_or(FontDecodeError::Oversized)?;
        if total_stream_size > MAX_DECODED_FONT_BYTES {
            return Err(FontDecodeError::Oversized);
        }
        entries.push(Woff2Entry {
            tag,
            stream_length,
            transformed,
        });
    }
    if entries.iter().any(|e| e.tag == *b"loca" && e.transformed)
        && !entries.iter().any(|e| e.tag == *b"glyf" && e.transformed)
    {
        return Err(FontDecodeError::Malformed(
            "transformed WOFF2 loca table without transformed glyf table",
        ));
    }
    if entries.iter().any(|e| e.tag == *b"glyf" && e.transformed)
        && !entries.iter().any(|e| e.tag == *b"loca" && e.transformed)
    {
        return Err(FontDecodeError::Malformed(
            "transformed WOFF2 glyf table without transformed loca table",
        ));
    }

    let compressed_start = cursor.position();
    let compressed_end = compressed_start
        .checked_add(total_compressed_size)
        .ok_or(FontDecodeError::InvalidHeader)?;
    if compressed_end > bytes.len() {
        return Err(FontDecodeError::Truncated);
    }
    let decompressed =
        decompress_brotli(&bytes[compressed_start..compressed_end], total_stream_size)?;

    let mut seen: Vec<[u8; 4]> = Vec::with_capacity(entries.len());
    for entry in &entries {
        if seen.contains(&entry.tag) {
            return Err(FontDecodeError::Malformed("duplicate WOFF2 table tag"));
        }
        seen.push(entry.tag);
    }

    let mut raw_tables: Vec<([u8; 4], &[u8], bool)> = Vec::with_capacity(entries.len());
    let mut offset = 0usize;
    for entry in &entries {
        let end = offset
            .checked_add(entry.stream_length)
            .ok_or(FontDecodeError::InvalidHeader)?;
        let slice = decompressed
            .get(offset..end)
            .ok_or(FontDecodeError::Truncated)?;
        raw_tables.push((entry.tag, slice, entry.transformed));
        offset = end;
    }
    if offset != decompressed.len() {
        return Err(FontDecodeError::Malformed(
            "WOFF2 decompressed data length does not match the table directory",
        ));
    }

    let glyph_info = raw_tables
        .iter()
        .find(|(tag, _, transformed)| *tag == *b"glyf" && *transformed)
        .map(|(_, data, _)| reconstruct_glyf(data))
        .transpose()?;

    let mut output_tables: Vec<([u8; 4], Vec<u8>)> = Vec::with_capacity(entries.len());
    let mut transformed_hmtx: Option<&[u8]> = None;
    for (entry, (_, data, transformed)) in entries.iter().zip(raw_tables.iter()) {
        match entry.tag {
            tag if tag == *b"glyf" && *transformed => {
                let info = glyph_info
                    .as_ref()
                    .ok_or(FontDecodeError::Malformed("missing reconstructed glyf"))?;
                output_tables.push((tag, info.glyf.clone()));
            }
            tag if tag == *b"loca" && *transformed => {
                let info = glyph_info
                    .as_ref()
                    .ok_or(FontDecodeError::Malformed("missing reconstructed loca"))?;
                output_tables.push((tag, info.loca.clone()));
            }
            tag if tag == *b"hmtx" && *transformed => {
                transformed_hmtx = Some(data);
            }
            _ if *transformed => {
                return Err(FontDecodeError::Malformed(
                    "unexpected transformed WOFF2 table",
                ));
            }
            tag => {
                if data.len() > MAX_DECODED_FONT_BYTES {
                    return Err(FontDecodeError::Oversized);
                }
                output_tables.push((tag, data.to_vec()));
            }
        }
    }
    if let Some(data) = transformed_hmtx {
        let reconstructed = reconstruct_hmtx(data, &output_tables, glyph_info.as_ref())?;
        output_tables.push((*b"hmtx", reconstructed));
    }
    build_sfnt(flavor_bytes, output_tables)
}

fn decompress_brotli(data: &[u8], expected: usize) -> Result<Vec<u8>, FontDecodeError> {
    use std::io::Read;
    if expected > MAX_DECODED_FONT_BYTES {
        return Err(FontDecodeError::Oversized);
    }
    let mut decoder = brotli::Decompressor::new(data, 4096);
    let mut out = Vec::with_capacity(expected);
    let mut limited = (&mut decoder).take((expected as u64).saturating_add(1));
    if limited.read_to_end(&mut out).is_err() {
        return Err(FontDecodeError::DecompressionFailed);
    }
    if out.len() != expected {
        return Err(FontDecodeError::DecompressionFailed);
    }
    Ok(out)
}

/// Reconstruct the glyf and loca tables (and per-glyph xMin for
/// the optional transformed hmtx table) from a WOFF2
/// transformed glyf payload.
#[derive(Debug)]
struct ReconstructedGlyf {
    glyf: Vec<u8>,
    loca: Vec<u8>,
    x_mins: Vec<i16>,
    num_glyphs: usize,
}

fn reconstruct_glyf(data: &[u8]) -> Result<ReconstructedGlyf, FontDecodeError> {
    const GLYF_HEADER_LEN: usize = 36;
    if data.len() < GLYF_HEADER_LEN {
        return Err(FontDecodeError::Truncated);
    }
    let mut header = Cursor::new(data);
    let version = header.read_u16()?;
    if version != 0 {
        return Err(FontDecodeError::Malformed(
            "unsupported WOFF2 glyf transform version",
        ));
    }
    let option_flags = header.read_u16()?;
    if option_flags & !0x0001 != 0 {
        return Err(FontDecodeError::Malformed(
            "reserved WOFF2 glyf option flags set",
        ));
    }
    let num_glyphs = header.read_u16()? as usize;
    let index_format = header.read_u16()?;
    if index_format > 1 {
        return Err(FontDecodeError::Malformed(
            "invalid WOFF2 glyf index format",
        ));
    }
    let n_contour_size = header.read_u32()? as usize;
    let n_points_size = header.read_u32()? as usize;
    let flag_size = header.read_u32()? as usize;
    let glyph_size = header.read_u32()? as usize;
    let composite_size = header.read_u32()? as usize;
    let bbox_size = header.read_u32()? as usize;
    let instruction_size = header.read_u32()? as usize;

    if n_contour_size != num_glyphs * 2 {
        return Err(FontDecodeError::Malformed(
            "WOFF2 glyf nContour stream has wrong length",
        ));
    }

    let mut pos = GLYF_HEADER_LEN;
    let mut take_stream = |size: usize| -> Result<&[u8], FontDecodeError> {
        let end = pos.checked_add(size).ok_or(FontDecodeError::Malformed(
            "WOFF2 glyf stream size overflow",
        ))?;
        let slice = data.get(pos..end).ok_or(FontDecodeError::Truncated)?;
        pos = end;
        Ok(slice)
    };
    let n_contour_data = take_stream(n_contour_size)?;
    let n_points_data = take_stream(n_points_size)?;
    let flag_data = take_stream(flag_size)?;
    let glyph_data = take_stream(glyph_size)?;
    let composite_data = take_stream(composite_size)?;
    let bbox_data_all = take_stream(bbox_size)?;
    let instruction_data = take_stream(instruction_size)?;
    let overlap_bitmap = if option_flags & 0x0001 != 0 {
        let size = (num_glyphs + 7) >> 3;
        let end = pos.checked_add(size).ok_or(FontDecodeError::Malformed(
            "WOFF2 overlap bitmap size overflow",
        ))?;
        let slice = data.get(pos..end).ok_or(FontDecodeError::Truncated)?;
        pos = end;
        Some(slice)
    } else {
        None
    };
    if pos != data.len() {
        return Err(FontDecodeError::Malformed(
            "transformed WOFF2 glyf table has unexpected trailing data",
        ));
    }

    let bbox_bitmap_size = ((num_glyphs + 31) >> 5) << 2;
    let (bbox_bitmap, bbox_stream_data) = bbox_data_all
        .split_at_checked(bbox_bitmap_size)
        .ok_or(FontDecodeError::Truncated)?;

    let mut n_contours = SliceStream::new(n_contour_data);
    let mut n_points = SliceStream::new(n_points_data);
    let mut flags = SliceStream::new(flag_data);
    let mut glyphs = SliceStream::new(glyph_data);
    let mut composites = SliceStream::new(composite_data);
    let mut bboxes = SliceStream::new(bbox_stream_data);
    let mut instructions = SliceStream::new(instruction_data);

    let mut glyf = Vec::new();
    let mut loca_offsets: Vec<u32> = Vec::with_capacity(num_glyphs + 1);
    let mut x_mins: Vec<i16> = Vec::with_capacity(num_glyphs);
    loca_offsets.push(0);

    for glyph_index in 0..num_glyphs {
        let contours = n_contours.read_i16()?;
        let has_explicit_bbox = bbox_bitmap_has(bbox_bitmap, glyph_index);
        if contours == 0 {
            if has_explicit_bbox {
                return Err(FontDecodeError::Malformed(
                    "WOFF2 empty glyph has an explicit bounding box",
                ));
            }
            if glyf.len() > MAX_DECODED_FONT_BYTES {
                return Err(FontDecodeError::Oversized);
            }
            loca_offsets.push(glyf.len() as u32);
            x_mins.push(0);
            continue;
        }
        if contours < -1 {
            return Err(FontDecodeError::Malformed(
                "invalid WOFF2 glyph contour count",
            ));
        }
        if contours == -1 && !has_explicit_bbox {
            return Err(FontDecodeError::Malformed(
                "WOFF2 composite glyph has no bounding box",
            ));
        }
        if glyf.len() > MAX_DECODED_FONT_BYTES {
            return Err(FontDecodeError::Oversized);
        }
        push_i16(&mut glyf, contours);
        let bbox = if has_explicit_bbox {
            read_bbox(&mut bboxes)?
        } else {
            [0i16; 4]
        };
        if contours == -1 {
            for value in bbox {
                push_i16(&mut glyf, value);
            }
            reconstruct_composite(&mut composites, &mut glyphs, &mut instructions, &mut glyf)?;
            x_mins.push(bbox[0]);
        } else {
            let (end_points, points) = reconstruct_simple_points(
                contours as usize,
                &mut n_points,
                &mut flags,
                &mut glyphs,
            )?;
            let bbox = if has_explicit_bbox {
                bbox
            } else {
                inferred_bbox(&points)?
            };
            for value in bbox {
                push_i16(&mut glyf, value);
            }
            for end_point in &end_points {
                push_u16(&mut glyf, *end_point);
            }
            let instruction_length = glyphs.read_255_u16()? as usize;
            let instruction_bytes = instructions.read_slice(instruction_length)?;
            push_u16(&mut glyf, instruction_length as u16);
            glyf.extend_from_slice(instruction_bytes);
            let overlap = overlap_bitmap.is_some_and(|bitmap| bbox_bitmap_has(bitmap, glyph_index));
            encode_simple_coordinates(&mut glyf, &points, overlap)?;
            x_mins.push(bbox[0]);
        }
        if glyf.len() > MAX_DECODED_FONT_BYTES {
            return Err(FontDecodeError::Oversized);
        }
        while glyf.len() % 4 != 0 {
            glyf.push(0);
        }
        loca_offsets.push(u32::try_from(glyf.len()).map_err(|_| FontDecodeError::Oversized)?);
    }

    if !n_contours.is_empty()
        || !n_points.is_empty()
        || !flags.is_empty()
        || !glyphs.is_empty()
        || !composites.is_empty()
        || !bboxes.is_empty()
        || !instructions.is_empty()
    {
        return Err(FontDecodeError::Malformed(
            "transformed WOFF2 glyf streams have trailing bytes",
        ));
    }

    let mut loca = Vec::with_capacity(loca_offsets.len() * if index_format == 0 { 2 } else { 4 });
    if index_format == 0 {
        for offset in &loca_offsets {
            if offset % 2 != 0 || *offset >= 0x20000 {
                return Err(FontDecodeError::Malformed(
                    "WOFF2 loca offset does not fit short format",
                ));
            }
            push_u16(&mut loca, (*offset / 2) as u16);
        }
    } else {
        for offset in &loca_offsets {
            push_u32(&mut loca, *offset);
        }
    }
    Ok(ReconstructedGlyf {
        glyf,
        loca,
        x_mins,
        num_glyphs,
    })
}

fn read_bbox(stream: &mut SliceStream<'_>) -> Result<[i16; 4], FontDecodeError> {
    Ok([
        stream.read_i16()?,
        stream.read_i16()?,
        stream.read_i16()?,
        stream.read_i16()?,
    ])
}

fn bbox_bitmap_has(bitmap: &[u8], index: usize) -> bool {
    bitmap
        .get(index >> 3)
        .is_some_and(|byte| byte & (0x80 >> (index & 7)) != 0)
}

type GlyphPoint = (i32, i32, bool);

fn inferred_bbox(points: &[GlyphPoint]) -> Result<[i16; 4], FontDecodeError> {
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    for (x, y, _) in points {
        min_x = min_x.min(*x);
        min_y = min_y.min(*y);
        max_x = max_x.max(*x);
        max_y = max_y.max(*y);
    }
    let to_i16 = |value: i32| {
        i16::try_from(value).map_err(|_| FontDecodeError::Malformed("glyph coordinate overflow"))
    };
    Ok([
        to_i16(min_x)?,
        to_i16(min_y)?,
        to_i16(max_x)?,
        to_i16(max_y)?,
    ])
}

/// Decode one simple glyph's contours, flags and point
/// coordinates. Returns `endPtsOfContours` and absolute
/// `(x, y, on_curve)` points.
fn reconstruct_simple_points(
    contours: usize,
    n_points: &mut SliceStream<'_>,
    flags: &mut SliceStream<'_>,
    glyphs: &mut SliceStream<'_>,
) -> Result<(Vec<u16>, Vec<GlyphPoint>), FontDecodeError> {
    if contours == 0 || contours > 0x7FFF {
        return Err(FontDecodeError::Malformed(
            "invalid WOFF2 simple glyph contour count",
        ));
    }
    let mut end_points = Vec::with_capacity(contours.min(256));
    let mut end_point: i64 = -1;
    for _ in 0..contours {
        let count = n_points.read_255_u16()?;
        if count == 0 {
            return Err(FontDecodeError::Malformed("WOFF2 contour has zero points"));
        }
        end_point += i64::from(count);
        if end_point > i64::from(u16::MAX) {
            return Err(FontDecodeError::Malformed(
                "WOFF2 glyph has too many points",
            ));
        }
        end_points.push(end_point as u16);
    }
    let total_points = usize::try_from(end_point + 1)
        .map_err(|_| FontDecodeError::Malformed("WOFF2 glyph point count overflow"))?;
    if total_points > flags.remaining() {
        return Err(FontDecodeError::Truncated);
    }
    let flag_bytes = flags.read_slice(total_points)?;
    let mut points = Vec::with_capacity(total_points);
    let mut x = 0i32;
    let mut y = 0i32;
    for raw_flag in flag_bytes {
        let on_curve = raw_flag & 0x80 == 0;
        let flag = raw_flag & 0x7F;
        let byte_count = if flag < 84 {
            1
        } else if flag < 120 {
            2
        } else if flag < 124 {
            3
        } else {
            4
        };
        if glyphs.remaining() < byte_count {
            return Err(FontDecodeError::Truncated);
        }
        let mut read = [0u8; 4];
        for slot in read.iter_mut().take(byte_count) {
            *slot = glyphs.read_u8()?;
        }
        let signed = |sign_flag: u8, magnitude: i32| {
            if sign_flag & 1 != 0 {
                magnitude
            } else {
                -magnitude
            }
        };
        let (dx, dy) = if flag < 10 {
            (
                0,
                signed(flag, (i32::from(flag & 14) << 7) + i32::from(read[0])),
            )
        } else if flag < 20 {
            (
                signed(
                    flag,
                    (i32::from((flag - 10) & 14) << 7) + i32::from(read[0]),
                ),
                0,
            )
        } else if flag < 84 {
            let b0 = flag - 20;
            let b1 = read[0];
            (
                signed(flag, 1 + i32::from(b0 & 0x30) + i32::from(b1 >> 4)),
                signed(
                    flag >> 1,
                    1 + (i32::from(b0 & 0x0C) << 2) + i32::from(b1 & 0x0F),
                ),
            )
        } else if flag < 120 {
            let b0 = flag - 84;
            (
                signed(flag, 1 + (i32::from(b0 / 12) << 8) + i32::from(read[0])),
                signed(
                    flag >> 1,
                    1 + (i32::from((b0 % 12) >> 2) << 8) + i32::from(read[1]),
                ),
            )
        } else if flag < 124 {
            let b2 = read[1];
            (
                signed(flag, (i32::from(read[0]) << 4) + i32::from(b2 >> 4)),
                signed(flag >> 1, (i32::from(b2 & 0x0F) << 8) + i32::from(read[2])),
            )
        } else {
            (
                signed(flag, (i32::from(read[0]) << 8) + i32::from(read[1])),
                signed(flag >> 1, (i32::from(read[2]) << 8) + i32::from(read[3])),
            )
        };
        x = x
            .checked_add(dx)
            .ok_or(FontDecodeError::Malformed("glyph coordinate overflow"))?;
        y = y
            .checked_add(dy)
            .ok_or(FontDecodeError::Malformed("glyph coordinate overflow"))?;
        points.push((x, y, on_curve));
    }
    Ok((end_points, points))
}

fn encode_simple_coordinates(
    out: &mut Vec<u8>,
    points: &[GlyphPoint],
    overlap: bool,
) -> Result<(), FontDecodeError> {
    let mut point_flags: Vec<u8> = Vec::with_capacity(points.len());
    let mut x_bytes: Vec<u8> = Vec::new();
    let mut y_bytes: Vec<u8> = Vec::new();
    let mut previous_x = 0i32;
    let mut previous_y = 0i32;
    for (index, (x, y, on_curve)) in points.iter().enumerate() {
        let mut flag = if *on_curve { 0x01 } else { 0x00 };
        if index == 0 && overlap {
            flag |= 0x40;
        }
        let dx = *x - previous_x;
        let dy = *y - previous_y;
        previous_x = *x;
        previous_y = *y;
        encode_coordinate_delta(dx, 0x02, 0x10, &mut flag, &mut x_bytes)?;
        encode_coordinate_delta(dy, 0x04, 0x20, &mut flag, &mut y_bytes)?;
        point_flags.push(flag);
    }
    out.extend_from_slice(&point_flags);
    out.extend_from_slice(&x_bytes);
    out.extend_from_slice(&y_bytes);
    Ok(())
}

fn encode_coordinate_delta(
    delta: i32,
    short_bit: u8,
    positive_bit: u8,
    flag: &mut u8,
    out: &mut Vec<u8>,
) -> Result<(), FontDecodeError> {
    if delta == 0 {
        *flag |= positive_bit;
    } else if delta.abs() <= 255 {
        *flag |= short_bit;
        if delta > 0 {
            *flag |= positive_bit;
        }
        out.push(delta.unsigned_abs() as u8);
    } else {
        // A two-byte delta is a signed 16-bit value; the
        // same/positive bit must stay clear when the short
        // bit is clear.
        let value = i16::try_from(delta)
            .map_err(|_| FontDecodeError::Malformed("glyph coordinate delta overflow"))?;
        out.extend_from_slice(&value.to_be_bytes());
    }
    Ok(())
}

fn reconstruct_composite(
    composites: &mut SliceStream<'_>,
    glyphs: &mut SliceStream<'_>,
    instructions: &mut SliceStream<'_>,
    out: &mut Vec<u8>,
) -> Result<(), FontDecodeError> {
    let mut have_instructions = false;
    loop {
        let start = composites.position();
        let flags = composites.read_u16()?;
        let _glyph_index = composites.read_u16()?;
        let args_size = if flags & 0x0001 != 0 { 4 } else { 2 };
        composites.skip(args_size)?;
        let transform_size = if flags & 0x0008 != 0 {
            2
        } else if flags & 0x0040 != 0 {
            4
        } else if flags & 0x0080 != 0 {
            8
        } else {
            0
        };
        composites.skip(transform_size)?;
        have_instructions |= flags & 0x0100 != 0;
        let end = composites.position();
        out.extend_from_slice(composites.slice(start, end)?);
        if flags & 0x0020 == 0 {
            break;
        }
    }
    if have_instructions {
        let instruction_length = glyphs.read_255_u16()? as usize;
        let bytes = instructions.read_slice(instruction_length)?;
        push_u16(
            out,
            u16::try_from(instruction_length)
                .map_err(|_| FontDecodeError::Malformed("glyph instruction length overflow"))?,
        );
        out.extend_from_slice(bytes);
    }
    Ok(())
}

fn reconstruct_hmtx(
    data: &[u8],
    tables: &[([u8; 4], Vec<u8>)],
    glyph_info: Option<&ReconstructedGlyf>,
) -> Result<Vec<u8>, FontDecodeError> {
    let find_table = |tag: &[u8; 4]| {
        tables
            .iter()
            .find(|(found, _)| found == tag)
            .map(|(_, bytes)| bytes.as_slice())
    };
    let maxp =
        find_table(b"maxp").ok_or(FontDecodeError::Malformed("transformed hmtx requires maxp"))?;
    let hhea =
        find_table(b"hhea").ok_or(FontDecodeError::Malformed("transformed hmtx requires hhea"))?;
    if maxp.len() < 6 || hhea.len() < 36 {
        return Err(FontDecodeError::Malformed(
            "maxp or hhea table too short for hmtx transform",
        ));
    }
    let num_glyphs = usize::from(u16::from_be_bytes([maxp[4], maxp[5]]));
    let number_of_h_metrics = usize::from(u16::from_be_bytes([hhea[34], hhea[35]]));
    if number_of_h_metrics == 0 || number_of_h_metrics > num_glyphs {
        return Err(FontDecodeError::Malformed(
            "hhea numberOfHMetrics out of range",
        ));
    }

    let x_mins: Vec<i16> = if let Some(info) = glyph_info {
        if info.num_glyphs != num_glyphs {
            return Err(FontDecodeError::Malformed(
                "glyf glyph count does not match maxp",
            ));
        }
        info.x_mins.clone()
    } else {
        let glyf = find_table(b"glyf")
            .ok_or(FontDecodeError::Malformed("transformed hmtx requires glyf"))?;
        let loca = find_table(b"loca")
            .ok_or(FontDecodeError::Malformed("transformed hmtx requires loca"))?;
        let head = find_table(b"head")
            .ok_or(FontDecodeError::Malformed("transformed hmtx requires head"))?;
        if head.len() < 54 {
            return Err(FontDecodeError::Malformed("head table too short"));
        }
        let index_format = u16::from_be_bytes([head[50], head[51]]);
        let entry_size = if index_format == 0 {
            2
        } else if index_format == 1 {
            4
        } else {
            return Err(FontDecodeError::Malformed(
                "invalid loca index format for hmtx transform",
            ));
        };
        if loca.len() < (num_glyphs + 1) * entry_size {
            return Err(FontDecodeError::Malformed(
                "loca table too short for hmtx transform",
            ));
        }
        let mut offsets = Vec::with_capacity(num_glyphs + 1);
        for index in 0..=num_glyphs {
            let offset = if index_format == 0 {
                usize::from(u16::from_be_bytes([loca[index * 2], loca[index * 2 + 1]])) * 2
            } else {
                usize::try_from(u32::from_be_bytes([
                    loca[index * 4],
                    loca[index * 4 + 1],
                    loca[index * 4 + 2],
                    loca[index * 4 + 3],
                ]))
                .map_err(|_| FontDecodeError::Malformed("glyf loca offset overflow"))?
            };
            offsets.push(offset);
        }
        let mut out = Vec::with_capacity(num_glyphs);
        for index in 0..num_glyphs {
            let start = offsets[index];
            let end = offsets[index + 1];
            if start > end || end > glyf.len() {
                return Err(FontDecodeError::Malformed("glyf loca offsets are invalid"));
            }
            if start == end {
                out.push(0);
            } else {
                if start + 4 > glyf.len() {
                    return Err(FontDecodeError::Malformed("glyph header is truncated"));
                }
                out.push(i16::from_be_bytes([glyf[start + 2], glyf[start + 3]]));
            }
        }
        out
    };

    let mut cursor = Cursor::new(data);
    let flags = cursor.read_u8()?;
    if flags & 0xFC != 0 {
        return Err(FontDecodeError::Malformed(
            "transformed hmtx flags have reserved bits set",
        ));
    }
    let has_lsb_array = flags & 1 == 0;
    let has_left_side_bearing_array = flags & 2 == 0;
    if has_lsb_array && has_left_side_bearing_array {
        return Err(FontDecodeError::Malformed(
            "transformed hmtx flags present both side-bearing arrays",
        ));
    }
    let mut advances = Vec::with_capacity(number_of_h_metrics);
    for _ in 0..number_of_h_metrics {
        advances.push(cursor.read_u16()?);
    }
    let lsb: Vec<i16> = if has_lsb_array {
        let mut values = Vec::with_capacity(number_of_h_metrics);
        for _ in 0..number_of_h_metrics {
            values.push(cursor.read_i16()?);
        }
        values
    } else {
        (0..number_of_h_metrics)
            .map(|index| x_mins.get(index).copied().unwrap_or(0))
            .collect()
    };
    let side_bearings_count = num_glyphs - number_of_h_metrics;
    let side_bearings: Vec<i16> = if has_left_side_bearing_array {
        let mut values = Vec::with_capacity(side_bearings_count);
        for _ in 0..side_bearings_count {
            values.push(cursor.read_i16()?);
        }
        values
    } else {
        (number_of_h_metrics..num_glyphs)
            .map(|index| x_mins.get(index).copied().unwrap_or(0))
            .collect()
    };
    if cursor.remaining() != 0 {
        return Err(FontDecodeError::Malformed(
            "transformed hmtx table has trailing bytes",
        ));
    }
    let mut out = Vec::with_capacity(number_of_h_metrics * 4 + side_bearings_count * 2);
    for index in 0..number_of_h_metrics {
        push_u16(&mut out, advances[index]);
        push_i16(&mut out, lsb[index]);
    }
    for value in side_bearings {
        push_i16(&mut out, value);
    }
    Ok(out)
}

fn build_sfnt(
    flavor: [u8; 4],
    mut tables: Vec<([u8; 4], Vec<u8>)>,
) -> Result<Vec<u8>, FontDecodeError> {
    if tables.is_empty() || tables.len() > u16::MAX as usize {
        return Err(FontDecodeError::InvalidHeader);
    }
    tables.sort_by_key(|(tag, _)| *tag);
    for pair in tables.windows(2) {
        if pair[0].0 == pair[1].0 {
            return Err(FontDecodeError::Malformed("duplicate sfnt table tag"));
        }
    }
    let num_tables = tables.len();
    let header_len = 12usize
        .checked_add(
            num_tables
                .checked_mul(16)
                .ok_or(FontDecodeError::Oversized)?,
        )
        .ok_or(FontDecodeError::Oversized)?;
    let mut offset = header_len;
    let mut offsets = Vec::with_capacity(num_tables);
    for (_, data) in &tables {
        offsets.push(offset);
        let padded = (data.len() + 3) & !3;
        offset = offset
            .checked_add(padded)
            .ok_or(FontDecodeError::Oversized)?;
        if offset > MAX_DECODED_FONT_BYTES {
            return Err(FontDecodeError::Oversized);
        }
    }
    let total_len = offset;
    let mut output = vec![0u8; total_len];
    output[0..4].copy_from_slice(&flavor);
    let num_tables_u16 = num_tables as u16;
    let mut search_range = 1u16;
    let mut entry_selector = 0u16;
    while search_range.saturating_mul(2) <= num_tables_u16 {
        search_range = search_range.saturating_mul(2);
        entry_selector += 1;
    }
    let search_range = u32::from(search_range) * 16;
    let range_shift = u32::from(num_tables_u16) * 16 - search_range;
    if search_range > u32::from(u16::MAX) || range_shift > u32::from(u16::MAX) {
        return Err(FontDecodeError::InvalidHeader);
    }
    let search_range = search_range as u16;
    let range_shift = range_shift as u16;
    output[4..6].copy_from_slice(&num_tables_u16.to_be_bytes());
    output[6..8].copy_from_slice(&search_range.to_be_bytes());
    output[8..10].copy_from_slice(&entry_selector.to_be_bytes());
    output[10..12].copy_from_slice(&range_shift.to_be_bytes());

    let mut head_offset: Option<usize> = None;
    for (index, (tag, mut data)) in tables.into_iter().enumerate() {
        let table_offset = offsets[index];
        let length = data.len();
        let checksum = if &tag == b"head" {
            if length < 12 {
                return Err(FontDecodeError::Malformed("head table too short"));
            }
            let mut zeroed = data.clone();
            zeroed[8..12].fill(0);
            data = zeroed;
            head_offset = Some(table_offset);
            table_checksum(&data)
        } else {
            table_checksum(&data)
        };
        let record = 12 + index * 16;
        output[record..record + 4].copy_from_slice(&tag);
        output[record + 4..record + 8].copy_from_slice(&checksum.to_be_bytes());
        output[record + 8..record + 12].copy_from_slice(&(table_offset as u32).to_be_bytes());
        output[record + 12..record + 16].copy_from_slice(&(length as u32).to_be_bytes());
        output[table_offset..table_offset + length].copy_from_slice(&data);
    }
    if let Some(head_offset) = head_offset {
        let checksum = table_checksum(&output);
        let adjustment = 0xB1B0_AFBAu32.wrapping_sub(checksum);
        output[head_offset + 8..head_offset + 12].copy_from_slice(&adjustment.to_be_bytes());
    }
    Ok(output)
}

fn table_checksum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    for chunk in data.chunks(4) {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum = sum.wrapping_add(u32::from_be_bytes(word));
    }
    sum
}

fn read_base128(cursor: &mut Cursor<'_>) -> Result<u32, FontDecodeError> {
    let mut accum: u32 = 0;
    for index in 0..5 {
        let byte = cursor.read_u8()?;
        if index == 0 && byte == 0x80 {
            return Err(FontDecodeError::InvalidHeader);
        }
        if accum & 0xFE00_0000 != 0 {
            return Err(FontDecodeError::InvalidHeader);
        }
        accum = (accum << 7) | u32::from(byte & 0x7F);
        if byte & 0x80 == 0 {
            return Ok(accum);
        }
    }
    Err(FontDecodeError::InvalidHeader)
}

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn push_i16(out: &mut Vec<u8>, value: i16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn position(&self) -> usize {
        self.pos
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], FontDecodeError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(FontDecodeError::Truncated)?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or(FontDecodeError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    fn skip(&mut self, len: usize) -> Result<(), FontDecodeError> {
        self.read_bytes(len).map(|_| ())
    }

    fn read_u8(&mut self) -> Result<u8, FontDecodeError> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16, FontDecodeError> {
        let bytes = self.read_bytes(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn read_i16(&mut self) -> Result<i16, FontDecodeError> {
        let bytes = self.read_bytes(2)?;
        Ok(i16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, FontDecodeError> {
        let bytes = self.read_bytes(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }
}

struct SliceStream<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> SliceStream<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn position(&self) -> usize {
        self.pos
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn is_empty(&self) -> bool {
        self.pos >= self.data.len()
    }

    fn read_u8(&mut self) -> Result<u8, FontDecodeError> {
        let byte = *self.data.get(self.pos).ok_or(FontDecodeError::Truncated)?;
        self.pos += 1;
        Ok(byte)
    }

    fn read_u16(&mut self) -> Result<u16, FontDecodeError> {
        let bytes = self.read_slice(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn read_i16(&mut self) -> Result<i16, FontDecodeError> {
        let bytes = self.read_slice(2)?;
        Ok(i16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn read_255_u16(&mut self) -> Result<u16, FontDecodeError> {
        let code = self.read_u8()?;
        match code {
            253 => {
                let high = u16::from(self.read_u8()?);
                let low = u16::from(self.read_u8()?);
                Ok((high << 8) | low)
            }
            254 => Ok(u16::from(self.read_u8()?) + 506),
            255 => Ok(u16::from(self.read_u8()?) + 253),
            value => Ok(u16::from(value)),
        }
    }

    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], FontDecodeError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(FontDecodeError::Truncated)?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or(FontDecodeError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    fn skip(&mut self, len: usize) -> Result<(), FontDecodeError> {
        self.read_slice(len).map(|_| ())
    }

    fn slice(&self, start: usize, end: usize) -> Result<&'a [u8], FontDecodeError> {
        self.data.get(start..end).ok_or(FontDecodeError::Truncated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERIF_TTF: &[u8] = include_bytes!("../assets/fonts/NotoSerif.ttf");
    const SERIF_BOLD_TTF: &[u8] = include_bytes!("../assets/fonts/NotoSerif-Bold.ttf");
    const SERIF_WOFF: &[u8] = include_bytes!("../tests/fixtures/fonts/noto-serif.woff");
    const SERIF_WOFF2: &[u8] = include_bytes!("../tests/fixtures/fonts/noto-serif.woff2");
    const SERIF_WOFF2_NULL: &[u8] = include_bytes!("../tests/fixtures/fonts/noto-serif-null.woff2");
    const SERIF_BOLD_WOFF2: &[u8] = include_bytes!("../tests/fixtures/fonts/noto-serif-bold.woff2");

    fn shaped(bytes: &[u8]) -> Vec<crate::text::ShapedGlyph> {
        crate::text::shape("Hamburgefonstiv é É α ж", &[bytes], 0)
    }

    #[test]
    fn woff_woff2_decode_to_the_same_shaping_as_sfnt() {
        let expected = shaped(SERIF_TTF);
        assert!(!expected.is_empty());
        for (name, container) in [
            ("woff", SERIF_WOFF),
            ("woff2", SERIF_WOFF2),
            ("woff2-null", SERIF_WOFF2_NULL),
        ] {
            let decoded =
                decode_font_bytes(container).unwrap_or_else(|err| panic!("{name} decodes: {err}"));
            assert_eq!(shaped(decoded.as_ref()), expected, "{name} shaping");
            assert!(crate::fonts::is_valid_font_bytes(container), "{name}");
        }
        let bold_expected = shaped(SERIF_BOLD_TTF);
        let bold = decode_font_bytes(SERIF_BOLD_WOFF2).expect("bold woff2 decodes");
        assert_eq!(shaped(bold.as_ref()), bold_expected, "bold woff2 shaping");
    }

    #[test]
    fn refusals_are_named_for_bad_inputs() {
        assert_eq!(
            decode_font_bytes(b"not a font"),
            Err(FontDecodeError::UnsupportedFormat)
        );
        assert_eq!(
            decode_font_bytes(b"\x00\x01\x00\x00"),
            Err(FontDecodeError::InvalidSfnt)
        );
        assert_eq!(decode_font_bytes(b"wOFF"), Err(FontDecodeError::Truncated));
        assert_eq!(decode_font_bytes(b"wOF2"), Err(FontDecodeError::Truncated));
        assert_eq!(
            decode_font_bytes(b"ttcf\x00\x01\x00\x00"),
            Err(FontDecodeError::UnsupportedCollection)
        );
    }

    #[test]
    fn malformed_woff_containers_refuse() {
        // An oversized original length is refused before any
        // decompression allocation.
        let mut oversized = vec![0u8; 64];
        oversized[0..4].copy_from_slice(b"wOFF");
        oversized[4..8].copy_from_slice(&[0, 1, 0, 0]);
        oversized[8..12].copy_from_slice(&64u32.to_be_bytes());
        oversized[12..14].copy_from_slice(&1u16.to_be_bytes());
        oversized[16..20].copy_from_slice(&12u32.to_be_bytes());
        oversized[44..48].copy_from_slice(b"cmap");
        oversized[48..52].copy_from_slice(&64u32.to_be_bytes());
        oversized[52..56].copy_from_slice(&1u32.to_be_bytes());
        oversized[56..60].copy_from_slice(&((MAX_DECODED_FONT_BYTES as u32) + 1).to_be_bytes());
        assert_eq!(
            decode_font_bytes(&oversized),
            Err(FontDecodeError::Oversized)
        );

        // A corrupted zlib table cannot decompress.
        let mut corrupted = SERIF_WOFF.to_vec();
        let num_tables = usize::from(u16::from_be_bytes([corrupted[12], corrupted[13]]));
        let mut mutated = false;
        for index in 0..num_tables {
            let rec = WOFF_HEADER_LEN + index * WOFF_TABLE_RECORD_LEN;
            let offset =
                u32::from_be_bytes(corrupted[rec + 4..rec + 8].try_into().unwrap()) as usize;
            let comp =
                u32::from_be_bytes(corrupted[rec + 8..rec + 12].try_into().unwrap()) as usize;
            let orig =
                u32::from_be_bytes(corrupted[rec + 12..rec + 16].try_into().unwrap()) as usize;
            if comp < orig && offset + comp <= corrupted.len() {
                corrupted[offset + 1] ^= 0xFF;
                mutated = true;
                break;
            }
        }
        assert!(mutated, "fixture has a compressed table");
        assert_eq!(
            decode_font_bytes(&corrupted),
            Err(FontDecodeError::DecompressionFailed)
        );

        // A truncated table region refuses.
        let mut truncated = SERIF_WOFF.to_vec();
        let rec = WOFF_HEADER_LEN;
        let past_end = truncated.len() as u32 - 1;
        truncated[rec + 4..rec + 8].copy_from_slice(&past_end.to_be_bytes());
        truncated[rec + 8..rec + 12].copy_from_slice(&2u32.to_be_bytes());
        assert_eq!(
            decode_font_bytes(&truncated),
            Err(FontDecodeError::Truncated)
        );
    }

    fn base128_bytes(mut value: u32) -> Vec<u8> {
        let mut bytes = vec![(value & 0x7F) as u8];
        value >>= 7;
        while value > 0 {
            bytes.insert(0, ((value & 0x7F) as u8) | 0x80);
            value >>= 7;
        }
        bytes
    }

    #[test]
    fn malformed_woff2_directory_and_transforms_refuse() {
        // An unknown transform version is named with its tag.
        let mut unsupported = vec![0u8; 50];
        unsupported[0..4].copy_from_slice(b"wOF2");
        unsupported[4..8].copy_from_slice(&[0, 1, 0, 0]);
        unsupported[8..12].copy_from_slice(&50u32.to_be_bytes());
        unsupported[12..14].copy_from_slice(&1u16.to_be_bytes());
        unsupported[48] = 0x40; // known tag cmap, transform version 1
        unsupported[49] = 0; // origLength 0
        assert_eq!(
            decode_font_bytes(&unsupported),
            Err(FontDecodeError::UnsupportedTransform {
                tag: *b"cmap",
                version: 1
            })
        );

        // An oversized stream length is refused from the
        // directory before decompression.
        let mut length = base128_bytes((MAX_DECODED_FONT_BYTES as u32) + 1);
        let mut oversized = vec![0u8; 48];
        oversized[0..4].copy_from_slice(b"wOF2");
        oversized[4..8].copy_from_slice(&[0, 1, 0, 0]);
        oversized[12..14].copy_from_slice(&1u16.to_be_bytes());
        oversized.push(0); // known tag cmap, null transform
        oversized.append(&mut length);
        let total = oversized.len() as u32;
        oversized[8..12].copy_from_slice(&total.to_be_bytes());
        assert_eq!(
            decode_font_bytes(&oversized),
            Err(FontDecodeError::Oversized)
        );

        // A truncated Brotli payload refuses rather than
        // panicking.
        let mut truncated = SERIF_WOFF2.to_vec();
        let compressed_size = u32::from_be_bytes(truncated[20..24].try_into().unwrap()) as usize;
        let cut = truncated.len() - compressed_size / 2;
        truncated.truncate(cut);
        truncated[8..12].copy_from_slice(&(cut as u32).to_be_bytes());
        truncated[20..24].copy_from_slice(&((compressed_size / 2) as u32).to_be_bytes());
        assert_eq!(
            decode_font_bytes(&truncated),
            Err(FontDecodeError::DecompressionFailed)
        );

        // A bad glyf transform version refuses inside the
        // glyf reconstructor.
        let mut glyf = vec![0u8; 36];
        glyf[0..2].copy_from_slice(&1u16.to_be_bytes());
        assert!(matches!(
            reconstruct_glyf(&glyf),
            Err(FontDecodeError::Malformed(_))
        ));

        // A glyph stream claiming more contours than its
        // header is refused.
        let mut bad_header = vec![0u8; 36];
        bad_header[4..6].copy_from_slice(&1u16.to_be_bytes());
        bad_header[6..8].copy_from_slice(&0u16.to_be_bytes());
        bad_header[8..12].copy_from_slice(&2u32.to_be_bytes());
        assert_eq!(
            reconstruct_glyf(&bad_header).unwrap_err(),
            FontDecodeError::Truncated
        );
    }
}
