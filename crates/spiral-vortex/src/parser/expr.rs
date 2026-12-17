//! Expression parser — recursive descent with Pratt parsing for
//! operator precedence.

use super::pratt::infix_binding_power;
use super::Parser;
use crate::ast::expr::*;
use crate::ast::Span;
use crate::ast::Stmt;
use crate::error::{VortexError, VortexResult};
use crate::lexer::token::TokenKind;

/// Parse an expression with the given minimum binding power.
///
/// Uses Pratt parsing: each operator has a left binding power (lbp)
/// and the parser recurses with the operator's lbp as the minimum
/// for the right-hand side.
pub fn parse_expression(p: &mut Parser, min_bp: u32) -> VortexResult<Expr> {
    let _line = p.current().line;
    let _col = p.current().col;

    let mut left = parse_prefix(p)?;

    loop {
        let bp = infix_binding_power(p.current_kind());
        if bp == 0 || bp < min_bp {
            break;
        }
        left = parse_infix(p, left, bp)?;
    }

    Ok(left)
}

fn parse_error(message: impl Into<String>, p: &Parser) -> VortexError {
    VortexError::Parse {
        message: message.into(),
        line: p.current().line,
        col: p.current().col,
    }
}

/// The token at `offset` ahead of the current position, if any.
pub(crate) fn peek_kind(p: &Parser, offset: usize) -> Option<TokenKind> {
    p.tokens.get(p.pos + offset).map(|t| t.kind.clone())
}

/// Whether the next three tokens are `...`.
pub(crate) fn at_spread(p: &Parser) -> bool {
    matches!(peek_kind(p, 0), Some(TokenKind::Dot))
        && matches!(peek_kind(p, 1), Some(TokenKind::Dot))
        && matches!(peek_kind(p, 2), Some(TokenKind::Dot))
}

pub(crate) fn eat_spread(p: &mut Parser) {
    p.advance();
    p.advance();
    p.advance();
}

/// A token that can serve as a property name (including keywords
/// the lexer reserves but JS allows as property names).
pub(crate) fn token_name(kind: &TokenKind) -> Option<String> {
    let name = match kind {
        TokenKind::Identifier(name) => name.clone(),
        TokenKind::Get => "get".to_string(),
        TokenKind::Set => "set".to_string(),
        TokenKind::Static => "static".to_string(),
        TokenKind::Async => "async".to_string(),
        TokenKind::Await => "await".to_string(),
        TokenKind::Yield => "yield".to_string(),
        TokenKind::Class => "class".to_string(),
        TokenKind::Function => "function".to_string(),
        TokenKind::New => "new".to_string(),
        TokenKind::Delete => "delete".to_string(),
        TokenKind::Typeof => "typeof".to_string(),
        TokenKind::Void => "void".to_string(),
        TokenKind::In => "in".to_string(),
        TokenKind::Instanceof => "instanceof".to_string(),
        TokenKind::Default => "default".to_string(),
        TokenKind::Var => "var".to_string(),
        TokenKind::Let => "let".to_string(),
        TokenKind::Const => "const".to_string(),
        TokenKind::For => "for".to_string(),
        TokenKind::While => "while".to_string(),
        TokenKind::Do => "do".to_string(),
        TokenKind::Switch => "switch".to_string(),
        TokenKind::Case => "case".to_string(),
        TokenKind::Break => "break".to_string(),
        TokenKind::Continue => "continue".to_string(),
        TokenKind::Return => "return".to_string(),
        TokenKind::Throw => "throw".to_string(),
        TokenKind::Try => "try".to_string(),
        TokenKind::Catch => "catch".to_string(),
        TokenKind::Finally => "finally".to_string(),
        TokenKind::Import => "import".to_string(),
        TokenKind::Export => "export".to_string(),
        TokenKind::From => "from".to_string(),
        TokenKind::Of => "of".to_string(),
        TokenKind::Super => "super".to_string(),
        TokenKind::If => "if".to_string(),
        TokenKind::Else => "else".to_string(),
        TokenKind::True => "true".to_string(),
        TokenKind::False => "false".to_string(),
        TokenKind::Null => "null".to_string(),
        TokenKind::This => "this".to_string(),
        _ => return None,
    };
    Some(name)
}

/// A token that can serve as a binding name. This is the
/// identifier-name subset that is not a reserved word in binding
/// position (the lexer tokenises `get`/`set`/`async` etc. as
/// keywords, but they are ordinary identifiers in JS).
pub(crate) fn binding_name(kind: &TokenKind) -> Option<String> {
    match kind {
        TokenKind::Identifier(name) => Some(name.clone()),
        TokenKind::Get => Some("get".to_string()),
        TokenKind::Set => Some("set".to_string()),
        TokenKind::Async => Some("async".to_string()),
        TokenKind::Static => Some("static".to_string()),
        TokenKind::Await => Some("await".to_string()),
        TokenKind::Yield => Some("yield".to_string()),
        TokenKind::Of => Some("of".to_string()),
        TokenKind::From => Some("from".to_string()),
        _ => None,
    }
}

