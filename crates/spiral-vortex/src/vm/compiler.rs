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

use crate::ast::expr::{
    AssignOp, BindingPattern, Expr, ExprKind, LogicalOp, MemberOp, PropertyKey, PropertyKind,
    TemplatePart, UnaryOp, UpdateOp,
};
use crate::ast::stmt::{ForInit, Stmt, StmtKind, VarDeclarator};
use crate::vm::bytecode::{BinKind, Chunk, Const, FunctionTemplate, Op};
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

struct LoopCtx {
    break_patches: Vec<usize>,
    continue_patches: Vec<usize>,
    /// Block depth at loop entry; break/continue emitted inside
    /// deeper blocks first close those blocks.
    block_depth: usize,
}

struct Compiler {
    ops: Vec<Op>,
    constants: Vec<Const>,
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
            str_consts: std::collections::HashMap::new(),
            num_consts: std::collections::HashMap::new(),
            templates: Vec::new(),
            loops: Vec::new(),
            block_depth: 0,
            script,
        }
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
            match &decl.init {
                Some(init) => self.compile_expr(init)?,
                None => {
                    let c = self.const_undef();
                    self.emit(Op::Const(c));
                }
            }
            let name_const = self.const_str(name);
            match define {
                DefineKind::Var => {
                    self.emit(Op::DefineVar(name_const));
                }
                DefineKind::Let => {
                    self.emit(Op::DefineName(name_const, true));
                }
                DefineKind::Const => {
                    self.emit(Op::DefineName(name_const, false));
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
                let c = self.const_str(name);
                self.emit(Op::LoadName(c));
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
            let c = self.const_str(name);
            self.emit(Op::LoadNameOrUndef(c));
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
                PropertyKey::Number(n) => n.to_string(),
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
                let name_const = self.const_str(&name);
                match op {
                    AssignOp::Assign => {
                        self.compile_expr(value)?;
                        self.emit(Op::Dup);
                        self.emit(Op::StoreName(name_const));
                    }
                    compound => {
                        self.emit(Op::LoadName(name_const));
                        self.compile_expr(value)?;
                        self.emit(Op::Binary(compound_kind(compound)));
                        self.emit(Op::Dup);
                        self.emit(Op::StoreName(name_const));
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
        let name_const = self.const_str(name);
        let kind = match op {
            UpdateOp::Increment => BinKind::Add,
            UpdateOp::Decrement => BinKind::Sub,
        };
        let one = self.const_num(1.0);
        if prefix {
            self.emit(Op::LoadName(name_const));
            self.emit(Op::Const(one));
            self.emit(Op::Binary(kind));
            self.emit(Op::Dup);
            self.emit(Op::StoreName(name_const));
        } else {
            self.emit(Op::LoadName(name_const));
            self.emit(Op::Dup);
            self.emit(Op::Const(one));
            self.emit(Op::Binary(kind));
            self.emit(Op::StoreName(name_const));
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
            self.emit(Op::CallWithThis(args.len() as u8));
            return Ok(());
        }
        self.compile_expr(callee)?;
        for arg in args {
            self.compile_expr(arg)?;
        }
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

/// Compile a whole script body. The resulting chunk leaves its
/// completion value in the frame's result slot.
pub fn compile_script(body: &[Stmt]) -> Result<Chunk, Unsupported> {
    let mut compiler = Compiler::new(true);
    compiler.compile_body_top(body)?;
    Ok(Chunk {
        name: "<script>".to_string(),
        ops: compiler.ops,
        constants: compiler.constants,
        templates: compiler.templates,
    })
}

/// Compile a function body. Fall-off-the-end yields
/// `undefined` at runtime (the executor maps frame exit to the
/// result slot / undefined per mode).
pub fn compile_function(name: &str, body: &[Stmt]) -> Result<Chunk, Unsupported> {
    let mut compiler = Compiler::new(false);
    compiler.compile_body_top(body)?;
    Ok(Chunk {
        name: name.to_string(),
        ops: compiler.ops,
        constants: compiler.constants,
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
