//! Built-in JavaScript objects and functions.
//!
//! Each submodule registers its globals through
//! `Interpreter::make_native` / `define_global` when the
//! interpreter installs builtins: `Symbol` (with the
//! well-known symbols, first, so later builtins can key
//! properties by them), `Object`, `Array`, `Error`
//! and subclasses, `String`/`Number`/`Boolean` with prototypes,
//! `Math`, `JSON`, `console`, `Promise`, `Proxy`, `Reflect`,
//! `structuredClone`, `globalThis`, `parseInt`/`parseFloat`,
//! `isNaN`/`isFinite`, `queueMicrotask`, `TextEncoder`/
//! `TextDecoder` (M2-12, registered by M3-09), and the
//! `navigator` snapshot global (M2-12, registered by M3-09).
//! The page-network surface (`fetch`, `WebSocket`,
//! `Response`, `Headers`, M3-90) and the page-storage surface
//! (`localStorage`, `sessionStorage`, `indexedDB`,
//! `navigator.storage`/OPFS, M3-10) are installed per page
//! realm by [`fetch::install`] and [`storage::install`] through
//! `Vortex::attach_page_network` and
//! `Vortex::attach_page_storage`, because their natives need
//! host state — the same reason `document`/`window` arrive
//! through the DOM attach, not `install_globals`.

pub mod array;
pub mod console;
/// DOM collection/reflection object builders (M2-04).
pub mod dom;
/// TextEncoder/TextDecoder builders (M2-12).
pub mod encoding;
pub(crate) mod error;
/// Page `fetch`/`WebSocket`/`Response`/`Headers` and the
/// host queue behind them (M3-90).
pub mod fetch;
pub(crate) mod json;
pub mod math;
/// Navigator language snapshot builder (M2-12).
pub mod navigator;
pub mod object;
pub(crate) mod promise;
pub(crate) mod proxy;
pub(crate) mod reflect;
/// Page storage bindings: Web Storage, IndexedDB, OPFS (M3-10).
pub mod storage;
pub(crate) mod structured_clone;
/// `Symbol` constructor, prototype, well-known symbols and
/// the global symbol registry.
pub(crate) mod symbol;
pub(crate) mod wrappers;
