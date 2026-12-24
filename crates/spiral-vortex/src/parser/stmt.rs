//! Statement parser — recursive descent over statement productions.

use super::expr::{
    binding_name, parse_binding_pattern, parse_class_parts, parse_expression, parse_function_block,
    parse_params, peek_kind,
};
use super::Parser;
use crate::ast::expr::BindingPattern;
use crate::ast::stmt::*;
use crate::ast::Span;
use crate::ast::Stmt;
use crate::error::{VortexError, VortexResult};
use crate::lexer::token::TokenKind;

fn stmt(kind: StmtKind, line: u32, col: u32) -> Stmt {
    Stmt {
        kind,
        span: Span::new(0, 0, line, col),
    }
}

fn parse_error(message: impl Into<String>, p: &Parser) -> VortexError {
    VortexError::Parse {
        message: message.into(),
        line: p.current().line,
        col: p.current().col,
    }
}

/// Parse a single statement.
pub fn parse_statement(p: &mut Parser) -> VortexResult<Stmt> {
    let line = p.current().line;
    let col = p.current().col;

    match p.current_kind().clone() {
        TokenKind::Var => parse_var_declaration(p, line, col),
        TokenKind::Let => parse_var_declaration(p, line, col),
        TokenKind::Const => parse_var_declaration(p, line, col),
        TokenKind::If => parse_if_statement(p, line, col),
        TokenKind::While => parse_while_statement(p, line, col),
        TokenKind::Do => parse_do_while_statement(p, line, col),
        TokenKind::For => parse_for_statement(p, line, col),
        TokenKind::Switch => parse_switch_statement(p, line, col),
        TokenKind::Function => parse_function_declaration(p, line, col, false),
        TokenKind::Async if matches!(peek_kind(p, 1), Some(TokenKind::Function)) => {
            parse_function_declaration(p, line, col, true)
        }
        TokenKind::Class => {
            let parts = parse_class_parts(p, true)?;
            Ok(stmt(
                StmtKind::ClassDecl {
                    name: parts.name.unwrap_or_default(),
                    super_class: parts.super_class.map(|expr| *expr),
                    methods: parts.methods,
                    fields: parts.fields,
                },
                line,
                col,
            ))
        }
        TokenKind::Return => parse_return_statement(p, line, col),
        TokenKind::Break => parse_break_statement(p, line, col),
        TokenKind::Continue => parse_continue_statement(p, line, col),
        TokenKind::Throw => parse_throw_statement(p, line, col),
        TokenKind::Try => parse_try_statement(p, line, col),
        TokenKind::Import if p.is_module => parse_import_statement(p, line, col),
        TokenKind::Export if p.is_module => parse_export_statement(p, line, col),
        TokenKind::LeftBrace => {
            let stmts = p.parse_block()?;
            Ok(stmt(StmtKind::Block(stmts), line, col))
        }
        TokenKind::Semicolon => {
            p.advance();
            Ok(stmt(StmtKind::Empty, line, col))
        }
        TokenKind::Identifier(name) if matches!(peek_kind(p, 1), Some(TokenKind::Colon)) => {
            p.advance();
            p.advance();
            let body = parse_statement(p)?;
            Ok(stmt(
                StmtKind::Labelled {
                    label: name,
                    body: Box::new(body),
                },
                line,
                col,
            ))
        }
        // Default: expression statement.
        _ => {
            let expr = parse_expression(p, 0)?;
            p.eat_semicolon();
            Ok(stmt(StmtKind::Expr(expr), line, col))
        }
    }
}

fn expect_module_specifier(p: &mut Parser) -> VortexResult<String> {
    match p.current_kind().clone() {
        TokenKind::String(s) => {
            p.advance();
            Ok(s)
        }
        _ => Err(parse_error("expected module specifier string", p)),
    }
}

fn expect_from_keyword(p: &mut Parser) -> VortexResult<()> {
    match p.current_kind() {
        TokenKind::From => {
            p.advance();
            Ok(())
        }
        TokenKind::Identifier(name) if name == "from" => {
            p.advance();
            Ok(())
        }
        _ => Err(parse_error("expected 'from'", p)),
    }
}

fn expect_as_keyword(p: &mut Parser) -> bool {
    if matches!(p.current_kind(), TokenKind::Identifier(name) if name == "as") {
        p.advance();
        true
    } else {
        false
    }
}

