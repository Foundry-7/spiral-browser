//! Bytecode format for the stack VM (M2-06 foundation).
//!
//! A [`Chunk`] is a name, a flat list of stack-machine [`Op`]s,
//! a constant pool, and any nested-function templates the chunk
//! creates at runtime. The wire encoding (`encode`/`decode`)

//! is a small versioned binary format: magic `SPBC`, version
//! byte, then name, ops, and constants. Ops are register-style
//! encoded — one opcode byte followed by fixed-width operands —
//! so a future baseline JIT (M2-15) can decode instruction
//! streams without an AST. Function templates hold AST bodies
//! for closure creation and are **not** wire-encoded
//! (chunks containing templates return
//! [`EncodeError::TemplatesPresent`]); compilation always starts
//! from in-memory AST in this version, and the wire format is
//! the foundation for persistent/jit caching later.
//!
//! [`verify`] abstractly interprets stack depth over the op
//! list: jump targets must be in range, constant indices must
//! resolve, local-slot indices must resolve, the stack must
//! never underflow, and every reachable instruction must agree
//! on its entry stack depth.
//!
//! Format v2 (M2-15) adds local slots: a chunk carries a
//! [`LocalSlot`] table and `LoadLocal`/`StoreLocal`/
//! `DefineLocal`/`LoadLocalOrUndef` ops address it by index.
//! Unit-scope slots (parameters, hoisted `var`s, and unit-level
//! `let`/`const`) are flushed to the environment at call,
//! closure-creation, materialisation, and frame-exit points so
//! closures and later scripts observe current values; block
//! slots live only in the frame array. Format v1 bytes are
//! rejected as an unsupported version rather than mis-decoded.

use crate::ast::expr::{BinaryOp, Param};
use crate::ast::stmt::Stmt;
use std::cell::RefCell;
use std::fmt;

/// Magic bytes at the start of every encoded chunk.
pub const MAGIC: &[u8; 4] = b"SPBC";
/// Wire format version. v2 adds the local-slot table (M2-15).
pub const FORMAT_VERSION: u8 = 2;

/// A snapshot of compile output that can be executed and
/// re-encoded. Templates are runtime-only in v1 (see module
/// docs); `CompiledFunction` wraps a chunk with execution
/// feedback that must persist across calls for inline caches
/// to pay off.
#[derive(Debug, Clone, Default)]
pub struct Chunk {
    /// Human-readable name (script or function name), for
    /// diagnostics and materialised frames.
    pub name: String,
    /// Instruction stream; jump operands are instruction
    /// indices into this list.
    pub ops: Vec<Op>,
    /// Constant pool referenced by index from instructions.
    pub constants: Vec<Const>,
    /// Local-slot table (M2-15); slot ops index into this list.
    /// Empty for hand-built chunks that use only named ops.
    pub locals: Vec<LocalSlot>,
    /// Nested function declarations this chunk can create.
    pub templates: Vec<FunctionTemplate>,
}

/// How one local slot was declared; decides mutability and
/// whether flushing the slot mirrors onto `globalThis`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalKind {
    /// A simple identifier parameter (rest-of-identifier included).
    Param,
    /// A hoisted `var` binding (function scope).
    Var,
    /// A `let` binding.
    Let,
    /// A `const` binding.
    Const,
}

impl LocalKind {
    fn byte(self) -> u8 {
        match self {
            LocalKind::Param => 0,
            LocalKind::Var => 1,
            LocalKind::Let => 2,
            LocalKind::Const => 3,
        }
    }

    fn from_byte(b: u8) -> Option<Self> {
        Some(match b {
            0 => LocalKind::Param,
            1 => LocalKind::Var,
            2 => LocalKind::Let,
            3 => LocalKind::Const,
            _ => return None,
        })
    }

    /// Whether assignment to a slot of this kind is permitted.
    pub fn mutable(self) -> bool {
        !matches!(self, LocalKind::Const)
    }
}

/// One entry in a chunk's local-slot table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSlot {
    /// Binding name this slot was resolved from at compile time.
    pub name: String,
    /// Declaration kind (mutability and global mirroring).
    pub kind: LocalKind,
    /// Whether this slot belongs to the unit (function/script)
    /// scope and is therefore flushed to/reloaded from the
    /// var-scope environment at materialisation points. Block
    /// slots are frame-private and never flushed.
    pub unit_scope: bool,
}

/// A nested function declaration captured by the compiler.
#[derive(Debug, Clone)]
pub struct FunctionTemplate {
    /// Declared name, if any.
    pub name: Option<String>,
    /// Parameters (pattern/default AST copied from the
    /// declaration; closures are created through the
    /// interpreter's normal function-value path).
    pub params: Vec<Param>,
    /// Body statements.
    pub body: Vec<Stmt>,
}

