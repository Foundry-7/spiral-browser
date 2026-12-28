//! Page `fetch()` / `WebSocket` / `Response` / `Headers`
//! (M3-90, ADR 0049): the minimal spec-shaped script surface
//! over the renderer's broker-mediated client.
//!
//! Vortex is synchronous and owns no network runtime, so
//! these builtins do not perform I/O themselves. Installing
//! them (through `Vortex::attach_page_network`, the same
//! shape as the live DOM's `attach_page_dom`) captures a
//! host queue: `fetch()` validates and normalises the
//! request, enqueues it, and returns a pending Promise; the
//! `WebSocket` constructor enqueues a dial and returns a
//! CONNECTING socket object whose `send`/`close` enqueue
//! further operations. The renderer host drains the queue
//! between script stages and pump steps, executes each
//! request through its `spiral-network` client under a
//! `Connect` security context derived from the document
//! (so CORS preflight, the actual-request `Origin`, the
//! actual-response check and WebSocket `Origin`/STS all
//! apply on the production path), then settles the stored
//! Promise resolving functions with a Response value built
//! by [`create_response_value`] — or rejects them — and
//! delivers WebSocket events through [`deliver_event`].
//! Bodies and events never transit the browser process.
//!
//! Subset boundaries, documented rather than faked:
//!
//! - Bodies are buffered whole (here and host-side); the
//!   streaming `ReadableStream` surface does not exist.
//!   `Response.arrayBuffer()` resolves to a JS Array of byte
//!   values, the engine's existing binary convention
//!   (`TextEncoder` precedent) — there is no `ArrayBuffer`.
//! - `fetch` accepts string bodies, byte-array bodies
//!   (arrays of numbers 0..=255) and primitive bodies
//!   stringified per `USVString`; `FormData`, `Blob`,
//!   `URLSearchParams` bodies and a `Request` constructor are
//!   a named-gap rejection (M3-103). `mode` other than
//!   `"cors"`, `redirect` other than `"follow"`, a non-null
//!   `signal`, and non-http(s) URLs (including `data:`)
//!   reject by name (M3-103). The `credentials` option is
//!   accepted and follows the client's cookie-jar model
//!   exactly as the CORS gate already models credentials
//!   (M3-103).
//! - `WebSocket` subprotocol negotiation is not supported:
//!   a non-empty protocol list fails the connection with an
//!   error event naming the gap instead of dialling without
//!   a protocol (M3-104). Binary messages are byte arrays;
//!   `Blob`/`ArrayBuffer` payloads reject by name.
//! - `Response` instances from the wire carry no
//!   `statusText` (the client does not surface the reason
//!   phrase) and header exposure filtering is the host's
//!   (ADR 0049); internal slots ride in the objects'
//!   primitive slot (Headers entries as a pair array, the
//!   Response body as a byte array, the socket id as a
//!   number), invisible to enumeration but reachable by a
//!   script that goes looking — the documented
//!   `TextDecoder` precedent for the same slot.

use crate::builtins::promise::{
    create_promise, make_resolving_functions, reject_promise, resolve_promise,
};
use crate::error::VortexError;
use crate::value::object::{JsObject, PropDesc};
use crate::value::JsValue;
use crate::vm::interpreter::{first_arg, FlowError, FlowResult, Interpreter};
use spiral_core::Url;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

fn type_error(message: impl Into<String>) -> FlowError {
    FlowError::Engine(VortexError::TypeError(message.into()))
}

fn syntax_error(message: impl Into<String>) -> FlowError {
    FlowError::Engine(VortexError::SyntaxError(message.into()))
}

/// One validated page-fetch request, ready for the host to
/// execute through its network client (M3-90).
#[derive(Debug, Clone)]
pub struct FetchRequestData {
    /// Absolute URL, already resolved against the document.
    pub url: String,
    /// Normalised method (byte-case-insensitive names are
    /// uppercased; the wire casing is otherwise preserved).
    pub method: String,
    /// Lowercased `(name, value)` pairs with forbidden
    /// request headers already filtered out.
    pub headers: Vec<(String, String)>,
    /// Request body bytes (empty for bodyless requests).
    pub body: Vec<u8>,
}

/// One completed fetch response, as the host received it.
#[derive(Debug, Clone)]
pub struct FetchResponseData {
    /// HTTP status code.
    pub status: u16,
    /// Response headers the host exposes to script
    /// (already filtered: no `set-cookie`, and cross-origin
    /// exposure rules applied by the renderer — ADR 0049).
    pub headers: Vec<(String, String)>,
    /// Response body bytes, fully buffered.
    pub body: Vec<u8>,
    /// Final URL after redirects.
    pub url: String,
    /// Whether any redirect was followed to reach `url`.
    pub redirected: bool,
}

/// A fetch awaiting host execution: the request plus the
/// Promise resolving functions the page's `fetch()` returned.
#[derive(Debug)]
pub struct PendingFetch {
    /// The request to execute.
    pub request: FetchRequestData,
    /// Resolves the returned Promise with a Response value.
    pub resolve: JsValue,
    /// Rejects the returned Promise (a TypeError value).
    pub reject: JsValue,
}

/// Payload of a WebSocket message, in the engine's binary
/// convention (byte arrays for binary data).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsData {
    /// A text message.
    Text(String),
    /// A binary message.
    Binary(Vec<u8>),
}

impl WsData {
    fn byte_len(&self) -> usize {
        match self {
            WsData::Text(text) => text.len(),
            WsData::Binary(bytes) => bytes.len(),
        }
    }
}

/// One operation the page's `WebSocket` objects asked the
/// host to perform, in request order.
#[derive(Debug)]
pub enum WsOp {
    /// Dial `url` for socket `id` (the JS object is carried
    /// so the host can deliver events against it).
    Dial {
        /// Socket identity (the object's primitive slot).
        id: u64,
        /// Absolute ws/wss URL.
        url: String,
        /// Requested subprotocols (non-empty fails the dial
        /// by name in this subset — module docs).
        protocols: Vec<String>,
        /// The JS socket object.
        socket: JsValue,
    },
    /// Send one message on socket `id`.
    Send {
        /// Socket identity.
        id: u64,
        /// Message payload.
        data: WsData,
    },
    /// Close socket `id` (client-initiated).
    Close {
        /// Socket identity.
        id: u64,
        /// Close code requested by script (1000 when absent).
        code: u16,
        /// Close reason requested by script.
        reason: String,
    },
}

/// One listener registered through a socket's
/// `addEventListener`.
#[derive(Debug)]
pub struct WsListenerEntry {
    /// Socket identity.
    pub id: u64,
    /// Event type (`open`, `message`, `error`, `close`, …).
    pub ty: String,
    /// The callback value.
    pub callback: JsValue,
}

/// The host queue behind the page-network builtins: pending
/// fetches, WebSocket operations and listeners, shared
/// between the interpreter natives and the renderer host
/// (the `PageDom`/`PageListeners` shape, M3-24).
#[derive(Debug, Default)]
pub struct PageNetworkState {
    /// Fetches awaiting execution, in call order.
    pub fetches: VecDeque<PendingFetch>,
    /// WebSocket dial/send/close operations, in call order.
    pub ws_ops: VecDeque<WsOp>,
    /// `addEventListener` registrations on socket objects.
    pub ws_listeners: Vec<WsListenerEntry>,
    /// Next socket identity to mint.
    pub next_ws_id: u64,
    /// Sockets closed by script while still CONNECTING:
    /// their queued dial must not fire `open`.
    pub aborted_ws: Vec<u64>,
}

/// The shared host-queue handle.
pub type PageNetworkQueue = Rc<RefCell<PageNetworkState>>;

/// A fresh, empty page-network queue.
pub fn new_page_network_queue() -> PageNetworkQueue {
    Rc::new(RefCell::new(PageNetworkState {
        fetches: VecDeque::new(),
        ws_ops: VecDeque::new(),
        ws_listeners: Vec::new(),
        next_ws_id: 1,
        aborted_ws: Vec::new(),
    }))
}

