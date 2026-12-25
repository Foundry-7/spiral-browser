//! Iterative HTML fragment serialiser and parser for `innerHTML`.
//!
//! Avoids a crate dependency edge from `spiral-vortex` to `spiral-fmt`
//! (down-only dependency direction, AGENTS.md §6) while keeping tree
//! construction and serialisation strictly stack-safe (iterative stacks).

use spiral_dom::{Dom, Node, NodeId, NodeKind};

fn is_void_element(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn escape_text(input: &str, out: &mut String) {
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn escape_attr(input: &str, out: &mut String) {
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

/// Serialise `id`'s children to an HTML string, iteratively.
pub(crate) fn serialize_inner_html(dom: &Dom, id: NodeId) -> String {
    enum Step {
        Open(NodeId),
        Close(String),
    }
    let mut out = String::new();
    let mut stack: Vec<Step> = Vec::new();
    if let Some(children) = dom.get_children(id) {
        for child in children.into_iter().rev() {
            stack.push(Step::Open(child));
        }
    }
    while let Some(step) = stack.pop() {
        match step {
            Step::Close(tag) => {
                out.push_str("</");
                out.push_str(&tag);
                out.push('>');
            }
            Step::Open(node_id) => match dom.node_kind(node_id) {
                Some(NodeKind::Text) => {
                    if let Some(text) = dom.get_text(node_id) {
                        escape_text(&text.content, &mut out);
                    }
                }
                Some(NodeKind::Comment) => {
                    if let Some(Node::Comment(comment)) = dom.get_node(node_id) {
                        out.push_str("<!--");
                        out.push_str(&comment.content);
                        out.push_str("-->");
                    }
                }
                Some(NodeKind::Element) => {
                    let Some(tag) = dom.get_tag(node_id) else {
                        continue;
                    };
                    out.push('<');
                    out.push_str(tag);
                    if let Some(attrs) = dom.get_attributes(node_id) {
                        for (name, val) in attrs {
                            out.push(' ');
                            out.push_str(name);
                            out.push_str("=\"");
                            escape_attr(val, &mut out);
                            out.push('"');
                        }
                    }
                    out.push('>');
                    if !is_void_element(tag) {
                        stack.push(Step::Close(tag.to_string()));
                        if let Some(children) = dom.get_children(node_id) {
                            for child in children.into_iter().rev() {
                                stack.push(Step::Open(child));
                            }
                        }
                    }
                }
                _ => {}
            },
        }
    }
    out
}

fn decode_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(semi) = input[i..].find(';') {
                let entity = &input[i + 1..i + semi];
                let decoded = match entity {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some('\u{00A0}'),
                    _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                        u32::from_str_radix(&entity[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                    }
                    _ if entity.starts_with('#') => {
                        entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                    }
                    _ => None,
                };
                if let Some(ch) = decoded {
                    out.push(ch);
                    i += semi + 1;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_attributes(raw: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'/' {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        if i == name_start {
            i += 1;
            continue;
        }
        let name = raw[name_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let v_start = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                let val = decode_entities(&raw[v_start..i]);
                if i < bytes.len() {
                    i += 1;
                }
                val
            } else {
                let v_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                decode_entities(&raw[v_start..i])
            }
        } else {
            String::new()
        };
        attrs.push((name, value));
    }
    attrs
}

/// Replace `id`'s children by parsing `html` as an HTML fragment.
pub(crate) fn set_inner_html(dom: &mut Dom, id: NodeId, html: &str) -> Result<(), String> {
    dom.clear_children(id).map_err(|e| format!("{e:?}"))?;
    let mut stack: Vec<(NodeId, String)> = vec![(id, String::new())];
    let mut pos = 0usize;
    let len = html.len();
    while pos < len {
        let rest = &html[pos..];
        let Some(lt_rel) = rest.find('<') else {
            let text = decode_entities(rest);
            if !text.is_empty() {
                let tid = dom.create_text(&text);
                let parent = stack.last().map_or(id, |(pid, _)| *pid);
                dom.append_child(parent, tid)
                    .map_err(|e| format!("{e:?}"))?;
            }
            break;
        };
        if lt_rel > 0 {
            let text = decode_entities(&rest[..lt_rel]);
            if !text.is_empty() {
                let tid = dom.create_text(&text);
                let parent = stack.last().map_or(id, |(pid, _)| *pid);
                dom.append_child(parent, tid)
                    .map_err(|e| format!("{e:?}"))?;
            }
        }
        let after_lt = &rest[lt_rel + 1..];
        if let Some(comment_body) = after_lt.strip_prefix("!--") {
            let end = comment_body.find("-->").unwrap_or(comment_body.len());
            let cid = dom.create_comment(&comment_body[..end]);
            let parent = stack.last().map_or(id, |(pid, _)| *pid);
            dom.append_child(parent, cid)
                .map_err(|e| format!("{e:?}"))?;
            pos += lt_rel + 1 + 3 + end + if end < comment_body.len() { 3 } else { 0 };
            continue;
        }
        let Some(gt_rel) = after_lt.find('>') else {
            let text = decode_entities(&rest[lt_rel..]);
            let tid = dom.create_text(&text);
            let parent = stack.last().map_or(id, |(pid, _)| *pid);
            dom.append_child(parent, tid)
                .map_err(|e| format!("{e:?}"))?;
            break;
        };
        let tag_raw = after_lt[..gt_rel].trim();
        pos += lt_rel + 1 + gt_rel + 1;
        if let Some(closing) = tag_raw.strip_prefix('/') {
            let close_tag = closing.trim().to_ascii_lowercase();
            if let Some(idx) = stack
                .iter()
                .rposition(|(_, name)| !name.is_empty() && *name == close_tag)
            {
                stack.truncate(idx);
            }
            continue;
        }
        if tag_raw.starts_with('!') || tag_raw.starts_with('?') {
            continue;
        }
        let self_closing = tag_raw.ends_with('/');
        let tag_body = tag_raw.strip_suffix('/').unwrap_or(tag_raw).trim();
        let mut split = tag_body.splitn(2, |c: char| c.is_ascii_whitespace());
        let tag_name = split.next().unwrap_or("").to_ascii_lowercase();
        if tag_name.is_empty() {
            continue;
        }
        let attr_raw = split.next().unwrap_or("");
        let eid = dom.create_element(&tag_name);
        if tag_name == "script" {
            dom.mark_script_inert(eid);
        }
        for (name, val) in parse_attributes(attr_raw) {
            dom.set_attribute(eid, &name, &val)
                .map_err(|e| format!("{e:?}"))?;
        }
        let parent = stack.last().map_or(id, |(pid, _)| *pid);
        dom.append_child(parent, eid)
            .map_err(|e| format!("{e:?}"))?;
        if !self_closing && !is_void_element(&tag_name) {
            stack.push((eid, tag_name));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_inner_html_and_deep_nesting() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        set_inner_html(
            &mut dom,
            div,
            "<p class=\"a &amp; b\">Hello<br><b>World</b></p>",
        )
        .unwrap();
        assert_eq!(
            serialize_inner_html(&dom, div),
            "<p class=\"a &amp; b\">Hello<br><b>World</b></p>"
        );

        let deep: String = "<div>".repeat(1500) + "x" + &"</div>".repeat(1500);
        set_inner_html(&mut dom, div, &deep).unwrap();
        let out = serialize_inner_html(&dom, div);
        assert!(out.contains(">x<") && out.ends_with("</div>"));
        assert_eq!(out.matches("<div>").count(), 1500);
    }

    #[test]
    fn fragment_parsed_scripts_are_marked_inert() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        set_inner_html(&mut dom, div, "<script>x = 1;</script><b>OK</b>").unwrap();
        let scripts = dom.descendants_by_tag(div, "script");
        assert_eq!(scripts.len(), 1);
        assert!(dom.is_script_inert(scripts[0]));
        let cloned = dom.clone_node(scripts[0], true).unwrap();
        assert!(dom.is_script_inert(cloned));
    }
}