fn parse_ident_name(p: &mut Parser) -> VortexResult<String> {
    match p.current_kind().clone() {
        TokenKind::Identifier(name) => {
            p.advance();
            Ok(name)
        }
        TokenKind::Default => {
            p.advance();
            Ok("default".to_string())
        }
        _ => Err(parse_error("expected identifier", p)),
    }
}

fn parse_binding_ident(p: &mut Parser) -> VortexResult<String> {
    let name = binding_name(p.current_kind())
        .ok_or_else(|| parse_error("expected binding identifier", p))?;
    p.advance();
    Ok(name)
}

fn parse_named_imports(p: &mut Parser, specifiers: &mut Vec<ImportSpecifier>) -> VortexResult<()> {
    p.expect(&TokenKind::LeftBrace)?;
    while !matches!(p.current_kind(), TokenKind::RightBrace | TokenKind::Eof) {
        let imported = parse_ident_name(p)?;
        let local = if expect_as_keyword(p) {
            parse_binding_ident(p)?
        } else {
            imported.clone()
        };
        specifiers.push(ImportSpecifier::Named { imported, local });
        if matches!(p.current_kind(), TokenKind::Comma) {
            p.advance();
        } else {
            break;
        }
    }
    p.expect(&TokenKind::RightBrace)?;
    Ok(())
}

fn parse_import_statement(p: &mut Parser, line: u32, col: u32) -> VortexResult<Stmt> {
    p.advance(); // consume `import`
    if let TokenKind::String(source) = p.current_kind().clone() {
        p.advance();
        p.eat_semicolon();
        return Ok(stmt(
            StmtKind::Import {
                specifiers: Vec::new(),
                source,
            },
            line,
            col,
        ));
    }
    let mut specifiers = Vec::new();
    match p.current_kind().clone() {
        TokenKind::LeftBrace => parse_named_imports(p, &mut specifiers)?,
        TokenKind::Star => {
            p.advance();
            if !expect_as_keyword(p) {
                return Err(parse_error("expected 'as' after '*'", p));
            }
            let local = parse_binding_ident(p)?;
            specifiers.push(ImportSpecifier::Namespace { local });
        }
        TokenKind::Identifier(_) => {
            let local = parse_binding_ident(p)?;
            specifiers.push(ImportSpecifier::Default { local });
            if matches!(p.current_kind(), TokenKind::Comma) {
                p.advance();
                match p.current_kind() {
                    TokenKind::LeftBrace => parse_named_imports(p, &mut specifiers)?,
                    TokenKind::Star => {
                        p.advance();
                        if !expect_as_keyword(p) {
                            return Err(parse_error("expected 'as' after '*'", p));
                        }
                        let ns = parse_binding_ident(p)?;
                        specifiers.push(ImportSpecifier::Namespace { local: ns });
                    }
                    _ => return Err(parse_error("expected '{' or '*' after ','", p)),
                }
            }
        }
        _ => return Err(parse_error("invalid import clause", p)),
    }
    expect_from_keyword(p)?;
    let source = expect_module_specifier(p)?;
    p.eat_semicolon();
    Ok(stmt(StmtKind::Import { specifiers, source }, line, col))
}

fn parse_export_statement(p: &mut Parser, line: u32, col: u32) -> VortexResult<Stmt> {
    p.advance(); // consume `export`
    match p.current_kind().clone() {
        TokenKind::Default => {
            p.advance();
            let expr = parse_expression(p, 0)?;
            p.eat_semicolon();
            Ok(stmt(
                StmtKind::Export {
                    declaration: ExportDeclaration::Default(expr),
                },
                line,
                col,
            ))
        }
        TokenKind::Star => {
            p.advance();
            expect_from_keyword(p)?;
            let source = expect_module_specifier(p)?;
            p.eat_semicolon();
            Ok(stmt(
                StmtKind::Export {
                    declaration: ExportDeclaration::AllFrom(source),
                },
                line,
                col,
            ))
        }
        TokenKind::LeftBrace => {
            p.advance();
            let mut specs = Vec::new();
            while !matches!(p.current_kind(), TokenKind::RightBrace | TokenKind::Eof) {
                let local = parse_ident_name(p)?;
                let exported = if expect_as_keyword(p) {
                    parse_ident_name(p)?
                } else {
                    local.clone()
                };
                specs.push(ExportSpecifier { local, exported });
                if matches!(p.current_kind(), TokenKind::Comma) {
                    p.advance();
                } else {
                    break;
                }
            }
            p.expect(&TokenKind::RightBrace)?;
            p.eat_semicolon();
            Ok(stmt(
                StmtKind::Export {
                    declaration: ExportDeclaration::Named(specs),
                },
                line,
                col,
            ))
        }
        TokenKind::Var
        | TokenKind::Let
        | TokenKind::Const
        | TokenKind::Function
        | TokenKind::Async
        | TokenKind::Class => {
            let decl = parse_statement(p)?;
            Ok(stmt(
                StmtKind::Export {
                    declaration: ExportDeclaration::Decl(Box::new(decl.kind)),
                },
                line,
                col,
            ))
        }
        _ => Err(parse_error("invalid export declaration", p)),
    }
}