/// Parse a comma-separated parameter list in parentheses.
pub(crate) fn parse_params(p: &mut Parser) -> VortexResult<Vec<Param>> {
    p.expect(&TokenKind::LeftParen)?;
    let mut params = Vec::new();
    if p.current_kind() == &TokenKind::RightParen {
        p.advance();
        return Ok(params);
    }
    loop {
        if at_spread(p) {
            eat_spread(p);
            let pattern = parse_binding_pattern(p)?;
            params.push(Param {
                pattern: BindingPattern::Rest(Box::new(pattern)),
                default: None,
            });
            break;
        }
        let pattern = parse_binding_pattern(p)?;
        let default = if p.current_kind() == &TokenKind::Assign {
            p.advance();
            Some(parse_expression(p, 0)?)
        } else {
            None
        };
        params.push(Param { pattern, default });
        if p.current_kind() == &TokenKind::Comma {
            p.advance();
            if p.current_kind() == &TokenKind::RightParen {
                break;
            }
            continue;
        }
        break;
    }
    p.expect(&TokenKind::RightParen)?;
    Ok(params)
}

/// Parse a binding pattern (identifier, object or array
/// destructuring, with defaults and rest).
pub(crate) fn parse_binding_pattern(p: &mut Parser) -> VortexResult<BindingPattern> {
    match p.current_kind().clone() {
        TokenKind::LeftBrace => {
            p.advance();
            let mut properties = Vec::new();
            while p.current_kind() != &TokenKind::RightBrace {
                if at_spread(p) {
                    eat_spread(p);
                    let pattern = parse_binding_pattern(p)?;
                    properties.push(ObjectBindingProperty {
                        key: PropertyKey::Ident(String::new()),
                        pattern: BindingPattern::Rest(Box::new(pattern)),
                        default: None,
                    });
                    break;
                }
                let shorthand_ok = matches!(p.current_kind(), TokenKind::Identifier(_))
                    || binding_name(p.current_kind()).is_some();
                let key = parse_property_key(p)?;
                let pattern = if p.current_kind() == &TokenKind::Colon {
                    p.advance();
                    parse_binding_pattern(p)?
                } else {
                    if !shorthand_ok {
                        return Err(parse_error("expected ':' in object binding pattern", p));
                    }
                    match &key {
                        PropertyKey::Ident(name) => BindingPattern::Identifier(name.clone()),
                        _ => return Err(parse_error("expected ':' in object binding pattern", p)),
                    }
                };
                let default = if p.current_kind() == &TokenKind::Assign {
                    p.advance();
                    Some(parse_expression(p, 0)?)
                } else {
                    None
                };
                properties.push(ObjectBindingProperty {
                    key,
                    pattern,
                    default,
                });
                if p.current_kind() == &TokenKind::Comma {
                    p.advance();
                } else {
                    break;
                }
            }
            p.expect(&TokenKind::RightBrace)?;
            Ok(BindingPattern::Object(properties))
        }
        TokenKind::LeftBracket => {
            p.advance();
            let mut elements: Vec<Option<ArrayPatternElement>> = Vec::new();
            while p.current_kind() != &TokenKind::RightBracket {
                if at_spread(p) {
                    eat_spread(p);
                    let pattern = parse_binding_pattern(p)?;
                    elements.push(Some(ArrayPatternElement {
                        pattern: BindingPattern::Rest(Box::new(pattern)),
                        default: None,
                    }));
                    break;
                }
                if p.current_kind() == &TokenKind::Comma {
                    elements.push(None);
                    p.advance();
                    continue;
                }
                let pattern = parse_binding_pattern(p)?;
                let default = if p.current_kind() == &TokenKind::Assign {
                    p.advance();
                    Some(parse_expression(p, 0)?)
                } else {
                    None
                };
                elements.push(Some(ArrayPatternElement { pattern, default }));
                if p.current_kind() == &TokenKind::Comma {
                    p.advance();
                } else {
                    break;
                }
            }
            p.expect(&TokenKind::RightBracket)?;
            Ok(BindingPattern::Array(elements))
        }
        kind => match binding_name(&kind) {
            Some(name) => {
                p.advance();
                Ok(BindingPattern::Identifier(name))
            }
            None => Err(parse_error(
                format!("expected binding name, found {kind:?}"),
                p,
            )),
        },
    }
}

/// Parse a property key: identifier name, string, number, or
/// computed `[expression]`.
pub(crate) fn parse_property_key(p: &mut Parser) -> VortexResult<PropertyKey> {
    match p.current_kind().clone() {
        TokenKind::String(s) => {
            p.advance();
            Ok(PropertyKey::String(s))
        }
        TokenKind::Number(n) => {
            p.advance();
            Ok(PropertyKey::Number(n))
        }
        TokenKind::LeftBracket => {
            p.advance();
            let expr = parse_expression(p, 0)?;
            p.expect(&TokenKind::RightBracket)?;
            Ok(PropertyKey::Computed(Box::new(expr)))
        }
        kind => match token_name(&kind) {
            Some(name) => {
                p.advance();
                Ok(PropertyKey::Ident(name))
            }
            None => Err(parse_error(
                format!("expected property name, found {kind:?}"),
                p,
            )),
        },
    }
}

