//! `TextEncoder` / `TextDecoder` (Encoding Standard subset).
//!
//! Vortex has no `ArrayBuffer`/`Uint8Array` surface yet, so
//! `TextEncoder.encode()` returns a plain JS Array of byte
//! values and `TextDecoder.decode()` accepts an Array of byte
//! values (a string argument is taken as its UTF-8 bytes).
//!
//! Supported labels: UTF-8 (always) and the windows-1252 family
//! (including `iso-8859-1`, which the Encoding Standard maps to
//! windows-1252, and single-byte European labels). Other known
//! labels — including UTF-16, which this engine does not decode
//! yet — raise a `TypeError` naming the gap rather than silently
//! mis-decoding (UTF-16 bytes are never decoded as UTF-8).
//! Unknown labels raise a `RangeError`, as the Encoding
//! Standard's `TextDecoder` constructor requires for an
//! unrecognised label. Invalid sequences become U+FFFD unless
//! `fatal: true` (read from the `decode()` options argument in
//! this subset; the constructor-option form and the
//! `TextDecoderCommon` `fatal`/`ignoreBOM` getters are not
//! implemented yet — only `decode` and the `encoding` getter
//! are defined on the prototype). Label resolution for the
//! full Encoding Standard table lands with `encoding_rs` when
//! `spiral-vortex` gains it.
//!
//! Registration into `Interpreter::install_globals` lands with
//! the task that owns `vm/interpreter.rs`; until then the items
//! below are exercised by the colocated tests only, hence the
//! module-level `allow(dead_code)` (same staged-surface pattern
//! as the frozen `spiral-ui` crate).
#![allow(dead_code)]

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

/// The decoders this subset implements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DecoderKind {
    Utf8,
    Windows1252,
}

/// Resolve a TextDecoder label (ASCII case-insensitive, WHATWG
/// label matching trims ASCII whitespace) to a decoder kind.
fn decoder_kind(label: &str) -> Result<DecoderKind, FlowError> {
    let normalized =
        label.trim_matches(|c: char| matches!(c, '\t' | '\n' | '\u{000C}' | '\r' | ' '));
    let lower = normalized.to_ascii_lowercase();
    match lower.as_str() {
        "utf-8" | "utf8" | "unicode-1-1-utf-8" | "unicode11utf8" | "unicode20utf8"
        | "x-unicode20utf8" => Ok(DecoderKind::Utf8),
        "windows-1252" | "iso-8859-1" | "latin1" | "l1" | "ascii" | "us-ascii" | "iso-ir-100"
        | "csisolatin1" | "iso8859-1" | "iso88591" | "iso_8859-1" | "iso_8859-1:1987" | "cp819"
        | "ibm819" => Ok(DecoderKind::Windows1252),
        _ => {
            // Known-standard labels outside this subset: name the
            // gap loudly instead of mis-decoding.
            const UNSUPPORTED: &[&str] = &[
                // UTF-16 labels: recognised by the Encoding
                // Standard, but not decoded by this subset yet.
                // They take the named-gap path below instead of
                // silently decoding UTF-16 bytes as UTF-8.
                "utf-16",
                "utf-16le",
                "utf-16be",
                "ucs-2",
                "iso-10646-ucs-2",
                "unicode",
                "unicodefeff",
                "unicodefffe",
                "shift_jis",
                "sjis",
                "euc-jp",
                "euc-kr",
                "iso-2022-jp",
                "gbk",
                "gb18030",
                "big5",
                "utf-7",
                "iso-8859-2",
                "iso-8859-5",
                "iso-8859-6",
                "iso-8859-7",
                "iso-8859-8",
                "iso-8859-10",
                "iso-8859-13",
                "iso-8859-14",
                "iso-8859-15",
                "iso-8859-16",
                "koi8-r",
                "koi8-u",
                "macintosh",
                "windows-874",
                "windows-1250",
                "windows-1251",
                "windows-1253",
                "windows-1254",
                "windows-1255",
                "windows-1256",
                "windows-1257",
                "windows-1258",
                "x-mac-cyrillic",
                "ibm866",
                "replacement",
            ];
            if UNSUPPORTED.contains(&lower.as_str()) {
                Err(type_error(format!(
                    "The encoding label '{label}' is not supported by this engine yet"
                )))
            } else {
                // Unrecognised label: the Encoding Standard's
                // TextDecoder constructor throws a RangeError.
                Err(range_error(format!(
                    "The encoding label '{label}' is invalid"
                )))
            }
        }
    }
}

/// WHATWG windows-1252 high-half mapping (0x80..=0x9F); bytes
/// outside this range map to themselves.
const WINDOWS_1252_HIGH: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

fn decode_windows1252(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| match b {
            0x80..=0x9F => WINDOWS_1252_HIGH[(b - 0x80) as usize],
            _ => b as char,
        })
        .collect()
}