/// One constant-pool entry.
#[derive(Debug, Clone, PartialEq)]
pub enum Const {
    /// Numeric literal.
    Num(f64),
    /// String literal (also used for names and property keys).
    Str(String),
    /// Boolean literal.
    Bool(bool),
    /// `null`.
    Null,
    /// `undefined`.
    Undef,
}

impl Const {
    fn tag(&self) -> u8 {
        match self {
            Const::Num(_) => 0,
            Const::Str(_) => 1,
            Const::Bool(_) => 2,
            Const::Null => 3,
            Const::Undef => 4,
        }
    }
}

/// One stack-machine instruction. Unless noted, operands are
/// constant-pool indices. Stack effects are documented per op
/// and enforced by [`verify`].
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    /// Push constant. Stack: +1.
    Const(u32),
    /// Push named binding (reference error if undeclared). +1.
    LoadName(u32),
    /// Assign to an existing binding (or create a global,
    /// sloppy semantics). Pops 1.
    StoreName(u32),
    /// Define a binding in the current environment. Pops 1.
    /// Operand 2 is the constant index of the name; the flag is
    /// mutability (let = true, const = false).
    DefineName(u32, bool),
    /// Define a `var` binding in the nearest var scope. Pops 1.
    DefineVar(u32),
    /// Push `this`. +1.
    LoadThis,
    /// Discard the top of stack. −1.
    Pop,
    /// Duplicate the top of stack. +1.
    Dup,
    /// Swap the top two stack values. 0.
    Swap,
    /// Binary operation (kind selected by operand). −1.
    Binary(BinKind),
    /// Arithmetic negation of the top (−x). 0.
    Negate,
    /// Logical not of the top (!x). 0.
    Not,
    /// `typeof` of the top. 0.
    Typeof,
    /// Replace the top with `undefined` (void operator). 0.
    Void,
    /// Convert the top to a string (template literals). 0.
    ToString,
    /// Replace the top with its nullish flag (for `??`). 0.
    IsNullish,
    /// Unconditional jump to an instruction index. 0.
    Jump(u32),
    /// Pop the top; jump if it is falsy. −1.
    JumpIfFalse(u32),
    /// Pop the top; jump if it is truthy. −1.
    JumpIfTrue(u32),
    /// Pop the top; jump if it is *not* nullish. −1.
    JumpIfNotNullish(u32),
    /// Call with a plain `this`. Stack: callee, args… → result.
    Call(u8),
    /// Call with an explicit `this` below the callee on the
    /// stack: object, callee, args… → result. Used for method
    /// calls (property load happens before argument evaluation,
    /// `this` is the base object).
    CallWithThis(u8),
    /// Construct. Stack: callee, args… → instance.
    New(u8),
    /// Property load by constant key. 0.
    GetProp(u32),
    /// Computed property load. Stack: object, key → value. −1.
    GetComputed,
    /// Property store by constant key. Stack: object, value →
    /// value. −1.
    SetProp(u32),
    /// Computed property store. Stack: object, key, value →
    /// value. −2.
    SetComputed,
    /// Build an array from the top n values. −n+1.
    ArrayLit(u16),
    /// Build an object from the top n values; keys are the n
    /// constants starting at the operand index. −n+1.
    ObjectLit(u32, u16),
    /// Finish the frame with the top value. Terminates.
    Return,
    /// Enter a block environment (let/const scope).
    EnterBlock,
    /// Leave the innermost block environment.
    ExitBlock,
    /// Create a closure from a function template. +1.
    MakeFunction(u32),
    /// Pop the top into the frame's script-completion slot
    /// (top-level expression-statement values). −1.
    SetResult,
    /// Frame-materialisation point: a no-op in normal execution
    /// (counted in feedback), marking where a future deopt/JIT
    /// may snapshot the frame.
    Materialize,
    /// Push a named binding, or `undefined` when undeclared
    /// (for `typeof x` where `x` may not exist). +1.
    LoadNameOrUndef(u32),
    /// Bitwise NOT of the top (ToInt32 then invert). 0.
    BitNot,
    /// Push the local slot's value. +1.
    LoadLocal(u16),
    /// Store the top into a local slot (const slots are a
    /// TypeError at runtime). Pops 1.
    StoreLocal(u16),
    /// Define a local slot from the top of stack. Pops 1.
    DefineLocal(u16),
    /// Push the local slot's value, or `undefined` when the
    /// slot index is out of range (hand-built chunk guard;
    /// verified chunks always resolve). +1.
    LoadLocalOrUndef(u16),
}