fn key_name(key: &PropertyKey) -> Option<String> {
    match key {
        PropertyKey::Ident(name) | PropertyKey::String(name) => Some(name.clone()),
        PropertyKey::Number(n) => Some(n.to_string()),
        PropertyKey::Computed(_) => None,
    }
}

/// Parse a `{ ... }` function body (consuming the braces).
pub(crate) fn parse_function_block(p: &mut Parser) -> VortexResult<Vec<Stmt>> {
    p.parse_block()
}

/// Parse call arguments in parentheses (with spread support).
pub(crate) fn parse_call_args(p: &mut Parser) -> VortexResult<Vec<Expr>> {
    let line = p.current().line;
    let col = p.current().col;
    p.expect(&TokenKind::LeftParen)?;
    let mut args = Vec::new();
    if p.current_kind() != &TokenKind::RightParen {
        loop {
            if at_spread(p) {
                eat_spread(p);
                let inner = parse_expression(p, 0)?;
                args.push(Expr {
                    kind: ExprKind::Spread(Box::new(inner)),
                    span: Span::new(0, 0, line, col),
                });
            } else {
                args.push(parse_expression(p, 0)?);
            }
            if p.current_kind() == &TokenKind::Comma {
                p.advance();
                if p.current_kind() == &TokenKind::RightParen {
                    break;
                }
            } else {
                break;
            }
        }
    }
    p.expect(&TokenKind::RightParen)?;
    Ok(args)
}

fn parse_arrow_body(p: &mut Parser) -> VortexResult<ArrowBody> {
    if p.current_kind() == &TokenKind::LeftBrace {
        Ok(ArrowBody::Block(p.parse_block()?))
    } else {
        Ok(ArrowBody::Expr(Box::new(parse_expression(p, 0)?)))
    }
}

fn make_arrow(params: Vec<Param>, body: ArrowBody, is_async: bool, line: u32, col: u32) -> Expr {
    Expr {
        kind: ExprKind::ArrowFunction {
            params,
            body,
            is_async,
        },
        span: Span::new(0, 0, line, col),
    }
}

/// Try to parse `(params) => body`; on any mismatch restore the
/// position and return `None` (the caller parses a parenthesised
/// expression instead).
fn try_paren_arrow(p: &mut Parser, is_async: bool, line: u32, col: u32) -> Option<Expr> {
    let saved = p.pos;
    let params = match parse_params(p) {
        Ok(params) => params,
        Err(_) => {
            p.pos = saved;
            return None;
        }
    };
    if p.current_kind() != &TokenKind::Arrow {
        p.pos = saved;
        return None;
    }
    p.advance();
    match parse_arrow_body(p) {
        Ok(body) => Some(make_arrow(params, body, is_async, line, col)),
        Err(_) => {
            p.pos = saved;
            None
        }
    }
}

