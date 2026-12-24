//! Minimal CSS selector engine for `querySelector` / `querySelectorAll`.
//!
//! Supports selector lists (`,`), combinators (` `, `>`, `+`, `~`),
//! type/universal selectors (`div`, `*`), `#id`, `.class`, attribute
//! selectors (`[attr]`, `=`, `~=`, `|=`, `^=`, `$=`, `*=`, optional
//! `i`/`s` case flag), and structural/logical pseudo-classes
//! (`:first-child`, `:last-child`, `:only-child`, `:empty`, `:root`,
//! `:nth-child(...)`, `:not(...)`, `:is(...)`).

use spiral_dom::{Dom, NodeId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combinator {
    Descendant,
    Child,
    NextSibling,
    SubsequentSibling,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttrOp {
    Exists,
    Exact,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}

#[derive(Debug, Clone)]
struct AttrSelector {
    name: String,
    op: AttrOp,
    value: String,
    case_insensitive: bool,
}

#[derive(Debug, Clone)]
enum Pseudo {
    FirstChild,
    LastChild,
    OnlyChild,
    Empty,
    Root,
    NthChild(i64, i64),
    Not(Vec<ComplexSelector>),
    Is(Vec<ComplexSelector>),
}

#[derive(Debug, Clone, Default)]
struct CompoundSelector {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<AttrSelector>,
    pseudos: Vec<Pseudo>,
}

#[derive(Debug, Clone)]
struct ComplexSelector {
    /// Stored left-to-right; `combinator` before each compound
    /// (the first entry's combinator is ignored).
    parts: Vec<(Combinator, CompoundSelector)>,
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<u8> {
        let ch = self.peek()?;
        self.pos += 1;
        Some(ch)
    }

    fn parse_ident(&mut self) -> Result<String, String> {
        let start = self.pos;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b >= 0x80 {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err("expected identifier in selector".to_string());
        }
        Ok(std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|e| e.to_string())?
            .to_string())
    }

    fn parse_quoted(&mut self, quote: u8) -> Result<String, String> {
        let mut out = String::new();
        while let Some(b) = self.next() {
            if b == quote {
                return Ok(out);
            }
            if b == b'\\' {
                if let Some(esc) = self.next() {
                    out.push(esc as char);
                } else {
                    return Err("unterminated escape in selector".to_string());
                }
            } else {
                out.push(b as char);
            }
        }
        Err("unterminated string in selector".to_string())
    }

    fn parse_balanced_parens(&mut self) -> Result<String, String> {
        if self.next() != Some(b'(') {
            return Err("expected '('".to_string());
        }
        let start = self.pos;
        let mut depth = 1usize;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' || b == b'\'' {
                self.pos += 1;
                let _ = self.parse_quoted(b)?;
                continue;
            }
            if b == b'(' {
                depth += 1;
            } else if b == b')' {
                depth -= 1;
                if depth == 0 {
                    let inner = std::str::from_utf8(&self.bytes[start..self.pos])
                        .map_err(|e| e.to_string())?
                        .to_string();
                    self.pos += 1;
                    return Ok(inner);
                }
            }
            self.pos += 1;
        }
        Err("unterminated '(' in selector".to_string())
    }

    fn parse_attr(&mut self) -> Result<AttrSelector, String> {
        self.next(); // '['
        self.skip_ws();
        let name = self.parse_ident()?.to_ascii_lowercase();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.next();
            return Ok(AttrSelector {
                name,
                op: AttrOp::Exists,
                value: String::new(),
                case_insensitive: false,
            });
        }
        let op = match self.next() {
            Some(b'=') => AttrOp::Exact,
            Some(b'~') if self.next() == Some(b'=') => AttrOp::Includes,
            Some(b'|') if self.next() == Some(b'=') => AttrOp::DashMatch,
            Some(b'^') if self.next() == Some(b'=') => AttrOp::Prefix,
            Some(b'$') if self.next() == Some(b'=') => AttrOp::Suffix,
            Some(b'*') if self.next() == Some(b'=') => AttrOp::Substring,
            _ => return Err("invalid attribute selector operator".to_string()),
        };
        self.skip_ws();
        let value = match self.peek() {
            Some(q @ (b'"' | b'\'')) => {
                self.next();
                self.parse_quoted(q)?
            }
            _ => self.parse_ident()?,
        };
        self.skip_ws();
        let mut case_insensitive = false;
        if let Some(flag @ (b'i' | b'I' | b's' | b'S')) = self.peek() {
            self.next();
            case_insensitive = flag == b'i' || flag == b'I';
            self.skip_ws();
        }
        if self.next() != Some(b']') {
            return Err("expected ']' in attribute selector".to_string());
        }
        Ok(AttrSelector {
            name,
            op,
            value,
            case_insensitive,
        })
    }

    fn parse_pseudo(&mut self) -> Result<Pseudo, String> {
        self.next(); // ':'
        if self.peek() == Some(b':') {
            return Err("pseudo-elements are not supported in selector queries".to_string());
        }
        let name = self.parse_ident()?.to_ascii_lowercase();
        match name.as_str() {
            "first-child" => Ok(Pseudo::FirstChild),
            "last-child" => Ok(Pseudo::LastChild),
            "only-child" => Ok(Pseudo::OnlyChild),
            "empty" => Ok(Pseudo::Empty),
            "root" => Ok(Pseudo::Root),
            "nth-child" => {
                let inner = self.parse_balanced_parens()?;
                let (a, b) = parse_nth(&inner)?;
                Ok(Pseudo::NthChild(a, b))
            }
            "not" => {
                let inner = self.parse_balanced_parens()?;
                Ok(Pseudo::Not(parse_selector_list(&inner)?))
            }
            "is" => {
                let inner = self.parse_balanced_parens()?;
                Ok(Pseudo::Is(parse_selector_list(&inner)?))
            }
            _ => Err(format!("unsupported pseudo-class :{name}")),
        }
    }

    fn parse_compound(&mut self) -> Result<CompoundSelector, String> {
        let mut compound = CompoundSelector::default();
        let mut any = false;
        if self.peek() == Some(b'*') {
            self.next();
            compound.tag = Some("*".to_string());
            any = true;
        } else if let Some(b) = self.peek() {
            if b.is_ascii_alphabetic() || b == b'_' || b >= 0x80 {
                compound.tag = Some(self.parse_ident()?);
                any = true;
            }
        }
        loop {
            match self.peek() {
                Some(b'#') => {
                    self.next();
                    compound.id = Some(self.parse_ident()?);
                    any = true;
                }
                Some(b'.') => {
                    self.next();
                    compound.classes.push(self.parse_ident()?);
                    any = true;
                }
                Some(b'[') => {
                    compound.attrs.push(self.parse_attr()?);
                    any = true;
                }
                Some(b':') => {
                    compound.pseudos.push(self.parse_pseudo()?);
                    any = true;
                }
                _ => break,
            }
        }
        if !any {
            return Err("empty compound selector".to_string());
        }
        Ok(compound)
    }

    fn parse_complex(&mut self) -> Result<ComplexSelector, String> {
        self.skip_ws();
        let first = self.parse_compound()?;
        let mut parts = vec![(Combinator::Descendant, first)];
        loop {
            let had_ws = self.peek().is_some_and(|b| b.is_ascii_whitespace());
            self.skip_ws();
            let comb = match self.peek() {
                Some(b'>') => {
                    self.next();
                    self.skip_ws();
                    Combinator::Child
                }
                Some(b'+') => {
                    self.next();
                    self.skip_ws();
                    Combinator::NextSibling
                }
                Some(b'~') => {
                    self.next();
                    self.skip_ws();
                    Combinator::SubsequentSibling
                }
                None | Some(b',') => break,
                Some(_) if had_ws => Combinator::Descendant,
                Some(other) => {
                    return Err(format!(
                        "unexpected character '{}' in selector",
                        other as char
                    ));
                }
            };
            let next = self.parse_compound()?;
            parts.push((comb, next));
        }
        Ok(ComplexSelector { parts })
    }

    fn parse_list(&mut self) -> Result<Vec<ComplexSelector>, String> {
        let mut list = Vec::new();
        loop {
            list.push(self.parse_complex()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.next();
                }
                None => break,
                Some(other) => {
                    return Err(format!(
                        "unexpected character '{}' in selector",
                        other as char
                    ));
                }
            }
        }
        Ok(list)
    }
}