/// A WebSocket lifecycle event the host delivers to a
/// socket object (M3-90).
#[derive(Debug, Clone)]
pub enum WebSocketEvent {
    /// The handshake completed (`open`).
    Open,
    /// A message arrived (`message`).
    Message(WsData),
    /// The connection failed (`error`); a `Close` event
    /// follows, per spec.
    Error(String),
    /// The connection closed (`close`).
    Close {
        /// Close code (1005 when the peer sent none, 1006
        /// when the connection died abnormally).
        code: u16,
        /// Close reason text.
        reason: String,
        /// Whether a clean close handshake completed.
        was_clean: bool,
    },
}

// ---------------------------------------------------------------------
// Headers entries (primitive-slot pair array)
// ---------------------------------------------------------------------

/// Merge raw pairs into Headers storage shape: names
/// lowercased, duplicates combined with `", "` in first-seen
/// order (the Fetch `Headers` model).
fn merge_entries(pairs: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut merged: Vec<(String, String)> = Vec::new();
    for (name, value) in pairs {
        let name = name.to_ascii_lowercase();
        match merged.iter_mut().find(|(n, _)| *n == name) {
            Some((_, existing)) => {
                existing.push_str(", ");
                existing.push_str(&value);
            }
            None => merged.push((name, value)),
        }
    }
    merged
}

fn entries_to_array_value(interp: &mut Interpreter, entries: &[(String, String)]) -> JsValue {
    let pairs: Vec<JsValue> = entries
        .iter()
        .map(|(name, value)| {
            interp.create_array(vec![
                JsValue::String(name.clone()),
                JsValue::String(value.clone()),
            ])
        })
        .collect();
    interp.create_array(pairs)
}

fn entries_from_array_value(
    interp: &mut Interpreter,
    value: &JsValue,
) -> Result<Vec<(String, String)>, String> {
    let items = interp
        .array_like_values(value)
        .map_err(|err| format!("{err:?}"))?;
    let mut pairs = Vec::new();
    for item in &items {
        let fields = interp
            .array_like_values(item)
            .map_err(|err| format!("{err:?}"))?;
        let name = match fields.first() {
            Some(JsValue::String(name)) => name.clone(),
            _ => return Err("header entry is not a [name, value] pair".to_string()),
        };
        let value = match fields.get(1) {
            Some(JsValue::String(value)) => value.clone(),
            _ => return Err("header entry is not a [name, value] pair".to_string()),
        };
        pairs.push((name, value));
    }
    Ok(pairs)
}

fn read_entries(interp: &mut Interpreter, obj: &JsObject) -> FlowResult<Vec<(String, String)>> {
    match obj.primitive_value() {
        Some(value) => entries_from_array_value(interp, &value)
            .map_err(|message| type_error(format!("corrupt Headers entries: {message}"))),
        None => Ok(Vec::new()),
    }
}

fn write_entries(interp: &mut Interpreter, obj: &JsObject, entries: &[(String, String)]) {
    obj.set_primitive_value(entries_to_array_value(interp, entries));
}

/// Build a `Headers` JS value (class `Headers`, linked to
/// the installed prototype) holding `entries`.
fn make_headers_value(interp: &mut Interpreter, entries: &[(String, String)]) -> JsValue {
    let obj = JsObject::with_prototype("Headers", Some(interp.ctor_prototype("Headers")));
    write_entries(interp, &obj, &merge_entries(entries.to_vec()));
    JsValue::Object(obj)
}

fn require_headers(interp: &mut Interpreter, this: &JsValue) -> FlowResult<JsObject> {
    let _ = interp;
    match this.as_object() {
        Some(obj) if obj.class() == "Headers" => Ok(obj.clone()),
        _ => Err(type_error(
            "Headers method called on an incompatible receiver",
        )),
    }
}

/// Whether `name` (already lowercased) is a forbidden
/// request-header name under the Fetch guard.
fn is_forbidden_header_name(name: &str) -> bool {
    matches!(
        name,
        "accept-charset"
            | "accept-encoding"
            | "access-control-request-headers"
            | "access-control-request-method"
            | "connection"
            | "content-length"
            | "cookie"
            | "date"
            | "dnt"
            | "expect"
            | "host"
            | "keep-alive"
            | "origin"
            | "referer"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "via"
    ) || name.starts_with("proxy-")
        || name.starts_with("sec-")
}

/// Validate and normalise one header pair: token name,
/// whitespace-trimmed value without CR/LF/NUL. Returns the
/// rejection message on failure.
fn validate_header(name: &str, value: &str) -> Result<(String, String), String> {
    if name.is_empty()
        || !name.bytes().all(|b| {
            matches!(b,
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9'
                | b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.'
                | b'^' | b'_' | b'`' | b'|' | b'~')
        })
    {
        return Err(format!("invalid header name {name:?}"));
    }
    let value = value.trim_matches(|c| matches!(c, ' ' | '\t'));
    if value.bytes().any(|b| matches!(b, 0 | b'\r' | b'\n')) {
        return Err(format!("invalid header value for {name:?}"));
    }
    Ok((name.to_ascii_lowercase(), value.to_string()))
}

/// Parse a `Headers` constructor/`fetch` init value
/// (sequence of pairs, record object, or `Headers` instance)
/// into raw pairs; validation happens at the use site.
fn parse_headers_init(
    interp: &mut Interpreter,
    value: &JsValue,
) -> Result<Vec<(String, String)>, String> {
    match value {
        JsValue::Undefined | JsValue::Null => Ok(Vec::new()),
        JsValue::Object(_) | JsValue::Function(_) => {
            if let Some(obj) = value.as_object() {
                if obj.class() == "Headers" {
                    return read_entries(interp, obj).map_err(|err| format!("{err:?}"));
                }
            }
            if interp.is_array_value(value) {
                let items = interp
                    .array_like_values(value)
                    .map_err(|err| format!("{err:?}"))?;
                let mut pairs = Vec::new();
                for item in &items {
                    let fields = interp
                        .array_like_values(item)
                        .map_err(|err| format!("{err:?}"))?;
                    let (Some(name), Some(val)) = (fields.first(), fields.get(1)) else {
                        return Err("header sequence entry is not a [name, value] pair".to_string());
                    };
                    let name = interp
                        .to_js_string(name)
                        .map_err(|err| format!("{err:?}"))?;
                    let val = interp.to_js_string(val).map_err(|err| format!("{err:?}"))?;
                    pairs.push((name, val));
                }
                return Ok(pairs);
            }
            // Record object: own enumerable string keys.
            let Some(obj) = value.as_object() else {
                return Err("unsupported headers value".to_string());
            };
            let mut pairs = Vec::new();
            for key in obj.own_enumerable_keys() {
                let val = interp
                    .get_property(value, &key)
                    .map_err(|err| format!("{err:?}"))?;
                let val = interp
                    .to_js_string(&val)
                    .map_err(|err| format!("{err:?}"))?;
                pairs.push((key, val));
            }
            Ok(pairs)
        }
        _ => Err("unsupported headers value".to_string()),
    }
}

/// Validate + merge a parsed headers init, dropping
/// forbidden request headers (the Fetch `Headers` guard
/// for request headers).
fn request_headers_from(
    interp: &mut Interpreter,
    value: &JsValue,
) -> Result<Vec<(String, String)>, String> {
    let raw = parse_headers_init(interp, value)?;
    let mut validated = Vec::new();
    for (name, value) in raw {
        let (name, value) = validate_header(&name, &value)?;
        if is_forbidden_header_name(&name) {
            continue;
        }
        validated.push((name, value));
    }
    Ok(merge_entries(validated))
}

// ---------------------------------------------------------------------
// Body values (byte arrays are the engine's binary convention)
// ---------------------------------------------------------------------

fn bytes_to_array_value(interp: &mut Interpreter, bytes: &[u8]) -> JsValue {
    interp.create_array(
        bytes
            .iter()
            .map(|b| JsValue::Number(f64::from(*b)))
            .collect(),
    )
}