fn parse_prefix(p: &mut Parser) -> VortexResult<Expr> {
    let line = p.current().line;
    let col = p.current().col;
    let span = Span::new(0, 0, line, col);

    match p.current_kind().clone() {
        TokenKind::Number(n) => {
            p.advance();
            Ok(Expr {
                kind: ExprKind::Number(n),
                span,
            })
        }
        TokenKind::String(s) => {
            p.advance();
            Ok(Expr {
                kind: ExprKind::String(s),
                span,
            })
        }
        TokenKind::Template(s) => {
            p.advance();
            Ok(Expr {
                kind: ExprKind::Template {
                    parts: vec![TemplatePart::Raw(s)],
                },
                span,
            })
        }
        TokenKind::True => {
            p.advance();
            Ok(Expr {
                kind: ExprKind::Bool(true),
                span,
            })
        }
        TokenKind::False => {
            p.advance();
            Ok(Expr {
                kind: ExprKind::Bool(false),
                span,
            })
        }
        TokenKind::Null => {
            p.advance();
            Ok(Expr {
                kind: ExprKind::Null,
                span,
            })
        }
        TokenKind::Undefined => {
            p.advance();
            Ok(Expr {
                kind: ExprKind::Undefined,
                span,
            })
        }
        TokenKind::This => {
            p.advance();
            Ok(Expr {
                kind: ExprKind::This,
                span,
            })
        }
        TokenKind::Function => {
            p.advance();
            if p.current_kind() == &TokenKind::Star {
                return Err(parse_error("generator functions are not supported", p));
            }
            let name = match binding_name(p.current_kind()) {
                Some(name) => {
                    p.advance();
                    Some(name)
                }
                None => None,
            };
            let params = parse_params(p)?;
            let body = parse_function_block(p)?;
            Ok(Expr {
                kind: ExprKind::Function {
                    name,
                    params,
                    body,
                    is_async: false,
                    is_generator: false,
                },
                span,
            })
        }
        TokenKind::Async => {
            // `async function`, `async (params) =>`, `x =>` after
            // async, or the identifier `async` itself.
            match peek_kind(p, 1) {
                Some(TokenKind::Function) => {
                    p.advance();
                    p.advance();
                    if p.current_kind() == &TokenKind::Star {
                        return Err(parse_error("generator functions are not supported", p));
                    }
                    let name = match binding_name(p.current_kind()) {
                        Some(name) => {
                            p.advance();
                            Some(name)
                        }
                        None => None,
                    };
                    let params = parse_params(p)?;
                    let body = parse_function_block(p)?;
                    Ok(Expr {
                        kind: ExprKind::Function {
                            name,
                            params,
                            body,
                            is_async: true,
                            is_generator: false,
                        },
                        span,
                    })
                }
                Some(TokenKind::LeftParen) => {
                    let saved = p.pos;
                    p.advance();
                    if let Some(arrow) = try_paren_arrow(p, true, line, col) {
                        Ok(arrow)
                    } else {
                        p.pos = saved;
                        p.advance();
                        Ok(Expr {
                            kind: ExprKind::Identifier("async".to_string()),
                            span,
                        })
                    }
                }
                Some(TokenKind::Identifier(_))
                    if matches!(peek_kind(p, 2), Some(TokenKind::Arrow)) =>
                {
                    p.advance();
                    let name_token = p.advance();
                    let name = match name_token.kind {
                        TokenKind::Identifier(n) => n,
                        _ => unreachable!(),
                    };
                    p.advance();
                    let body = parse_arrow_body(p)?;
                    Ok(make_arrow(
                        vec![Param {
                            pattern: BindingPattern::Identifier(name),
                            default: None,
                        }],
                        body,
                        true,
                        line,
                        col,
                    ))
                }
                _ => {
                    p.advance();
                    Ok(Expr {
                        kind: ExprKind::Identifier("async".to_string()),
                        span,
                    })
                }
            }
        }
        TokenKind::Class => {
            let parts = parse_class_parts(p, false)?;
            Ok(Expr {
                kind: ExprKind::Class {
                    name: parts.name,
                    super_class: parts.super_class,
                    methods: parts.methods,
                    fields: parts.fields,
                },
                span,
            })
        }
        TokenKind::New => {
            p.advance();
            if p.current_kind() == &TokenKind::Dot {
                return Err(parse_error("new.target is not supported", p));
            }
            let mut callee = parse_prefix(p)?;
            loop {
                match p.current_kind().clone() {
                    TokenKind::Dot => {
                        p.advance();
                        let name = match token_name(p.current_kind()) {
                            Some(name) => name,
                            None => return Err(parse_error("expected identifier after '.'", p)),
                        };
                        p.advance();
                        callee = Expr {
                            kind: ExprKind::Member(
                                MemberOp::Dot,
                                Box::new(callee),
                                Box::new(Expr {
                                    kind: ExprKind::Identifier(name),
                                    span,
                                }),
                            ),
                            span,
                        };
                    }
                    TokenKind::LeftBracket => {
                        p.advance();
                        let prop = parse_expression(p, 0)?;
                        p.expect(&TokenKind::RightBracket)?;
                        callee = Expr {
                            kind: ExprKind::Member(
                                MemberOp::Bracket,
                                Box::new(callee),
                                Box::new(prop),
                            ),
                            span,
                        };
                    }
                    _ => break,
                }
            }
            let args = if p.current_kind() == &TokenKind::LeftParen {
                parse_call_args(p)?
            } else {
                Vec::new()
            };
            Ok(Expr {
                kind: ExprKind::New {
                    callee: Box::new(callee),
                    args,
                },
                span,
            })
        }
        TokenKind::Await => {
            p.advance();
            let operand = parse_expression(p, 30)?;
            Ok(Expr {
                kind: ExprKind::Await(Box::new(operand)),
                span,
            })
        }
        TokenKind::Yield => Err(parse_error("yield expressions are not supported", p)),
        TokenKind::Super => {
            p.advance();
            match p.current_kind().clone() {
                TokenKind::LeftParen => {
                    let args = parse_call_args(p)?;
                    Ok(Expr {
                        kind: ExprKind::SuperCall(args),
                        span,
                    })
                }
                TokenKind::Dot => {
                    p.advance();
                    let name = match token_name(p.current_kind()) {
                        Some(name) => name,
                        None => return Err(parse_error("expected identifier after 'super.'", p)),
                    };
                    p.advance();
                    Ok(Expr {
                        kind: ExprKind::SuperMember(
                            MemberOp::Dot,
                            Box::new(Expr {
                                kind: ExprKind::Identifier(name),
                                span,
                            }),
                        ),
                        span,
                    })
                }
                TokenKind::LeftBracket => {
                    p.advance();
                    let prop = parse_expression(p, 0)?;
                    p.expect(&TokenKind::RightBracket)?;
                    Ok(Expr {
                        kind: ExprKind::SuperMember(MemberOp::Bracket, Box::new(prop)),
                        span,
                    })
                }
                _ => Err(parse_error("expected '.', '[' or '(' after 'super'", p)),
            }
        }
        TokenKind::Get | TokenKind::Set | TokenKind::Static | TokenKind::Of | TokenKind::From => {
            let name = binding_name(p.current_kind()).unwrap_or_default();
            if matches!(peek_kind(p, 1), Some(TokenKind::Arrow)) {
                p.advance();
                p.advance();
                let body = parse_arrow_body(p)?;
                Ok(make_arrow(
                    vec![Param {
                        pattern: BindingPattern::Identifier(name),
                        default: None,
                    }],
                    body,
                    false,
                    line,
                    col,
                ))
            } else {
                p.advance();
                Ok(Expr {
                    kind: ExprKind::Identifier(name),
                    span,
                })
            }
        }
        TokenKind::Identifier(name) => {
            if matches!(peek_kind(p, 1), Some(TokenKind::Arrow)) {
                p.advance();
                p.advance();
                let body = parse_arrow_body(p)?;
                Ok(make_arrow(
                    vec![Param {
                        pattern: BindingPattern::Identifier(name),
                        default: None,
                    }],
                    body,
                    false,
                    line,
                    col,
                ))
            } else {
                p.advance();
                Ok(Expr {
                    kind: ExprKind::Identifier(name),
                    span,
                })
            }
        }
        TokenKind::LeftParen => {
            if let Some(arrow) = try_paren_arrow(p, false, line, col) {
                return Ok(arrow);
            }
            p.advance();
            let expr = parse_expression(p, 0)?;
            p.expect(&TokenKind::RightParen)?;
            Ok(expr)
        }
        TokenKind::LeftBracket => parse_array_literal(p, line, col),
        TokenKind::LeftBrace => parse_object_literal(p, line, col),
        TokenKind::Minus => {
            p.advance();
            let operand = parse_expression(p, 30)?;
            Ok(Expr {
                kind: ExprKind::Unary(UnaryOp::Neg, Box::new(operand), PrefixOrPostfix::Prefix),
                span,
            })
        }
        TokenKind::Plus => {
            p.advance();
            let operand = parse_expression(p, 30)?;
            Ok(Expr {
                kind: ExprKind::Unary(UnaryOp::Pos, Box::new(operand), PrefixOrPostfix::Prefix),
                span,
            })
        }
        TokenKind::Bang => {
            p.advance();
            let operand = parse_expression(p, 30)?;
            Ok(Expr {
                kind: ExprKind::Unary(UnaryOp::Not, Box::new(operand), PrefixOrPostfix::Prefix),
                span,
            })
        }
        TokenKind::Typeof => {
            p.advance();
            let operand = parse_expression(p, 30)?;
            Ok(Expr {
                kind: ExprKind::Unary(UnaryOp::Typeof, Box::new(operand), PrefixOrPostfix::Prefix),
                span,
            })
        }
        TokenKind::Void => {
            p.advance();
            let operand = parse_expression(p, 30)?;
            Ok(Expr {
                kind: ExprKind::Unary(UnaryOp::Void, Box::new(operand), PrefixOrPostfix::Prefix),
                span,
            })
        }
        TokenKind::Tilde => {
            p.advance();
            let operand = parse_expression(p, 30)?;
            Ok(Expr {
                kind: ExprKind::Unary(UnaryOp::BitNot, Box::new(operand), PrefixOrPostfix::Prefix),
                span,
            })
        }
        TokenKind::Delete => {
            p.advance();
            let operand = parse_expression(p, 30)?;
            Ok(Expr {
                kind: ExprKind::Delete(Box::new(operand)),
                span,
            })
        }
        TokenKind::PlusPlus => {
            p.advance();
            let target = parse_expression(p, 30)?;
            Ok(Expr {
                kind: ExprKind::Update {
                    op: UpdateOp::Increment,
                    target: Box::new(target),
                    prefix: true,
                },
                span,
            })
        }
        TokenKind::MinusMinus => {
            p.advance();
            let target = parse_expression(p, 30)?;
            Ok(Expr {
                kind: ExprKind::Update {
                    op: UpdateOp::Decrement,
                    target: Box::new(target),
                    prefix: true,
                },
                span,
            })
        }
        other => Err(VortexError::Parse {
            message: format!("unexpected token in expression: {other:?}"),
            line,
            col,
        }),
    }
}