impl Op {
    fn opcode(&self) -> u8 {
        // Discriminant order is the wire format; do not reorder.
        match self {
            Op::Const(_) => 0x00,
            Op::LoadName(_) => 0x01,
            Op::StoreName(_) => 0x02,
            Op::DefineName(_, _) => 0x03,
            Op::DefineVar(_) => 0x04,
            Op::LoadThis => 0x05,
            Op::Pop => 0x06,
            Op::Dup => 0x07,
            Op::Swap => 0x08,
            Op::Binary(_) => 0x09,
            Op::Negate => 0x0A,
            Op::Not => 0x0B,
            Op::Typeof => 0x0C,
            Op::Void => 0x0D,
            Op::ToString => 0x0E,
            Op::IsNullish => 0x0F,
            Op::Jump(_) => 0x10,
            Op::JumpIfFalse(_) => 0x11,
            Op::JumpIfTrue(_) => 0x12,
            Op::JumpIfNotNullish(_) => 0x13,
            Op::Call(_) => 0x14,
            // 0x15 was a reserved method-call encoding, replaced
            // by CallWithThis (0x23) before format v1 shipped.
            Op::New(_) => 0x16,
            Op::GetProp(_) => 0x17,
            Op::GetComputed => 0x18,
            Op::SetProp(_) => 0x19,
            Op::SetComputed => 0x1A,
            Op::ArrayLit(_) => 0x1B,
            Op::ObjectLit(_, _) => 0x1C,
            Op::Return => 0x1D,
            Op::EnterBlock => 0x1E,
            Op::ExitBlock => 0x1F,
            Op::MakeFunction(_) => 0x20,
            Op::SetResult => 0x21,
            Op::Materialize => 0x22,
            Op::CallWithThis(_) => 0x23,
            Op::LoadNameOrUndef(_) => 0x24,
            Op::BitNot => 0x25,
            Op::LoadLocal(_) => 0x26,
            Op::StoreLocal(_) => 0x27,
            Op::DefineLocal(_) => 0x28,
            Op::LoadLocalOrUndef(_) => 0x29,
        }
    }

    /// Net stack-depth effect of this op (excluding control
    /// flow and `Return`).
    fn stack_effect(&self) -> i32 {
        match self {
            Op::Const(_)
            | Op::LoadName(_)
            | Op::LoadNameOrUndef(_)
            | Op::LoadLocal(_)
            | Op::LoadLocalOrUndef(_)
            | Op::LoadThis
            | Op::Dup
            | Op::MakeFunction(_) => 1,
            Op::StoreName(_)
            | Op::StoreLocal(_)
            | Op::DefineLocal(_)
            | Op::DefineName(_, _)
            | Op::DefineVar(_)
            | Op::Pop
            | Op::JumpIfFalse(_)
            | Op::JumpIfTrue(_)
            | Op::JumpIfNotNullish(_)
            | Op::SetResult => -1,
            Op::Swap
            | Op::Negate
            | Op::Not
            | Op::BitNot
            | Op::Typeof
            | Op::Void
            | Op::ToString
            | Op::IsNullish
            | Op::Jump(_)
            | Op::GetProp(_)
            | Op::EnterBlock
            | Op::ExitBlock
            | Op::Materialize => 0,
            Op::Binary(_) => -1,
            Op::Call(n) | Op::New(n) => -(*n as i32),
            Op::CallWithThis(n) => -(*n as i32) - 1,
            Op::GetComputed => -1,
            Op::SetProp(_) => -1,
            Op::SetComputed => -2,
            Op::ArrayLit(n) => 1 - (*n as i32),
            Op::ObjectLit(_, n) => 1 - (*n as i32),
            Op::Return => 0,
        }
    }

    /// Minimum stack depth required before this op executes.
    fn stack_need(&self) -> i32 {
        match self {
            Op::Const(_)
            | Op::LoadName(_)
            | Op::LoadNameOrUndef(_)
            | Op::LoadLocal(_)
            | Op::LoadLocalOrUndef(_)
            | Op::LoadThis
            | Op::Jump(_)
            | Op::EnterBlock
            | Op::ExitBlock
            | Op::Materialize
            | Op::MakeFunction(_) => 0,
            Op::Call(n) | Op::New(n) => *n as i32 + 1,
            Op::CallWithThis(n) => *n as i32 + 2,
            Op::ObjectLit(_, n) => *n as i32,
            Op::ArrayLit(n) => *n as i32,
            Op::SetComputed => 3,
            Op::Swap | Op::Binary(_) | Op::GetComputed | Op::SetProp(_) => 2,
            Op::Return => 1,
            _ => 1,
        }
    }

    fn jump_target(&self) -> Option<u32> {
        match self {
            Op::Jump(t) | Op::JumpIfFalse(t) | Op::JumpIfTrue(t) | Op::JumpIfNotNullish(t) => {
                Some(*t)
            }
            _ => None,
        }
    }
}

/// Binary-operator kinds as encoded on the wire. Mirrors
/// [`BinaryOp`] one-to-one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinKind {
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `*`
    Mul,
    /// `/`
    Div,
    /// `%`
    Mod,
    /// `**`
    Pow,
    /// `==`
    EqEq,
    /// `===`
    EqEqEq,
    /// `!=`
    BangEq,
    /// `!==`
    BangEqEq,
    /// `<`
    Lt,
    /// `<=`
    LtEq,
    /// `>`
    Gt,
    /// `>=`
    GtEq,
    /// `in`
    In,
    /// `instanceof`
    Instanceof,
    /// `&`
    BitAnd,
    /// `|`
    BitOr,
    /// `^`
    BitXor,
    /// `<<`
    Shl,
    /// `>>`
    Shr,
    /// `>>>`
    UShr,
}