fn array_value_to_bytes(interp: &mut Interpreter, value: &JsValue) -> Result<Vec<u8>, String> {
    let items = interp
        .array_like_values(value)
        .map_err(|err| format!("{err:?}"))?;
    let mut bytes = Vec::with_capacity(items.len());
    for item in &items {
        match item {
            JsValue::Number(n) if n.is_finite() && *n >= 0.0 && *n <= 255.0 && n.fract() == 0.0 => {
                bytes.push(*n as u8);
            }
            _ => return Err("byte array entries must be integers in 0..=255".to_string()),
        }
    }
    Ok(bytes)
}

/// A parsed fetch/Response body: bytes plus the spec
/// default content type for string bodies, when any.
type ParsedBody = Option<(Vec<u8>, Option<String>)>;

/// Parse a fetch/Response body value. The returned content
/// type is the spec default for string bodies (applied by
/// the caller only when no explicit `Content-Type` header
/// is present).
fn parse_body_init(interp: &mut Interpreter, value: &JsValue) -> Result<ParsedBody, String> {
    match value {
        JsValue::Undefined | JsValue::Null => Ok(None),
        JsValue::String(text) => Ok(Some((
            text.as_bytes().to_vec(),
            Some("text/plain;charset=UTF-8".to_string()),
        ))),
        JsValue::Number(_) | JsValue::Bool(_) => {
            let text = interp
                .to_js_string(value)
                .map_err(|err| format!("{err:?}"))?;
            Ok(Some((
                text.into_bytes(),
                Some("text/plain;charset=UTF-8".to_string()),
            )))
        }
        JsValue::Object(_) | JsValue::Function(_) => {
            if interp.is_array_value(value) {
                Ok(Some((array_value_to_bytes(interp, value)?, None)))
            } else {
                Err(
                    "unsupported body type in this subset (string and byte array bodies only)"
                        .to_string(),
                )
            }
        }
        _ => Err(
            "unsupported body type in this subset (string and byte array bodies only)".to_string(),
        ),
    }
}

// ---------------------------------------------------------------------
// fetch
// ---------------------------------------------------------------------

fn normalise_method(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("fetch method must not be empty".to_string());
    }
    if raw.bytes().any(|b| {
        !matches!(b,
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9'
            | b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.'
            | b'^' | b'_' | b'`' | b'|' | b'~')
    }) {
        return Err(format!("invalid fetch method {raw:?}"));
    }
    if raw.eq_ignore_ascii_case("connect")
        || raw.eq_ignore_ascii_case("trace")
        || raw.eq_ignore_ascii_case("track")
    {
        return Err(format!("fetch method {raw:?} is forbidden"));
    }
    // Fetch byte-case normalisation: these names uppercase.
    for name in ["delete", "get", "head", "options", "post", "put"] {
        if raw.eq_ignore_ascii_case(name) {
            return Ok(name.to_ascii_uppercase());
        }
    }
    Ok(raw.to_string())
}

fn resolve_fetch_url(raw: &str, base: &Option<Url>) -> Result<String, String> {
    let url = match base {
        Some(base) => Url::parse_with_base(raw, base),
        None => Url::parse(raw),
    }
    .map_err(|err| format!("invalid fetch URL {raw:?}: {err}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!(
            "fetch only supports http/https URLs in this subset (got scheme {:?})",
            url.scheme()
        ));
    }
    Ok(url.to_string())
}

fn init_prop(interp: &mut Interpreter, init: &JsValue, key: &str) -> Result<JsValue, String> {
    if matches!(init, JsValue::Undefined | JsValue::Null) {
        return Ok(JsValue::Undefined);
    }
    interp
        .get_property(init, key)
        .map_err(|err| format!("{err:?}"))
}

/// Build the host request for one `fetch()` call, or the
/// rejection message (validation failures reject the
/// returned Promise with a TypeError, per Fetch).
#[allow(clippy::too_many_lines)]
fn build_fetch_request(
    interp: &mut Interpreter,
    base: &Option<Url>,
    input: &JsValue,
    init: &JsValue,
) -> Result<FetchRequestData, String> {
    // Input: URL string or a Request-shaped object.
    let (raw_url, input_method, input_headers, input_body) = match input {
        JsValue::String(text) => (text.clone(), None, JsValue::Undefined, JsValue::Undefined),
        JsValue::Object(_) | JsValue::Function(_) => {
            let url_value = interp
                .get_property(input, "url")
                .map_err(|err| format!("{err:?}"))?;
            let raw_url = interp
                .to_js_string(&url_value)
                .map_err(|err| format!("{err:?}"))?;
            if matches!(url_value, JsValue::Undefined) {
                return Err("fetch input object has no url".to_string());
            }
            let method_value = interp
                .get_property(input, "method")
                .map_err(|err| format!("{err:?}"))?;
            let input_method = if matches!(method_value, JsValue::Undefined) {
                None
            } else {
                Some(
                    interp
                        .to_js_string(&method_value)
                        .map_err(|err| format!("{err:?}"))?,
                )
            };
            let input_headers = interp
                .get_property(input, "headers")
                .map_err(|err| format!("{err:?}"))?;
            let input_body = interp
                .get_property(input, "body")
                .map_err(|err| format!("{err:?}"))?;
            (raw_url, input_method, input_headers, input_body)
        }
        _ => return Err("fetch input must be a URL string or a Request object".to_string()),
    };

    // Mode / redirect / signal: named subset gates.
    let mode = init_prop(interp, init, "mode")?;
    if !matches!(mode, JsValue::Undefined) {
        let mode = interp
            .to_js_string(&mode)
            .map_err(|err| format!("{err:?}"))?;
        if mode != "cors" {
            return Err(format!(
                "fetch mode {mode:?} is not supported in this subset (only \"cors\")"
            ));
        }
    }
    let redirect = init_prop(interp, init, "redirect")?;
    if !matches!(redirect, JsValue::Undefined) {
        let redirect = interp
            .to_js_string(&redirect)
            .map_err(|err| format!("{err:?}"))?;
        if redirect != "follow" {
            return Err(format!(
                "fetch redirect mode {redirect:?} is not supported in this subset (only \"follow\")"
            ));
        }
    }
    let signal = init_prop(interp, init, "signal")?;
    if !matches!(signal, JsValue::Undefined | JsValue::Null) {
        return Err("fetch AbortSignal is not supported in this subset".to_string());
    }
    // `credentials` is accepted and follows the client
    // cookie-jar model (module docs).

    let method_raw = match init_prop(interp, init, "method")? {
        JsValue::Undefined => input_method.unwrap_or_else(|| "GET".to_string()),
        other => interp
            .to_js_string(&other)
            .map_err(|err| format!("{err:?}"))?,
    };
    let method = normalise_method(&method_raw)?;

    let headers_value = init_prop(interp, init, "headers")?;
    let mut headers = if matches!(headers_value, JsValue::Undefined) {
        request_headers_from(interp, &input_headers)?
    } else {
        request_headers_from(interp, &headers_value)?
    };

    let body_value = init_prop(interp, init, "body")?;
    let body_value = if matches!(body_value, JsValue::Undefined) {
        &input_body
    } else {
        &body_value
    };
    let parsed_body = parse_body_init(interp, body_value)?;
    let (body, default_content_type) = match parsed_body {
        Some((bytes, default_ct)) => (bytes, default_ct),
        None => (Vec::new(), None),
    };
    if !body.is_empty() && matches!(method.as_str(), "GET" | "HEAD") {
        return Err(format!("fetch with method {method} must not have a body"));
    }
    if let Some(ct) = default_content_type {
        if !headers.iter().any(|(name, _)| name == "content-type") {
            headers.push(("content-type".to_string(), ct));
        }
    }

    let url = resolve_fetch_url(&raw_url, base)?;
    Ok(FetchRequestData {
        url,
        method,
        headers,
        body,
    })
}

