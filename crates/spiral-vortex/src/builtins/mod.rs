//! Built-in JavaScript objects and functions.
//!
//! Each submodule registers its globals through
//! `Interpreter::make_native` / `define_global` when the
//! interpreter installs builtins: `Object`, `Array`, `Error`
//! and subclasses, `String`/`Number`/`Boolean` with prototypes,
//! `Math`, `JSON`, `console`, `Promise`, `Proxy`, `Reflect`,
//! `structuredClone`, `globalThis`, `parseInt`/`parseFloat`,
//! `isNaN`/`isFinite` and `queueMicrotask`. `encoding`
//! (TextEncoder/TextDecoder, M2-12) and `navigator` (M2-12)
//! ship as builders with colocated tests; their registration
//! in `install_globals` is owned by the interpreter task.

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
/// `navigator.serviceWorker` container (M3-03).
pub mod service_worker;
pub(crate) mod structured_clone;
pub(crate) mod wrappers;