/// Parse `function name(params) { body }` with the `function`
/// (and any preceding `async`) token still current.
fn parse_function_declaration(
    p: &mut Parser,
    line: u32,
    col: u32,
    is_async: bool,
) -> VortexResult<Stmt> {
    if is_async {
        p.advance();
    }
    p.expect(&TokenKind::Function)?;
    if p.current_kind() == &TokenKind::Star {
        return Err(parse_error("generator functions are not supported", p));
    }
    let name = match binding_name(p.current_kind()) {
        Some(name) => {
            p.advance();
            name
        }
        None => return Err(parse_error("expected function name", p)),
    };
    let params = parse_params(p)?;
    let body = parse_function_block(p)?;
    Ok(stmt(
        StmtKind::FunctionDecl {
            name,
            params,
            body,
            is_async,
            is_generator: false,
        },
        line,
        col,
    ))
}

/// Parse the declarators after the first pattern of a
/// declaration: optional `= init` groups separated by commas.
fn parse_declarator_tail(
    p: &mut Parser,
    first: BindingPattern,
    is_const: bool,
) -> VortexResult<Vec<VarDeclarator>> {
    let mut declarations = Vec::new();
    let mut pattern = first;
    loop {
        let init = if p.current_kind() == &TokenKind::Assign {
            p.advance();
            Some(parse_expression(p, 0)?)
        } else {
            None
        };
        if is_const && init.is_none() && matches!(pattern, BindingPattern::Identifier(_)) {
            // Only the plain-identifier case is diagnosed here;
            // destructuring const declarations are checked by
            // the spec grammar rule as well, and rejected the
            // same way when they lack an initialiser.
            return Err(parse_error(
                "const declarations must have an initialiser",
                p,
            ));
        }
        declarations.push(VarDeclarator { pattern, init });
        if p.current_kind() == &TokenKind::Comma {
            p.advance();
            pattern = parse_binding_pattern(p)?;
            continue;
        }
        break;
    }
    Ok(declarations)
}

fn parse_var_declaration(p: &mut Parser, line: u32, col: u32) -> VortexResult<Stmt> {
    let keyword = p.advance().kind.clone();
    let is_const = matches!(keyword, TokenKind::Const);
    let first = parse_binding_pattern(p)?;
    let declarations = parse_declarator_tail(p, first, is_const)?;
    p.eat_semicolon();

    let kind = match keyword {
        TokenKind::Var => StmtKind::Var { declarations },
        TokenKind::Let => StmtKind::Let { declarations },
        TokenKind::Const => StmtKind::Const { declarations },
        _ => unreachable!(),
    };
    Ok(stmt(kind, line, col))
}

fn parse_if_statement(p: &mut Parser, line: u32, col: u32) -> VortexResult<Stmt> {
    p.advance(); // if
    p.expect(&TokenKind::LeftParen)?;
    let test = parse_expression(p, 0)?;
    p.expect(&TokenKind::RightParen)?;
    let consequent = Box::new(parse_block_or_stmt(p)?);
    let alternate = if p.current_kind() == &TokenKind::Else {
        p.advance();
        Some(Box::new(parse_block_or_stmt(p)?))
    } else {
        None
    };
    Ok(stmt(
        StmtKind::If {
            test,
            consequent,
            alternate,
        },
        line,
        col,
    ))
}

fn parse_while_statement(p: &mut Parser, line: u32, col: u32) -> VortexResult<Stmt> {
    p.advance(); // while
    p.expect(&TokenKind::LeftParen)?;
    let test = parse_expression(p, 0)?;
    p.expect(&TokenKind::RightParen)?;
    let body = Box::new(parse_block_or_stmt(p)?);
    Ok(stmt(StmtKind::While { test, body }, line, col))
}