/// The parts of a class definition, shared by declarations and
/// expressions.
pub(crate) struct ClassParts {
    pub name: Option<String>,
    pub super_class: Option<Box<Expr>>,
    pub methods: Vec<ClassMethod>,
    pub fields: Vec<ClassField>,
}

/// Parse `class Name extends Super { elements }`. The current
/// token must be `class`.
pub(crate) fn parse_class_parts(p: &mut Parser, require_name: bool) -> VortexResult<ClassParts> {
    p.expect(&TokenKind::Class)?;
    let name = match binding_name(p.current_kind()) {
        Some(name) => {
            p.advance();
            Some(name)
        }
        None => {
            if require_name {
                return Err(parse_error("expected class name", p));
            }
            None
        }
    };
    let super_class = if p.current_kind() == &TokenKind::Extends {
        p.advance();
        Some(Box::new(parse_expression(p, 30)?))
    } else {
        None
    };
    p.expect(&TokenKind::LeftBrace)?;
    let mut methods = Vec::new();
    let mut fields = Vec::new();
    while p.current_kind() != &TokenKind::RightBrace {
        if p.current_kind() == &TokenKind::Semicolon {
            p.advance();
            continue;
        }
        if p.current_kind() == &TokenKind::Eof {
            return Err(parse_error("unterminated class body", p));
        }
        parse_class_element(p, &mut methods, &mut fields)?;
    }
    p.expect(&TokenKind::RightBrace)?;
    Ok(ClassParts {
        name,
        super_class,
        methods,
        fields,
    })
}