fn parse_nth(raw: &str) -> Result<(i64, i64), String> {
    let s = raw.trim().to_ascii_lowercase();
    if s == "odd" {
        return Ok((2, 1));
    }
    if s == "even" {
        return Ok((2, 0));
    }
    if let Ok(n) = s.parse::<i64>() {
        return Ok((0, n));
    }
    let Some(n_pos) = s.find('n') else {
        return Err(format!("invalid An+B expression: {raw}"));
    };
    let a_part = s[..n_pos].trim();
    let a = match a_part {
        "" | "+" => 1,
        "-" => -1,
        _ => a_part
            .parse::<i64>()
            .map_err(|_| format!("invalid An+B expression: {raw}"))?,
    };
    let b_part: String = s[n_pos + 1..]
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let b = if b_part.is_empty() {
        0
    } else {
        b_part
            .parse::<i64>()
            .map_err(|_| format!("invalid An+B expression: {raw}"))?
    };
    Ok((a, b))
}

fn parse_selector_list(input: &str) -> Result<Vec<ComplexSelector>, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("empty selector".to_string());
    }
    Parser::new(trimmed).parse_list()
}

fn attr_matches(dom: &Dom, id: NodeId, sel: &AttrSelector) -> bool {
    let Some(actual) = dom.get_attribute(id, &sel.name) else {
        return false;
    };
    if sel.op == AttrOp::Exists {
        return true;
    }
    let (a, v) = if sel.case_insensitive {
        (actual.to_ascii_lowercase(), sel.value.to_ascii_lowercase())
    } else {
        (actual.to_string(), sel.value.clone())
    };
    match sel.op {
        AttrOp::Exists => true,
        AttrOp::Exact => a == v,
        AttrOp::Includes => !v.is_empty() && a.split_ascii_whitespace().any(|tok| tok == v),
        AttrOp::DashMatch => a == v || a.starts_with(&format!("{v}-")),
        AttrOp::Prefix => !v.is_empty() && a.starts_with(&v),
        AttrOp::Suffix => !v.is_empty() && a.ends_with(&v),
        AttrOp::Substring => !v.is_empty() && a.contains(&v),
    }
}