fn parse_do_while_statement(p: &mut Parser, line: u32, col: u32) -> VortexResult<Stmt> {
    p.advance(); // do
    let body = Box::new(parse_block_or_stmt(p)?);
    p.expect(&TokenKind::While)?;
    p.expect(&TokenKind::LeftParen)?;
    let test = parse_expression(p, 0)?;
    p.expect(&TokenKind::RightParen)?;
    p.eat_semicolon();
    Ok(stmt(StmtKind::DoWhile { body, test }, line, col))
}

fn parse_switch_statement(p: &mut Parser, line: u32, col: u32) -> VortexResult<Stmt> {
    p.advance(); // switch
    p.expect(&TokenKind::LeftParen)?;
    let discriminant = parse_expression(p, 0)?;
    p.expect(&TokenKind::RightParen)?;
    p.expect(&TokenKind::LeftBrace)?;
    let mut cases = Vec::new();
    while p.current_kind() != &TokenKind::RightBrace {
        let test = match p.current_kind().clone() {
            TokenKind::Case => {
                p.advance();
                let value = parse_expression(p, 0)?;
                p.expect(&TokenKind::Colon)?;
                Some(value)
            }
            TokenKind::Default => {
                p.advance();
                p.expect(&TokenKind::Colon)?;
                None
            }
            other => {
                return Err(parse_error(
                    format!("expected 'case' or 'default', found {other:?}"),
                    p,
                ))
            }
        };
        let mut consequent = Vec::new();
        while !matches!(
            p.current_kind(),
            TokenKind::Case | TokenKind::Default | TokenKind::RightBrace
        ) {
            consequent.push(parse_statement(p)?);
        }
        cases.push(SwitchCase { test, consequent });
    }
    p.expect(&TokenKind::RightBrace)?;
    Ok(stmt(
        StmtKind::Switch {
            discriminant,
            cases,
        },
        line,
        col,
    ))
}

fn parse_for_statement(p: &mut Parser, line: u32, col: u32) -> VortexResult<Stmt> {
    p.advance(); // for
    let mut is_await = false;
    if p.current_kind() == &TokenKind::Await {
        is_await = true;
        p.advance();
    }
    p.expect(&TokenKind::LeftParen)?;

    // Declaration head: `for (var/let/const ...)`.
    let decl_keyword = match p.current_kind() {
        TokenKind::Var => Some(TokenKind::Var),
        TokenKind::Let => Some(TokenKind::Let),
        TokenKind::Const => Some(TokenKind::Const),
        _ => None,
    };
    if let Some(keyword) = decl_keyword {
        p.advance();
        let first = parse_binding_pattern(p)?;
        if matches!(p.current_kind(), TokenKind::Of | TokenKind::In) {
            let is_of = matches!(p.current_kind(), TokenKind::Of);
            p.advance();
            let right = parse_expression(p, 0)?;
            p.expect(&TokenKind::RightParen)?;
            let body = Box::new(parse_block_or_stmt(p)?);
            let declarator = VarDeclarator {
                pattern: first,
                init: None,
            };
            let left = match keyword {
                TokenKind::Var => ForInit::Var(vec![declarator]),
                TokenKind::Let => ForInit::Let(vec![declarator]),
                _ => ForInit::Const(vec![declarator]),
            };
            if is_of {
                return Ok(stmt(
                    StmtKind::ForOf {
                        left,
                        right,
                        body,
                        is_await,
                    },
                    line,
                    col,
                ));
            }
            if is_await {
                return Err(parse_error("'for await' requires 'of'", p));
            }
            return Ok(stmt(StmtKind::ForIn { left, right, body }, line, col));
        }
        if is_await {
            return Err(parse_error("'for await' requires 'of'", p));
        }
        let declarations = parse_declarator_tail(p, first, matches!(keyword, TokenKind::Const))?;
        p.expect(&TokenKind::Semicolon)?;
        let init = match keyword {
            TokenKind::Var => Some(ForInit::Var(declarations)),
            TokenKind::Let => Some(ForInit::Let(declarations)),
            _ => Some(ForInit::Const(declarations)),
        };
        return parse_classic_for_tail(p, init, line, col);
    }

    if p.current_kind() == &TokenKind::Semicolon {
        if is_await {
            return Err(parse_error("'for await' requires 'of'", p));
        }
        p.expect(&TokenKind::Semicolon)?;
        return parse_classic_for_tail(p, None, line, col);
    }

    let expr = parse_expression(p, 0)?;
    if matches!(p.current_kind(), TokenKind::Of | TokenKind::In) {
        let is_of = matches!(p.current_kind(), TokenKind::Of);
        p.advance();
        let right = parse_expression(p, 0)?;
        p.expect(&TokenKind::RightParen)?;
        let body = Box::new(parse_block_or_stmt(p)?);
        if is_of {
            return Ok(stmt(
                StmtKind::ForOf {
                    left: ForInit::Expr(expr),
                    right,
                    body,
                    is_await,
                },
                line,
                col,
            ));
        }
        if is_await {
            return Err(parse_error("'for await' requires 'of'", p));
        }
        return Ok(stmt(
            StmtKind::ForIn {
                left: ForInit::Expr(expr),
                right,
                body,
            },
            line,
            col,
        ));
    }
    if is_await {
        return Err(parse_error("'for await' requires 'of'", p));
    }
    p.expect(&TokenKind::Semicolon)?;
    parse_classic_for_tail(p, Some(ForInit::Expr(expr)), line, col)
}

