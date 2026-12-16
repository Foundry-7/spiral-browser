//! JavaScript value representation.
//!
//! Vortex uses a tagged-value representation for JS values. Today
//! (tree-walking interpreter) this is a simple enum. The M2 bytecode
//! VM may switch to NaN-boxing for performance.

pub mod jsvalue;
pub mod number;
pub mod object;
pub mod string;

pub use jsvalue::JsValue;