fn install_fetch(interp: &mut Interpreter, queue: PageNetworkQueue, base: Option<Url>) -> JsValue {
    let queue_for_fetch = Rc::clone(&queue);
    let fetch_base = base.clone();
    interp.make_native("fetch", 1, move |interp, _this, args, _is_new| {
        let input = first_arg(&args);
        if matches!(input, JsValue::Undefined) {
            return Err(type_error("fetch requires an input argument"));
        }
        let init = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let promise = create_promise(interp);
        let (resolve, reject) = make_resolving_functions(interp, &promise);
        match build_fetch_request(interp, &fetch_base, &input, &init) {
            Ok(request) => {
                queue_for_fetch
                    .borrow_mut()
                    .fetches
                    .push_back(PendingFetch {
                        request,
                        resolve,
                        reject,
                    });
            }
            Err(message) => {
                let reason = interp.make_error("TypeError", message);
                reject_promise(interp, &promise, &reason);
            }
        }
        Ok(promise)
    })
}

// ---------------------------------------------------------------------
// Headers
// ---------------------------------------------------------------------

fn header_name_arg(interp: &mut Interpreter, value: &JsValue) -> Result<Option<String>, String> {
    let name = interp
        .to_js_string(value)
        .map_err(|err| format!("{err:?}"))?;
    match validate_header(&name, "") {
        Ok((name, _)) => Ok(Some(name)),
        Err(_) => Ok(None),
    }
}

fn make_header_iterator(interp: &mut Interpreter, items: Vec<JsValue>) -> JsValue {
    let index = Rc::new(RefCell::new(0usize));
    let items = Rc::new(items);
    let iterator = JsObject::with_prototype("Object", Some(interp.object_prototype_value()));
    let items_next = Rc::clone(&items);
    let index_next = Rc::clone(&index);
    let next = interp.make_native("next", 0, move |interp, _this, _args, _new| {
        let mut idx = index_next.borrow_mut();
        let result = JsObject::with_prototype("Object", Some(interp.object_prototype_value()));
        if *idx < items_next.len() {
            let value = items_next[*idx].clone();
            *idx += 1;
            result.set("done", JsValue::Bool(false));
            result.set("value", value);
        } else {
            result.set("done", JsValue::Bool(true));
            result.set("value", JsValue::Undefined);
        }
        Ok(JsValue::Object(result))
    });
    iterator.set("next", next);
    JsValue::Object(iterator)
}

fn define_fn(obj: &JsObject, name: &str, value: JsValue) {
    obj.define_descriptor(name, PropDesc::data_attrs(value, true, false, true));
}

fn install_headers(interp: &mut Interpreter) {
    let prototype_obj =
        JsObject::with_prototype("HeadersPrototype", Some(interp.object_prototype_value()));
    let prototype_value = JsValue::Object(prototype_obj.clone());

    let get_fn = interp.make_native("get", 1, |interp, this, args, _new| {
        let obj = require_headers(interp, &this)?;
        let entries = read_entries(interp, &obj)?;
        let Some(name) = header_name_arg(interp, &first_arg(&args)).map_err(type_error)? else {
            return Ok(JsValue::Null);
        };
        for (n, v) in entries {
            if n == name {
                return Ok(JsValue::String(v));
            }
        }
        Ok(JsValue::Null)
    });
    define_fn(&prototype_obj, "get", get_fn);

    let has_fn = interp.make_native("has", 1, |interp, this, args, _new| {
        let obj = require_headers(interp, &this)?;
        let entries = read_entries(interp, &obj)?;
        let Some(name) = header_name_arg(interp, &first_arg(&args)).map_err(type_error)? else {
            return Ok(JsValue::Bool(false));
        };
        Ok(JsValue::Bool(entries.iter().any(|(n, _)| *n == name)))
    });
    define_fn(&prototype_obj, "has", has_fn);

    let set_fn = interp.make_native("set", 2, |interp, this, args, _new| {
        let obj = require_headers(interp, &this)?;
        let name = interp.to_js_string(&first_arg(&args))?;
        let value = interp.to_js_string(&args.get(1).cloned().unwrap_or(JsValue::Undefined))?;
        let (name, value) = validate_header(&name, &value).map_err(type_error)?;
        let mut entries = read_entries(interp, &obj)?;
        entries.retain(|(n, _)| *n != name);
        entries.push((name, value));
        write_entries(interp, &obj, &entries);
        Ok(JsValue::Undefined)
    });
    define_fn(&prototype_obj, "set", set_fn);

    let append_fn = interp.make_native("append", 2, |interp, this, args, _new| {
        let obj = require_headers(interp, &this)?;
        let name = interp.to_js_string(&first_arg(&args))?;
        let value = interp.to_js_string(&args.get(1).cloned().unwrap_or(JsValue::Undefined))?;
        let (name, value) = validate_header(&name, &value).map_err(type_error)?;
        let mut entries = read_entries(interp, &obj)?;
        entries.push((name, value));
        write_entries(interp, &obj, &merge_entries(entries));
        Ok(JsValue::Undefined)
    });
    define_fn(&prototype_obj, "append", append_fn);

    let delete_fn = interp.make_native("delete", 1, |interp, this, args, _new| {
        let obj = require_headers(interp, &this)?;
        let Some(name) = header_name_arg(interp, &first_arg(&args)).map_err(type_error)? else {
            return Ok(JsValue::Undefined);
        };
        let mut entries = read_entries(interp, &obj)?;
        entries.retain(|(n, _)| *n != name);
        write_entries(interp, &obj, &entries);
        Ok(JsValue::Undefined)
    });
    define_fn(&prototype_obj, "delete", delete_fn);

    let for_each_fn = interp.make_native("forEach", 1, |interp, this, args, _new| {
        let obj = require_headers(interp, &this)?;
        let callback = first_arg(&args);
        if !interp.is_callable(&callback) {
            return Err(type_error("Headers.forEach callback is not a function"));
        }
        let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let entries = read_entries(interp, &obj)?;
        let headers_value = this.clone();
        for (name, value) in entries {
            interp.call_value(
                callback.clone(),
                this_arg.clone(),
                vec![
                    JsValue::String(value),
                    JsValue::String(name),
                    headers_value.clone(),
                ],
            )?;
        }
        Ok(JsValue::Undefined)
    });
    define_fn(&prototype_obj, "forEach", for_each_fn);

    let entries_fn = interp.make_native("entries", 0, |interp, this, _args, _new| {
        let obj = require_headers(interp, &this)?;
        let entries = read_entries(interp, &obj)?;
        let items: Vec<JsValue> = entries
            .into_iter()
            .map(|(n, v)| interp.create_array(vec![JsValue::String(n), JsValue::String(v)]))
            .collect();
        Ok(make_header_iterator(interp, items))
    });
    define_fn(&prototype_obj, "entries", entries_fn.clone());
    if let Some(key) = interp.well_known_key("iterator") {
        prototype_obj
            .define_descriptor_key(&key, PropDesc::data_attrs(entries_fn, true, false, true));
    }

    let keys_fn = interp.make_native("keys", 0, |interp, this, _args, _new| {
        let obj = require_headers(interp, &this)?;
        let entries = read_entries(interp, &obj)?;
        let items: Vec<JsValue> = entries
            .into_iter()
            .map(|(n, _)| JsValue::String(n))
            .collect();
        Ok(make_header_iterator(interp, items))
    });
    define_fn(&prototype_obj, "keys", keys_fn);

    let values_fn = interp.make_native("values", 0, |interp, this, _args, _new| {
        let obj = require_headers(interp, &this)?;
        let entries = read_entries(interp, &obj)?;
        let items: Vec<JsValue> = entries
            .into_iter()
            .map(|(_, v)| JsValue::String(v))
            .collect();
        Ok(make_header_iterator(interp, items))
    });
    define_fn(&prototype_obj, "values", values_fn);

    let ctor = interp.make_native("Headers", 0, |interp, _this, args, is_new| {
        if !is_new {
            return Err(type_error("Headers constructor requires 'new'"));
        }
        let init = first_arg(&args);
        let raw = parse_headers_init(interp, &init).map_err(type_error)?;
        let mut validated = Vec::new();
        for (name, value) in raw {
            validated.push(validate_header(&name, &value).map_err(type_error)?);
        }
        Ok(make_headers_value(interp, &validated))
    });
    if let Some(obj) = ctor.as_object().cloned() {
        obj.define_descriptor(
            "prototype",
            PropDesc::data_attrs(prototype_value.clone(), true, false, false),
        );
        prototype_obj.define_descriptor(
            "constructor",
            PropDesc::data_attrs(ctor.clone(), true, false, true),
        );
    }
    interp.define_global("Headers", ctor);
}