/// WHATWG UTF-8 decoder: invalid sequences become U+FFFD;
/// returns `had_errors` so `fatal: true` can reject.
fn decode_utf8(bytes: &[u8]) -> (String, bool) {
    match std::str::from_utf8(bytes) {
        Ok(text) => (text.to_string(), false),
        Err(_) => (String::from_utf8_lossy(bytes).into_owned(), true),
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
///
/// Call from `Interpreter::install_globals`:
/// `builtins::encoding::install(self);`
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
        // The instance carries its canonical encoding label as its
        // primitive value (set by the constructor); a bare call
        // without a TextDecoder `this` defaults to UTF-8.
        let label = match this.as_object().and_then(|o| o.primitive_value()) {
            Some(JsValue::String(s)) => s,
            _ => "utf-8".to_string(),
        };
        let kind = decoder_kind(&label)?;
        let input = first_arg(&args);
        let bytes = byte_values(interp, &input)?;
        let options = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let fatal = option_bool(interp, &options, "fatal")?;
        let (text, had_errors) = match kind {
            DecoderKind::Utf8 => decode_utf8(&bytes),
            DecoderKind::Windows1252 => (decode_windows1252(&bytes), false),
        };
        if fatal && had_errors {
            return Err(type_error(
                "The expression contains invalid UTF-8 byte sequences",
            ));
        }
        Ok(JsValue::String(text))
    });
    decoder_proto.define_descriptor("decode", PropDesc::data_attrs(decode, true, false, true));
    // `TextDecoderCommon.encoding`: the instance carries its
    // canonical label as its primitive value (see above); a bare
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
        let kind = decoder_kind(&label)?;
        let canonical = match kind {
            DecoderKind::Utf8 => "utf-8",
            DecoderKind::Windows1252 => "windows-1252",
        };
        let obj =
            JsObject::with_prototype("TextDecoder", Some(JsValue::Object(decoder_proto.clone())));
        obj.set_primitive_value(JsValue::String(canonical.to_string()));
        Ok(JsValue::Object(obj))
    });
    interp.define_global("TextDecoder", decoder_ctor);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::lex;
    use crate::parser::parse;

    /// Run `script` in a fresh interpreter with the encoding
    /// globals installed directly (registration into
    /// `install_globals` is owned by the interpreter task).
    fn eval_with_encoding(script: &str) -> Result<JsValue, FlowError> {
        let mut interp = Interpreter::new();
        install(&mut interp);
        let tokens = lex(script);
        let program = parse(&tokens).map_err(FlowError::Engine)?;
        interp.run(&program).map_err(FlowError::Engine)
    }

    #[test]
    fn encoder_produces_utf8_bytes() {
        let result = eval_with_encoding(
            "var e = new TextEncoder(); var b = e.encode('café'); b.length + ':' + b[3] + ':' + b[4]",
        )
        .expect("encode");
        assert_eq!(result, JsValue::String("5:195:169".to_string()));
        let result = eval_with_encoding("new TextEncoder().encoding").expect("encoding attr");
        assert_eq!(result, JsValue::String("utf-8".to_string()));
    }

    #[test]
    fn decoder_round_trips_and_rejects_bad_labels() {
        let result = eval_with_encoding(
            "var e = new TextEncoder(); var d = new TextDecoder(); d.decode(e.encode('héllo'))",
        )
        .expect("round trip");
        assert_eq!(result, JsValue::String("héllo".to_string()));
        let result = eval_with_encoding("new TextDecoder('bogus-enc')");
        assert!(matches!(
            result,
            Err(FlowError::Engine(VortexError::RangeError(_)))
        ));
        let result = eval_with_encoding("new TextDecoder('shift_jis')");
        assert!(matches!(
            result,
            Err(FlowError::Engine(VortexError::TypeError(_)))
        ));
        // Canonical `encoding` getter (TextDecoderCommon subset).
        let result = eval_with_encoding("new TextDecoder().encoding").expect("encoding attr");
        assert_eq!(result, JsValue::String("utf-8".to_string()));
        let result =
            eval_with_encoding("new TextDecoder('iso-8859-1').encoding").expect("encoding attr");
        assert_eq!(result, JsValue::String("windows-1252".to_string()));
    }

    #[test]
    fn decoder_rejects_utf16_labels_instead_of_misdecoding() {
        // Regression (PR #64 review): UTF-16 labels must not
        // decode UTF-16 bytes as UTF-8. This subset raises a
        // named-gap TypeError at construction instead.
        for label in ["utf-16", "utf-16le", "utf-16be", "ucs-2", "unicode"] {
            let script = format!("new TextDecoder('{label}')");
            let result = eval_with_encoding(&script);
            assert!(
                matches!(result, Err(FlowError::Engine(VortexError::TypeError(_)))),
                "label {label} must raise a named-gap TypeError, got {result:?}"
            );
        }
        let result = eval_with_encoding("new TextDecoder('utf-16le').decode([65, 0, 66, 0])");
        assert!(
            matches!(result, Err(FlowError::Engine(VortexError::TypeError(_)))),
            "UTF-16LE bytes must not decode as UTF-8, got {result:?}"
        );
    }

    #[test]
    fn decoder_windows1252_and_fatal() {
        let result =
            eval_with_encoding("new TextDecoder('windows-1252').decode([99, 97, 102, 233])")
                .expect("windows-1252");
        assert_eq!(result, JsValue::String("café".to_string()));
        let result = eval_with_encoding(
            "var d = new TextDecoder('utf-8'); d.decode([255], { fatal: true })",
        );
        assert!(matches!(
            result,
            Err(FlowError::Engine(VortexError::TypeError(_)))
        ));
        // Non-fatal: replacement character.
        let result = eval_with_encoding("new TextDecoder().decode([255])").expect("replacement");
        assert_eq!(result, JsValue::String("\u{fffd}".to_string()));
        // ISO-8859-1 label canonicalises to windows-1252 (0x93 = left double quote).
        let result = eval_with_encoding("new TextDecoder('iso-8859-1').decode([147])")
            .expect("iso-8859-1 alias");
        assert_eq!(result, JsValue::String("\u{201c}".to_string()));
    }
}
