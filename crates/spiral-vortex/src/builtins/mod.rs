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

pub mod array;
pub mod console;
/// DOM collection/reflection object builders (M2-04).
pub mod dom;
/// TextEncoder/TextDecoder builders (M2-12).
pub mod encoding;
pub(crate) mod error;
pub(crate) mod json;
pub mod math;
/// Navigator language snapshot builder (M2-12).
pub mod navigator;
pub mod object;
pub(crate) mod promise;
pub(crate) mod proxy;
pub(crate) mod reflect;
pub(crate) mod structured_clone;
/// `Symbol` constructor, prototype, well-known symbols and
/// the global symbol registry.
pub(crate) mod symbol;
pub(crate) mod wrappers;