// ---------------------------------------------------------------------
// Response
// ---------------------------------------------------------------------

fn require_response(this: &JsValue) -> FlowResult<JsObject> {
    match this.as_object() {
        Some(obj) if obj.class() == "Response" => Ok(obj.clone()),
        _ => Err(type_error(
            "Response method called on an incompatible receiver",
        )),
    }
}

fn response_body_bytes(interp: &mut Interpreter, obj: &JsObject) -> Result<Vec<u8>, String> {
    match obj.primitive_value() {
        Some(value) => array_value_to_bytes(interp, &value),
        None => Ok(Vec::new()),
    }
}

fn response_mark_used(interp: &mut Interpreter, obj: &JsObject) -> FlowResult<Vec<u8>> {
    let used = interp
        .get_property(&JsValue::Object(obj.clone()), "__spiralBodyUsed")
        .unwrap_or(JsValue::Undefined);
    if matches!(used, JsValue::Bool(true)) {
        return Err(type_error("Body is unusable: Body has already been read"));
    }
    obj.set("__spiralBodyUsed", JsValue::Bool(true));
    let bytes = response_body_bytes(interp, obj).map_err(type_error)?;
    Ok(bytes)
}

/// Build the JS `Response` value for one completed fetch
/// (called by the renderer host through
/// `Vortex::create_fetch_response`).
pub(crate) fn create_response_value(interp: &mut Interpreter, data: FetchResponseData) -> JsValue {
    let obj = JsObject::with_prototype("Response", Some(interp.ctor_prototype("Response")));
    obj.set_primitive_value(bytes_to_array_value(interp, &data.body));
    obj.define_descriptor(
        "__spiralBodyUsed",
        PropDesc::data_attrs(JsValue::Bool(false), true, false, false),
    );
    obj.set("status", JsValue::Number(f64::from(data.status)));
    obj.set("ok", JsValue::Bool((200..300).contains(&data.status)));
    obj.set("statusText", JsValue::String(String::new()));
    obj.set("url", JsValue::String(data.url));
    obj.set("redirected", JsValue::Bool(data.redirected));
    obj.set("headers", make_headers_value(interp, &data.headers));
    JsValue::Object(obj)
}

fn install_response(interp: &mut Interpreter) {
    let prototype_obj =
        JsObject::with_prototype("ResponsePrototype", Some(interp.object_prototype_value()));
    let prototype_value = JsValue::Object(prototype_obj.clone());

    let text_fn = interp.make_native("text", 0, |interp, this, _args, _new| {
        let obj = require_response(&this)?;
        let promise = create_promise(interp);
        match response_mark_used(interp, &obj) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                resolve_promise(interp, &promise, JsValue::String(text));
            }
            Err(error) => {
                let reason = interp.thrown_value(&error);
                reject_promise(interp, &promise, &reason);
            }
        }
        Ok(promise)
    });
    define_fn(&prototype_obj, "text", text_fn);

    let json_fn = interp.make_native("json", 0, |interp, this, _args, _new| {
        let obj = require_response(&this)?;
        let promise = create_promise(interp);
        match response_mark_used(interp, &obj) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                let json_global = interp
                    .global_value("JSON")
                    .ok_or_else(|| type_error("JSON global is unavailable"))?;
                let parse_fn = interp.get_property(&json_global, "parse")?;
                match interp.call_value(parse_fn, json_global, vec![JsValue::String(text)]) {
                    Ok(value) => resolve_promise(interp, &promise, value),
                    Err(error) => {
                        let reason = interp.thrown_value(&error);
                        reject_promise(interp, &promise, &reason);
                    }
                }
            }
            Err(error) => {
                let reason = interp.thrown_value(&error);
                reject_promise(interp, &promise, &reason);
            }
        }
        Ok(promise)
    });
    define_fn(&prototype_obj, "json", json_fn);

    let array_buffer_fn = interp.make_native("arrayBuffer", 0, |interp, this, _args, _new| {
        let obj = require_response(&this)?;
        let promise = create_promise(interp);
        match response_mark_used(interp, &obj) {
            Ok(bytes) => {
                let value = bytes_to_array_value(interp, &bytes);
                resolve_promise(interp, &promise, value);
            }
            Err(error) => {
                let reason = interp.thrown_value(&error);
                reject_promise(interp, &promise, &reason);
            }
        }
        Ok(promise)
    });
    define_fn(&prototype_obj, "arrayBuffer", array_buffer_fn);

    let ctor = interp.make_native("Response", 0, |interp, _this, args, is_new| {
        if !is_new {
            return Err(type_error("Response constructor requires 'new'"));
        }
        let body_value = first_arg(&args);
        let init = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let mut status = 200u16;
        let mut status_text = String::new();
        if !matches!(init, JsValue::Undefined | JsValue::Null) {
            let status_value = interp.get_property(&init, "status")?;
            if !matches!(status_value, JsValue::Undefined) {
                let n = interp.to_number_value(&status_value)?;
                if !n.is_finite() || n.fract() != 0.0 || !(200.0..=599.0).contains(&n) {
                    return Err(FlowError::Engine(VortexError::RangeError(format!(
                        "Response status {n} is out of range (200..=599)"
                    ))));
                }
                status = n as u16;
            }
            let text_value = interp.get_property(&init, "statusText")?;
            if !matches!(text_value, JsValue::Undefined) {
                status_text = interp.to_js_string(&text_value)?;
            }
        }
        let parsed_body = parse_body_init(interp, &body_value).map_err(type_error)?;
        let (body, default_ct) = match parsed_body {
            Some((bytes, default_ct)) => (bytes, default_ct),
            None => (Vec::new(), None),
        };
        if !body.is_empty() && matches!(status, 204 | 205 | 304) {
            return Err(type_error(format!(
                "Response with status {status} must not have a body"
            )));
        }
        let mut headers: Vec<(String, String)> = Vec::new();
        if !matches!(init, JsValue::Undefined | JsValue::Null) {
            let headers_value = interp.get_property(&init, "headers")?;
            let raw = parse_headers_init(interp, &headers_value).map_err(type_error)?;
            for (name, value) in raw {
                headers.push(validate_header(&name, &value).map_err(type_error)?);
            }
        }
        if let Some(ct) = default_ct {
            if !headers.iter().any(|(name, _)| name == "content-type") {
                headers.push(("content-type".to_string(), ct));
            }
        }
        let obj = JsObject::with_prototype("Response", Some(interp.ctor_prototype("Response")));
        obj.set_primitive_value(bytes_to_array_value(interp, &body));
        obj.define_descriptor(
            "__spiralBodyUsed",
            PropDesc::data_attrs(JsValue::Bool(false), true, false, false),
        );
        obj.set("status", JsValue::Number(f64::from(status)));
        obj.set("ok", JsValue::Bool((200..300).contains(&status)));
        obj.set("statusText", JsValue::String(status_text));
        obj.set("url", JsValue::String(String::new()));
        obj.set("redirected", JsValue::Bool(false));
        obj.set("headers", make_headers_value(interp, &headers));
        Ok(JsValue::Object(obj))
    });
    if let Some(obj) = ctor.as_object().cloned() {
        obj.define_descriptor(
            "prototype",
            PropDesc::data_attrs(prototype_value.clone(), true, false, false),
        );
        prototype_obj.define_descriptor(
            "constructor",
            PropDesc::data_attrs(ctor.clone(), true, false, true),
        );
    }
    interp.define_global("Response", ctor);
}

