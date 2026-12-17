//! Built-in JavaScript objects and functions.
//!
//! Each submodule registers its globals through
//! `Interpreter::make_native` / `define_global` when the
//! interpreter installs builtins: `Object`, `Array`, `Error`
//! and subclasses, `String`/`Number`/`Boolean` with prototypes,
//! `Math`, `JSON`, `console`, `Promise`, `Proxy`, `Reflect`,
//! `structuredClone`, `globalThis`, `parseInt`/`parseFloat`,
//! `isNaN`/`isFinite` and `queueMicrotask`.

pub mod array;
pub mod console;
/// DOM collection/reflection object builders (M2-04).
pub mod dom;
pub(crate) mod error;
pub(crate) mod json;
pub mod math;
pub mod object;
pub(crate) mod promise;
pub(crate) mod proxy;
pub(crate) mod reflect;
pub(crate) mod structured_clone;
pub(crate) mod wrappers;