impl BinKind {
    fn byte(self) -> u8 {
        match self {
            BinKind::Add => 0,
            BinKind::Sub => 1,
            BinKind::Mul => 2,
            BinKind::Div => 3,
            BinKind::Mod => 4,
            BinKind::Pow => 5,
            BinKind::EqEq => 6,
            BinKind::EqEqEq => 7,
            BinKind::BangEq => 8,
            BinKind::BangEqEq => 9,
            BinKind::Lt => 10,
            BinKind::LtEq => 11,
            BinKind::Gt => 12,
            BinKind::GtEq => 13,
            BinKind::In => 14,
            BinKind::Instanceof => 15,
            BinKind::BitAnd => 16,
            BinKind::BitOr => 17,
            BinKind::BitXor => 18,
            BinKind::Shl => 19,
            BinKind::Shr => 20,
            BinKind::UShr => 21,
        }
    }

    fn from_byte(b: u8) -> Option<Self> {
        Some(match b {
            0 => BinKind::Add,
            1 => BinKind::Sub,
            2 => BinKind::Mul,
            3 => BinKind::Div,
            4 => BinKind::Mod,
            5 => BinKind::Pow,
            6 => BinKind::EqEq,
            7 => BinKind::EqEqEq,
            8 => BinKind::BangEq,
            9 => BinKind::BangEqEq,
            10 => BinKind::Lt,
            11 => BinKind::LtEq,
            12 => BinKind::Gt,
            13 => BinKind::GtEq,
            14 => BinKind::In,
            15 => BinKind::Instanceof,
            16 => BinKind::BitAnd,
            17 => BinKind::BitOr,
            18 => BinKind::BitXor,
            19 => BinKind::Shl,
            20 => BinKind::Shr,
            21 => BinKind::UShr,
            _ => return None,
        })
    }
}

impl From<BinaryOp> for BinKind {
    fn from(op: BinaryOp) -> Self {
        match op {
            BinaryOp::Add => BinKind::Add,
            BinaryOp::Sub => BinKind::Sub,
            BinaryOp::Mul => BinKind::Mul,
            BinaryOp::Div => BinKind::Div,
            BinaryOp::Mod => BinKind::Mod,
            BinaryOp::Pow => BinKind::Pow,
            BinaryOp::EqEq => BinKind::EqEq,
            BinaryOp::EqEqEq => BinKind::EqEqEq,
            BinaryOp::BangEq => BinKind::BangEq,
            BinaryOp::BangEqEq => BinKind::BangEqEq,
            BinaryOp::Lt => BinKind::Lt,
            BinaryOp::LtEq => BinKind::LtEq,
            BinaryOp::Gt => BinKind::Gt,
            BinaryOp::GtEq => BinKind::GtEq,
            BinaryOp::In => BinKind::In,
            BinaryOp::Instanceof => BinKind::Instanceof,
            BinaryOp::BitAnd => BinKind::BitAnd,
            BinaryOp::BitOr => BinKind::BitOr,
            BinaryOp::BitXor => BinKind::BitXor,
            BinaryOp::Shl => BinKind::Shl,
            BinaryOp::Shr => BinKind::Shr,
            BinaryOp::UShr => BinKind::UShr,
        }
    }
}

impl From<BinKind> for BinaryOp {
    fn from(kind: BinKind) -> Self {
        match kind {
            BinKind::Add => BinaryOp::Add,
            BinKind::Sub => BinaryOp::Sub,
            BinKind::Mul => BinaryOp::Mul,
            BinKind::Div => BinaryOp::Div,
            BinKind::Mod => BinaryOp::Mod,
            BinKind::Pow => BinaryOp::Pow,
            BinKind::EqEq => BinaryOp::EqEq,
            BinKind::EqEqEq => BinaryOp::EqEqEq,
            BinKind::BangEq => BinaryOp::BangEq,
            BinKind::BangEqEq => BinaryOp::BangEqEq,
            BinKind::Lt => BinaryOp::Lt,
            BinKind::LtEq => BinaryOp::LtEq,
            BinKind::Gt => BinaryOp::Gt,
            BinKind::GtEq => BinaryOp::GtEq,
            BinKind::In => BinaryOp::In,
            BinKind::Instanceof => BinaryOp::Instanceof,
            BinKind::BitAnd => BinaryOp::BitAnd,
            BinKind::BitOr => BinaryOp::BitOr,
            BinKind::BitXor => BinaryOp::BitXor,
            BinKind::Shl => BinaryOp::Shl,
            BinKind::Shr => BinaryOp::Shr,
            BinKind::UShr => BinaryOp::UShr,
        }
    }
}