// ---------------------------------------------------------------------
// WebSocket
// ---------------------------------------------------------------------

fn ws_id_of(obj: &JsObject) -> Option<u64> {
    match obj.primitive_value() {
        Some(JsValue::Number(n)) if n.is_finite() && n >= 0.0 => Some(n as u64),
        _ => None,
    }
}

fn require_websocket(this: &JsValue) -> FlowResult<(JsObject, u64)> {
    match this.as_object() {
        Some(obj) if obj.class() == "WebSocket" => {
            let id = ws_id_of(obj)
                .ok_or_else(|| type_error("WebSocket method called on an incompatible receiver"))?;
            Ok((obj.clone(), id))
        }
        _ => Err(type_error(
            "WebSocket method called on an incompatible receiver",
        )),
    }
}

fn ws_ready_state(obj: &JsObject) -> u32 {
    match obj.get("readyState") {
        Some(JsValue::Number(n)) => n as u32,
        _ => 3,
    }
}

fn valid_ws_protocol_token(token: &str) -> bool {
    !token.is_empty()
        && token.bytes().all(|b| {
            matches!(b,
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9'
                | b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.'
                | b'^' | b'_' | b'`' | b'|' | b'~')
        })
}

fn install_websocket(interp: &mut Interpreter, queue: PageNetworkQueue, base: Option<Url>) {
    let prototype_obj =
        JsObject::with_prototype("WebSocketPrototype", Some(interp.object_prototype_value()));
    let prototype_value = JsValue::Object(prototype_obj.clone());

    // readyState constants (ctor + prototype, per spec).
    for (name, value) in [
        ("CONNECTING", 0.0),
        ("OPEN", 1.0),
        ("CLOSING", 2.0),
        ("CLOSED", 3.0),
    ] {
        prototype_obj.define_descriptor(
            name,
            PropDesc::data_attrs(JsValue::Number(value), false, true, false),
        );
    }

    let queue_send = Rc::clone(&queue);
    let send_fn = interp.make_native("send", 1, move |interp, this, args, _new| {
        let (obj, id) = require_websocket(&this)?;
        match ws_ready_state(&obj) {
            0 => {
                return Err(type_error(
                    "InvalidStateError: WebSocket is still CONNECTING",
                ));
            }
            1 => {}
            _ => return Ok(JsValue::Undefined),
        }
        let data_value = first_arg(&args);
        let data = match &data_value {
            JsValue::String(text) => WsData::Text(text.clone()),
            JsValue::Number(_) | JsValue::Bool(_) => {
                WsData::Text(interp.to_js_string(&data_value)?)
            }
            JsValue::Object(_) | JsValue::Function(_) if interp.is_array_value(&data_value) => {
                WsData::Binary(array_value_to_bytes(interp, &data_value).map_err(type_error)?)
            }
            _ => {
                return Err(type_error(
                    "WebSocket.send data must be a string or a byte array in this subset",
                ));
            }
        };
        let sent = data.byte_len() as f64;
        let buffered = match obj.get("bufferedAmount") {
            Some(JsValue::Number(n)) => n,
            _ => 0.0,
        };
        obj.set("bufferedAmount", JsValue::Number(buffered + sent));
        queue_send
            .borrow_mut()
            .ws_ops
            .push_back(WsOp::Send { id, data });
        Ok(JsValue::Undefined)
    });
    define_fn(&prototype_obj, "send", send_fn);

    let queue_close = Rc::clone(&queue);
    let close_fn = interp.make_native("close", 2, move |interp, this, args, _new| {
        let (obj, id) = require_websocket(&this)?;
        let mut code = 1000u16;
        if let Some(code_value) = args.first() {
            if !matches!(code_value, JsValue::Undefined) {
                let n = interp.to_number_value(code_value)?;
                if !n.is_finite()
                    || n.fract() != 0.0
                    || !(1000.0..=4999.0).contains(&n)
                    || (1004.0..=1014.0).contains(&n)
                    || (1015.0..=2999.0).contains(&n)
                {
                    return Err(syntax_error(format!(
                        "WebSocket close code {n} is invalid (1000 or 3000..=4999)"
                    )));
                }
                code = n as u16;
            }
        }
        let mut reason = String::new();
        if let Some(reason_value) = args.get(1) {
            if !matches!(reason_value, JsValue::Undefined) {
                reason = interp.to_js_string(reason_value)?;
                if reason.len() > 123 {
                    return Err(syntax_error(
                        "WebSocket close reason exceeds 123 bytes".to_string(),
                    ));
                }
            }
        }
        match ws_ready_state(&obj) {
            0 => {
                obj.set("readyState", JsValue::Number(3.0));
                let mut state = queue_close.borrow_mut();
                if !state.aborted_ws.contains(&id) {
                    state.aborted_ws.push(id);
                }
                state.ws_ops.push_back(WsOp::Close { id, code, reason });
            }
            1 => {
                obj.set("readyState", JsValue::Number(2.0));
                queue_close
                    .borrow_mut()
                    .ws_ops
                    .push_back(WsOp::Close { id, code, reason });
            }
            _ => {}
        }
        Ok(JsValue::Undefined)
    });
    define_fn(&prototype_obj, "close", close_fn);

    let queue_add = Rc::clone(&queue);
    let add_listener_fn =
        interp.make_native("addEventListener", 2, move |interp, this, args, _new| {
            let (_obj, id) = require_websocket(&this)?;
            let ty = interp.to_js_string(&first_arg(&args))?;
            let callback = args.get(1).cloned().unwrap_or(JsValue::Undefined);
            if matches!(callback, JsValue::Null | JsValue::Undefined) {
                return Ok(JsValue::Undefined);
            }
            if !interp.is_callable(&callback) {
                return Err(type_error("addEventListener callback is not a function"));
            }
            let mut state = queue_add.borrow_mut();
            let duplicate = state.ws_listeners.iter().any(|entry| {
                entry.id == id
                    && entry.ty == ty
                    && match (&entry.callback, &callback) {
                        (JsValue::Object(a), JsValue::Object(b)) => a.same_object(b),
                        (JsValue::Function(a), JsValue::Function(b)) => a.same_object(b),
                        _ => false,
                    }
            });
            if !duplicate {
                state
                    .ws_listeners
                    .push(WsListenerEntry { id, ty, callback });
            }
            Ok(JsValue::Undefined)
        });
    define_fn(&prototype_obj, "addEventListener", add_listener_fn);

    let queue_remove = Rc::clone(&queue);
    let remove_listener_fn =
        interp.make_native("removeEventListener", 2, move |interp, this, args, _new| {
            let (_obj, id) = require_websocket(&this)?;
            let ty = interp.to_js_string(&first_arg(&args))?;
            let Some(callback) = args.get(1).cloned() else {
                return Err(type_error("removeEventListener requires a callback"));
            };
            queue_remove.borrow_mut().ws_listeners.retain(|entry| {
                !(entry.id == id
                    && entry.ty == ty
                    && match (&entry.callback, &callback) {
                        (JsValue::Object(a), JsValue::Object(b)) => a.same_object(b),
                        (JsValue::Function(a), JsValue::Function(b)) => a.same_object(b),
                        _ => false,
                    })
            });
            Ok(JsValue::Undefined)
        });
    define_fn(&prototype_obj, "removeEventListener", remove_listener_fn);

    let queue_ctor = Rc::clone(&queue);
    let ctor_base = base.clone();
    let ctor = interp.make_native("WebSocket", 1, move |interp, _this, args, is_new| {
        if !is_new {
            return Err(type_error("WebSocket constructor requires 'new'"));
        }
        let url_value = first_arg(&args);
        if matches!(url_value, JsValue::Undefined) {
            return Err(type_error("WebSocket constructor requires a URL"));
        }
        let raw_url = interp.to_js_string(&url_value)?;
        // Subprotocol list: string or sequence of strings.
        let mut protocols: Vec<String> = Vec::new();
        if let Some(protocols_value) = args.get(1) {
            match protocols_value {
                JsValue::Undefined | JsValue::Null => {}
                JsValue::String(text) => protocols.push(text.clone()),
                JsValue::Object(_) | JsValue::Function(_)
                    if interp.is_array_value(protocols_value) =>
                {
                    let items = interp.array_like_values(protocols_value)?;
                    for item in &items {
                        protocols.push(interp.to_js_string(item)?);
                    }
                }
                _ => {
                    return Err(type_error(
                        "WebSocket protocols must be a string or an array of strings",
                    ));
                }
            }
        }
        for protocol in &protocols {
            if !valid_ws_protocol_token(protocol) {
                return Err(syntax_error(format!(
                    "WebSocket protocol {protocol:?} is not a valid token"
                )));
            }
        }
        // Resolve against the document base first, then map
        // http->ws / https->wss on the absolute URL (spec).
        let resolved = match &ctor_base {
            Some(base) => Url::parse_with_base(&raw_url, base),
            None => Url::parse(&raw_url),
        }
        .map_err(|err| syntax_error(format!("invalid WebSocket URL {raw_url:?}: {err}")))?;
        let resolved_text = resolved.to_string();
        let resolved_text = match resolved.scheme() {
            "ws" | "wss" => resolved_text,
            "http" => format!("ws://{}", &resolved_text["http://".len()..]),
            "https" => format!("wss://{}", &resolved_text["https://".len()..]),
            other => {
                return Err(syntax_error(format!(
                    "WebSocket URL scheme {other:?} is not supported (want ws/wss)"
                )));
            }
        };
        let obj = JsObject::with_prototype("WebSocket", Some(interp.ctor_prototype("WebSocket")));
        let id = {
            let mut state = queue_ctor.borrow_mut();
            let id = state.next_ws_id;
            state.next_ws_id = state.next_ws_id.wrapping_add(1).max(1);
            id
        };
        obj.set_primitive_value(JsValue::Number(id as f64));
        obj.set("url", JsValue::String(resolved_text.clone()));
        obj.set("readyState", JsValue::Number(0.0));
        obj.set("protocol", JsValue::String(String::new()));
        obj.set("extensions", JsValue::String(String::new()));
        obj.set("bufferedAmount", JsValue::Number(0.0));
        obj.set("onopen", JsValue::Null);
        obj.set("onmessage", JsValue::Null);
        obj.set("onerror", JsValue::Null);
        obj.set("onclose", JsValue::Null);
        let socket = JsValue::Object(obj);
        queue_ctor.borrow_mut().ws_ops.push_back(WsOp::Dial {
            id,
            url: resolved_text,
            protocols,
            socket: socket.clone(),
        });
        Ok(socket)
    });
    if let Some(obj) = ctor.as_object().cloned() {
        obj.define_descriptor(
            "prototype",
            PropDesc::data_attrs(prototype_value.clone(), true, false, false),
        );
        prototype_obj.define_descriptor(
            "constructor",
            PropDesc::data_attrs(ctor.clone(), true, false, true),
        );
        for (name, value) in [
            ("CONNECTING", 0.0),
            ("OPEN", 1.0),
            ("CLOSING", 2.0),
            ("CLOSED", 3.0),
        ] {
            obj.define_descriptor(
                name,
                PropDesc::data_attrs(JsValue::Number(value), false, true, false),
            );
        }
    }
    interp.define_global("WebSocket", ctor);
}