fn element_siblings(dom: &Dom, id: NodeId) -> Option<(Vec<NodeId>, usize)> {
    let parent = dom.get_parent(id)?;
    let siblings: Vec<NodeId> = dom
        .get_children(parent)?
        .into_iter()
        .filter(|&c| dom.get_tag(c).is_some())
        .collect();
    let idx = siblings.iter().position(|&c| c == id)?;
    Some((siblings, idx))
}

fn matches_pseudo(dom: &Dom, id: NodeId, pseudo: &Pseudo) -> bool {
    match pseudo {
        Pseudo::FirstChild => element_siblings(dom, id).is_some_and(|(_, idx)| idx == 0),
        Pseudo::LastChild => {
            element_siblings(dom, id).is_some_and(|(sibs, idx)| idx + 1 == sibs.len())
        }
        Pseudo::OnlyChild => element_siblings(dom, id).is_some_and(|(sibs, _)| sibs.len() == 1),
        Pseudo::Empty => dom
            .get_children(id)
            .is_some_and(|children| children.is_empty()),
        Pseudo::Root => dom.get_parent(id) == Some(dom.root),
        Pseudo::NthChild(a, b) => {
            let Some((_, idx)) = element_siblings(dom, id) else {
                return false;
            };
            let pos = (idx + 1) as i64;
            if *a == 0 {
                pos == *b
            } else {
                let diff = pos - *b;
                diff % *a == 0 && diff / *a >= 0
            }
        }
        Pseudo::Not(list) => !list.iter().any(|sel| matches_complex(dom, id, sel)),
        Pseudo::Is(list) => list.iter().any(|sel| matches_complex(dom, id, sel)),
    }
}

fn matches_compound(dom: &Dom, id: NodeId, compound: &CompoundSelector) -> bool {
    let Some(tag) = dom.get_tag(id) else {
        return false;
    };
    if let Some(expected_tag) = &compound.tag {
        if expected_tag != "*" && !tag.eq_ignore_ascii_case(expected_tag) {
            return false;
        }
    }
    if let Some(expected_id) = &compound.id {
        if dom.reflected_id(id) != *expected_id {
            return false;
        }
    }
    if !compound.classes.is_empty() {
        let class_list = dom.class_token_list(id);
        for cls in &compound.classes {
            if !class_list.contains(dom, cls) {
                return false;
            }
        }
    }
    for attr in &compound.attrs {
        if !attr_matches(dom, id, attr) {
            return false;
        }
    }
    for pseudo in &compound.pseudos {
        if !matches_pseudo(dom, id, pseudo) {
            return false;
        }
    }
    true
}

