//! Content-Encoding handling (M3-62, ADR 0052): the client
//! advertises `Accept-Encoding` and transparently decodes
//! `gzip`/`deflate`/`br`/`zstd` response bodies through vetted
//! crates, with a decompressed-size limit on every path.
//!
//! Two shapes share the stage constructors here:
//!
//! - [`decode_all`] — buffered decode of a complete wire body
//!   (the `get`/`post`/`request` path), one whole stage at a
//!   time, each stage bounded by the same limit.
//! - [`build_streaming_decoder`] — a pull decoder fed chunk by
//!   chunk through [`SharedFeed`] (the `get_streaming` path).
//!   The feed answers `WouldBlock` while more wire bytes may
//!   still arrive; each vetted decoder propagates that error
//!   with its state intact, so the caller pulls the next wire
//!   chunk and retries. Colocated tests drive the bridge one
//!   byte at a time to prove resumability for every format.
//!
//! An encoding chain (`Content-Encoding: gzip, br` means gzip
//! was applied first, then br) decodes in reverse order. An
//! unknown token is an error, never a silent pass-through of
//! compressed bytes: the client only advertises what it can
//! decode, and a server sending something else has broken the
//! negotiation.

use std::io::{self, Cursor, Read};
use std::sync::{Arc, Mutex};

use spiral_core::{Error, Result};

/// The `Accept-Encoding` value every non-range request carries
/// (unless the caller supplied its own). Order is a preference
/// hint only; servers pick.
pub const ACCEPT_ENCODING_HEADER_VALUE: &str = "gzip, deflate, br, zstd";

/// Default cap on decompressed size, buffered and streamed
/// (M3-62): a zip bomb stops at this many output bytes instead
/// of filling memory. `0` disables the cap
/// ([`Client::set_max_decompressed_bytes`]).
pub const DEFAULT_MAX_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;

/// One `Content-Encoding` token, in wire order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentEncoding {
    /// `gzip` (and its `x-gzip` alias).
    Gzip,
    /// `deflate` — the zlib format (RFC 9110 §8.4.1.2).
    Deflate,
    /// `br` (Brotli).
    Brotli,
    /// `zstd`.
    Zstd,
    /// `identity` — no transformation.
    Identity,
}

impl ContentEncoding {
    /// Parse one token (already split on commas, trimmed and
    /// lowercased by the caller shape in
    /// [`parse_content_encoding_headers`]; direct calls are
    /// trimmed/lowercased here too). `None` for an unrecognised
    /// token.
    #[must_use]
    pub fn from_token(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "gzip" | "x-gzip" => Some(Self::Gzip),
            "deflate" => Some(Self::Deflate),
            "br" => Some(Self::Brotli),
            "zstd" => Some(Self::Zstd),
            "identity" => Some(Self::Identity),
            _ => None,
        }
    }

    /// Whether decoding this stage can change the bytes (every
    /// stage but `identity`).
    #[must_use]
    pub fn is_transform(self) -> bool {
        !matches!(self, Self::Identity)
    }
}

/// Parse every `content-encoding` header value (duplicates
/// combined, in wire order) into stages. An unrecognised token
/// is an error naming it — the caller must not hand compressed
/// bytes to a consumer expecting the decoded body.
///
/// # Errors
///
/// [`Error::Network`] on an unsupported token.
pub fn parse_content_encoding_headers(
    headers: &[(String, String)],
) -> Result<Vec<ContentEncoding>> {
    let mut stages = Vec::new();
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("content-encoding") {
            continue;
        }
        for token in value.split(',') {
            let token = token.trim();
            if token.is_empty() {
                continue;
            }
            match ContentEncoding::from_token(token) {
                Some(stage) => stages.push(stage),
                None => {
                    return Err(Error::Network(format!(
                        "unsupported Content-Encoding {token:?} (client advertises {ACCEPT_ENCODING_HEADER_VALUE})"
                    )));
                }
            }
        }
    }
    Ok(stages)
}

/// Whether any stage transforms the body.
#[must_use]
pub fn encodings_transform(stages: &[ContentEncoding]) -> bool {
    stages.iter().any(|stage| stage.is_transform())
}