/// Install `fetch`/`WebSocket`/`Response`/`Headers` for one
/// page realm (called by `Vortex::attach_page_network`).
pub(crate) fn install(interp: &mut Interpreter, queue: PageNetworkQueue, base_url: &str) {
    let base = Url::parse(base_url).ok();
    install_headers(interp);
    install_response(interp);
    install_websocket(interp, Rc::clone(&queue), base.clone());
    let fetch_fn = install_fetch(interp, Rc::clone(&queue), base);
    interp.define_global("fetch", fetch_fn);
}

/// Deliver one lifecycle event to a socket object: update
/// `readyState`, then invoke the `on*` handler property and
/// every matching `addEventListener` listener with a fresh
/// event object (`this` is the socket). A throwing handler
/// does not stop the rest; the first failure is returned
/// after all ran. Returns how many handlers were invoked.
pub(crate) fn deliver_event(
    interp: &mut Interpreter,
    queue: &PageNetworkQueue,
    socket: &JsValue,
    event: WebSocketEvent,
) -> FlowResult<usize> {
    let Some(obj) = socket.as_object().cloned() else {
        return Err(type_error("WebSocket event target is not an object"));
    };
    let (ty, handler_prop) = match &event {
        WebSocketEvent::Open => {
            obj.set("readyState", JsValue::Number(1.0));
            ("open", "onopen")
        }
        WebSocketEvent::Message(_) => ("message", "onmessage"),
        WebSocketEvent::Error(_) => {
            obj.set("readyState", JsValue::Number(3.0));
            ("error", "onerror")
        }
        WebSocketEvent::Close { .. } => {
            obj.set("readyState", JsValue::Number(3.0));
            ("close", "onclose")
        }
    };
    let event_obj = JsObject::new("Event");
    event_obj.set("type", JsValue::String(ty.to_string()));
    event_obj.set("target", socket.clone());
    event_obj.set("currentTarget", socket.clone());
    event_obj.set("bubbles", JsValue::Bool(false));
    match &event {
        WebSocketEvent::Message(data) => {
            let data_value = match data {
                WsData::Text(text) => JsValue::String(text.clone()),
                WsData::Binary(bytes) => bytes_to_array_value(interp, bytes),
            };
            event_obj.set("data", data_value);
            event_obj.set("origin", JsValue::String(String::new()));
            event_obj.set("lastEventId", JsValue::String(String::new()));
        }
        WebSocketEvent::Error(message) => {
            event_obj.set("message", JsValue::String(message.clone()));
        }
        WebSocketEvent::Close {
            code,
            reason,
            was_clean,
        } => {
            event_obj.set("code", JsValue::Number(f64::from(*code)));
            event_obj.set("reason", JsValue::String(reason.clone()));
            event_obj.set("wasClean", JsValue::Bool(*was_clean));
        }
        WebSocketEvent::Open => {}
    }
    let event_value = JsValue::Object(event_obj);

    let mut ran = 0usize;
    let mut first_error: Option<FlowError> = None;
    let handler = interp.get_property(socket, handler_prop)?;
    if interp.is_callable(&handler) {
        ran += 1;
        if let Err(error) = interp.call_value(handler, socket.clone(), vec![event_value.clone()]) {
            if first_error.is_none() {
                first_error = Some(error);
            }
        }
    }
    if let Some(id) = ws_id_of(&obj) {
        let callbacks: Vec<JsValue> = queue
            .borrow()
            .ws_listeners
            .iter()
            .filter(|entry| entry.id == id && entry.ty == ty)
            .map(|entry| entry.callback.clone())
            .collect();
        for callback in callbacks {
            ran += 1;
            if let Err(error) =
                interp.call_value(callback, socket.clone(), vec![event_value.clone()])
            {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(ran),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::Vortex;

    fn attached() -> (Vortex, PageNetworkQueue) {
        let queue = new_page_network_queue();
        let mut vortex = Vortex::new();
        vortex.init().unwrap();
        vortex.attach_page_network(Rc::clone(&queue), "http://example.com/page");
        (vortex, queue)
    }

    fn eval_str(vortex: &mut Vortex, script: &str) -> String {
        match vortex.execute(script) {
            Ok(JsValue::String(s)) => s,
            Ok(other) => panic!("expected string, got {other:?}"),
            Err(err) => panic!("{script:?} failed: {err:?}"),
        }
    }

    #[test]
    fn fetch_enqueues_and_response_settles_the_chain() {
        let (mut vortex, queue) = attached();
        vortex
            .execute(
                "globalThis.out = 'pending'; \
                 fetch('/data', { method: 'post', headers: { 'X-A': '1' }, body: 'hi' }) \
                   .then((r) => r.text().then((t) => { globalThis.out = r.status + ':' + t; }));",
            )
            .unwrap();
        let pending = queue
            .borrow_mut()
            .fetches
            .pop_front()
            .expect("one fetch queued");
        assert_eq!(pending.request.url, "http://example.com/data");
        assert_eq!(pending.request.method, "POST");
        assert_eq!(pending.request.body, b"hi");
        assert!(
            pending
                .request
                .headers
                .contains(&("x-a".to_string(), "1".to_string())),
            "{:?}",
            pending.request.headers
        );
        assert!(
            pending.request.headers.contains(&(
                "content-type".to_string(),
                "text/plain;charset=UTF-8".to_string()
            )),
            "string body gains the spec default content type: {:?}",
            pending.request.headers
        );
        assert_eq!(eval_str(&mut vortex, "globalThis.out"), "pending");

        let response = vortex.create_fetch_response(FetchResponseData {
            status: 201,
            headers: vec![("content-type".to_string(), "text/plain".to_string())],
            body: b"hello".to_vec(),
            url: "http://example.com/data".to_string(),
            redirected: false,
        });
        vortex
            .call_value(pending.resolve.clone(), JsValue::Undefined, vec![response])
            .unwrap();
        vortex.pump().unwrap();
        assert_eq!(eval_str(&mut vortex, "globalThis.out"), "201:hello");
    }

    #[test]
    fn fetch_rejects_forbidden_method_get_body_and_non_cors_mode_by_name() {
        let (mut vortex, queue) = attached();
        vortex
            .execute(
                "globalThis.out = ''; \
                 fetch('/a', { method: 'CONNECT' }).catch((e) => { globalThis.out += 'm:' + e.message; }); \
                 fetch('/b', { method: 'GET', body: 'x' }).catch((e) => { globalThis.out += '|g:' + e.message; }); \
                 fetch('/c', { mode: 'no-cors' }).catch((e) => { globalThis.out += '|c:' + e.message; });",
            )
            .unwrap();
        assert!(
            queue.borrow().fetches.is_empty(),
            "invalid fetches reject without queueing host work"
        );
        let out = eval_str(&mut vortex, "globalThis.out");
        assert!(out.contains("CONNECT"), "got {out:?}");
        assert!(out.contains("must not have a body"), "got {out:?}");
        assert!(out.contains("no-cors"), "got {out:?}");
    }

    #[test]
    fn fetch_rejection_value_and_headers_forms() {
        let (mut vortex, queue) = attached();
        // Host-side rejection (network failure) settles as a
        // TypeError the page catch observes.
        vortex
            .execute(
                "globalThis.out = 'pending'; \
                 const h = new Headers(); h.append('X-One', '1'); h.append('Cookie', 'session=no'); \
                 fetch('/d', { headers: h }).catch((e) => { globalThis.out = 'caught:' + e.message; });",
            )
            .unwrap();
        let pending = queue
            .borrow_mut()
            .fetches
            .pop_front()
            .expect("fetch queued");
        assert_eq!(
            pending.request.headers,
            vec![("x-one".to_string(), "1".to_string())],
            "Headers instance init; forbidden Cookie filtered: {:?}",
            pending.request.headers
        );
        let reason = vortex.fetch_type_error("network down");
        vortex
            .call_value(pending.reject.clone(), JsValue::Undefined, vec![reason])
            .unwrap();
        vortex.pump().unwrap();
        assert_eq!(
            eval_str(&mut vortex, "globalThis.out"),
            "caught:network down"
        );
    }

    #[test]
    fn websocket_dial_open_message_and_close_flow() {
        let (mut vortex, queue) = attached();
        vortex
            .execute(
                "globalThis.out = ''; \
                 const ws = new WebSocket('/chat'); \
                 globalThis.wsState = '' + ws.readyState; \
                 ws.onopen = () => { globalThis.out += 'open:' + ws.readyState + ';'; ws.send('hello'); }; \
                 ws.onmessage = (e) => { globalThis.out += 'msg:' + e.data + ';'; }; \
                 ws.onclose = (e) => { globalThis.out += 'close:' + e.code + ';'; }; \
                 globalThis.ws = ws;",
            )
            .unwrap();
        assert_eq!(eval_str(&mut vortex, "globalThis.wsState"), "0");
        let socket = eval_str(&mut vortex, "typeof globalThis.ws");
        assert_eq!(socket, "object");
        let (dial_url, socket_value) = {
            let mut state = queue.borrow_mut();
            match state.ws_ops.pop_front().expect("dial queued") {
                WsOp::Dial { url, socket, .. } => (url, socket),
                other => panic!("expected Dial, got {other:?}"),
            }
        };
        assert_eq!(dial_url, "ws://example.com/chat");

        vortex
            .deliver_websocket_event(&queue, &socket_value, WebSocketEvent::Open)
            .unwrap();
        assert_eq!(
            eval_str(&mut vortex, "globalThis.out"),
            "open:1;",
            "onopen ran with readyState OPEN"
        );
        {
            let mut state = queue.borrow_mut();
            match state.ws_ops.pop_front().expect("send queued by onopen") {
                WsOp::Send { data, .. } => {
                    assert_eq!(data, WsData::Text("hello".to_string()))
                }
                other => panic!("expected Send, got {other:?}"),
            }
        }
        vortex
            .deliver_websocket_event(
                &queue,
                &socket_value,
                WebSocketEvent::Message(WsData::Text("echo".to_string())),
            )
            .unwrap();
        assert_eq!(eval_str(&mut vortex, "globalThis.out"), "open:1;msg:echo;");
        vortex
            .execute("globalThis.ws.close(1000, 'done');")
            .unwrap();
        {
            let state = queue.borrow();
            assert!(
                state
                    .ws_ops
                    .iter()
                    .any(|op| matches!(op, WsOp::Close { code: 1000, .. })),
                "close queued: {:?}",
                state.ws_ops
            );
        }
        vortex
            .deliver_websocket_event(
                &queue,
                &socket_value,
                WebSocketEvent::Close {
                    code: 1000,
                    reason: "done".to_string(),
                    was_clean: true,
                },
            )
            .unwrap();
        assert_eq!(
            eval_str(
                &mut vortex,
                "globalThis.out + ':' + globalThis.ws.readyState"
            ),
            "open:1;msg:echo;close:1000;:3"
        );
    }

    #[test]
    fn headers_object_and_response_constructor_behaviour() {
        let (mut vortex, _queue) = attached();
        assert_eq!(
            eval_str(
                &mut vortex,
                "const h = new Headers([['X-A', '1']]); h.append('x-a', '2'); \
                 const viaGet = h.get('X-A'); const has = h.has('x-a'); \
                 h.set('X-B', '9'); h.delete('x-b'); \
                 let seen = ''; h.forEach((v, k) => { seen += k + '=' + v + ';'; }); \
                 viaGet + '|' + has + '|' + seen + '|' + h.get('missing')"
            ),
            "1, 2|true|x-a=1, 2;|null"
        );
        assert_eq!(
            eval_str(
                &mut vortex,
                "const r = new Response('{\"a\": 7}', { status: 201 }); \
                 globalThis.out = 'pending'; r.json().then((j) => { globalThis.out = r.status + ':' + j.a; }); 'ok'"
            ),
            "ok"
        );
        assert_eq!(eval_str(&mut vortex, "globalThis.out"), "201:7");
        // A consumed body rejects the second read by name.
        assert_eq!(
            eval_str(
                &mut vortex,
                "globalThis.out2 = ''; r.text().catch((e) => { globalThis.out2 = e.message; }); ''"
            ),
            ""
        );
        let out2 = eval_str(&mut vortex, "globalThis.out2");
        assert!(out2.contains("already been read"), "got {out2:?}");
    }
}