fn parse_class_element(
    p: &mut Parser,
    methods: &mut Vec<ClassMethod>,
    fields: &mut Vec<ClassField>,
) -> VortexResult<()> {
    let mut is_static = false;
    let mut is_async = false;
    let mut kind = ClassMethodKind::Method;
    loop {
        match p.current_kind().clone() {
            TokenKind::Static => {
                if matches!(peek_kind(p, 1), Some(TokenKind::LeftParen)) {
                    break;
                }
                is_static = true;
                p.advance();
            }
            TokenKind::Async => {
                if matches!(peek_kind(p, 1), Some(TokenKind::LeftParen)) {
                    break;
                }
                is_async = true;
                p.advance();
                if p.current_kind() == &TokenKind::Star {
                    return Err(parse_error("generator methods are not supported", p));
                }
            }
            TokenKind::Get => {
                if matches!(peek_kind(p, 1), Some(TokenKind::LeftParen)) {
                    break;
                }
                kind = ClassMethodKind::Get;
                p.advance();
            }
            TokenKind::Set => {
                if matches!(peek_kind(p, 1), Some(TokenKind::LeftParen)) {
                    break;
                }
                kind = ClassMethodKind::Set;
                p.advance();
            }
            _ => break,
        }
    }
    if p.current_kind() == &TokenKind::Star {
        return Err(parse_error("generator methods are not supported", p));
    }
    let key = parse_property_key(p)?;
    if p.current_kind() == &TokenKind::LeftParen {
        let params = parse_params(p)?;
        let body = parse_function_block(p)?;
        let effective_kind = if !is_static
            && matches!(kind, ClassMethodKind::Method)
            && matches!(&key, PropertyKey::Ident(name) if name == "constructor")
        {
            ClassMethodKind::Constructor
        } else {
            kind
        };
        methods.push(ClassMethod {
            key,
            params,
            body,
            kind: effective_kind,
            is_static,
            is_async,
            is_generator: false,
        });
        return Ok(());
    }
    if !matches!(kind, ClassMethodKind::Method) {
        return Err(parse_error(
            "accessor definitions require a parameter list",
            p,
        ));
    }
    let init = if p.current_kind() == &TokenKind::Assign {
        p.advance();
        Some(parse_expression(p, 0)?)
    } else {
        None
    };
    p.eat_semicolon();
    fields.push(ClassField {
        key,
        init,
        is_static,
    });
    Ok(())
}

