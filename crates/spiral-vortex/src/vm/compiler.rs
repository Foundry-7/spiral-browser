//! AST → bytecode compiler for the M2-06 supported subset.
//!
//! The compiler covers the constructs the stack VM executes
//! natively: literals, identifiers, `this`, binary/unary/
//! logical/conditional/sequence/update expressions, member
//! access, plain and method calls, `new`, array/object literals
//! of plain data properties, template literals, assignment
//! (plain and compound, identifier and member targets), blocks,
//! `if`, classic `for`, `while`, `do…while`, unlabelled
//! `break`/`continue`, `return` (functions), variable
//! declarations with identifier patterns, and top-level function
//! declarations (created as closures over the captured
//! environment, executed by the VM when called).
//!
//! Anything else — classes, `try`, `switch`, `for…of`/`for…in`,
//! destructuring patterns, labelled jumps, spread, computed
//! object keys, getters/setters/methods in literals, `throw`,
//! `delete`, `await`/`yield`, `super`, function/arrow
//! *expressions*, block-level function declarations — yields
//! [`Unsupported`], and the caller falls back to the
//! tree-walking interpreter for the whole unit (script or
//! function body). Fallback is all-or-nothing per unit: a unit
//! either runs entirely on the VM or entirely on the
//! tree-walker, never both, so semantics cannot diverge
//! mid-unit. The differential tests in `stack_vm` pin the two
//! engines to identical results on the supported subset.
//!
//! Local slots (M2-15): names declared in the unit (simple
//! parameters, hoisted `var`s, and `let`/`const` in statement
//! lists) resolve at compile time to frame slots. Unit-scope
//! slots are flushed to the environment before calls, closure
//! creation, and materialisation points and reloaded after
//! calls, so closures and later scripts see current values;
//! block `let`/`const` slots are frame-private (any construct
//! that could capture them — function expressions, block-level
//! function declarations — already falls back). A unit-scope
//! name referenced by any nested function template in the unit
//! is not slotted at all: it stays environment-backed, so the
//! closure observes it by reference exactly as on the
//! tree-walker. Names whose scoping the compiler cannot model
//! exactly (duplicate lexical declarations, bare
//! `let`/`const` statement bodies) yield [`Unsupported`].

use crate::ast::expr::{
    ArrowBody, AssignOp, BindingPattern, Expr, ExprKind, LogicalOp, MemberOp, PropertyKey,
    PropertyKind, TemplatePart, UnaryOp, UpdateOp,
};
use crate::ast::stmt::{ForInit, Stmt, StmtKind, VarDeclarator};
use crate::vm::bytecode::{BinKind, Chunk, Const, FunctionTemplate, LocalKind, LocalSlot, Op};
use std::collections::{HashMap, HashSet};
use std::fmt;

/// Compilation stopped at an unsupported construct; the caller
/// should run the unit on the tree-walking interpreter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsupported(pub &'static str);

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unsupported construct for bytecode VM: {}", self.0)
    }
}

impl std::error::Error for Unsupported {}

type CResult<T> = Result<T, Unsupported>;

fn unsupported<T>(what: &'static str) -> CResult<T> {
    Err(Unsupported(what))
}

/// A bare `let`/`const` as the body of `if`/a loop has no
/// block scope to register the binding in (the alternate
/// branch compiles as if the declaration had run). Fall back
/// to the tree-walker for the whole unit instead.
fn ensure_block_scoped_body(stmt: &Stmt) -> CResult<()> {
    if matches!(stmt.kind, StmtKind::Let { .. } | StmtKind::Const { .. }) {
        return unsupported("lexical declaration as a bare statement body");
    }
    Ok(())
}

struct LoopCtx {
    break_patches: Vec<usize>,
    continue_patches: Vec<usize>,
    /// Block depth at loop entry; break/continue emitted inside
    /// deeper blocks first close those blocks.
    block_depth: usize,
}

/// One lexical scope during compilation: binding name → slot
/// index in [`Compiler::locals`]. The outermost scope is the
/// unit scope (parameters and hoisted `var`s land there, as do
/// unit-level `let`/`const` registrations); nested block scopes
/// stack above it.
struct Scope {
    names: HashMap<String, u16>,
}

impl Scope {
    fn new() -> Self {
        Self {
            names: HashMap::new(),
        }
    }
}

struct Compiler {
    ops: Vec<Op>,
    constants: Vec<Const>,
    /// Local-slot table being built (M2-15).
    locals: Vec<LocalSlot>,
    /// Lexical scope stack; `scopes[0]` is the unit scope.
    scopes: Vec<Scope>,
    /// Unit-scope names referenced by nested function templates;
    /// these stay environment-backed (see module docs).
    captured: HashSet<String>,
    /// Conservative capture fallback: a template body contained
    /// a construct the capture walk does not model, so every
    /// unit-scope name is treated as captured.
    capture_all: bool,
    /// Dedup indexes so constant interning stays O(1) amortised
    /// (a linear pool scan per literal is quadratic on large
    /// literals).
    str_consts: std::collections::HashMap<String, u32>,
    num_consts: std::collections::HashMap<u64, u32>,
    templates: Vec<FunctionTemplate>,
    loops: Vec<LoopCtx>,
    block_depth: usize,
    script: bool,
}

impl Compiler {
    fn new(script: bool) -> Self {
        Self {
            ops: Vec::new(),
            constants: Vec::new(),
            locals: Vec::new(),
            scopes: vec![Scope::new()],
            captured: HashSet::new(),
            capture_all: false,
            str_consts: std::collections::HashMap::new(),
            num_consts: std::collections::HashMap::new(),
            templates: Vec::new(),
            loops: Vec::new(),
            block_depth: 0,
            script,
        }
    }

    /// Whether `name` must stay environment-backed because a
    /// nested function template in this unit references it.
    fn is_captured(&self, name: &str) -> bool {
        self.capture_all || self.captured.contains(name)
    }

    fn alloc_slot(&mut self, name: &str, kind: LocalKind, unit_scope: bool) -> CResult<u16> {
        if self.locals.len() > u16::MAX as usize {
            return unsupported("more local slots than the u16 slot operand can address");
        }
        let slot = self.locals.len() as u16;
        self.locals.push(LocalSlot {
            name: name.to_string(),
            kind,
            unit_scope,
        });
        Ok(slot)
    }