/// Decode a whole wire body through `stages` (wire order),
/// bounding every stage's output by `max_decompressed`
/// (`0` = unlimited). An empty wire body decodes to empty for
/// every claimed encoding: a bodiless answer (204 and kin)
/// that still carries a stray `Content-Encoding` must not
/// become a decode error. Truncated and corrupt streams are
/// errors, including bytes trailing a finished stream.
///
/// # Errors
///
/// [`Error::Network`] on a corrupt/truncated stream or when a
/// stage's output exceeds the limit.
pub fn decode_all(
    stages: &[ContentEncoding],
    wire: &[u8],
    max_decompressed: usize,
) -> Result<Vec<u8>> {
    if wire.is_empty() {
        return Ok(Vec::new());
    }
    let mut current = wire.to_vec();
    for stage in stages.iter().rev() {
        if !stage.is_transform() {
            continue;
        }
        current = decode_stage(*stage, &current, max_decompressed)?;
    }
    Ok(current)
}

/// Read `reader` to the end, failing once more than `max`
/// bytes (`0` = unlimited) have been produced.
fn read_limited<R: Read>(reader: &mut R, max: usize) -> Result<Vec<u8>> {
    let mut out: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| Error::Network(format!("decoding response body failed: {e}")))?;
        if n == 0 {
            return Ok(out);
        }
        if max > 0 && out.len() + n > max {
            return Err(Error::Network(format!(
                "decompressed response body exceeds the {max}-byte limit"
            )));
        }
        out.extend_from_slice(&buf[..n]);
    }
}

/// One buffered decode stage over an in-memory wire slice.
///
/// Trailing bytes after a finished stream are an error on
/// every format, but the decoders do not all report that
/// themselves: the gzip multi-member and zstd decoders try to
/// parse a further member/frame and fail on garbage, the
/// zlib decoder stops at its stream end (its `total_in`
/// exposes the exact consumption), and the Brotli decoder
/// neither errors nor reports consumption — its internal
/// buffer gulps whatever one `read` hands it. Brotli is
/// therefore fed one byte at a time through
/// [`ByteAtATimeReader`]: the decoder stops calling `read`
/// the moment its stream ends, so bytes it never pulled are
/// exactly the trailing garbage. (The same one-byte cap
/// wraps the streaming feed for Brotli/deflate in
/// [`build_streaming_decoder`].)
fn decode_stage(stage: ContentEncoding, wire: &[u8], max: usize) -> Result<Vec<u8>> {
    match stage {
        ContentEncoding::Gzip => {
            let mut decoder = flate2::read::MultiGzDecoder::new(Cursor::new(wire));
            let out = read_limited(&mut decoder, max)?;
            if decoder.get_ref().position() != wire.len() as u64 {
                return Err(Error::Network(
                    "trailing bytes after compressed stream end".to_string(),
                ));
            }
            Ok(out)
        }
        ContentEncoding::Deflate => {
            let mut decoder = flate2::bufread::ZlibDecoder::new(Cursor::new(wire));
            let out = read_limited(&mut decoder, max)?;
            if decoder.total_in() != wire.len() as u64 {
                return Err(Error::Network(
                    "trailing bytes after compressed stream end".to_string(),
                ));
            }
            Ok(out)
        }
        ContentEncoding::Brotli => {
            let reader = ByteAtATimeReader { wire, pos: 0 };
            let mut decoder = brotli::Decompressor::new(reader, 4096);
            let out = read_limited(&mut decoder, max)?;
            if decoder.into_inner().pos != wire.len() {
                return Err(Error::Network(
                    "trailing bytes after compressed stream end".to_string(),
                ));
            }
            Ok(out)
        }
        ContentEncoding::Zstd => {
            let mut decoder = zstd::stream::read::Decoder::new(Cursor::new(wire))
                .map_err(|e| Error::Network(format!("zstd decoder initialisation failed: {e}")))?;
            read_limited(&mut decoder, max)
        }
        ContentEncoding::Identity => Ok(wire.to_vec()),
    }
}

/// A reader over a complete wire body that hands out at most
/// one byte per `read` (see [`decode_stage`]: a decoder that
/// buffers whole reads can otherwise swallow trailing
/// garbage into its input buffer, indistinguishable from
/// stream bytes). `pos` after the decode is the exact count
/// the decoder pulled.
struct ByteAtATimeReader<'a> {
    wire: &'a [u8],
    pos: usize,
}

