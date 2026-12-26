//! `TextEncoder` / `TextDecoder` (Encoding Standard).
//!
//! Label resolution and decoding go through `encoding_rs`,
//! which implements the full WHATWG encoding table: every
//! standard label (UTF-8, UTF-16LE/BE including the `utf-16`
//! label aliases, the windows-* and ISO-2022 families,
//! Shift_JIS, GBK, Big5, EUC-KR, …) decodes, unknown labels
//! raise `RangeError`, and the `replacement` label raises
//! `RangeError` as the standard requires. Invalid sequences
//! become U+FFFD unless `fatal: true`; BOM handling follows
//! the standard's decode algorithm (`ignoreBOM: true` keeps
//! the BOM as U+FEFF, and only a BOM matching the decoder's
//! own encoding is stripped otherwise).
//!
//! Subset boundaries, documented: the engine has no
//! `ArrayBuffer`/`Uint8Array` surface yet, so
//! `TextEncoder.encode()` returns a plain JS Array of byte
//! values and `TextDecoder.decode()` accepts an Array of byte
//! values (a string argument is taken as its UTF-8 bytes).
//! The `fatal`/`ignoreBOM` constructor options and the
//! `TextDecoderCommon` `fatal`/`ignoreBOM` getters are not
//! implemented yet — only the `decode`-time options, `decode`,
//! and the `encoding` getter are defined on the prototype.

use crate::error::VortexError;
use crate::value::object::{JsObject, PropDesc};
use crate::value::JsValue;
use crate::vm::interpreter::{first_arg, FlowError, Interpreter};

fn type_error(message: impl Into<String>) -> FlowError {
    FlowError::Engine(VortexError::TypeError(message.into()))
}

fn range_error(message: impl Into<String>) -> FlowError {
    FlowError::Engine(VortexError::RangeError(message.into()))
}

/// Resolve a TextDecoder label (ASCII case-insensitive, WHATWG
/// label matching trims ASCII whitespace) through the full
/// Encoding Standard table. Unknown labels and `replacement`
/// raise `RangeError`.
fn resolve_encoding(label: &str) -> Result<&'static encoding_rs::Encoding, FlowError> {
    let normalized =
        label.trim_matches(|c: char| matches!(c, '\t' | '\n' | '\u{000C}' | '\r' | ' '));
    let lower = normalized.to_ascii_lowercase();
    match encoding_rs::Encoding::for_label(lower.as_bytes()) {
        Some(enc) if !std::ptr::eq(enc, encoding_rs::REPLACEMENT) => Ok(enc),
        _ => Err(range_error(format!(
            "The encoding label '{label}' is invalid"
        ))),
    }
}

/// Canonical encoding name for the `encoding` getter: the
/// Encoding Standard names are lowercase (`utf-8`,
/// `utf-16le`, `windows-1252`, …).
fn canonical_name(encoding: &'static encoding_rs::Encoding) -> String {
    encoding.name().to_ascii_lowercase()
}