fn parse_infix(p: &mut Parser, left: Expr, bp: u32) -> VortexResult<Expr> {
    let line = p.current().line;
    let col = p.current().col;
    let span = Span::new(0, 0, line, col);

    macro_rules! binary {
        ($op:expr) => {{
            p.advance();
            let right = parse_expression(p, bp)?;
            Ok(Expr {
                kind: ExprKind::Binary($op, Box::new(left), Box::new(right)),
                span,
            })
        }};
    }

    match p.current_kind().clone() {
        TokenKind::Plus => binary!(BinaryOp::Add),
        TokenKind::Minus => binary!(BinaryOp::Sub),
        TokenKind::Star => binary!(BinaryOp::Mul),
        TokenKind::Slash => binary!(BinaryOp::Div),
        TokenKind::Percent => binary!(BinaryOp::Mod),
        TokenKind::StarStar => binary!(BinaryOp::Pow),
        TokenKind::Lt => binary!(BinaryOp::Lt),
        TokenKind::LtEq => binary!(BinaryOp::LtEq),
        TokenKind::Gt => binary!(BinaryOp::Gt),
        TokenKind::GtEq => binary!(BinaryOp::GtEq),
        TokenKind::LtLt => binary!(BinaryOp::Shl),
        TokenKind::GtGt => binary!(BinaryOp::Shr),
        TokenKind::GtGtGt => binary!(BinaryOp::UShr),
        TokenKind::Amp => binary!(BinaryOp::BitAnd),
        TokenKind::Pipe => binary!(BinaryOp::BitOr),
        TokenKind::Caret => binary!(BinaryOp::BitXor),
        TokenKind::In => binary!(BinaryOp::In),
        TokenKind::Instanceof => binary!(BinaryOp::Instanceof),
        TokenKind::EqEq => binary!(BinaryOp::EqEq),
        TokenKind::EqEqEq => binary!(BinaryOp::EqEqEq),
        TokenKind::BangEq => binary!(BinaryOp::BangEq),
        TokenKind::BangEqEq => binary!(BinaryOp::BangEqEq),
        TokenKind::AmpAmp => {
            p.advance();
            let right = parse_expression(p, bp)?;
            Ok(Expr {
                kind: ExprKind::Logical(LogicalOp::And, Box::new(left), Box::new(right)),
                span,
            })
        }
        TokenKind::PipePipe => {
            p.advance();
            let right = parse_expression(p, bp)?;
            Ok(Expr {
                kind: ExprKind::Logical(LogicalOp::Or, Box::new(left), Box::new(right)),
                span,
            })
        }
        TokenKind::QuestionQuestion => {
            p.advance();
            let right = parse_expression(p, bp)?;
            Ok(Expr {
                kind: ExprKind::Logical(
                    LogicalOp::NullishCoalescing,
                    Box::new(left),
                    Box::new(right),
                ),
                span,
            })
        }
        TokenKind::Question => {
            p.advance();
            let consequent = parse_expression(p, 0)?;
            p.expect(&TokenKind::Colon)?;
            let alternate = parse_expression(p, bp)?;
            Ok(Expr {
                kind: ExprKind::Conditional {
                    test: Box::new(left),
                    consequent: Box::new(consequent),
                    alternate: Box::new(alternate),
                },
                span,
            })
        }
        TokenKind::PlusPlus => {
            p.advance();
            Ok(Expr {
                kind: ExprKind::Update {
                    op: UpdateOp::Increment,
                    target: Box::new(left),
                    prefix: false,
                },
                span,
            })
        }
        TokenKind::MinusMinus => {
            p.advance();
            Ok(Expr {
                kind: ExprKind::Update {
                    op: UpdateOp::Decrement,
                    target: Box::new(left),
                    prefix: false,
                },
                span,
            })
        }
        TokenKind::Dot => {
            p.advance();
            let name = match token_name(p.current_kind()) {
                Some(name) => name,
                None => return Err(parse_error("expected identifier after '.'", p)),
            };
            p.advance();
            Ok(Expr {
                kind: ExprKind::Member(
                    MemberOp::Dot,
                    Box::new(left),
                    Box::new(Expr {
                        kind: ExprKind::Identifier(name),
                        span,
                    }),
                ),
                span,
            })
        }
        TokenKind::LeftBracket => {
            p.advance();
            let prop = parse_expression(p, 0)?;
            p.expect(&TokenKind::RightBracket)?;
            Ok(Expr {
                kind: ExprKind::Member(MemberOp::Bracket, Box::new(left), Box::new(prop)),
                span,
            })
        }
        TokenKind::LeftParen => {
            let args = parse_call_args(p)?;
            Ok(Expr {
                kind: ExprKind::Call {
                    callee: Box::new(left),
                    args,
                },
                span,
            })
        }
        TokenKind::Assign => {
            p.advance();
            let right = parse_expression(p, bp)?;
            Ok(Expr {
                kind: ExprKind::Assign(AssignOp::Assign, Box::new(left), Box::new(right)),
                span,
            })
        }
        TokenKind::PlusAssign
        | TokenKind::MinusAssign
        | TokenKind::StarAssign
        | TokenKind::SlashAssign
        | TokenKind::PercentAssign
        | TokenKind::AmpAssign
        | TokenKind::PipeAssign
        | TokenKind::CaretAssign
        | TokenKind::LtLtAssign
        | TokenKind::GtGtAssign
        | TokenKind::GtGtGtAssign => {
            let op = match p.current_kind() {
                TokenKind::PlusAssign => AssignOp::AddAssign,
                TokenKind::MinusAssign => AssignOp::SubAssign,
                TokenKind::StarAssign => AssignOp::MulAssign,
                TokenKind::SlashAssign => AssignOp::DivAssign,
                TokenKind::PercentAssign => AssignOp::ModAssign,
                TokenKind::AmpAssign => AssignOp::AndAssign,
                TokenKind::PipeAssign => AssignOp::OrAssign,
                TokenKind::CaretAssign => AssignOp::XorAssign,
                TokenKind::LtLtAssign => AssignOp::ShlAssign,
                TokenKind::GtGtAssign => AssignOp::ShrAssign,
                _ => AssignOp::UShrAssign,
            };
            p.advance();
            let right = parse_expression(p, bp)?;
            Ok(Expr {
                kind: ExprKind::Assign(op, Box::new(left), Box::new(right)),
                span,
            })
        }
        other => Err(VortexError::Parse {
            message: format!("unexpected infix operator: {other:?}"),
            line,
            col,
        }),
    }
}