impl Read for ByteAtATimeReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = (self.wire.len() - self.pos).min(out.len()).min(1);
        out[..n].copy_from_slice(&self.wire[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// Cap an underlying reader at one byte per `read`: the
/// streaming counterpart of [`ByteAtATimeReader`], so a
/// finished single-stream decoder (deflate/Brotli) leaves
/// trailing wire bytes unconsumed in the feed where the
/// caller's pending check can reject them.
struct SingleByteReader<R>(R);

impl<R: Read> Read for SingleByteReader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let capped = out.len().min(1);
        self.0.read(&mut out[..capped])
    }
}

/// The push side of a streaming decode: wire chunks are fed
/// here (from [`StreamingResponse`](crate::StreamingResponse)
/// pulls) while the decoder built by
/// [`build_streaming_decoder`] owns a clone and pulls from it.
/// Empty-and-not-ended reads answer `WouldBlock`, which every
/// stage propagates resumably; `eof` turns further reads into
/// a clean end-of-stream so truncation surfaces as a decoder
/// error instead of a hang.
#[derive(Debug, Default)]
pub struct FeedSource {
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
}

impl FeedSource {
    /// Append one wire chunk.
    pub fn push(&mut self, chunk: &[u8]) {
        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        } else if self.pos > 64 * 1024 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        self.buf.extend_from_slice(chunk);
    }

    /// Mark the wire body complete: further reads drain the
    /// buffer, then report a clean end.
    pub fn set_eof(&mut self) {
        self.eof = true;
    }

    /// Whether the wire body is complete.
    #[must_use]
    pub fn is_eof(&self) -> bool {
        self.eof
    }

    /// Unconsumed fed bytes (used to reject trailing garbage:
    /// a finished decoder that never pulled these bytes means
    /// the stream ended before the wire body did).
    #[must_use]
    pub fn pending_len(&self) -> usize {
        self.buf.len() - self.pos
    }
}

/// Shared handle to one [`FeedSource`]: the decoder side owns
/// one clone inside its innermost reader, the response owns
/// the other for pushing.
pub type SharedFeed = Arc<Mutex<FeedSource>>;

/// A fresh shared feed.
#[must_use]
pub fn new_shared_feed() -> SharedFeed {
    Arc::new(Mutex::new(FeedSource::default()))
}

/// `Read` face of a [`SharedFeed`] for decoder innards.
struct SharedFeedReader(SharedFeed);

impl Read for SharedFeedReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let mut feed = self
            .0
            .lock()
            .map_err(|_| io::Error::other("decode feed poisoned"))?;
        if feed.pos < feed.buf.len() {
            let n = (feed.buf.len() - feed.pos).min(out.len());
            out[..n].copy_from_slice(&feed.buf[feed.pos..feed.pos + n]);
            feed.pos += n;
            Ok(n)
        } else if feed.eof {
            Ok(0)
        } else {
            Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "decode feed needs more wire bytes",
            ))
        }
    }
}