/// The byte-order mark for `encoding`, or an empty slice when
/// the encoding defines none. Only a BOM matching the
/// decoder's own encoding is stripped (when `ignoreBOM` is
/// false); a mismatched BOM is ordinary input bytes.
fn encoding_bom(encoding: &'static encoding_rs::Encoding) -> &'static [u8] {
    match canonical_name(encoding).as_str() {
        "utf-8" => &[0xEF, 0xBB, 0xBF],
        "utf-16le" => &[0xFF, 0xFE],
        "utf-16be" => &[0xFE, 0xFF],
        _ => &[],
    }
}

/// Read byte values from a JS Array of numbers (or a string's
/// UTF-8 bytes). Non-array, non-string input is a TypeError.
fn byte_values(interp: &mut Interpreter, value: &JsValue) -> Result<Vec<u8>, FlowError> {
    match value {
        JsValue::String(text) => Ok(text.as_bytes().to_vec()),
        JsValue::Object(_) | JsValue::Function(_) => {
            let items = interp.array_like_values(value)?;
            let mut bytes = Vec::with_capacity(items.len());
            for item in &items {
                match item {
                    JsValue::Number(n) if n.is_finite() => {
                        bytes.push((*n as i64).clamp(0, 255) as u8);
                    }
                    _ => {
                        return Err(type_error(
                            "TextDecoder input must be an Array of byte values",
                        ));
                    }
                }
            }
            Ok(bytes)
        }
        _ => Err(type_error(
            "TextDecoder input must be an Array of byte values",
        )),
    }
}

fn option_bool(interp: &mut Interpreter, options: &JsValue, key: &str) -> Result<bool, FlowError> {
    if !options.is_object() && !matches!(options, JsValue::Function(_)) {
        return Ok(false);
    }
    match interp.get_property(options, key)? {
        JsValue::Bool(b) => Ok(b),
        JsValue::Undefined => Ok(false),
        other => Ok(other.to_boolean()),
    }
}

/// Register `TextEncoder` and `TextDecoder` globals.
pub(crate) fn install(interp: &mut Interpreter) {
    // TextEncoder
    let encoder_proto = JsObject::with_prototype(
        "TextEncoderPrototype",
        Some(interp.object_prototype_value()),
    );
    let encode = interp.make_native("encode", 1, |interp, _t, args, _n| {
        let text = interp.to_js_string(&first_arg(&args))?;
        let bytes: Vec<JsValue> = text
            .as_bytes()
            .iter()
            .map(|b| JsValue::Number(f64::from(*b)))
            .collect();
        Ok(interp.create_array(bytes))
    });
    encoder_proto.define_descriptor("encode", PropDesc::data_attrs(encode, true, false, true));
    let encoding_getter = interp.make_native("encoding", 0, |_i, _t, _a, _n| {
        Ok(JsValue::String("utf-8".to_string()))
    });
    encoder_proto.define_descriptor(
        "encoding",
        PropDesc::accessor(Some(encoding_getter), None, true, true),
    );
    let encoder_ctor = interp.make_native("TextEncoder", 0, move |_interp, _t, _a, _n| {
        Ok(JsValue::Object(JsObject::with_prototype(
            "TextEncoder",
            Some(JsValue::Object(encoder_proto.clone())),
        )))
    });
    interp.define_global("TextEncoder", encoder_ctor);

    // TextDecoder
    let decoder_proto = JsObject::with_prototype(
        "TextDecoderPrototype",
        Some(interp.object_prototype_value()),
    );
    let decode = interp.make_native("decode", 1, |interp, this, args, _n| {
        // The instance carries its canonical encoding name as
        // its primitive value (set by the constructor); a bare
        // call without a TextDecoder `this` defaults to UTF-8.
        let label = match this.as_object().and_then(|o| o.primitive_value()) {
            Some(JsValue::String(s)) => s,
            _ => "utf-8".to_string(),
        };
        let encoding = resolve_encoding(&label)?;
        let input = first_arg(&args);
        let bytes = byte_values(interp, &input)?;
        let options = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let fatal = option_bool(interp, &options, "fatal")?;
        let ignore_bom = option_bool(interp, &options, "ignoreBOM")?;
        let (text, had_errors) = if ignore_bom {
            let (text, had_errors) = encoding.decode_without_bom_handling(&bytes);
            (text.into_owned(), had_errors)
        } else {
            // Strip only this encoding's own BOM. `decode()`
            // must not be used here: it sniffs the BOM and can
            // switch to a different encoding (a UTF-16LE BOM
            // under a UTF-8 decoder, say), which the standard
            // forbids — mismatched BOM bytes decode literally.
            let bom = encoding_bom(encoding);
            let input = if bytes.starts_with(bom) && !bom.is_empty() {
                &bytes[bom.len()..]
            } else {
                &bytes[..]
            };
            let (text, had_errors) = encoding.decode_without_bom_handling(input);
            (text.into_owned(), had_errors)
        };
        if fatal && had_errors {
            return Err(type_error("The expression contains invalid byte sequences"));
        }
        Ok(JsValue::String(text))
    });
    decoder_proto.define_descriptor("decode", PropDesc::data_attrs(decode, true, false, true));
    // `TextDecoderCommon.encoding`: the instance carries its
    // canonical name as its primitive value (see above); a bare
    // access without a TextDecoder `this` defaults to UTF-8,
    // mirroring `decode`. `fatal`/`ignoreBOM` getters are not
    // implemented in this subset (see module docs).
    let decoder_encoding_getter = interp.make_native("encoding", 0, |_i, this, _a, _n| {
        let label = match this.as_object().and_then(|o| o.primitive_value()) {
            Some(JsValue::String(s)) => s,
            _ => "utf-8".to_string(),
        };
        Ok(JsValue::String(label))
    });
    decoder_proto.define_descriptor(
        "encoding",
        PropDesc::accessor(Some(decoder_encoding_getter), None, true, true),
    );
    let decoder_ctor = interp.make_native("TextDecoder", 1, move |interp, _t, args, _n| {
        let label_value = first_arg(&args);
        let label = match label_value {
            JsValue::Undefined => "utf-8".to_string(),
            other => interp.to_js_string(&other)?,
        };
        let encoding = resolve_encoding(&label)?;
        let canonical = canonical_name(encoding);
        let obj =
            JsObject::with_prototype("TextDecoder", Some(JsValue::Object(decoder_proto.clone())));
        obj.set_primitive_value(JsValue::String(canonical));
        Ok(JsValue::Object(obj))
    });
    interp.define_global("TextDecoder", decoder_ctor);
}

#[cfg(test)]
mod tests {
    fn eval_ok(script: &str) -> crate::value::JsValue {
        crate::vortex_eval(script).unwrap_or_else(|e| panic!("{script:?} failed: {e}"))
    }

    fn eval_str(script: &str) -> String {
        match eval_ok(script) {
            crate::value::JsValue::String(s) => s,
            other => panic!("expected string from {script:?}, got {other:?}"),
        }
    }

    #[test]
    fn encoder_produces_utf8_bytes() {
        assert_eq!(
            eval_str(
                "var e = new TextEncoder(); var b = e.encode('café'); b.length + ':' + b[3] + ':' + b[4]"
            ),
            "5:195:169"
        );
        assert_eq!(eval_str("new TextEncoder().encoding"), "utf-8");
    }

    #[test]
    fn decoder_round_trip_and_labels() {
        assert_eq!(
            eval_str(
                "var e = new TextEncoder(); var d = new TextDecoder(); d.decode(e.encode('héllo'))"
            ),
            "héllo"
        );
        // Unknown and replacement labels are RangeErrors.
        for script in [
            "new TextDecoder('bogus-enc')",
            "new TextDecoder('replacement')",
        ] {
            let result = crate::vortex_eval(script);
            assert!(
                matches!(result, Err(crate::error::VortexError::RangeError(_))),
                "{script:?} must raise RangeError, got {result:?}"
            );
        }
        // Canonical `encoding` names.
        assert_eq!(eval_str("new TextDecoder().encoding"), "utf-8");
        assert_eq!(
            eval_str("new TextDecoder('iso-8859-1').encoding"),
            "windows-1252"
        );
        assert_eq!(eval_str("new TextDecoder('utf-16').encoding"), "utf-16le");
        assert_eq!(
            eval_str("new TextDecoder('shift_jis').encoding"),
            "shift_jis"
        );
    }

    #[test]
    fn decoder_utf16() {
        // UTF-16LE without BOM ('A' = 65,0).
        assert_eq!(
            eval_str("new TextDecoder('utf-16le').decode([65, 0, 66, 0])"),
            "AB"
        );
        // The `utf-16` label is UTF-16LE per the standard.
        assert_eq!(eval_str("new TextDecoder('utf-16').decode([65, 0])"), "A");
        // UTF-16BE.
        assert_eq!(
            eval_str("new TextDecoder('utf-16be').decode([0, 65, 0, 66])"),
            "AB"
        );
        // A matching BOM is consumed by default decode…
        assert_eq!(
            eval_str("new TextDecoder('utf-16le').decode([255, 254, 65, 0])"),
            "A"
        );
        // …and kept as U+FEFF with ignoreBOM.
        assert_eq!(
            eval_str("new TextDecoder('utf-16le').decode([255, 254, 65, 0], { ignoreBOM: true })"),
            "\u{feff}A"
        );
        // Astral characters round-trip through surrogate pairs
        // (U+1F600 = D83D DE00).
        assert_eq!(
            eval_str("new TextDecoder('utf-16le').decode([0x3D, 0xD8, 0x00, 0xDE])"),
            "\u{1f600}"
        );
        // Odd trailing byte: replacement character, fatal rejects.
        assert_eq!(
            eval_str("new TextDecoder('utf-16le').decode([65])"),
            "\u{fffd}"
        );
        let result =
            crate::vortex_eval("new TextDecoder('utf-16le').decode([65], { fatal: true })");
        assert!(matches!(
            result,
            Err(crate::error::VortexError::TypeError(_))
        ));
    }

    #[test]
    fn decoder_bom_must_match_encoding() {
        // A matching BOM is stripped by default…
        assert_eq!(
            eval_str("new TextDecoder('utf-8').decode([0xEF, 0xBB, 0xBF, 65])"),
            "A"
        );
        // …but a UTF-16LE BOM under a UTF-8 decoder is not
        // sniffed: both bytes are invalid UTF-8 and become
        // U+FFFD (the trailing NUL decodes as U+0000).
        assert_eq!(
            eval_str("new TextDecoder('utf-8').decode([255, 254, 65, 0])"),
            "\u{fffd}\u{fffd}A\u{0}"
        );
        // A UTF-8 BOM under windows-1252 decodes literally
        // (ï » ¿), never stripped or re-interpreted as UTF-8.
        assert_eq!(
            eval_str("new TextDecoder('windows-1252').decode([0xEF, 0xBB, 0xBF, 65])"),
            "\u{00ef}\u{00bb}\u{00bf}A"
        );
    }

    #[test]
    fn decoder_full_label_table() {
        // Shift_JIS for U+FF21 (fullwidth A) is 0x82 0x60.
        assert_eq!(
            eval_str("new TextDecoder('shift_jis').decode([0x82, 0x60])"),
            "\u{ff21}"
        );
        // iso-8859-2 label: 0xB3 is U+0142 in ISO-8859-2.
        assert_eq!(
            eval_str("new TextDecoder('iso-8859-2').decode([0xB3])"),
            "\u{0142}"
        );
        // windows-1252 (also the iso-8859-1 label target):
        // 0x93 is U+201C.
        assert_eq!(
            eval_str("new TextDecoder('windows-1252').decode([99, 97, 102, 233])"),
            "café"
        );
        assert_eq!(
            eval_str("new TextDecoder('iso-8859-1').decode([147])"),
            "\u{201c}"
        );
    }

    #[test]
    fn decoder_fatal_and_replacement() {
        let result = crate::vortex_eval(
            "var d = new TextDecoder('utf-8'); d.decode([255], { fatal: true })",
        );
        assert!(matches!(
            result,
            Err(crate::error::VortexError::TypeError(_))
        ));
        assert_eq!(eval_str("new TextDecoder().decode([255])"), "\u{fffd}");
    }
}