fn parse_array_literal(p: &mut Parser, line: u32, col: u32) -> VortexResult<Expr> {
    p.advance(); // [
    let mut elements = Vec::new();
    while p.current_kind() != &TokenKind::RightBracket {
        if at_spread(p) {
            eat_spread(p);
            let inner = parse_expression(p, 0)?;
            elements.push(Some(Expr {
                kind: ExprKind::Spread(Box::new(inner)),
                span: Span::new(0, 0, line, col),
            }));
        } else if p.current_kind() == &TokenKind::Comma {
            elements.push(None);
            p.advance();
            continue;
        } else {
            elements.push(Some(parse_expression(p, 0)?));
        }
        if p.current_kind() == &TokenKind::Comma {
            p.advance();
        } else {
            break;
        }
    }
    p.expect(&TokenKind::RightBracket)?;
    Ok(Expr {
        kind: ExprKind::Array(elements),
        span: Span::new(0, 0, line, col),
    })
}

fn parse_object_literal(p: &mut Parser, line: u32, col: u32) -> VortexResult<Expr> {
    p.advance(); // {
    let mut props = Vec::new();
    while p.current_kind() != &TokenKind::RightBrace {
        if at_spread(p) {
            eat_spread(p);
            let value = parse_expression(p, 0)?;
            props.push(Property {
                key: PropertyKey::Ident(String::new()),
                value,
                kind: PropertyKind::Spread,
            });
            if p.current_kind() == &TokenKind::Comma {
                p.advance();
            }
            continue;
        }
        // Accessor definitions: `get name() {}` / `set name(v) {}`.
        let accessor_kind = match p.current_kind() {
            TokenKind::Get => Some(PropertyKind::Get),
            TokenKind::Set => Some(PropertyKind::Set),
            _ => None,
        };
        if let Some(kind) = accessor_kind {
            let next_is_key = matches!(
                peek_kind(p, 1),
                Some(
                    TokenKind::Identifier(_)
                        | TokenKind::String(_)
                        | TokenKind::Number(_)
                        | TokenKind::LeftBracket
                )
            );
            if next_is_key && matches!(peek_kind(p, 2), Some(TokenKind::LeftParen)) {
                p.advance();
                let key = parse_property_key(p)?;
                let params = parse_params(p)?;
                let body = parse_function_block(p)?;
                let name_prefix = if matches!(kind, PropertyKind::Get) {
                    "get"
                } else {
                    "set"
                };
                let fn_name = key_name(&key).map(|name| format!("{name_prefix} {name}"));
                props.push(Property {
                    key,
                    value: Expr {
                        kind: ExprKind::Function {
                            name: fn_name,
                            params,
                            body,
                            is_async: false,
                            is_generator: false,
                        },
                        span: Span::new(0, 0, line, col),
                    },
                    kind,
                });
                if p.current_kind() == &TokenKind::Comma {
                    p.advance();
                }
                continue;
            }
        }
        let shorthand_ok = matches!(p.current_kind(), TokenKind::Identifier(_))
            || binding_name(p.current_kind()).is_some();
        let key = parse_property_key(p)?;
        if p.current_kind() == &TokenKind::LeftParen {
            let params = parse_params(p)?;
            let body = parse_function_block(p)?;
            props.push(Property {
                key: key.clone(),
                value: Expr {
                    kind: ExprKind::Function {
                        name: key_name(&key),
                        params,
                        body,
                        is_async: false,
                        is_generator: false,
                    },
                    span: Span::new(0, 0, line, col),
                },
                kind: PropertyKind::Method,
            });
        } else if p.current_kind() == &TokenKind::Colon {
            p.advance();
            let value = parse_expression(p, 0)?;
            props.push(Property {
                key,
                value,
                kind: PropertyKind::Init,
            });
        } else {
            // Shorthand property: `{ x }`. The name must be an
            // identifier, not a reserved word (`({this})` is a
            // SyntaxError).
            if !shorthand_ok {
                return Err(parse_error("expected ':' after property name", p));
            }
            let name = match &key {
                PropertyKey::Ident(name) => name.clone(),
                _ => return Err(parse_error("expected ':' after property name", p)),
            };
            if p.current_kind() == &TokenKind::Assign {
                return Err(parse_error(
                    "destructuring defaults are only valid in assignments",
                    p,
                ));
            }
            props.push(Property {
                key,
                value: Expr {
                    kind: ExprKind::Identifier(name),
                    span: Span::new(0, 0, line, col),
                },
                kind: PropertyKind::Init,
            });
        }
        if p.current_kind() == &TokenKind::Comma {
            p.advance();
        } else {
            break;
        }
    }
    p.expect(&TokenKind::RightBrace)?;
    Ok(Expr {
        kind: ExprKind::Object(props),
        span: Span::new(0, 0, line, col),
    })
}