fn matches_complex_at(
    dom: &Dom,
    id: NodeId,
    parts: &[(Combinator, CompoundSelector)],
    idx: usize,
) -> bool {
    if !matches_compound(dom, id, &parts[idx].1) {
        return false;
    }
    if idx == 0 {
        return true;
    }
    let comb = parts[idx].0;
    match comb {
        Combinator::Child => dom
            .get_parent(id)
            .is_some_and(|p| matches_complex_at(dom, p, parts, idx - 1)),
        Combinator::Descendant => {
            let mut cur = dom.get_parent(id);
            while let Some(p) = cur {
                if matches_complex_at(dom, p, parts, idx - 1) {
                    return true;
                }
                cur = dom.get_parent(p);
            }
            false
        }
        Combinator::NextSibling => element_siblings(dom, id)
            .and_then(|(sibs, pos)| pos.checked_sub(1).map(|prev| sibs[prev]))
            .is_some_and(|prev| matches_complex_at(dom, prev, parts, idx - 1)),
        Combinator::SubsequentSibling => element_siblings(dom, id).is_some_and(|(sibs, pos)| {
            sibs[..pos]
                .iter()
                .rev()
                .any(|&prev| matches_complex_at(dom, prev, parts, idx - 1))
        }),
    }
}

fn matches_complex(dom: &Dom, id: NodeId, sel: &ComplexSelector) -> bool {
    if sel.parts.is_empty() {
        return false;
    }
    matches_complex_at(dom, id, &sel.parts, sel.parts.len() - 1)
}

/// First element descendant of `root` matching `selectors`.
pub(crate) fn query_selector(
    dom: &Dom,
    root: NodeId,
    selectors: &str,
) -> Result<Option<NodeId>, String> {
    let list = parse_selector_list(selectors)?;
    for (id, _) in dom.descendants(root) {
        if id == root {
            continue;
        }
        if dom.get_tag(id).is_some() && list.iter().any(|s| matches_complex(dom, id, s)) {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

/// All element descendants of `root` matching `selectors`, in document order.
pub(crate) fn query_selector_all(
    dom: &Dom,
    root: NodeId,
    selectors: &str,
) -> Result<Vec<NodeId>, String> {
    let list = parse_selector_list(selectors)?;
    let mut out = Vec::new();
    for (id, _) in dom.descendants(root) {
        if id == root {
            continue;
        }
        if dom.get_tag(id).is_some() && list.iter().any(|s| matches_complex(dom, id, s)) {
            out.push(id);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_dom() -> (Dom, NodeId, NodeId, NodeId, NodeId) {
        let mut dom = Dom::new();
        let html = dom.create_element("html");
        let body = dom.create_element("body");
        let ul = dom.create_element("ul");
        dom.set_attribute(ul, "id", "list").unwrap();
        let li1 = dom.create_element("li");
        dom.set_attribute(li1, "class", "item first").unwrap();
        dom.set_attribute(li1, "data-role", "nav").unwrap();
        let li2 = dom.create_element("li");
        dom.set_attribute(li2, "class", "item").unwrap();
        dom.set_attribute(li2, "data-role", "secondary").unwrap();
        dom.append_child(dom.root, html).unwrap();
        dom.append_child(html, body).unwrap();
        dom.append_child(body, ul).unwrap();
        dom.append_child(ul, li1).unwrap();
        dom.append_child(ul, li2).unwrap();
        (dom, body, ul, li1, li2)
    }

    #[test]
    fn selector_matches_combinators_attributes_and_pseudos() {
        let (dom, body, ul, li1, li2) = sample_dom();
        assert_eq!(
            query_selector(&dom, dom.root, "body > ul#list > li.first").unwrap(),
            Some(li1)
        );
        assert_eq!(
            query_selector(&dom, dom.root, "li.first + li").unwrap(),
            Some(li2)
        );
        assert_eq!(
            query_selector(&dom, dom.root, "[data-role^=\"sec\"]").unwrap(),
            Some(li2)
        );
        assert_eq!(
            query_selector_all(&dom, body, "li:not(.first), ul").unwrap(),
            vec![ul, li2]
        );
        assert_eq!(
            query_selector(&dom, dom.root, "li:nth-child(2)").unwrap(),
            Some(li2)
        );
        assert!(query_selector(&dom, dom.root, "div > ").is_err());
    }
}