/// Build the pull decoder for a streaming body: stages in
/// decode order (reverse wire order) wrapped around `feed`.
/// Identity stages are skipped (the caller only builds a
/// decoder when some stage transforms).
///
/// # Errors
///
/// [`Error::Network`] if a stage cannot be initialised (zstd).
pub fn build_streaming_decoder(
    stages: &[ContentEncoding],
    feed: SharedFeed,
) -> Result<Box<dyn Read + Send>> {
    // A single-stream outermost stage (deflate/Brotli) stops
    // at its stream end without pulling further input, but
    // its buffering can gulp a whole fed chunk — trailing
    // garbage included — past the end. Capping the feed at
    // one byte per read keeps unconsumed bytes in the feed,
    // where the caller's pending check rejects them (the
    // gzip/zstd decoders instead fail on garbage themselves,
    // so their fast path stays uncapped).
    let outermost = stages.iter().rev().find(|stage| stage.is_transform());
    let mut current: Box<dyn Read + Send> = if matches!(
        outermost,
        Some(ContentEncoding::Brotli | ContentEncoding::Deflate)
    ) {
        Box::new(SingleByteReader(SharedFeedReader(feed)))
    } else {
        Box::new(SharedFeedReader(feed))
    };
    for stage in stages.iter().rev() {
        current = match stage {
            ContentEncoding::Gzip => Box::new(flate2::read::MultiGzDecoder::new(current)),
            ContentEncoding::Deflate => Box::new(flate2::read::ZlibDecoder::new(current)),
            ContentEncoding::Brotli => Box::new(brotli::Decompressor::new(current, 4096)),
            ContentEncoding::Zstd => {
                Box::new(zstd::stream::read::Decoder::new(current).map_err(|e| {
                    Error::Network(format!("zstd decoder initialisation failed: {e}"))
                })?)
            }
            ContentEncoding::Identity => current,
        };
    }
    Ok(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn gz(data: &[u8]) -> Vec<u8> {
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    fn zlib(data: &[u8]) -> Vec<u8> {
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    fn br(data: &[u8]) -> Vec<u8> {
        let mut enc = brotli::CompressorWriter::new(Vec::new(), 4096, 5, 22);
        enc.write_all(data).unwrap();
        enc.flush().unwrap();
        enc.into_inner()
    }

    fn zstd(data: &[u8]) -> Vec<u8> {
        let mut enc = zstd::stream::write::Encoder::new(Vec::new(), 3).unwrap();
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    const PLAIN: &[u8] = b"hello compressed world, hello compressed world, hello!";

    #[test]
    fn decode_all_round_trips_every_format() {
        assert_eq!(
            decode_all(&[ContentEncoding::Gzip], &gz(PLAIN), 0).unwrap(),
            PLAIN
        );
        assert_eq!(
            decode_all(&[ContentEncoding::Deflate], &zlib(PLAIN), 0).unwrap(),
            PLAIN
        );
        assert_eq!(
            decode_all(&[ContentEncoding::Brotli], &br(PLAIN), 0).unwrap(),
            PLAIN
        );
        assert_eq!(
            decode_all(&[ContentEncoding::Zstd], &zstd(PLAIN), 0).unwrap(),
            PLAIN
        );
        assert_eq!(
            decode_all(&[ContentEncoding::Identity], PLAIN, 0).unwrap(),
            PLAIN
        );
        assert_eq!(decode_all(&[], PLAIN, 0).unwrap(), PLAIN);
    }

    #[test]
    fn decode_all_unwinds_chains_in_reverse() {
        // Wire order "gzip, br": gzip applied first, then br.
        let wire = br(&gz(PLAIN));
        assert_eq!(
            decode_all(&[ContentEncoding::Gzip, ContentEncoding::Brotli], &wire, 0).unwrap(),
            PLAIN
        );
        // Wire order "zstd, gzip": zstd applied first, then gzip.
        let wire = gz(&zstd(PLAIN));
        assert_eq!(
            decode_all(&[ContentEncoding::Zstd, ContentEncoding::Gzip], &wire, 0).unwrap(),
            PLAIN
        );
    }

    #[test]
    fn decode_all_empty_wire_is_empty() {
        assert_eq!(
            decode_all(&[ContentEncoding::Gzip], &[], 0).unwrap(),
            Vec::<u8>::new()
        );
        assert_eq!(
            decode_all(&[ContentEncoding::Brotli], &[], 0).unwrap(),
            Vec::<u8>::new()
        );
    }

    #[test]
    fn decode_all_enforces_the_limit() {
        let wire = gz(PLAIN);
        // Exactly at the limit passes; one byte over fails.
        assert_eq!(
            decode_all(&[ContentEncoding::Gzip], &wire, PLAIN.len()).unwrap(),
            PLAIN
        );
        let err = decode_all(&[ContentEncoding::Gzip], &wire, PLAIN.len() - 1)
            .expect_err("over-limit output must fail");
        assert!(err.to_string().contains("decompressed"), "got: {err}");
        // The limit also binds the outermost stage of a chain.
        let wire = br(&gz(PLAIN));
        assert!(decode_all(&[ContentEncoding::Gzip, ContentEncoding::Brotli], &wire, 8).is_err());
    }

    #[test]
    fn decode_all_rejects_truncated_and_corrupt_streams() {
        let mut wire = gz(PLAIN);
        wire.truncate(wire.len() - 5);
        assert!(decode_all(&[ContentEncoding::Gzip], &wire, 0).is_err());

        let mut wire = br(PLAIN);
        wire.truncate(wire.len().saturating_sub(2).max(1));
        assert!(decode_all(&[ContentEncoding::Brotli], &wire, 0).is_err());

        let mut wire = zstd(PLAIN);
        let cut = wire.len() - 3;
        wire.truncate(cut);
        assert!(decode_all(&[ContentEncoding::Zstd], &wire, 0).is_err());

        assert!(decode_all(&[ContentEncoding::Gzip], b"not gzip at all", 0).is_err());
        assert!(decode_all(&[ContentEncoding::Brotli], b"\xff\xff\xff", 0).is_err());
        assert!(decode_all(&[ContentEncoding::Zstd], b"not zstd at all", 0).is_err());
    }

    #[test]
    fn decode_all_rejects_trailing_garbage_every_format() {
        // Bytes after a finished stream are an error, never a
        // silently accepted prefix (review round: buffered
        // deflate/Brotli used to accept them while gzip/zstd
        // failed, so `get` and `get_streaming` disagreed).
        for (stage, mut wire) in [
            (ContentEncoding::Gzip, gz(PLAIN)),
            (ContentEncoding::Deflate, zlib(PLAIN)),
            (ContentEncoding::Brotli, br(PLAIN)),
            (ContentEncoding::Zstd, zstd(PLAIN)),
        ] {
            wire.extend_from_slice(b"GARBAGE");
            let err = decode_all(&[stage], &wire, 0)
                .expect_err("trailing garbage must fail the buffered decode");
            assert!(
                err.to_string().contains("trailing") || err.to_string().contains("decoding"),
                "{stage:?} trailing-garbage error must name the failure, got: {err}"
            );
        }
        // The exact streams without the suffix still decode.
        assert_eq!(
            decode_all(&[ContentEncoding::Deflate], &zlib(PLAIN), 0).unwrap(),
            PLAIN
        );
        assert_eq!(
            decode_all(&[ContentEncoding::Brotli], &br(PLAIN), 0).unwrap(),
            PLAIN
        );
    }

    #[test]
    fn parse_content_encoding_headers_combines_and_validates() {
        let headers = vec![
            ("content-encoding".to_string(), "gzip".to_string()),
            ("Content-Encoding".to_string(), "br, identity".to_string()),
            ("x-other".to_string(), "zstd".to_string()),
        ];
        assert_eq!(
            parse_content_encoding_headers(&headers).unwrap(),
            vec![
                ContentEncoding::Gzip,
                ContentEncoding::Brotli,
                ContentEncoding::Identity
            ]
        );
        assert_eq!(
            parse_content_encoding_headers(&[(
                "content-encoding".to_string(),
                "x-gzip".to_string()
            )])
            .unwrap(),
            vec![ContentEncoding::Gzip]
        );
        assert!(parse_content_encoding_headers(&[]).unwrap().is_empty());
        let err = parse_content_encoding_headers(&[(
            "content-encoding".to_string(),
            "compress".to_string(),
        )])
        .expect_err("unknown encoding must fail");
        assert!(err.to_string().contains("compress"), "got: {err}");
        assert_eq!(
            ContentEncoding::from_token(" BR "),
            Some(ContentEncoding::Brotli)
        );
        assert_eq!(
            ContentEncoding::from_token("deflate"),
            Some(ContentEncoding::Deflate)
        );
        assert_eq!(ContentEncoding::from_token("bzip2"), None);
    }

    /// Drive the streaming bridge the way
    /// `StreamingResponse::next_chunk` does: feed wire bytes
    /// (here one byte at a time — the harshest split), retry
    /// reads on `WouldBlock`, and collect decoded output.
    fn stream_decode(stages: &[ContentEncoding], wire: &[u8], chunk: usize) -> Vec<u8> {
        let feed = new_shared_feed();
        let mut decoder = build_streaming_decoder(stages, Arc::clone(&feed)).unwrap();
        let mut out = Vec::new();
        let mut buf = [0u8; 64];
        let mut fed = 0usize;
        loop {
            match decoder.read(&mut buf) {
                Ok(0) => {
                    // A decoder can finish before the wire body
                    // is marked complete (it has seen the last
                    // stream byte). Feed any remainder: bytes
                    // the finished decoder never pulls are
                    // trailing garbage, caught by the pending
                    // check after the loop.
                    if !feed.lock().unwrap().is_eof() {
                        if fed < wire.len() {
                            feed.lock().unwrap().push(&wire[fed..]);
                        }
                        feed.lock().unwrap().set_eof();
                    }
                    break;
                }
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if fed < wire.len() {
                        let end = (fed + chunk).min(wire.len());
                        feed.lock().unwrap().push(&wire[fed..end]);
                        fed = end;
                    } else {
                        feed.lock().unwrap().set_eof();
                    }
                }
                Err(e) => panic!("streaming decode failed: {e}"),
            }
        }
        assert_eq!(
            feed.lock().unwrap().pending_len(),
            0,
            "decoder left wire bytes unconsumed"
        );
        out
    }

    #[test]
    fn streaming_bridge_round_trips_byte_at_a_time() {
        assert_eq!(
            stream_decode(&[ContentEncoding::Gzip], &gz(PLAIN), 1),
            PLAIN
        );
        assert_eq!(
            stream_decode(&[ContentEncoding::Deflate], &zlib(PLAIN), 1),
            PLAIN
        );
        assert_eq!(
            stream_decode(&[ContentEncoding::Brotli], &br(PLAIN), 1),
            PLAIN
        );
        assert_eq!(
            stream_decode(&[ContentEncoding::Zstd], &zstd(PLAIN), 1),
            PLAIN
        );
        // Larger chunks and a two-stage chain over the bridge.
        assert_eq!(
            stream_decode(&[ContentEncoding::Gzip], &gz(PLAIN), 7),
            PLAIN
        );
        assert_eq!(
            stream_decode(
                &[ContentEncoding::Gzip, ContentEncoding::Brotli],
                &br(&gz(PLAIN)),
                1
            ),
            PLAIN
        );
    }

    #[test]
    fn streaming_bridge_rejects_truncated_streams() {
        let mut wire = gz(PLAIN);
        wire.truncate(wire.len() - 5);
        let feed = new_shared_feed();
        let mut decoder =
            build_streaming_decoder(&[ContentEncoding::Gzip], Arc::clone(&feed)).unwrap();
        feed.lock().unwrap().push(&wire);
        feed.lock().unwrap().set_eof();
        let mut sink = Vec::new();
        assert!(
            decoder.read_to_end(&mut sink).is_err(),
            "truncated gzip must error at EOF, got {} bytes",
            sink.len()
        );
    }

    #[test]
    fn streaming_bridge_rejects_trailing_garbage_every_format() {
        // Fed whole (the chunking a loopback `get_streaming`
        // actually delivers), trailing garbage must surface
        // either as a decode error (gzip/zstd parse a further
        // member/frame) or as bytes left pending in the feed
        // (deflate/Brotli stop at their stream end; the
        // caller's pending check rejects those) — never as a
        // clean success with everything consumed.
        for (stage, mut wire) in [
            (ContentEncoding::Gzip, gz(PLAIN)),
            (ContentEncoding::Deflate, zlib(PLAIN)),
            (ContentEncoding::Brotli, br(PLAIN)),
            (ContentEncoding::Zstd, zstd(PLAIN)),
        ] {
            wire.extend_from_slice(b"GARBAGE");
            let feed = new_shared_feed();
            let mut decoder = build_streaming_decoder(&[stage], Arc::clone(&feed)).unwrap();
            feed.lock().unwrap().push(&wire);
            feed.lock().unwrap().set_eof();
            let mut sink = Vec::new();
            let result = decoder.read_to_end(&mut sink);
            let pending = feed.lock().unwrap().pending_len();
            assert!(
                result.is_err() || pending == b"GARBAGE".len(),
                "{stage:?}: trailing garbage must error or stay pending \
                 (result={result:?}, pending={pending}, out={} bytes)",
                sink.len()
            );
            if result.is_ok() {
                assert_eq!(sink, PLAIN, "{stage:?} decoded prefix before the garbage");
            }
        }
    }
}
