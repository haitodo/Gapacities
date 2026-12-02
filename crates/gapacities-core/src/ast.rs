//! Canonical Block & Inline AST (`gapacities-core`) — Single Source of Truth shared between
//! Windows (ProseMirror) and Android (Jetpack Compose).
//!
//! 100% Pure Safe Rust (`#![forbid(unsafe_code)]`).

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};

pub const MAX_INLINE_NODES_PER_BLOCK: usize = 4_096;
pub const MAX_MARKS_PER_NODE: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InlineMark {
    Bold,
    Italic,
    Underline,
    Strike,
    Highlight,
    Code,
    Link { attrs: LinkMarkAttrs },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkMarkAttrs {
    pub href: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MentionAttrs {
    pub object_id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagAttrs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag_id: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InlineNode {
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        marks: Vec<InlineMark>,
    },
    Mention {
        attrs: MentionAttrs,
    },
    Tag {
        attrs: TagAttrs,
    },
    HardBreak,
}

/// Strictly validate HTTP(S) / mailto link hrefs (blocks `javascript:`, `data:`, `vbscript:`, `file:`).
pub fn sanitize_link_href(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return None;
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:")
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn mark_order(m: &InlineMark) -> u8 {
    match m {
        InlineMark::Link { .. } => 0,
        InlineMark::Bold => 1,
        InlineMark::Italic => 2,
        InlineMark::Underline => 3,
        InlineMark::Strike => 4,
        InlineMark::Highlight => 5,
        InlineMark::Code => 6,
    }
}

fn wrap_mark_markdown(mark: &InlineMark, inner: &str) -> String {
    if inner.is_empty() {
        return String::new();
    }
    match mark {
        InlineMark::Bold => format!("**{inner}**"),
        InlineMark::Italic => format!("*{inner}*"),
        InlineMark::Underline => format!("<u>{inner}</u>"),
        InlineMark::Strike => format!("~~{inner}~~"),
        InlineMark::Highlight => format!("=={inner}=="),
        InlineMark::Code => {
            if inner.contains('`') {
                format!("`` {inner} ``")
            } else {
                format!("`{inner}`")
            }
        }
        InlineMark::Link { attrs } => {
            if attrs.href.is_empty() {
                inner.to_string()
            } else if inner == attrs.href {
                attrs.href.clone()
            } else {
                format!("[{inner}]({})", attrs.href)
            }
        }
    }
}

/// Validate and sanitize an untrusted `props.rich` JSON value into canonical `Vec<InlineNode>`.
pub fn validate_and_sanitize_rich_ast(raw: &Value) -> AppResult<Vec<InlineNode>> {
    let arr = raw
        .as_array()
        .ok_or_else(|| AppError::Validation("props.rich must be an array".into()))?;
    if arr.len() > MAX_INLINE_NODES_PER_BLOCK {
        return Err(AppError::Validation(
            "Inline AST exceeds node count limit".into(),
        ));
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let node: InlineNode = serde_json::from_value(item.clone())
            .map_err(|e| AppError::Validation(format!("Invalid inline AST node: {e}")))?;
        match node {
            InlineNode::Text { text, marks } => {
                if text.is_empty() {
                    continue;
                }
                if marks.len() > MAX_MARKS_PER_NODE {
                    return Err(AppError::Validation("Too many inline marks".into()));
                }
                let mut clean_marks = Vec::with_capacity(marks.len());
                for m in marks {
                    match m {
                        InlineMark::Link { attrs } => {
                            if let Some(safe) = sanitize_link_href(&attrs.href) {
                                let cand = InlineMark::Link {
                                    attrs: LinkMarkAttrs { href: safe },
                                };
                                if !clean_marks.contains(&cand) {
                                    clean_marks.push(cand);
                                }
                            }
                        }
                        other => {
                            if !clean_marks.contains(&other) {
                                clean_marks.push(other);
                            }
                        }
                    }
                }
                clean_marks.sort_by_key(mark_order);
                out.push(InlineNode::Text {
                    text,
                    marks: clean_marks,
                });
            }
            InlineNode::Mention { mut attrs } => {
                attrs.object_id = attrs.object_id.trim().to_string();
                attrs.label = attrs.label.trim().to_string();
                if !attrs.label.is_empty() {
                    out.push(InlineNode::Mention { attrs });
                }
            }
            InlineNode::Tag { mut attrs } => {
                attrs.name = attrs.name.trim().trim_start_matches('#').to_string();
                attrs.tag_id = attrs
                    .tag_id
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                if !attrs.name.is_empty() {
                    out.push(InlineNode::Tag { attrs });
                }
            }
            InlineNode::HardBreak => out.push(InlineNode::HardBreak),
        }
    }
    Ok(out)
}

/// Serialize canonical `InlineNode` slice into exact Gapacities Markdown (matching `serializer.ts` 1:1).
/// Emits `@[[objectId|label]]` for mentions and `#[[tagId|name]]` (or `#name` if `tag_id` is absent) for tags.
pub fn serialize_inline_ast_to_markdown(nodes: &[InlineNode]) -> String {
    serialize_inline_slice(nodes, &[])
}

fn serialize_inline_slice(nodes: &[InlineNode], active_outer: &[InlineMark]) -> String {
    if nodes.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let mut i = 0usize;
    while i < nodes.len() {
        match &nodes[i] {
            InlineNode::HardBreak => {
                out.push('\n');
                i += 1;
            }
            InlineNode::Mention { attrs } => {
                if attrs.object_id.is_empty() {
                    out.push('@');
                    out.push_str(&attrs.label);
                } else {
                    out.push_str(&format!("@[[{}|{}]]", attrs.object_id, attrs.label));
                }
                i += 1;
            }
            InlineNode::Tag { attrs } => {
                let clean = attrs.name.trim_start_matches('#');
                if !clean.is_empty() {
                    if let Some(ref tid) = attrs.tag_id {
                        out.push_str(&format!("#[[{tid}|{clean}]]"));
                    } else {
                        out.push('#');
                        out.push_str(clean);
                    }
                }
                i += 1;
            }
            InlineNode::Text { text, marks } => {
                let mut rem: Vec<&InlineMark> = marks
                    .iter()
                    .filter(|m| !active_outer.contains(m))
                    .collect();
                rem.sort_by_key(|m| mark_order(m));
                if rem.is_empty() {
                    out.push_str(text);
                    i += 1;
                    continue;
                }
                let pivot = rem[0].clone();
                let mut j = i + 1;
                while j < nodes.len() {
                    if let InlineNode::Text { marks: m2, .. } = &nodes[j]
                        && m2.contains(&pivot)
                    {
                        j += 1;
                    } else {
                        break;
                    }
                }
                let mut next_outer = active_outer.to_vec();
                next_outer.push(pivot.clone());
                let inner = serialize_inline_slice(&nodes[i..j], &next_outer);
                out.push_str(&wrap_mark_markdown(&pivot, &inner));
                i = j;
            }
        }
    }
    out
}

/// Build a literal plain-text `props.rich` JSON array (preserving `\n` as `hard_break` so `#` or `*`
/// inside verbatim Highlight quotes are never misinterpreted as Markdown/tags).
pub fn build_literal_text_rich_ast(raw_text: &str) -> Value {
    let normalized = raw_text.replace("\r\n", "\n").replace('\r', "\n");
    let mut nodes: Vec<Value> = Vec::new();
    let lines: Vec<&str> = normalized.split('\n').collect();
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            nodes.push(json!({ "type": "hard_break" }));
        }
        if !line.is_empty() {
            nodes.push(json!({ "type": "text", "text": *line }));
        }
    }
    Value::Array(nodes)
}

/// Extract `@[[objectId|label]]` target object IDs from canonical Markdown content.
pub fn extract_inline_mention_ids(content: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let bytes = content.as_bytes();
    let mut i = 0usize;
    while i + 4 < bytes.len() {
        if bytes[i] == b'@' && bytes.get(i + 1) == Some(&b'[') && bytes.get(i + 2) == Some(&b'[') {
            if let Some(end_rel) = content[i + 3..].find("]]") {
                let inner = &content[i + 3..i + 3 + end_rel];
                if let Some((oid, _label)) = inner.split_once('|') {
                    let clean = oid.trim();
                    if !clean.is_empty() && !ids.iter().any(|x| x == clean) {
                        ids.push(clean.to_string());
                    }
                }
                i += 3 + end_rel + 2;
                continue;
            }
        }
        i += 1;
    }
    ids
}

/// Extract stable `tag_id`s from `#[[tagId|label]]` tokens in Markdown content AND `props.rich` AST.
pub fn extract_inline_tag_ids(content: &str, props: &Value) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    // 1. Check `#[[tag_id|label]]` in content
    let bytes = content.as_bytes();
    let mut i = 0usize;
    while i + 4 < bytes.len() {
        if &bytes[i..i + 3] == b"#[" && bytes.get(i + 2) == Some(&b'[') {
            // unreachable branch guard; check `#[[` directly below
        }
        if bytes[i] == b'#' && bytes.get(i + 1) == Some(&b'[') && bytes.get(i + 2) == Some(&b'[') {
            if let Some(end_rel) = content[i + 3..].find("]]") {
                let inner = &content[i + 3..i + 3 + end_rel];
                if let Some((tid, _label)) = inner.split_once('|') {
                    let clean = tid.trim();
                    if !clean.is_empty() && !ids.iter().any(|x| x == clean) {
                        ids.push(clean.to_string());
                    }
                }
                i += 3 + end_rel + 2;
                continue;
            }
        }
        i += 1;
    }
    // 2. Check `props.rich` tag nodes
    if let Some(arr) = props.get("rich").and_then(|v| v.as_array()) {
        for item in arr {
            if item.get("type").and_then(|v| v.as_str()) == Some("tag")
                && let Some(tid) = item
                    .get("attrs")
                    .and_then(|a| a.get("tagId"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                && !ids.iter().any(|x| x == tid)
            {
                ids.push(tid.to_string());
            }
        }
    }
    ids
}

/// Strip `#[[tagId|label]]` and `@[[objId|label]]` into clean human-readable `#label` and `@label`
/// for plain-text export, excerpts, and FTS5 indexing.
pub fn expand_structured_chips_to_display(input: &str, tag_names: Option<&std::collections::HashMap<String, String>>) -> String {
    if input.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("[[") {
        if pos > 0 {
            let prefix_byte = rest.as_bytes()[pos - 1];
            if (prefix_byte == b'@' || prefix_byte == b'#')
                && let Some(end_rel) = rest[pos + 2..].find("]]")
            {
                out.push_str(&rest[..pos - 1]);
                let inner = &rest[pos + 2..pos + 2 + end_rel];
                if let Some((id_part, fallback_label)) = inner.split_once('|') {
                    if prefix_byte == b'#' {
                        out.push('#');
                        if let Some(map) = tag_names
                            && let Some(live_name) = map.get(id_part.trim())
                        {
                            out.push_str(live_name);
                        } else {
                            out.push_str(fallback_label);
                        }
                    } else {
                        out.push('@');
                        out.push_str(fallback_label);
                    }
                    rest = &rest[pos + 2 + end_rel + 2..];
                    continue;
                }
            }
        }
        out.push_str(&rest[..pos + 2]);
        rest = &rest[pos + 2..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_inline_ast_serializes_mentions_id_tags_and_nested_marks_identically() {
        let raw = json!([
            { "type": "text", "text": "Review ", "marks": [{ "type": "bold" }] },
            { "type": "text", "text": "spec", "marks": [{ "type": "bold" }, { "type": "italic" }] },
            { "type": "text", "text": " with " },
            { "type": "mention", "attrs": { "objectId": "obj-1", "label": "Alice" } },
            { "type": "text", "text": " " },
            { "type": "tag", "attrs": { "tagId": "tag-99", "name": "security" } },
            { "type": "text", "text": " ", "marks": [{ "type": "link", "attrs": { "href": "javascript:alert(1)" } }] }
        ]);
        let clean = validate_and_sanitize_rich_ast(&raw).unwrap();
        let md = serialize_inline_ast_to_markdown(&clean);
        assert_eq!(md, "**Review *spec*** with @[[obj-1|Alice]] #[[tag-99|security]] ");

        let tids = extract_inline_tag_ids(&md, &json!({ "rich": clean }));
        assert_eq!(tids, vec!["tag-99".to_string()]);

        let mut live_tags = std::collections::HashMap::new();
        live_tags.insert("tag-99".to_string(), "infosec".to_string());
        let rendered = expand_structured_chips_to_display(&md, Some(&live_tags));
        assert_eq!(rendered, "**Review *spec*** with @Alice #infosec ");
    }
}