    /// Resolve `name` through the lexical scope stack.
    fn lookup_local(&self, name: &str) -> Option<u16> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.names.get(name).copied())
    }

    /// Resolve the hoisted `var` slot for `name` in the unit
    /// scope, regardless of intervening block `let` bindings.
    fn lookup_var_local(&self, name: &str) -> Option<u16> {
        self.scopes
            .first()
            .and_then(|scope| scope.names.get(name).copied())
    }

    /// Prepare unit-scope slots: simple parameters first, then
    /// hoisted `var` names. Captured names are skipped so they
    /// keep the environment-backed ops.
    fn prepare_unit(&mut self, body: &[Stmt], param_names: &[String]) -> CResult<()> {
        let (captured, capture_all) = collect_captured_names(body);
        self.captured = captured;
        self.capture_all = capture_all;
        // Names of hoisted function declarations stay
        // environment-backed: the prologue defines them there,
        // and a same-named parameter or `var` must observe that
        // definition, not a stale slot initialised from the
        // pre-prologue environment.
        let function_names: HashSet<&str> = body
            .iter()
            .filter_map(|stmt| match &stmt.kind {
                StmtKind::FunctionDecl { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        for name in param_names {
            if self.scopes[0].names.contains_key(name)
                || self.is_captured(name)
                || function_names.contains(name.as_str())
            {
                continue;
            }
            let slot = self.alloc_slot(name, LocalKind::Param, true)?;
            self.scopes[0].names.insert(name.clone(), slot);
        }
        let mut var_names: Vec<String> = Vec::new();
        for stmt in body {
            collect_var_names_stmt(stmt, &mut var_names);
        }
        for name in &var_names {
            if self.scopes[0].names.contains_key(name)
                || self.is_captured(name)
                || function_names.contains(name.as_str())
            {
                continue;
            }
            let slot = self.alloc_slot(name, LocalKind::Var, true)?;
            self.scopes[0].names.insert(name.clone(), slot);
        }
        Ok(())
    }

    fn emit(&mut self, op: Op) -> usize {
        self.ops.push(op);
        self.ops.len() - 1
    }

    fn const_str(&mut self, s: &str) -> u32 {
        if let Some(pos) = self.str_consts.get(s) {
            return *pos;
        }
        let pos = self.constants.len() as u32;
        self.constants.push(Const::Str(s.to_string()));
        self.str_consts.insert(s.to_string(), pos);
        pos
    }

    fn const_num(&mut self, n: f64) -> u32 {
        let bits = n.to_bits();
        if let Some(pos) = self.num_consts.get(&bits) {
            return *pos;
        }
        let pos = self.constants.len() as u32;
        self.constants.push(Const::Num(n));
        self.num_consts.insert(bits, pos);
        pos
    }

    fn const_bool(&mut self, b: bool) -> u32 {
        if let Some(pos) = self
            .constants
            .iter()
            .position(|c| matches!(c, Const::Bool(existing) if *existing == b))
        {
            return pos as u32;
        }
        self.constants.push(Const::Bool(b));
        (self.constants.len() - 1) as u32
    }

    fn const_null(&mut self) -> u32 {
        if let Some(pos) = self.constants.iter().position(|c| *c == Const::Null) {
            return pos as u32;
        }
        self.constants.push(Const::Null);
        (self.constants.len() - 1) as u32
    }

    fn const_undef(&mut self) -> u32 {
        if let Some(pos) = self.constants.iter().position(|c| *c == Const::Undef) {
            return pos as u32;
        }
        self.constants.push(Const::Undef);
        (self.constants.len() - 1) as u32
    }

    fn patch_jump(&mut self, at: usize, target: usize) {
        match &mut self.ops[at] {
            Op::Jump(t) | Op::JumpIfFalse(t) | Op::JumpIfTrue(t) | Op::JumpIfNotNullish(t) => {
                *t = target as u32
            }
            _ => unreachable!("patch_jump on non-jump op"),
        }
    }

    fn here(&self) -> usize {
        self.ops.len()
    }

    /// Emit `ExitBlock`s closing blocks down to `depth` (for
    /// break/continue exits). Deliberately does **not** mutate
    /// `block_depth`: that tracks lexical nesting for the
    /// statements that follow in the same block (dead after a
    /// jump, but still compiled), and the enclosing block's
    /// own `ExitBlock` emission balances the runtime env stack
    /// on the non-jump path.
    fn exit_blocks_to(&mut self, depth: usize) {
        let mut remaining = self.block_depth;
        while remaining > depth {
            self.emit(Op::ExitBlock);
            remaining -= 1;
        }
    }

    /// Script-mode completion: record `undefined` as the last
    /// statement value (declarations, empty statements, breaks,
    /// untaken branches — mirroring the tree-walker's
    /// per-statement completion replacement). No-op in
    /// function mode.
    fn emit_undef_result(&mut self) {
        if self.script {
            let c = self.const_undef();
            self.emit(Op::Const(c));
            self.emit(Op::SetResult);
        }
    }

    fn compile_body_top(&mut self, body: &[Stmt]) -> CResult<()> {
        // Frame-materialisation point at unit entry: the deopt
        // seam where a snapshot can always be taken.
        self.emit(Op::Materialize);
        // Hoisted function declarations first (var-scoped), so
        // calls before the declaration textually work as in the
        // tree-walker.
        for stmt in body {
            if let StmtKind::FunctionDecl {
                name,
                params,
                body: fn_body,
                is_async,
                is_generator,
            } = &stmt.kind
            {
                if *is_async || *is_generator {
                    return unsupported("async/generator function declaration");
                }
                let template_idx = self.templates.len() as u32;
                self.templates.push(FunctionTemplate {
                    name: Some(name.clone()),
                    params: params.clone(),
                    body: fn_body.clone(),
                });
                // Closure creation is a materialisation point:
                // unit slots flush to the captured environment.
                self.emit(Op::Materialize);
                self.emit(Op::MakeFunction(template_idx));
                let name_const = self.const_str(name);
                self.emit(Op::DefineVar(name_const));
            }
        }
        for stmt in body {
            if matches!(stmt.kind, StmtKind::FunctionDecl { .. }) {
                // Already defined by the hoisting prologue; the
                // declaration statement's own completion is
                // undefined.
                self.emit_undef_result();
                continue;
            }
            self.compile_stmt(stmt)?;
        }
        Ok(())
    }

    fn compile_block_stmts(&mut self, body: &[Stmt]) -> CResult<()> {
        self.emit(Op::EnterBlock);
        self.block_depth += 1;
        self.scopes.push(Scope::new());
        if body.is_empty() {
            // Empty block completion is undefined.
            self.emit_undef_result();
        }
        let mut result = Ok(());
        for stmt in body {
            result = self.compile_stmt(stmt);
            if result.is_err() {
                break;
            }
        }
        self.scopes.pop();
        self.block_depth -= 1;
        self.emit(Op::ExitBlock);
        result
    }

    fn compile_declarators(
        &mut self,
        declarations: &[VarDeclarator],
        define: DefineKind,
    ) -> CResult<()> {
        for decl in declarations {
            let BindingPattern::Identifier(name) = &decl.pattern else {
                return unsupported("destructuring declaration");
            };
            // A lexical name already registered in the current
            // scope (duplicate let/const, or let shadowing a
            // parameter/`var` in the same scope) has scoping the
            // slot table does not model: fall back wholesale.
            if !matches!(define, DefineKind::Var)
                && self
                    .scopes
                    .last()
                    .is_some_and(|scope| scope.names.contains_key(name))
            {
                return unsupported("duplicate lexical declaration in VM unit");
            }
            // The initializer compiles before a lexical slot is
            // registered, mirroring environment semantics: a
            // self-reference resolves outward, not to this slot.
            match &decl.init {
                Some(init) => self.compile_expr(init)?,
                None => {
                    let c = self.const_undef();
                    self.emit(Op::Const(c));
                }
            }
            match define {
                DefineKind::Var => {
                    if let Some(slot) = self.lookup_var_local(name) {
                        self.emit(Op::DefineLocal(slot));
                    } else {
                        let name_const = self.const_str(name);
                        self.emit(Op::DefineVar(name_const));
                    }
                }
                DefineKind::Let | DefineKind::Const => {
                    let kind = if matches!(define, DefineKind::Let) {
                        LocalKind::Let
                    } else {
                        LocalKind::Const
                    };
                    let unit_scope = self.scopes.len() == 1;
                    if unit_scope && self.is_captured(name) {
                        let name_const = self.const_str(name);
                        self.emit(Op::DefineName(name_const, kind.mutable()));
                    } else {
                        let slot = self.alloc_slot(name, kind, unit_scope)?;
                        if let Some(scope) = self.scopes.last_mut() {
                            scope.names.insert(name.clone(), slot);
                        }
                        self.emit(Op::DefineLocal(slot));
                    }
                }
            }
        }
        Ok(())
    }

    fn compile_stmt(&mut self, stmt: &Stmt) -> CResult<()> {
        match &stmt.kind {
            StmtKind::Empty | StmtKind::Directive { .. } => {
                self.emit_undef_result();
                Ok(())
            }
            StmtKind::Expr(expr) => {
                self.compile_expr(expr)?;
                if self.script {
                    self.emit(Op::SetResult);
                } else {
                    self.emit(Op::Pop);
                }
                Ok(())
            }
            StmtKind::Var { declarations } => {
                self.compile_declarators(declarations, DefineKind::Var)?;
                self.emit_undef_result();
                Ok(())
            }
            StmtKind::Let { declarations } => {
                self.compile_declarators(declarations, DefineKind::Let)?;
                self.emit_undef_result();
                Ok(())
            }
            StmtKind::Const { declarations } => {
                self.compile_declarators(declarations, DefineKind::Const)?;
                self.emit_undef_result();
                Ok(())
            }
            StmtKind::Block(body) => self.compile_block_stmts(body),
            StmtKind::If {
                test,
                consequent,
                alternate,
            } => {
                ensure_block_scoped_body(consequent)?;
                if let Some(else_stmt) = alternate {
                    ensure_block_scoped_body(else_stmt)?;
                }
                self.compile_expr(test)?;
                let jump_false = self.emit(Op::JumpIfFalse(0));
                self.compile_stmt(consequent)?;
                match alternate {
                    Some(else_stmt) => {
                        let jump_end = self.emit(Op::Jump(0));
                        let else_start = self.here();
                        self.patch_jump(jump_false, else_start);
                        self.compile_stmt(else_stmt)?;
                        let end = self.here();
                        self.patch_jump(jump_end, end);
                    }
                    None => {
                        let jump_end = self.emit(Op::Jump(0));
                        let else_start = self.here();
                        self.patch_jump(jump_false, else_start);
                        self.emit_undef_result();
                        let end = self.here();
                        self.patch_jump(jump_end, end);
                    }
                }
                Ok(())
            }
            StmtKind::While { test, body } => {
                ensure_block_scoped_body(body)?;
                // Zero-iteration completion is undefined; the
                // body overwrites it per iteration.
                self.emit_undef_result();
                let start = self.here();
                self.compile_expr(test)?;
                let jump_false = self.emit(Op::JumpIfFalse(0));
                self.loops.push(LoopCtx {
                    break_patches: Vec::new(),
                    continue_patches: Vec::new(),
                    block_depth: self.block_depth,
                });
                let body_result = self.compile_stmt(body);
                let ctx = self.loops.pop().expect("loop ctx");
                body_result?;
                for patch in &ctx.continue_patches {
                    self.patch_jump(*patch, start);
                }
                self.emit(Op::Jump(start as u32));
                let end = self.here();
                self.patch_jump(jump_false, end);
                for patch in &ctx.break_patches {
                    self.patch_jump(*patch, end);
                }
                Ok(())
            }
            StmtKind::DoWhile { body, test } => {
                ensure_block_scoped_body(body)?;
                self.emit_undef_result();
                let start = self.here();
                self.loops.push(LoopCtx {
                    break_patches: Vec::new(),
                    continue_patches: Vec::new(),
                    block_depth: self.block_depth,
                });
                let body_result = self.compile_stmt(body);
                let ctx = self.loops.pop().expect("loop ctx");
                body_result?;
                let test_start = self.here();
                for patch in &ctx.continue_patches {
                    self.patch_jump(*patch, test_start);
                }
                self.compile_expr(test)?;
                self.emit(Op::JumpIfTrue(start as u32));
                let end = self.here();
                for patch in &ctx.break_patches {
                    self.patch_jump(*patch, end);
                }
                Ok(())
            }
            StmtKind::For {
                init,
                test,
                update,
                body,
            } => self.compile_for(init, test, update, body),
            StmtKind::Return { value } => {
                if self.script {
                    return unsupported("top-level return");
                }
                match value {
                    Some(expr) => self.compile_expr(expr)?,
                    None => {
                        let c = self.const_undef();
                        self.emit(Op::Const(c));
                    }
                }
                self.emit(Op::Return);
                Ok(())
            }
            StmtKind::Break { label } => {
                if label.is_some() || self.loops.is_empty() {
                    return unsupported("labelled or stray break");
                }
                let depth = self.loops.last().expect("loop").block_depth;
                self.exit_blocks_to(depth);
                // Break completion is undefined in the
                // tree-walker (even after valued body statements).
                self.emit_undef_result();
                let at = self.emit(Op::Jump(0));
                self.loops.last_mut().expect("loop").break_patches.push(at);
                Ok(())
            }
            StmtKind::Continue { label } => {
                if label.is_some() || self.loops.is_empty() {
                    return unsupported("labelled or stray continue");
                }
                let depth = self.loops.last().expect("loop").block_depth;
                self.exit_blocks_to(depth);
                // Continue completion is undefined in the
                // tree-walker (and V8): if the continue is the
                // last statement executed, the loop's
                // completion is undefined, not the previous
                // body statement's value.
                self.emit_undef_result();
                let at = self.emit(Op::Jump(0));
                self.loops
                    .last_mut()
                    .expect("loop")
                    .continue_patches
                    .push(at);
                Ok(())
            }
            StmtKind::FunctionDecl { .. } => unsupported("nested function declaration"),
            StmtKind::ClassDecl { .. } => unsupported("class declaration"),
            StmtKind::ForOf { .. } => unsupported("for-of"),
            StmtKind::ForIn { .. } => unsupported("for-in"),
            StmtKind::Switch { .. } => unsupported("switch"),
            StmtKind::Throw { .. } => unsupported("throw"),
            StmtKind::Try { .. } => unsupported("try"),
            StmtKind::Labelled { .. } => unsupported("labelled statement"),
            StmtKind::Import { .. } => unsupported("import"),
            StmtKind::Export { .. } => unsupported("export"),
            StmtKind::Debugger => unsupported("debugger statement"),
        }
    }

    fn compile_for(
        &mut self,
        init: &Option<ForInit>,
        test: &Option<Expr>,
        update: &Option<Expr>,
        body: &Stmt,
    ) -> CResult<()> {
        ensure_block_scoped_body(body)?;
        match init {
            Some(ForInit::Var(declarations)) => {
                self.compile_declarators(declarations, DefineKind::Var)?;
            }
            Some(ForInit::Let(_) | ForInit::Const(_)) => {
                return unsupported("let/const for-loop head (per-iteration bindings)");
            }
            Some(ForInit::Expr(expr)) => {
                self.compile_expr(expr)?;
                self.emit(Op::Pop);
            }
            None => {}
        }
        self.emit_undef_result();
        let start = self.here();
        let jump_false = match test {
            Some(expr) => {
                self.compile_expr(expr)?;
                Some(self.emit(Op::JumpIfFalse(0)))
            }
            None => None,
        };
        self.loops.push(LoopCtx {
            break_patches: Vec::new(),
            continue_patches: Vec::new(),
            block_depth: self.block_depth,
        });
        let body_result = self.compile_stmt(body);
        let ctx = self.loops.pop().expect("loop ctx");
        body_result?;
        let update_start = self.here();
        for patch in &ctx.continue_patches {
            self.patch_jump(*patch, update_start);
        }
        if let Some(expr) = update {
            self.compile_expr(expr)?;
            self.emit(Op::Pop);
        }
        self.emit(Op::Jump(start as u32));
        let end = self.here();
        if let Some(at) = jump_false {
            self.patch_jump(at, end);
        }
        for patch in &ctx.break_patches {
            self.patch_jump(*patch, end);
        }
        Ok(())
    }

    fn member_key_const(&mut self, op: MemberOp, property: &Expr) -> CResult<Option<u32>> {
        match op {
            MemberOp::Dot => match &property.kind {
                ExprKind::Identifier(name) => Ok(Some(self.const_str(name))),
                _ => unsupported("non-identifier dot property"),
            },
            MemberOp::Bracket => match &property.kind {
                ExprKind::String(s) => Ok(Some(self.const_str(s))),
                _ => Ok(None),
            },
        }
    }

    fn compile_expr(&mut self, expr: &Expr) -> CResult<()> {
        match &expr.kind {
            ExprKind::Null => {
                let c = self.const_null();
                self.emit(Op::Const(c));
            }
            ExprKind::Undefined => {
                let c = self.const_undef();
                self.emit(Op::Const(c));
            }
            ExprKind::Bool(b) => {
                let c = self.const_bool(*b);
                self.emit(Op::Const(c));
            }
            ExprKind::Number(n) => {
                let c = self.const_num(*n);
                self.emit(Op::Const(c));
            }
            ExprKind::String(s) => {
                let c = self.const_str(s);
                self.emit(Op::Const(c));
            }
            ExprKind::This => {
                self.emit(Op::LoadThis);
            }
            ExprKind::Identifier(name) => {
                if let Some(slot) = self.lookup_local(name) {
                    self.emit(Op::LoadLocal(slot));
                } else {
                    let c = self.const_str(name);
                    self.emit(Op::LoadName(c));
                }
            }
            ExprKind::Template { parts } => self.compile_template(parts)?,
            ExprKind::Binary(op, left, right) => {
                self.compile_expr(left)?;
                self.compile_expr(right)?;
                self.emit(Op::Binary(BinKind::from(*op)));
            }
            ExprKind::Unary(op, operand, _) => self.compile_unary(*op, operand)?,
            ExprKind::Logical(op, left, right) => self.compile_logical(*op, left, right)?,
            ExprKind::Conditional {
                test,
                consequent,
                alternate,
            } => {
                self.compile_expr(test)?;
                let jump_false = self.emit(Op::JumpIfFalse(0));
                self.compile_expr(consequent)?;
                let jump_end = self.emit(Op::Jump(0));
                let alt_start = self.here();
                self.patch_jump(jump_false, alt_start);
                self.compile_expr(alternate)?;
                let end = self.here();
                self.patch_jump(jump_end, end);
            }
            ExprKind::Sequence(exprs) => {
                if exprs.is_empty() {
                    let c = self.const_undef();
                    self.emit(Op::Const(c));
                } else {
                    for (i, inner) in exprs.iter().enumerate() {
                        self.compile_expr(inner)?;
                        if i + 1 < exprs.len() {
                            self.emit(Op::Pop);
                        }
                    }
                }
            }
            ExprKind::Assign(op, target, value) => {
                self.compile_assign(*op, target, value)?;
            }
            ExprKind::Update { op, target, prefix } => {
                self.compile_update(*op, target, *prefix)?;
            }
            ExprKind::Member(op, object, property) => {
                self.compile_expr(object)?;
                match self.member_key_const(*op, property)? {
                    Some(key) => {
                        self.emit(Op::GetProp(key));
                    }
                    None => {
                        self.compile_expr(property)?;
                        self.emit(Op::GetComputed);
                    }
                }
            }
            ExprKind::Call { callee, args } => {
                self.compile_call(callee, args, false)?;
            }
            ExprKind::New { callee, args } => {
                self.compile_call(callee, args, true)?;
            }
            ExprKind::Array(elements) => {
                if elements.len() > u16::MAX as usize {
                    return unsupported("array literal wider than u16 count operand");
                }
                for element in elements {
                    match element {
                        Some(expr) => self.compile_expr(expr)?,
                        None => return unsupported("array hole"),
                    }
                }
                self.emit(Op::ArrayLit(elements.len() as u16));
            }
            ExprKind::Object(properties) => self.compile_object(properties)?,
            ExprKind::Void(inner) => {
                self.compile_expr(inner)?;
                self.emit(Op::Void);
            }
            ExprKind::Typeof(inner) => self.compile_typeof(inner)?,
            ExprKind::Function { .. } => return unsupported("function expression"),
            ExprKind::ArrowFunction { .. } => return unsupported("arrow function"),
            ExprKind::Class { .. } => return unsupported("class expression"),
            ExprKind::Spread(_) => return unsupported("spread element"),
            ExprKind::Yield { .. } => return unsupported("yield"),
            ExprKind::Await(_) => return unsupported("await"),
            ExprKind::Delete(_) => return unsupported("delete"),
            ExprKind::SuperMember(_, _) => return unsupported("super property"),
            ExprKind::SuperCall(_) => return unsupported("super call"),
            ExprKind::TaggedTemplate { .. } => return unsupported("tagged template"),
        }
        Ok(())
    }

    fn compile_typeof(&mut self, operand: &Expr) -> CResult<()> {
        if let ExprKind::Identifier(name) = &operand.kind {
            if let Some(slot) = self.lookup_local(name) {
                self.emit(Op::LoadLocalOrUndef(slot));
            } else {
                let c = self.const_str(name);
                self.emit(Op::LoadNameOrUndef(c));
            }
        } else {
            self.compile_expr(operand)?;
        }
        self.emit(Op::Typeof);
        Ok(())
    }

    fn compile_unary(&mut self, op: UnaryOp, operand: &Expr) -> CResult<()> {
        match op {
            UnaryOp::Neg => {
                self.compile_expr(operand)?;
                self.emit(Op::Negate);
            }
            UnaryOp::Pos => {
                self.compile_expr(operand)?;
                let one = self.const_num(1.0);
                self.emit(Op::Const(one));
                self.emit(Op::Binary(BinKind::Mul));
            }
            UnaryOp::Not => {
                self.compile_expr(operand)?;
                self.emit(Op::Not);
            }
            UnaryOp::BitNot => {
                self.compile_expr(operand)?;
                self.emit(Op::BitNot);
            }
            UnaryOp::Typeof => self.compile_typeof(operand)?,
            UnaryOp::Void => {
                self.compile_expr(operand)?;
                self.emit(Op::Void);
            }
            UnaryOp::Delete => return unsupported("delete operator"),
        }
        Ok(())
    }

    fn compile_logical(&mut self, op: LogicalOp, left: &Expr, right: &Expr) -> CResult<()> {
        self.compile_expr(left)?;
        self.emit(Op::Dup);
        match op {
            LogicalOp::And => {
                let jump_end = self.emit(Op::JumpIfFalse(0));
                self.emit(Op::Pop);
                self.compile_expr(right)?;
                let end = self.here();
                self.patch_jump(jump_end, end);
            }
            LogicalOp::Or => {
                let jump_end = self.emit(Op::JumpIfTrue(0));
                self.emit(Op::Pop);
                self.compile_expr(right)?;
                let end = self.here();
                self.patch_jump(jump_end, end);
            }
            LogicalOp::NullishCoalescing => {
                let jump_end = self.emit(Op::JumpIfNotNullish(0));
                self.emit(Op::Pop);
                self.compile_expr(right)?;
                let end = self.here();
                self.patch_jump(jump_end, end);
            }
        }
        Ok(())
    }

    fn compile_template(&mut self, parts: &[TemplatePart]) -> CResult<()> {
        let mut segments = 0usize;
        for part in parts {
            match part {
                TemplatePart::Raw(text) => {
                    let c = self.const_str(text);
                    self.emit(Op::Const(c));
                }
                TemplatePart::Expr(expr) => {
                    self.compile_expr(expr)?;
                    self.emit(Op::ToString);
                }
            }
            segments += 1;
            if segments > 1 {
                self.emit(Op::Binary(BinKind::Add));
            }
        }
        if segments == 0 {
            let c = self.const_str("");
            self.emit(Op::Const(c));
        }
        Ok(())
    }

    fn compile_object(&mut self, properties: &[crate::ast::expr::Property]) -> CResult<()> {
        if properties.len() > u16::MAX as usize {
            return unsupported("object literal wider than u16 count operand");
        }
        // Validate and allocate all key constants first, as a
        // consecutive fresh range (dedup would break the range
        // `ObjectLit` addresses, and compiling values interleaves
        // other constants into the pool).
        let mut keys: Vec<String> = Vec::with_capacity(properties.len());
        for property in properties {
            if property.kind != PropertyKind::Init {
                return unsupported("object accessor/method/spread property");
            }
            keys.push(match &property.key {
                PropertyKey::Ident(name) => name.clone(),
                PropertyKey::String(s) => s.clone(),
                PropertyKey::Number(n) => crate::value::number::format_number(*n),
                PropertyKey::Computed(_) => return unsupported("computed object key"),
            });
        }
        let first_key = self.constants.len() as u32;
        for key in &keys {
            self.constants.push(Const::Str(key.clone()));
        }
        for property in properties {
            self.compile_expr(&property.value)?;
        }
        self.emit(Op::ObjectLit(first_key, properties.len() as u16));
        Ok(())
    }

    fn compile_assign(&mut self, op: AssignOp, target: &Expr, value: &Expr) -> CResult<()> {
        match target.kind.clone() {
            ExprKind::Identifier(name) => {
                let slot = self.lookup_local(&name);
                match op {
                    AssignOp::Assign => {
                        self.compile_expr(value)?;
                        self.emit(Op::Dup);
                        match slot {
                            Some(slot) => {
                                self.emit(Op::StoreLocal(slot));
                            }
                            None => {
                                let name_const = self.const_str(&name);
                                self.emit(Op::StoreName(name_const));
                            }
                        }
                    }
                    compound => {
                        match slot {
                            Some(slot) => {
                                self.emit(Op::LoadLocal(slot));
                            }
                            None => {
                                let name_const = self.const_str(&name);
                                self.emit(Op::LoadName(name_const));
                            }
                        }
                        self.compile_expr(value)?;
                        self.emit(Op::Binary(compound_kind(compound)));
                        self.emit(Op::Dup);
                        match slot {
                            Some(slot) => {
                                self.emit(Op::StoreLocal(slot));
                            }
                            None => {
                                let name_const = self.const_str(&name);
                                self.emit(Op::StoreName(name_const));
                            }
                        }
                    }
                }
                Ok(())
            }
            ExprKind::Member(member_op, object, property) => {
                if op != AssignOp::Assign {
                    return unsupported("compound member assignment");
                }
                self.compile_expr(&object)?;
                match self.member_key_const(member_op, &property)? {
                    Some(key) => {
                        self.compile_expr(value)?;
                        self.emit(Op::SetProp(key));
                    }
                    None => {
                        self.compile_expr(&property)?;
                        self.compile_expr(value)?;
                        self.emit(Op::SetComputed);
                    }
                }
                Ok(())
            }
            _ => unsupported("assignment target"),
        }
    }

    fn compile_update(&mut self, op: UpdateOp, target: &Expr, prefix: bool) -> CResult<()> {
        let ExprKind::Identifier(name) = &target.kind else {
            return unsupported("update on non-identifier");
        };
        let kind = match op {
            UpdateOp::Increment => BinKind::Add,
            UpdateOp::Decrement => BinKind::Sub,
        };
        let one = self.const_num(1.0);
        let slot = self.lookup_local(name);
        let load = |compiler: &mut Compiler| match slot {
            Some(slot) => {
                compiler.emit(Op::LoadLocal(slot));
            }
            None => {
                let name_const = compiler.const_str(name);
                compiler.emit(Op::LoadName(name_const));
            }
        };
        let store = |compiler: &mut Compiler| match slot {
            Some(slot) => {
                compiler.emit(Op::StoreLocal(slot));
            }
            None => {
                let name_const = compiler.const_str(name);
                compiler.emit(Op::StoreName(name_const));
            }
        };
        if prefix {
            load(self);
            self.emit(Op::Const(one));
            self.emit(Op::Binary(kind));
            self.emit(Op::Dup);
            store(self);
        } else {
            load(self);
            self.emit(Op::Dup);
            self.emit(Op::Const(one));
            self.emit(Op::Binary(kind));
            store(self);
        }
        Ok(())
    }

    fn compile_call(&mut self, callee: &Expr, args: &[Expr], is_new: bool) -> CResult<()> {
        if args.len() > u8::MAX as usize {
            return unsupported("too many call arguments");
        }
        for arg in args {
            if matches!(arg.kind, ExprKind::Spread(_)) {
                return unsupported("spread call argument");
            }
        }
        if is_new {
            self.compile_expr(callee)?;
            for arg in args {
                self.compile_expr(arg)?;
            }
            self.emit(Op::Materialize);
            self.emit(Op::New(args.len() as u8));
            return Ok(());
        }
        if let ExprKind::Member(member_op, object, property) = &callee.kind {
            // Method call: base, callee value, then args — the
            // property load precedes argument evaluation, as in
            // the spec/tree-walker.
            self.compile_expr(object)?;
            self.emit(Op::Dup);
            match self.member_key_const(*member_op, property)? {
                Some(key) => {
                    self.emit(Op::GetProp(key));
                }
                None => {
                    self.compile_expr(property)?;
                    self.emit(Op::GetComputed);
                }
            }
            for arg in args {
                self.compile_expr(arg)?;
            }
            self.emit(Op::Materialize);
            self.emit(Op::CallWithThis(args.len() as u8));
            return Ok(());
        }
        self.compile_expr(callee)?;
        for arg in args {
            self.compile_expr(arg)?;
        }
        self.emit(Op::Materialize);
        self.emit(Op::Call(args.len() as u8));
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum DefineKind {
    Var,
    Let,
    Const,
}

fn compound_kind(op: AssignOp) -> BinKind {
    match op {
        AssignOp::Assign => BinKind::Add,
        AssignOp::AddAssign => BinKind::Add,
        AssignOp::SubAssign => BinKind::Sub,
        AssignOp::MulAssign => BinKind::Mul,
        AssignOp::DivAssign => BinKind::Div,
        AssignOp::ModAssign => BinKind::Mod,
        AssignOp::PowAssign => BinKind::Pow,
        AssignOp::ShlAssign => BinKind::Shl,
        AssignOp::ShrAssign => BinKind::Shr,
        AssignOp::UShrAssign => BinKind::UShr,
        AssignOp::AndAssign => BinKind::BitAnd,
        AssignOp::OrAssign => BinKind::BitOr,
        AssignOp::XorAssign => BinKind::BitXor,
    }
}

/// Simple parameter names eligible for slots: plain identifier
/// parameters (defaults allowed — the interpreter binds them
/// before the VM starts) and identifier rest parameters. Any
/// other pattern stays environment-bound.
fn simple_param_names(params: &[crate::ast::expr::Param]) -> Vec<String> {
    let mut names = Vec::new();
    for param in params {
        match &param.pattern {
            BindingPattern::Identifier(name) => names.push(name.clone()),
            BindingPattern::Rest(inner) => {
                if let BindingPattern::Identifier(name) = &**inner {
                    names.push(name.clone());
                }
            }
            BindingPattern::Array(_) | BindingPattern::Object(_) => {}
        }
    }
    names
}

fn collect_pattern_names(pattern: &BindingPattern, out: &mut Vec<String>) {
    match pattern {
        BindingPattern::Identifier(name) => {
            if !out.contains(name) {
                out.push(name.clone());
            }
        }
        BindingPattern::Array(elements) => {
            for element in elements.iter().flatten() {
                collect_pattern_names(&element.pattern, out);
            }
        }
        BindingPattern::Object(properties) => {
            for property in properties {
                collect_pattern_names(&property.pattern, out);
            }
        }
        BindingPattern::Rest(inner) => collect_pattern_names(inner, out),
    }
}

/// Collect `var` names anywhere in a statement (without
/// descending into nested function or class bodies), mirroring
/// the interpreter's hoisting walk.
fn collect_var_names_stmt(stmt: &Stmt, out: &mut Vec<String>) {
    match &stmt.kind {
        StmtKind::Var { declarations } => {
            for declaration in declarations {
                collect_pattern_names(&declaration.pattern, out);
            }
        }
        StmtKind::Block(stmts) => {
            for inner in stmts {
                collect_var_names_stmt(inner, out);
            }
        }
        StmtKind::If {
            consequent,
            alternate,
            ..
        } => {
            collect_var_names_stmt(consequent, out);
            if let Some(alternate) = alternate {
                collect_var_names_stmt(alternate, out);
            }
        }
        StmtKind::While { body, .. }
        | StmtKind::DoWhile { body, .. }
        | StmtKind::Labelled { body, .. } => {
            collect_var_names_stmt(body, out);
        }
        StmtKind::For { init, body, .. } => {
            if let Some(ForInit::Var(declarations)) = init {
                for declaration in declarations {
                    collect_pattern_names(&declaration.pattern, out);
                }
            }
            collect_var_names_stmt(body, out);
        }
        StmtKind::ForOf { left, body, .. } | StmtKind::ForIn { left, body, .. } => {
            if let ForInit::Var(declarations) = left {
                for declaration in declarations {
                    collect_pattern_names(&declaration.pattern, out);
                }
            }
            collect_var_names_stmt(body, out);
        }
        StmtKind::Try {
            block,
            handler,
            finalizer,
        } => {
            for inner in block {
                collect_var_names_stmt(inner, out);
            }
            if let Some(handler) = handler {
                for inner in &handler.body {
                    collect_var_names_stmt(inner, out);
                }
            }
            if let Some(finalizer) = finalizer {
                for inner in finalizer {
                    collect_var_names_stmt(inner, out);
                }
            }
        }
        StmtKind::Switch { cases, .. } => {
            for case in cases {
                for inner in &case.consequent {
                    collect_var_names_stmt(inner, out);
                }
            }
        }
        _ => {}
    }
}

/// Names a nested function template in this unit may capture:
/// every identifier occurrence in the templates' bodies
/// (over-approximate — member property identifiers and
/// shadowed locals included — because missing one would break
/// closure-by-reference). The second return value requests the
/// conservative capture-all fallback when a template contains
/// a construct the walk does not model.
fn collect_captured_names(body: &[Stmt]) -> (HashSet<String>, bool) {
    let mut walk = CaptureWalk {
        names: HashSet::new(),
        capture_all: false,
    };
    for stmt in body {
        if let StmtKind::FunctionDecl {
            params,
            body: fn_body,
            ..
        } = &stmt.kind
        {
            walk_params(params, &mut walk);
            walk_stmts(fn_body, &mut walk);
        }
    }
    (walk.names, walk.capture_all)
}

struct CaptureWalk {
    names: HashSet<String>,
    capture_all: bool,
}

fn walk_pattern(pattern: &BindingPattern, walk: &mut CaptureWalk) {
    match pattern {
        BindingPattern::Identifier(_) => {}
        BindingPattern::Rest(inner) => walk_pattern(inner, walk),
        BindingPattern::Array(elements) => {
            for element in elements.iter().flatten() {
                walk_pattern(&element.pattern, walk);
                if let Some(default) = &element.default {
                    walk_expr(default, walk);
                }
            }
        }
        BindingPattern::Object(properties) => {
            for property in properties {
                walk_pattern(&property.pattern, walk);
                if let Some(default) = &property.default {
                    walk_expr(default, walk);
                }
                match &property.key {
                    PropertyKey::Computed(key) => walk_expr(key, walk),
                    PropertyKey::String(text) => {
                        walk.names.insert(text.clone());
                    }
                    PropertyKey::Ident(_) | PropertyKey::Number(_) => {}
                }
            }
        }
    }
}

fn walk_params(params: &[crate::ast::expr::Param], walk: &mut CaptureWalk) {
    for param in params {
        walk_pattern(&param.pattern, walk);
        if let Some(default) = &param.default {
            walk_expr(default, walk);
        }
    }
}

fn walk_declarators(declarations: &[VarDeclarator], walk: &mut CaptureWalk) {
    for declaration in declarations {
        walk_pattern(&declaration.pattern, walk);
        if let Some(init) = &declaration.init {
            walk_expr(init, walk);
        }
    }
}

fn walk_stmts(stmts: &[Stmt], walk: &mut CaptureWalk) {
    for stmt in stmts {
        walk_stmt(stmt, walk);
    }
}

fn walk_stmt(stmt: &Stmt, walk: &mut CaptureWalk) {
    match &stmt.kind {
        StmtKind::Expr(expr) => walk_expr(expr, walk),
        StmtKind::Var { declarations }
        | StmtKind::Let { declarations }
        | StmtKind::Const { declarations } => walk_declarators(declarations, walk),
        StmtKind::If {
            test,
            consequent,
            alternate,
        } => {
            walk_expr(test, walk);
            walk_stmt(consequent, walk);
            if let Some(alternate) = alternate {
                walk_stmt(alternate, walk);
            }
        }
        StmtKind::For {
            init,
            test,
            update,
            body,
        } => {
            match init {
                Some(ForInit::Var(declarations))
                | Some(ForInit::Let(declarations))
                | Some(ForInit::Const(declarations)) => walk_declarators(declarations, walk),
                Some(ForInit::Expr(expr)) => walk_expr(expr, walk),
                None => {}
            }
            if let Some(test) = test {
                walk_expr(test, walk);
            }
            if let Some(update) = update {
                walk_expr(update, walk);
            }
            walk_stmt(body, walk);
        }
        StmtKind::ForOf {
            left, right, body, ..
        }
        | StmtKind::ForIn { left, right, body } => {
            match left {
                ForInit::Var(declarations)
                | ForInit::Let(declarations)
                | ForInit::Const(declarations) => walk_declarators(declarations, walk),
                ForInit::Expr(expr) => walk_expr(expr, walk),
            }
            walk_expr(right, walk);
            walk_stmt(body, walk);
        }
        StmtKind::While { test, body } => {
            walk_expr(test, walk);
            walk_stmt(body, walk);
        }
        StmtKind::DoWhile { body, test } => {
            walk_stmt(body, walk);
            walk_expr(test, walk);
        }
        StmtKind::Switch {
            discriminant,
            cases,
        } => {
            walk_expr(discriminant, walk);
            for case in cases {
                if let Some(test) = &case.test {
                    walk_expr(test, walk);
                }
                walk_stmts(&case.consequent, walk);
            }
        }
        StmtKind::Break { .. } | StmtKind::Continue { .. } => {}
        StmtKind::Return { value } => {
            if let Some(value) = value {
                walk_expr(value, walk);
            }
        }
        StmtKind::Throw { value } => walk_expr(value, walk),
        StmtKind::Try {
            block,
            handler,
            finalizer,
        } => {
            walk_stmts(block, walk);
            if let Some(handler) = handler {
                if let Some(param) = &handler.param {
                    walk_pattern(param, walk);
                }
                walk_stmts(&handler.body, walk);
            }
            if let Some(finalizer) = finalizer {
                walk_stmts(finalizer, walk);
            }
        }
        StmtKind::Block(stmts) => walk_stmts(stmts, walk),
        StmtKind::Labelled { body, .. } => walk_stmt(body, walk),
        StmtKind::FunctionDecl { params, body, .. } => {
            walk_params(params, walk);
            walk_stmts(body, walk);
        }
        StmtKind::ClassDecl { super_class, .. } => {
            walk.capture_all = true;
            if let Some(super_class) = super_class {
                walk_expr(super_class, walk);
            }
        }
        StmtKind::Import { .. } => {
            walk.capture_all = true;
        }
        StmtKind::Export { declaration } => {
            walk.capture_all = true;
            if let crate::ast::stmt::ExportDeclaration::Default(expr) = declaration {
                walk_expr(expr, walk);
            }
        }
        StmtKind::Empty | StmtKind::Directive { .. } | StmtKind::Debugger => {}
    }
}

fn walk_expr(expr: &Expr, walk: &mut CaptureWalk) {
    match &expr.kind {
        ExprKind::Null
        | ExprKind::Undefined
        | ExprKind::Bool(_)
        | ExprKind::Number(_)
        | ExprKind::This => {}
        // String literals are `globalThis['x']`-style accesses in
        // waiting: capture them as potential variable names too.
        ExprKind::String(text) => {
            walk.names.insert(text.clone());
        }
        ExprKind::Identifier(name) => {
            walk.names.insert(name.clone());
        }
        ExprKind::Template { parts } => {
            for part in parts {
                match part {
                    TemplatePart::Raw(text) => {
                        walk.names.insert(text.clone());
                    }
                    TemplatePart::Expr(inner) => walk_expr(inner, walk),
                }
            }
        }
        ExprKind::Binary(_, left, right) => {
            walk_expr(left, walk);
            walk_expr(right, walk);
        }
        ExprKind::Unary(_, operand, _) => walk_expr(operand, walk),
        ExprKind::Logical(_, left, right) => {
            walk_expr(left, walk);
            walk_expr(right, walk);
        }
        ExprKind::Assign(_, target, value) => {
            walk_expr(target, walk);
            walk_expr(value, walk);
        }
        ExprKind::Member(_, object, property) => {
            walk_expr(object, walk);
            walk_expr(property, walk);
        }
        ExprKind::Call { callee, args } | ExprKind::New { callee, args } => {
            walk_expr(callee, walk);
            for arg in args {
                walk_expr(arg, walk);
            }
        }
        ExprKind::Conditional {
            test,
            consequent,
            alternate,
        } => {
            walk_expr(test, walk);
            walk_expr(consequent, walk);
            walk_expr(alternate, walk);
        }
        ExprKind::Array(elements) => {
            for element in elements.iter().flatten() {
                walk_expr(element, walk);
            }
        }
        ExprKind::Object(properties) => {
            for property in properties {
                match &property.key {
                    PropertyKey::Computed(key) => walk_expr(key, walk),
                    PropertyKey::String(text) => {
                        walk.names.insert(text.clone());
                    }
                    PropertyKey::Ident(_) | PropertyKey::Number(_) => {}
                }
                walk_expr(&property.value, walk);
            }
        }
        ExprKind::Function { params, body, .. } => {
            walk_params(params, walk);
            walk_stmts(body, walk);
        }
        ExprKind::ArrowFunction { params, body, .. } => {
            walk_params(params, walk);
            match body {
                ArrowBody::Expr(inner) => walk_expr(inner, walk),
                ArrowBody::Block(stmts) => walk_stmts(stmts, walk),
            }
        }
        ExprKind::Class { super_class, .. } => {
            walk.capture_all = true;
            if let Some(super_class) = super_class {
                walk_expr(super_class, walk);
            }
        }
        ExprKind::Update { target, .. } => walk_expr(target, walk),
        ExprKind::Spread(inner)
        | ExprKind::Await(inner)
        | ExprKind::Void(inner)
        | ExprKind::Typeof(inner)
        | ExprKind::Delete(inner) => walk_expr(inner, walk),
        ExprKind::Yield { value, .. } => {
            if let Some(value) = value {
                walk_expr(value, walk);
            }
        }
        ExprKind::Sequence(inner) => {
            for element in inner {
                walk_expr(element, walk);
            }
        }
        ExprKind::SuperMember(_, property) => walk_expr(property, walk),
        ExprKind::SuperCall(args) => {
            for arg in args {
                walk_expr(arg, walk);
            }
        }
        ExprKind::TaggedTemplate { tag, parts } => {
            walk_expr(tag, walk);
            for part in parts {
                match part {
                    TemplatePart::Raw(text) => {
                        walk.names.insert(text.clone());
                    }
                    TemplatePart::Expr(inner) => walk_expr(inner, walk),
                }
            }
        }
    }
}

/// Compile a whole script body. The resulting chunk leaves its
/// completion value in the frame's result slot.
pub fn compile_script(body: &[Stmt]) -> Result<Chunk, Unsupported> {
    let mut compiler = Compiler::new(true);
    compiler.prepare_unit(body, &[])?;
    compiler.compile_body_top(body)?;
    Ok(Chunk {
        name: "<script>".to_string(),
        ops: compiler.ops,
        constants: compiler.constants,
        locals: compiler.locals,
        templates: compiler.templates,
    })
}

/// Compile a function body. Fall-off-the-end yields
/// `undefined` at runtime (the executor maps frame exit to the
/// result slot / undefined per mode).
pub fn compile_function(
    name: &str,
    params: &[crate::ast::expr::Param],
    body: &[Stmt],
) -> Result<Chunk, Unsupported> {
    let mut compiler = Compiler::new(false);
    let param_names = simple_param_names(params);
    compiler.prepare_unit(body, &param_names)?;
    compiler.compile_body_top(body)?;
    Ok(Chunk {
        name: name.to_string(),
        ops: compiler.ops,
        constants: compiler.constants,
        locals: compiler.locals,
        templates: compiler.templates,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer;
    use crate::parser;

    fn compile_src(src: &str) -> Result<Chunk, Unsupported> {
        let tokens = lexer::lex(src);
        let program = parser::parse(&tokens).expect("parse");
        compile_script(&program.body)
    }

    #[test]
    fn compiles_arithmetic_and_control_flow() {
        let chunk = compile_src("var x = 1; if (x) { x = x + 1; } x").expect("compile");
        chunk.verify().expect("verify");
    }

    #[test]
    fn slotting_allocates_unit_and_block_locals() {
        let chunk =
            compile_src("var s = 0; for (var i = 0; i < 3; i++) { s += i; } s").expect("compile");
        let names: Vec<&str> = chunk.locals.iter().map(|l| l.name.as_str()).collect();
        assert!(names.contains(&"s") && names.contains(&"i"), "{names:?}");
        assert!(chunk.locals.iter().all(|l| l.unit_scope));
        assert!(chunk.ops.iter().any(|op| matches!(op, Op::LoadLocal(_))));
        chunk.verify().expect("verify");

        let chunk = compile_src("var x = 1; { let x = 2; x; } x").expect("compile");
        // Outer `var x` (unit) and block `let x` are distinct slots.
        assert_eq!(chunk.locals.len(), 2, "{:?}", chunk.locals);
        assert!(!chunk.locals[1].unit_scope);
        chunk.verify().expect("verify block chunk");
    }

    #[test]
    fn captured_unit_names_stay_environment_backed() {
        // `count` is referenced by the nested template `inc`, so
        // it must not become a slot in the script chunk.
        let chunk = compile_src(
            "var count = 0; function inc() { count = count + 1; return count; } inc(); count",
        )
        .expect("compile");
        assert!(
            chunk.locals.iter().all(|l| l.name != "count"),
            "{:?}",
            chunk.locals
        );
        chunk.verify().expect("verify");
    }

    #[test]
    fn scoping_gaps_fall_back_to_tree_walker() {
        for src in [
            "let x = 1; let x = 2; x",                // duplicate lexical
            "var x = 1; let x = 2; x",                // var + let same scope
            "if (true) let x = 1;",                   // bare lexical body
            "while (false) let x = 1;",               // bare lexical body
            "for (var i = 0; i < 1; i++) let x = 1;", // bare lexical body
        ] {
            assert!(compile_src(src).is_err(), "expected unsupported: {src}");
        }
    }

    #[test]
    fn rejects_unsupported_constructs() {
        for src in [
            "class A {}",
            "try { x(); } catch (e) {}",
            "for (var x of [1]) {}",
            "var [a] = [1];",
            "throw 1;",
            "var f = () => 1;",
            "switch (1) { case 1: break; }",
            "outer: for (;;) { break outer; }",
        ] {
            assert!(compile_src(src).is_err(), "expected unsupported: {src}");
        }
    }
}