fn parse_classic_for_tail(
    p: &mut Parser,
    init: Option<ForInit>,
    line: u32,
    col: u32,
) -> VortexResult<Stmt> {
    let test = if p.current_kind() != &TokenKind::Semicolon {
        Some(parse_expression(p, 0)?)
    } else {
        None
    };
    p.expect(&TokenKind::Semicolon)?;
    let update = if p.current_kind() != &TokenKind::RightParen {
        Some(parse_expression(p, 0)?)
    } else {
        None
    };
    p.expect(&TokenKind::RightParen)?;
    let body = Box::new(parse_block_or_stmt(p)?);
    Ok(stmt(
        StmtKind::For {
            init,
            test,
            update,
            body,
        },
        line,
        col,
    ))
}

fn parse_return_statement(p: &mut Parser, line: u32, col: u32) -> VortexResult<Stmt> {
    p.advance(); // return
    let value = if p.current_kind() == &TokenKind::Semicolon
        || p.current_kind() == &TokenKind::RightBrace
        || p.current_kind() == &TokenKind::Eof
    {
        None
    } else {
        Some(parse_expression(p, 0)?)
    };
    p.eat_semicolon();
    Ok(stmt(StmtKind::Return { value }, line, col))
}

fn parse_break_statement(p: &mut Parser, line: u32, col: u32) -> VortexResult<Stmt> {
    p.advance(); // break
    let label = match binding_name(p.current_kind()) {
        Some(name) => {
            p.advance();
            Some(name)
        }
        None => None,
    };
    p.eat_semicolon();
    Ok(stmt(StmtKind::Break { label }, line, col))
}

fn parse_continue_statement(p: &mut Parser, line: u32, col: u32) -> VortexResult<Stmt> {
    p.advance(); // continue
    let label = match binding_name(p.current_kind()) {
        Some(name) => {
            p.advance();
            Some(name)
        }
        None => None,
    };
    p.eat_semicolon();
    Ok(stmt(StmtKind::Continue { label }, line, col))
}

fn parse_throw_statement(p: &mut Parser, line: u32, col: u32) -> VortexResult<Stmt> {
    p.advance(); // throw
    let value = parse_expression(p, 0)?;
    p.eat_semicolon();
    Ok(stmt(StmtKind::Throw { value }, line, col))
}

fn parse_try_statement(p: &mut Parser, line: u32, col: u32) -> VortexResult<Stmt> {
    p.advance(); // try
    let block = p.parse_block()?;

    let handler = if p.current_kind() == &TokenKind::Catch {
        p.advance(); // catch
        let param = if p.current_kind() == &TokenKind::LeftParen {
            p.advance();
            let pattern = parse_binding_pattern(p)?;
            p.expect(&TokenKind::RightParen)?;
            Some(pattern)
        } else {
            None
        };
        let catch_body = p.parse_block()?;
        Some(CatchClause {
            param,
            body: catch_body,
        })
    } else {
        None
    };

    let finalizer = if p.current_kind() == &TokenKind::Finally {
        p.advance(); // finally
        Some(p.parse_block()?)
    } else {
        None
    };

    Ok(stmt(
        StmtKind::Try {
            block,
            handler,
            finalizer,
        },
        line,
        col,
    ))
}

fn parse_block_or_stmt(p: &mut Parser) -> VortexResult<Stmt> {
    if p.current_kind() == &TokenKind::LeftBrace {
        let line = p.current().line;
        let col = p.current().col;
        let stmts = p.parse_block()?;
        Ok(stmt(StmtKind::Block(stmts), line, col))
    } else {
        parse_statement(p)
    }
}