/// A compiled chunk plus its persistent execution feedback.
/// Feedback lives outside the chunk so wire encoding stays
/// pure; one `CompiledFunction` is shared across calls of the
/// same source function (via the interpreter's compile cache),
/// which is what makes inline caches effective.
#[derive(Debug)]
pub struct CompiledFunction {
    /// The compiled chunk.
    pub chunk: Chunk,
    /// Per-op feedback, indexed by instruction index.
    pub feedback: RefCell<Vec<SiteFeedback>>,
}

/// Execution feedback for one instruction site.
#[derive(Debug, Clone, Default)]
pub struct SiteFeedback {
    /// Times this site executed.
    pub executions: u64,
    /// Inline-cache hits (validated fast path taken).
    pub ic_hits: u64,
    /// Inline-cache misses (slow path taken, cache replaced).
    pub ic_misses: u64,
    /// Last object identity seen at a `GetProp` site.
    pub last_holder: usize,
    /// Last property key seen at a `GetProp` site.
    pub last_key: String,
    /// Last own-data value cached at a `GetProp` site.
    pub last_value: Option<crate::value::JsValue>,
}

impl CompiledFunction {
    /// Wrap a chunk, sizing feedback to its op count.
    pub fn new(chunk: Chunk) -> Self {
        let feedback = vec![SiteFeedback::default(); chunk.ops.len()];
        Self {
            chunk,
            feedback: RefCell::new(feedback),
        }
    }

    /// Record one execution of instruction `ip`.
    pub fn record(&self, ip: usize) {
        if let Some(site) = self.feedback.borrow_mut().get_mut(ip) {
            site.executions += 1;
        }
    }
}

/// Why encoding failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    /// The chunk carries function templates, which v1 does not
    /// wire-encode (see module docs).
    TemplatesPresent,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EncodeError::TemplatesPresent => {
                write!(
                    f,
                    "chunk contains function templates (not wire-encoded in format v1)"
                )
            }
        }
    }
}

impl std::error::Error for EncodeError {}

/// Why decoding/verifying failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatError {
    /// Bad magic bytes.
    BadMagic,
    /// Unsupported format version byte.
    BadVersion(u8),
    /// The byte stream ended unexpectedly.
    Truncated,
    /// Unknown opcode byte at the given offset.
    BadOpcode { offset: usize, byte: u8 },
    /// Unknown constant tag.
    BadConstTag(u8),
    /// Unknown binary-kind byte.
    BadBinKind(u8),
    /// Invalid UTF-8 where a string was expected.
    BadUtf8,
    /// Jump target out of range (instruction index, target).
    BadJump { at: usize, target: u32 },
    /// Constant index out of range.
    BadConstIndex { at: usize, index: u32 },
    /// Template index out of range.
    BadTemplateIndex { at: usize, index: u32 },
    /// Local-slot index out of range.
    BadLocalIndex { at: usize, index: u32 },
    /// Unknown local-kind byte.
    BadLocalKind(u8),
    /// Stack underflow at an instruction.
    StackUnderflow { at: usize },
    /// Inconsistent stack depth at a join point.
    StackMismatch {
        at: usize,
        expected: i32,
        found: i32,
    },
    /// Extra bytes after the final section.
    TrailingBytes,
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FormatError::BadMagic => write!(f, "bad bytecode magic"),
            FormatError::BadVersion(v) => write!(f, "unsupported bytecode format version {v}"),
            FormatError::Truncated => write!(f, "bytecode stream truncated"),
            FormatError::BadOpcode { offset, byte } => {
                write!(f, "unknown opcode {byte:#04x} at byte {offset}")
            }
            FormatError::BadConstTag(t) => write!(f, "unknown constant tag {t}"),
            FormatError::BadBinKind(b) => write!(f, "unknown binary kind {b}"),
            FormatError::BadUtf8 => write!(f, "invalid UTF-8 in bytecode string"),
            FormatError::BadJump { at, target } => {
                write!(f, "jump at {at} targets out-of-range instruction {target}")
            }
            FormatError::BadConstIndex { at, index } => {
                write!(f, "instruction {at} references missing constant {index}")
            }
            FormatError::BadTemplateIndex { at, index } => {
                write!(f, "instruction {at} references missing template {index}")
            }
            FormatError::BadLocalIndex { at, index } => {
                write!(f, "instruction {at} references missing local slot {index}")
            }
            FormatError::BadLocalKind(k) => write!(f, "unknown local kind {k}"),
            FormatError::StackUnderflow { at } => {
                write!(f, "stack underflow at instruction {at}")
            }
            FormatError::StackMismatch {
                at,
                expected,
                found,
            } => write!(
                f,
                "stack depth mismatch at {at}: expected {expected}, found {found}"
            ),
            FormatError::TrailingBytes => write!(f, "trailing bytes after bytecode chunk"),
        }
    }
}

impl std::error::Error for FormatError {}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_u32(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], FormatError> {
        if self.pos + n > self.bytes.len() {
            return Err(FormatError::Truncated);
        }
        let slice = &self.bytes[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, FormatError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, FormatError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, FormatError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn f64(&mut self) -> Result<f64, FormatError> {
        let b = self.take(8)?;
        Ok(f64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn string(&mut self) -> Result<String, FormatError> {
        let len = self.u32()? as usize;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| FormatError::BadUtf8)
    }
}

impl Chunk {
    /// Encode to the v2 wire format. Fails when the chunk
    /// carries function templates (see module docs).
    pub fn encode(&self) -> Result<Vec<u8>, EncodeError> {
        if !self.templates.is_empty() {
            return Err(EncodeError::TemplatesPresent);
        }
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.push(FORMAT_VERSION);
        put_str(&mut out, &self.name);
        put_u32(&mut out, self.ops.len() as u32);
        for op in &self.ops {
            out.push(op.opcode());
            match op {
                Op::Const(i)
                | Op::LoadName(i)
                | Op::StoreName(i)
                | Op::DefineVar(i)
                | Op::GetProp(i)
                | Op::SetProp(i)
                | Op::Jump(i)
                | Op::JumpIfFalse(i)
                | Op::JumpIfTrue(i)
                | Op::JumpIfNotNullish(i)
                | Op::MakeFunction(i) => put_u32(&mut out, *i),
                Op::DefineName(i, mutable) => {
                    put_u32(&mut out, *i);
                    out.push(u8::from(*mutable));
                }
                Op::CallWithThis(n) => out.push(*n),
                Op::LoadNameOrUndef(i) => put_u32(&mut out, *i),
                Op::ObjectLit(i, n) => {
                    put_u32(&mut out, *i);
                    put_u16(&mut out, *n);
                }
                Op::Binary(kind) => out.push(kind.byte()),
                Op::Call(n) | Op::New(n) => out.push(*n),
                Op::ArrayLit(n) => put_u16(&mut out, *n),
                Op::LoadLocal(i)
                | Op::StoreLocal(i)
                | Op::DefineLocal(i)
                | Op::LoadLocalOrUndef(i) => put_u16(&mut out, *i),
                _ => {}
            }
        }
        put_u32(&mut out, self.locals.len() as u32);
        for local in &self.locals {
            put_str(&mut out, &local.name);
            out.push(local.kind.byte());
            out.push(u8::from(local.unit_scope));
        }
        put_u32(&mut out, self.constants.len() as u32);
        for constant in &self.constants {
            out.push(constant.tag());
            match constant {
                Const::Num(n) => out.extend_from_slice(&n.to_le_bytes()),
                Const::Str(s) => put_str(&mut out, s),
                Const::Bool(b) => out.push(u8::from(*b)),
                Const::Null | Const::Undef => {}
            }
        }
        Ok(out)
    }

    /// Decode a wire-format chunk and verify it.
    pub fn decode(bytes: &[u8]) -> Result<Chunk, FormatError> {
        let mut reader = Reader { bytes, pos: 0 };
        if reader.take(4)? != MAGIC {
            return Err(FormatError::BadMagic);
        }
        let version = reader.u8()?;
        if version != FORMAT_VERSION {
            return Err(FormatError::BadVersion(version));
        }
        let name = reader.string()?;
        let op_count = reader.u32()? as usize;
        let mut ops = Vec::with_capacity(op_count);
        for _ in 0..op_count {
            let offset = reader.pos;
            let opcode = reader.u8()?;
            let op = match opcode {
                0x00 => Op::Const(reader.u32()?),
                0x01 => Op::LoadName(reader.u32()?),
                0x02 => Op::StoreName(reader.u32()?),
                0x03 => {
                    let i = reader.u32()?;
                    let mutable = reader.u8()? != 0;
                    Op::DefineName(i, mutable)
                }
                0x04 => Op::DefineVar(reader.u32()?),
                0x05 => Op::LoadThis,
                0x06 => Op::Pop,
                0x07 => Op::Dup,
                0x08 => Op::Swap,
                0x09 => Op::Binary(
                    BinKind::from_byte(reader.u8()?)
                        .ok_or(FormatError::BadBinKind(bytes[reader.pos - 1]))?,
                ),
                0x0A => Op::Negate,
                0x0B => Op::Not,
                0x0C => Op::Typeof,
                0x0D => Op::Void,
                0x0E => Op::ToString,
                0x0F => Op::IsNullish,
                0x10 => Op::Jump(reader.u32()?),
                0x11 => Op::JumpIfFalse(reader.u32()?),
                0x12 => Op::JumpIfTrue(reader.u32()?),
                0x13 => Op::JumpIfNotNullish(reader.u32()?),
                0x14 => Op::Call(reader.u8()?),
                // 0x15 reserved (see Op::opcode note).
                0x16 => Op::New(reader.u8()?),
                0x17 => Op::GetProp(reader.u32()?),
                0x18 => Op::GetComputed,
                0x19 => Op::SetProp(reader.u32()?),
                0x1A => Op::SetComputed,
                0x1B => Op::ArrayLit(reader.u16()?),
                0x1C => {
                    let i = reader.u32()?;
                    let n = reader.u16()?;
                    Op::ObjectLit(i, n)
                }
                0x1D => Op::Return,
                0x1E => Op::EnterBlock,
                0x1F => Op::ExitBlock,
                0x20 => Op::MakeFunction(reader.u32()?),
                0x21 => Op::SetResult,
                0x22 => Op::Materialize,
                0x23 => Op::CallWithThis(reader.u8()?),
                0x24 => Op::LoadNameOrUndef(reader.u32()?),
                0x25 => Op::BitNot,
                0x26 => Op::LoadLocal(reader.u16()?),
                0x27 => Op::StoreLocal(reader.u16()?),
                0x28 => Op::DefineLocal(reader.u16()?),
                0x29 => Op::LoadLocalOrUndef(reader.u16()?),
                other => {
                    return Err(FormatError::BadOpcode {
                        offset,
                        byte: other,
                    })
                }
            };
            ops.push(op);
        }
        let local_count = reader.u32()? as usize;
        let mut locals = Vec::with_capacity(local_count);
        for _ in 0..local_count {
            let name = reader.string()?;
            let kind_byte = reader.u8()?;
            let kind =
                LocalKind::from_byte(kind_byte).ok_or(FormatError::BadLocalKind(kind_byte))?;
            let unit_scope = reader.u8()? != 0;
            locals.push(LocalSlot {
                name,
                kind,
                unit_scope,
            });
        }
        let const_count = reader.u32()? as usize;
        let mut constants = Vec::with_capacity(const_count);
        for _ in 0..const_count {
            let tag = reader.u8()?;
            let constant = match tag {
                0 => Const::Num(reader.f64()?),
                1 => Const::Str(reader.string()?),
                2 => Const::Bool(reader.u8()? != 0),
                3 => Const::Null,
                4 => Const::Undef,
                other => return Err(FormatError::BadConstTag(other)),
            };
            constants.push(constant);
        }
        if reader.pos != bytes.len() {
            return Err(FormatError::TrailingBytes);
        }
        let chunk = Chunk {
            name,
            ops,
            constants,
            locals,
            templates: Vec::new(),
        };
        chunk.verify()?;
        Ok(chunk)
    }

    /// Verify jump targets, constant/template indices, and
    /// stack-depth consistency via abstract interpretation.
    /// Returns the maximum stack depth reached.
    pub fn verify(&self) -> Result<i32, FormatError> {
        let n = self.ops.len();
        let mut depths: Vec<Option<i32>> = vec![None; n];
        let mut worklist: Vec<usize> = Vec::new();
        if n > 0 {
            depths[0] = Some(0);
            worklist.push(0);
        }
        let mut max_depth = 0i32;
        while let Some(ip) = worklist.pop() {
            let depth = depths[ip].unwrap_or(0);
            let op = &self.ops[ip];
            // Index checks run for every reachable op.
            let const_index = match op {
                Op::Const(i)
                | Op::LoadName(i)
                | Op::StoreName(i)
                | Op::DefineName(i, _)
                | Op::DefineVar(i)
                | Op::GetProp(i)
                | Op::SetProp(i)
                | Op::LoadNameOrUndef(i) => Some(*i),
                Op::ObjectLit(i, count) => {
                    for k in 0..*count as u32 {
                        if i + k >= self.constants.len() as u32 {
                            return Err(FormatError::BadConstIndex {
                                at: ip,
                                index: i + k,
                            });
                        }
                    }
                    None
                }
                _ => None,
            };
            if let Some(index) = const_index {
                if index >= self.constants.len() as u32 {
                    return Err(FormatError::BadConstIndex { at: ip, index });
                }
            }
            if let Op::MakeFunction(index) = op {
                if *index >= self.templates.len() as u32 {
                    return Err(FormatError::BadTemplateIndex {
                        at: ip,
                        index: *index,
                    });
                }
            }
            let local_index = match op {
                Op::LoadLocal(i)
                | Op::StoreLocal(i)
                | Op::DefineLocal(i)
                | Op::LoadLocalOrUndef(i) => Some(*i),
                _ => None,
            };
            if let Some(index) = local_index {
                if index as usize >= self.locals.len() {
                    return Err(FormatError::BadLocalIndex {
                        at: ip,
                        index: u32::from(index),
                    });
                }
            }
            if let Some(target) = op.jump_target() {
                if target as usize > n {
                    return Err(FormatError::BadJump { at: ip, target });
                }
            }
            if depth < op.stack_need() {
                return Err(FormatError::StackUnderflow { at: ip });
            }
            let next_depth = depth + op.stack_effect();
            max_depth = max_depth.max(depth).max(next_depth);
            let mut successors: Vec<usize> = Vec::new();
            match op {
                Op::Return => {}
                Op::Jump(target) => successors.push(*target as usize),
                Op::JumpIfFalse(target) | Op::JumpIfTrue(target) | Op::JumpIfNotNullish(target) => {
                    successors.push(*target as usize);
                    if ip + 1 < n {
                        successors.push(ip + 1);
                    }
                }
                _ => {
                    if ip + 1 < n {
                        successors.push(ip + 1);
                    }
                }
            }
            for succ in successors {
                if succ >= n {
                    continue;
                }
                match depths[succ] {
                    None => {
                        depths[succ] = Some(next_depth);
                        worklist.push(succ);
                    }
                    Some(existing) if existing != next_depth => {
                        return Err(FormatError::StackMismatch {
                            at: succ,
                            expected: existing,
                            found: next_depth,
                        })
                    }
                    _ => {}
                }
            }
        }
        Ok(max_depth)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_chunk() -> Chunk {
        Chunk {
            name: "sample".to_string(),
            ops: vec![
                Op::Const(1),
                Op::DefineVar(0),
                Op::LoadName(0),
                Op::Const(1),
                Op::Binary(BinKind::Add),
                Op::Dup,
                Op::StoreName(0),
                Op::LoadLocal(0),
                Op::StoreLocal(0),
                Op::Return,
            ],
            constants: vec![Const::Str("x".to_string()), Const::Num(41.0)],
            locals: vec![LocalSlot {
                name: "tmp".to_string(),
                kind: LocalKind::Var,
                unit_scope: true,
            }],
            templates: Vec::new(),
        }
    }

    #[test]
    fn encode_decode_roundtrip() {
        let chunk = sample_chunk();
        let bytes = chunk.encode().expect("encode");
        assert_eq!(&bytes[0..4], MAGIC);
        let decoded = Chunk::decode(&bytes).expect("decode");
        assert_eq!(decoded.name, chunk.name);
        assert_eq!(decoded.ops, chunk.ops);
        assert_eq!(decoded.constants, chunk.constants);
        assert_eq!(decoded.locals, chunk.locals);
        assert!(decoded.templates.is_empty());
    }

    #[test]
    fn decode_rejects_bad_magic_and_version() {
        let mut bytes = sample_chunk().encode().expect("encode");
        bytes[0] = b'X';
        assert!(matches!(Chunk::decode(&bytes), Err(FormatError::BadMagic)));
        let mut bytes = sample_chunk().encode().expect("encode");
        bytes[4] = 99;
        assert!(matches!(
            Chunk::decode(&bytes),
            Err(FormatError::BadVersion(99))
        ));
    }

    #[test]
    fn encode_rejects_templates() {
        let mut chunk = sample_chunk();
        chunk.templates.push(FunctionTemplate {
            name: Some("f".to_string()),
            params: Vec::new(),
            body: Vec::new(),
        });
        assert_eq!(chunk.encode(), Err(EncodeError::TemplatesPresent));
    }

    #[test]
    fn verify_rejects_bad_jump() {
        let mut chunk = sample_chunk();
        chunk.ops[0] = Op::Jump(99);
        assert!(matches!(chunk.verify(), Err(FormatError::BadJump { .. })));
    }

    #[test]
    fn verify_rejects_bad_const_index() {
        let mut chunk = sample_chunk();
        chunk.ops[2] = Op::LoadName(42);
        assert!(matches!(
            chunk.verify(),
            Err(FormatError::BadConstIndex { .. })
        ));
    }

    #[test]
    fn verify_rejects_stack_underflow() {
        let chunk = Chunk {
            name: String::new(),
            ops: vec![Op::Binary(BinKind::Add), Op::Return],
            constants: Vec::new(),
            locals: Vec::new(),
            templates: Vec::new(),
        };
        assert!(matches!(
            chunk.verify(),
            Err(FormatError::StackUnderflow { .. })
        ));
    }

    #[test]
    fn verify_rejects_stack_mismatch_at_join() {
        // if/else arms leaving different depths at the join.
        let chunk = Chunk {
            name: String::new(),
            ops: vec![
                Op::Const(0),       // 0: push test
                Op::JumpIfFalse(3), // 1: -> else
                Op::Const(0),       // 2: then-arm pushes extra
                Op::Const(0),       // 3: else-arm (depth conflict)
                Op::Return,
            ],
            constants: vec![Const::Bool(true)],
            locals: Vec::new(),
            templates: Vec::new(),
        };
        assert!(matches!(
            chunk.verify(),
            Err(FormatError::StackMismatch { .. })
        ));
    }

    #[test]
    fn verify_accepts_well_formed_chunk() {
        let depth = sample_chunk().verify().expect("verify ok");
        assert!(depth >= 2);
    }

    #[test]
    fn verify_rejects_bad_local_index() {
        let mut chunk = sample_chunk();
        chunk.ops[7] = Op::LoadLocal(9);
        assert!(matches!(
            chunk.verify(),
            Err(FormatError::BadLocalIndex { .. })
        ));
    }
}
