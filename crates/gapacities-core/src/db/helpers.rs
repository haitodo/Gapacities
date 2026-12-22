use std::collections::HashSet;

use chrono::{DateTime, Datelike, Local, NaiveDate, Utc};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::models::*;
use crate::security;
use crate::sync_primitives;

pub(super) struct PreparedBlock {
    pub(super) id: String,
    pub(super) position: i64,
    pub(super) sort_key: String,
    pub(super) block_type: String,
    pub(super) plain_content: String,
    pub(super) plain_props: String,
}

pub(super) type ExtractedLink = (String, Option<String>, String, String);

pub(super) struct PreparedBlocks {
    pub(super) blocks: Vec<PreparedBlock>,
    pub(super) extracted_links: Vec<ExtractedLink>,
    pub(super) word_count: i64,
    pub(super) excerpt: String,
    pub(super) fts_body: String,
}

/// Visible text shared by normal saves, index rebuilds and unlocked searches.
/// Media contributes only its user-written caption, never the file or its preview.
pub(super) struct BlockText {
    content: String,
    details: String,
    caption: String,
}

impl BlockText {
    pub(super) fn new(block_type: &str, content: &str, props: &Value) -> Self {
        let field = |name: &str| {
            props
                .get(name)
                .and_then(Value::as_str)
                .map(strip_inline_markdown)
                .unwrap_or_default()
        };
        let (content, details) = match block_type {
            "image" | "attachment" => (String::new(), String::new()),
            "table" => (extract_table_plain_text(props, content), field("details")),
            _ => (strip_inline_markdown(content), field("details")),
        };
        Self {
            content,
            details,
            caption: field("caption"),
        }
    }

    pub(super) fn search_fields(&self) -> impl Iterator<Item = &str> {
        [self.content.as_str(), &self.details, &self.caption]
            .into_iter()
            .filter(|text| !text.trim().is_empty())
    }

    pub(super) fn append_to_index(&self, body: &mut String) {
        for (i, field) in self.search_fields().enumerate() {
            if !body.is_empty() {
                body.push(if i == 0 { '\n' } else { ' ' });
            }
            body.push_str(field);
        }
    }
}

#[derive(Default)]
pub(super) struct ObjectText {
    pub(super) fts_body: String,
    pub(super) word_count: i64,
    preview: Snippet,
}

impl ObjectText {
    pub(super) fn push(&mut self, block: &BlockText) {
        block.append_to_index(&mut self.fts_body);
        // Captions are searchable but do not contribute to the excerpt or word count.
        for field in [&block.content, &block.details] {
            self.word_count += count_words_bilingual(field);
            self.preview.push(field, 220);
        }
    }

    pub(super) fn excerpt(&self, confidential: bool) -> String {
        if confidential {
            "[Encrypted — AES-256-GCM]".into()
        } else {
            self.preview.text.clone()
        }
    }
}

/// The same visible text and link snippets must be derived for a local edit and a remote merge.
pub(super) struct BlockIndex<'a> {
    object_id: &'a str,
    confidential: bool,
    dek: Option<&'a [u8; 32]>,
    pub(super) text: ObjectText,
    pub(super) links: Vec<ExtractedLink>,
}

impl<'a> BlockIndex<'a> {
    pub(super) fn new(object_id: &'a str, confidential: bool, dek: Option<&'a [u8; 32]>) -> Self {
        Self {
            object_id,
            confidential,
            dek,
            text: ObjectText::default(),
            links: Vec::new(),
        }
    }

    fn link(&mut self, target: &str, block_id: &str, kind: &str, label: &str) -> AppResult<()> {
        if target.is_empty() || target == self.object_id {
            return Ok(());
        }
        let snippet = encrypt_field_if_conf(
            self.confidential,
            self.dek,
            self.object_id,
            "link_snippet",
            &truncate_snippet(label, 160),
        )?;
        self.links
            .push((target.into(), Some(block_id.into()), kind.into(), snippet));
        Ok(())
    }

    pub(super) fn push(
        &mut self,
        block_id: &str,
        kind: &str,
        content: &str,
        props: &Value,
    ) -> AppResult<()> {
        let block = BlockText::new(kind, content, props);
        self.text.push(&block);
        if !matches!(kind, "image" | "attachment") {
            for target in extract_mention_ids(content) {
                self.link(&target, block_id, "mention", &block.content)?;
            }
        }
        if matches!(kind, "object_ref" | "image" | "attachment")
            && let Some(target) = props.get("refObjectId").and_then(Value::as_str)
        {
            let label = match kind {
                "object_ref" => "Embedded object card",
                _ if !block.caption.trim().is_empty() => &block.caption,
                "image" => "Embedded image",
                _ => "Embedded file",
            };
            self.link(target, block_id, "embed", label)?;
        }
        Ok(())
    }
}

pub(super) fn prepare_blocks_payload(
    object_id: &str,
    is_confidential: bool,
    dek: Option<&[u8; 32]>,
    blocks: Vec<BlockInput>,
) -> AppResult<PreparedBlocks> {
    if blocks.len() > 5000 {
        return Err(AppError::Validation(
            "Object exceeds maximum block limit (5000)".into(),
        ));
    }

    let mut index = BlockIndex::new(object_id, is_confidential, dek);
    let mut prepared: Vec<PreparedBlock> = Vec::with_capacity(blocks.len());

    // Resolve fractional `sort_key`s preserving valid monotonic caller keys and generating gap keys only where needed!
    let raw_keys: Vec<Option<String>> = blocks
        .iter()
        .map(|b| {
            b.sort_key
                .as_deref()
                .filter(|k| sync_primitives::is_valid_sort_key(k))
                .map(String::from)
        })
        .collect();
    let mut resolved_sort_keys: Vec<String> = Vec::with_capacity(blocks.len());
    let mut i = 0usize;
    while i < blocks.len() {
        let prev_key = resolved_sort_keys.last().map(String::as_str);
        if let Some(ref k) = raw_keys[i]
            && prev_key.map(|pk| pk < k.as_str()).unwrap_or(true)
        {
            resolved_sort_keys.push(k.clone());
            i += 1;
            continue;
        }
        // Find next valid anchor strictly greater than `prev_key`
        let mut j = i + 1;
        let mut next_anchor: Option<&str> = None;
        while j < blocks.len() {
            if let Some(ref cand) = raw_keys[j]
                && prev_key.map(|pk| pk < cand.as_str()).unwrap_or(true)
            {
                next_anchor = Some(cand.as_str());
                break;
            }
            j += 1;
        }
        let run_len = j - i;
        let generated = sync_primitives::generate_n_keys_between(prev_key, next_anchor, run_len)?;
        resolved_sort_keys.extend(generated);
        i = j;
    }

    for (idx, (b, sort_key)) in blocks
        .into_iter()
        .zip(resolved_sort_keys)
        .enumerate()
    {
        let btype = security::validate_block_type(&b.block_type)?;
        security::validate_text_len(&b.content, 50_000, "block content")?;
        let bid = b.id.filter(|s| !s.trim().is_empty()).unwrap_or_else(new_id);
        let props_plain = serde_json::to_string(&b.props)?;

        let is_media_block = matches!(btype, "image" | "attachment");
        index.push(&bid, btype, &b.content, &b.props)?;
        prepared.push(PreparedBlock {
            id: bid,
            position: idx as i64,
            sort_key,
            block_type: btype.to_string(),
            plain_content: if is_media_block {
                String::new()
            } else {
                b.content
            },
            plain_props: props_plain,
        });
    }

    Ok(PreparedBlocks {
        blocks: prepared,
        extracted_links: index.links,
        word_count: index.text.word_count,
        excerpt: index.text.excerpt(is_confidential),
        fts_body: index.text.fts_body,
    })
}

pub(super) fn extract_property_links(
    object_id: &str,
    is_confidential: bool,
    dek: Option<&[u8; 32]>,
    props_val: &Value,
    context_preview: &str,
) -> AppResult<Vec<ExtractedLink>> {
    let mut out = Vec::new();
    let snippet_plain = truncate_snippet(context_preview.trim(), 180);

    // 1. Structured source link (`sourceObjectId` -> e.g. Highlight / clipped File -> source Weblink)
    if let Some(src_target) = props_val
        .get("sourceObjectId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != object_id)
    {
        let stored_snip = encrypt_field_if_conf(
            is_confidential,
            dek,
            object_id,
            "link_snippet",
            &snippet_plain,
        )?;
        out.push((
            src_target.to_string(),
            None,
            "source".to_string(),
            stored_snip,
        ));
    }

    // 2. Explicit related object links (`relatedObjectIds` -> e.g. Link to Project / Daily Note)
    if let Some(arr) = props_val.get("relatedObjectIds").and_then(|v| v.as_array()) {
        let mut seen = HashSet::new();
        for item in arr {
            if let Some(rel_target) = item
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != object_id)
                && seen.insert(rel_target)
            {
                let stored_snip = encrypt_field_if_conf(
                    is_confidential,
                    dek,
                    object_id,
                    "link_snippet",
                    &snippet_plain,
                )?;
                out.push((
                    rel_target.to_string(),
                    None,
                    "related".to_string(),
                    stored_snip,
                ));
            }
        }
    }

    Ok(out)
}

pub(super) fn sync_object_links_conn(
    conn: &Connection,
    space_id: &str,
    object_id: &str,
    extracted_links: Vec<ExtractedLink>,
    now: &str,
) -> AppResult<()> {
    conn.prepare_cached("DELETE FROM object_links WHERE source_object_id = ?1")?
        .execute(params![object_id])?;
    insert_object_links_conn(conn, space_id, object_id, &extracted_links, now)?;
    Ok(())
}

/// Verify a link's target and insert it in a single statement. Imports use the same
/// constraints when resolving references to objects created later in the archive.
pub(crate) fn insert_object_links_conn(
    conn: &Connection,
    space_id: &str,
    object_id: &str,
    links: &[ExtractedLink],
    now: &str,
) -> AppResult<usize> {
    if links.is_empty() {
        return Ok(0);
    }
    let mut insert = conn.prepare_cached(
        "INSERT INTO object_links (id, space_id, source_object_id, target_object_id,
                                   source_block_id, link_kind, context_snippet, created_at)
         SELECT ?1, ?2, ?3, id, ?5, ?6, ?7, ?8 FROM objects
         WHERE id = ?4 AND space_id = ?2 AND deleted_at IS NULL",
    )?;
    let mut seen = HashSet::with_capacity(links.len());
    let mut count = 0;
    for (target, block, kind, snippet) in links {
        if target != object_id && seen.insert((target, block, kind)) {
            count += insert.execute(params![
                new_id(),
                space_id,
                object_id,
                target,
                block,
                kind,
                snippet,
                now
            ])?;
        }
    }
    Ok(count)
}
pub(super) fn map_object_type_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ObjectType> {
    let schema_str: String = row.get(11)?;
    let schema: Vec<PropertyDefinition> = serde_json::from_str(&schema_str).unwrap_or_default();
    let ui_cfg_str: String = row.get(12)?;
    let ui_config: Value = serde_json::from_str(&ui_cfg_str).unwrap_or_else(|_| json!({}));
    Ok(ObjectType {
        id: row.get(0)?,
        space_id: row.get(1)?,
        slug: row.get(2)?,
        name: row.get(3)?,
        plural_name: row.get(4)?,
        description: row.get(5)?,
        icon: row.get(6)?,
        color: row.get(7)?,
        layout: row.get(8)?,
        is_builtin: row.get::<_, i64>(9)? != 0,
        sort_order: row.get(10)?,
        properties_schema: schema,
        ui_config,
        default_template_id: row.get(13)?,
        object_count: row.get(14)?,
        created_at: row.get(15)?,
    })
}

pub(super) fn map_saved_query_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SavedQuery> {
    let fstr: String = r.get(6)?;
    Ok(SavedQuery {
        id: r.get(0)?,
        space_id: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        icon: r.get(4)?,
        view_mode: r.get(5)?,
        filter_json: serde_json::from_str(&fstr).unwrap_or_else(|_| json!({})),
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

pub(super) fn load_blocks_conn(
    conn: &Connection,
    object_id: &str,
    dek: Option<&[u8; 32]>,
) -> AppResult<Vec<Block>> {
    let is_confidential: bool = conn
        .prepare_cached("SELECT is_confidential FROM objects WHERE id = ?1")?
        .query_row(params![object_id], |r| Ok(r.get::<_, i64>(0)? != 0))?;

    let mut stmt = conn.prepare_cached(
        "SELECT id, object_id, position, sort_key, block_type, content, props_json, created_at, updated_at
         FROM blocks WHERE object_id = ?1 ORDER BY sort_key ASC, position ASC",
    )?;
    let rows = stmt.query_map(params![object_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, String>(7)?,
            row.get::<_, String>(8)?,
        ))
    })?;

    let mut out = Vec::new();
    for r in rows {
        let (
            id,
            oid,
            position,
            sort_key,
            block_type,
            raw_content,
            raw_props,
            created_at,
            updated_at,
        ) = r?;
        let content = if is_confidential {
            decrypt_field_if_encrypted(dek, object_id, "block_content", &raw_content)?
        } else {
            raw_content
        };
        let props_str = if is_confidential {
            decrypt_field_if_encrypted(dek, object_id, "block_props", &raw_props)?
        } else {
            raw_props
        };
        let props: Value = serde_json::from_str(&props_str).unwrap_or_else(|_| json!({}));
        out.push(Block {
            id,
            object_id: oid,
            position,
            sort_key,
            block_type,
            content,
            props,
            created_at,
            updated_at,
        });
    }
    Ok(out)
}


pub(super) struct RawObjectSummary {
    pub(super) id: String,
    pub(super) space_id: String,
    pub(super) type_id: String,
    pub(super) type_slug: String,
    pub(super) type_name: String,
    pub(super) type_icon: String,
    pub(super) type_color: String,
    pub(super) title: String,
    pub(super) subtitle: String,
    pub(super) icon: Option<String>,
    pub(super) cover_color: Option<String>,
    pub(super) cover_media_id: Option<String>,
    pub(super) wide_mode: bool,
    pub(super) daily_date: Option<String>,
    pub(super) raw_properties: String,
    pub(super) excerpt: String,
    pub(super) pinned: bool,
    pub(super) is_confidential: bool,
    pub(super) deleted_at: Option<String>,
    pub(super) word_count: i64,
    pub(super) backlink_count: i64,
    pub(super) revision: i64,
    pub(super) created_day: String,
    pub(super) created_at: String,
    pub(super) updated_at: String,
}

pub(super) fn map_raw_object_summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawObjectSummary> {
    Ok(RawObjectSummary {
        id: row.get(0)?,
        space_id: row.get(1)?,
        type_id: row.get(2)?,
        type_slug: row.get(3)?,
        type_name: row.get(4)?,
        type_icon: row.get(5)?,
        type_color: row.get(6)?,
        title: row.get(7)?,
        subtitle: row.get(8)?,
        icon: row.get(9)?,
        cover_color: row.get(10)?,
        cover_media_id: row.get(11)?,
        wide_mode: row.get::<_, i64>(12)? != 0,
        daily_date: row.get(13)?,
        raw_properties: row.get(14)?,
        excerpt: row.get(15)?,
        pinned: row.get::<_, i64>(16)? != 0,
        is_confidential: row.get::<_, i64>(17)? != 0,
        deleted_at: row.get(18)?,
        word_count: row.get(19)?,
        backlink_count: row.get(20)?,
        revision: row.get(21)?,
        created_day: row.get(22)?,
        created_at: row.get(23)?,
        updated_at: row.get(24)?,
    })
}

pub(super) fn finalize_object_summary(
    raw: RawObjectSummary,
    dek: Option<&[u8; 32]>,
) -> AppResult<ObjectSummary> {
    let placeholder = if raw.type_slug == "file" {
        "機密ファイル"
    } else {
        "[Encrypted Object]"
    };
    let title = if raw.is_confidential && security::is_encrypted_token(&raw.title) {
        decrypt_field_or_placeholder(dek, &raw.id, "title", &raw.title, placeholder)
    } else {
        raw.title
    };
    let subtitle = if raw.is_confidential && security::is_encrypted_token(&raw.subtitle) {
        decrypt_field_or_placeholder(dek, &raw.id, "subtitle", &raw.subtitle, "")
    } else {
        raw.subtitle
    };
    let props_str =
        if raw.is_confidential && security::is_encrypted_token(&raw.raw_properties) {
            decrypt_field_or_placeholder(dek, &raw.id, "properties", &raw.raw_properties, "{}")
        } else {
            raw.raw_properties
        };
    let properties: Value = serde_json::from_str(&props_str).unwrap_or_else(|_| json!({}));
    let is_deleted = raw.deleted_at.is_some();

    Ok(ObjectSummary {
        id: raw.id,
        space_id: raw.space_id,
        type_id: raw.type_id,
        type_slug: raw.type_slug,
        type_name: raw.type_name,
        type_icon: raw.type_icon,
        type_color: raw.type_color,
        title,
        subtitle,
        icon: raw.icon,
        cover_color: raw.cover_color,
        cover_media_id: raw.cover_media_id,
        wide_mode: raw.wide_mode,
        daily_date: raw.daily_date,
        properties,
        excerpt: raw.excerpt,
        pinned: raw.pinned,
        is_confidential: raw.is_confidential,
        is_deleted,
        deleted_at: raw.deleted_at,
        word_count: raw.word_count,
        backlink_count: raw.backlink_count,
        revision: raw.revision,
        created_day: raw.created_day,
        tag_ids: Vec::new(),
        collection_ids: Vec::new(),
        created_at: raw.created_at,
        updated_at: raw.updated_at,
    })
}

pub fn encrypt_field_if_conf(
    is_confidential: bool,
    dek: Option<&[u8; 32]>,
    object_id: &str,
    field: &str,
    plaintext: &str,
) -> AppResult<String> {
    if !is_confidential {
        return Ok(plaintext.to_string());
    }
    let key = dek.ok_or(AppError::VaultLocked)?;
    let aad = format!("{object_id}:{field}");
    security::encrypt_text(key, plaintext, aad.as_bytes())
}

pub fn decrypt_field_if_encrypted(
    dek: Option<&[u8; 32]>,
    object_id: &str,
    field: &str,
    stored: &str,
) -> AppResult<String> {
    if !security::is_encrypted_token(stored) {
        return Ok(stored.to_string());
    }
    let key = dek.ok_or(AppError::VaultLocked)?;
    let aad = format!("{object_id}:{field}");
    security::decrypt_text(key, stored, aad.as_bytes())
}

pub fn decrypt_field_or_placeholder(
    dek: Option<&[u8; 32]>,
    object_id: &str,
    field: &str,
    stored: &str,
    placeholder: &str,
) -> String {
    if !security::is_encrypted_token(stored) {
        return stored.to_string();
    }
    decrypt_field_if_encrypted(dek, object_id, field, stored)
        .unwrap_or_else(|_| placeholder.to_string())
}

pub fn new_id() -> String {
    Uuid::now_v7().to_string()
}

pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn local_today_ymd() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

pub(super) fn iso_to_local_ymd(iso: &str) -> Option<String> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(iso) {
        return Some(dt.with_timezone(&Local).format("%Y-%m-%d").to_string());
    }
    if iso.len() >= 10 && NaiveDate::parse_from_str(&iso[..10], "%Y-%m-%d").is_ok() {
        return Some(iso[..10].to_string());
    }
    None
}

/// Normalize an RFC3339 or `YYYY-MM-DD` string into canonical UTC RFC3339.
pub fn normalize_iso_timestamp(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc).to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
    }
    if trimmed.len() == 10
        && let Ok(nd) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
        && let Some(ndt) = nd.and_hms_opt(0, 0, 0)
    {
        return Some(DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc).to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
    }
    None
}

pub(super) fn extract_table_plain_text(props: &Value, fallback_content: &str) -> String {
    fn cells(value: &Value) -> impl Iterator<Item = &str> {
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
    }
    let mut table = String::new();
    let headers = props.get("headers").into_iter().flat_map(cells);
    let rows = props
        .get("rows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    for cell in headers.chain(rows.flat_map(cells)) {
        let clean = strip_inline_markdown(cell);
        if clean.trim().is_empty() {
            continue;
        }
        if !table.is_empty() {
            table.push(' ');
        }
        table.push_str(&clean);
    }
    if !table.is_empty() {
        return table;
    }
    // Fallback: strip markdown table pipes and alignment delimiter lines
    let mut lines = Vec::new();
    for line in fallback_content.lines() {
        let t = line.trim().trim_matches('|').trim();
        if t.is_empty() {
            continue;
        }
        if t.chars().all(|c| matches!(c, '-' | ':' | '|' | ' ')) {
            continue;
        }
        let row_txt = t
            .split('|')
            .map(|cell| strip_inline_markdown(cell.trim()))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !row_txt.is_empty() {
            lines.push(row_txt);
        }
    }
    lines.join(" ")
}

pub(super) fn sub_one_month_clamped(d: NaiveDate) -> NaiveDate {
    let (year, month) = if d.month() == 1 {
        (d.year() - 1, 12)
    } else {
        (d.year(), d.month() - 1)
    };
    let mut day = d.day();
    while day > 1 {
        if let Some(valid) = NaiveDate::from_ymd_opt(year, month, day) {
            return valid;
        }
        day -= 1;
    }
    NaiveDate::from_ymd_opt(year, month, 1).unwrap_or(d)
}

pub(super) fn compute_streaks(active_dates: &HashSet<String>, today: NaiveDate) -> (i64, i64, bool) {
    let today_str = today.format("%Y-%m-%d").to_string();
    let active_today = active_dates.contains(&today_str);

    let mut current_streak: i64 = 0;
    let mut cursor_ce = if active_today {
        today.num_days_from_ce()
    } else {
        today.num_days_from_ce() - 1
    };
    while let Some(d) = NaiveDate::from_num_days_from_ce_opt(cursor_ce) {
        let key = d.format("%Y-%m-%d").to_string();
        if active_dates.contains(&key) {
            current_streak += 1;
            cursor_ce -= 1;
        } else {
            break;
        }
    }

    let mut parsed_ces: Vec<i32> = active_dates
        .iter()
        .filter_map(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        .filter(|d| *d <= today)
        .map(|d| d.num_days_from_ce())
        .collect();
    parsed_ces.sort_unstable();
    parsed_ces.dedup();

    let mut longest_streak: i64 = 0;
    let mut run: i64 = 0;
    let mut prev_ce: Option<i32> = None;
    for ce in parsed_ces {
        if prev_ce == Some(ce - 1) {
            run += 1;
        } else {
            run = 1;
        }
        if run > longest_streak {
            longest_streak = run;
        }
        prev_ce = Some(ce);
    }

    (current_streak, longest_streak, active_today)
}

pub(super) fn pick_rediscover_index(today_ymd: &str, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let mut hash: u64 = 0;
    for b in today_ymd.bytes() {
        hash = hash.wrapping_mul(31).wrapping_add(b as u64);
    }
    Some((hash as usize) % count)
}

pub fn format_daily_title(date_yyyy_mm_dd: &str) -> String {
    use chrono::Datelike;
    if let Ok(d) = chrono::NaiveDate::parse_from_str(date_yyyy_mm_dd, "%Y-%m-%d") {
        let wd = match d.weekday() {
            chrono::Weekday::Mon => "月",
            chrono::Weekday::Tue => "火",
            chrono::Weekday::Wed => "水",
            chrono::Weekday::Thu => "木",
            chrono::Weekday::Fri => "金",
            chrono::Weekday::Sat => "土",
            chrono::Weekday::Sun => "日",
        };
        format!("{} ({wd})", d.format("%Y年%m月%d日"))
    } else {
        date_yyyy_mm_dd.to_string()
    }
}

pub fn slugify(input: &str) -> String {
    let s: String = input
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let trimmed = s.trim_matches('_');
    if trimmed.is_empty() {
        "custom".to_string()
    } else {
        trimmed.chars().take(24).collect()
    }
}

/// Extract UUIDs from inline mention syntax `@[[<id>|<label>]]`
pub fn extract_mention_ids(text: &str) -> Vec<String> {
    // Older notes may omit the display label entirely.
    let mut seen = HashSet::new();
    crate::ast::inline_chips(text, "@[[")
        .map(|chip| chip.split_once('|').map_or(chip, |(id, _)| id).trim())
        .filter(|id| !id.is_empty() && id.len() <= 64 && seen.insert(*id))
        .map(str::to_owned)
        .collect()
}
/// Replace `@[[<id>|<label>]]` and `#[[<tagId>|<label>]]` with readable `@<label>` and `#<label>`
/// for excerpts, search & word counts.
pub fn strip_mention_markup(text: &str) -> String {
    crate::ast::expand_structured_chips_to_display(text, None)
}

fn strip_markdown_links(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(open_br) = rest.find('[') {
        out.push_str(&rest[..open_br]);
        let after_br = &rest[open_br + 1..];
        if let Some(mid) = after_br.find("](") {
            let label = &after_br[..mid];
            let after_mid = &after_br[mid + 2..];
            if (after_mid.starts_with("http://") || after_mid.starts_with("https://"))
                && let Some(close_paren) = after_mid.find(')')
            {
                let url = &after_mid[..close_paren];
                if !label.contains('\n') && !url.contains(char::is_whitespace) {
                    out.push_str(label);
                    rest = &after_mid[close_paren + 1..];
                    continue;
                }
            }
        }
        out.push('[');
        rest = after_br;
    }
    out.push_str(rest);
    out
}

fn strip_delimited(input: String, open_delim: &str, close_delim: &str) -> String {
    if !input.contains(open_delim) {
        return input;
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input.as_str();
    while let Some(open) = rest.find(open_delim) {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + open_delim.len()..];
        if let Some(close) = after_open.find(close_delim) {
            let inner = &after_open[..close];
            if !inner.is_empty() && !inner.contains('\n') {
                out.push_str(inner);
                rest = &after_open[close + close_delim.len()..];
                continue;
            }
        }
        out.push_str(open_delim);
        rest = after_open;
    }
    out.push_str(rest);
    out
}

/// Strips inline mention syntax AND inline Markdown formatting (`**`, `*`, `~~`, `==`, `` ` ``, `<u>`, `[label](url)`)
/// for clean excerpts, FTS5 search bodies, Tasks Hub display text, and word counts.
pub fn strip_inline_markdown(text: &str) -> String {
    if !text.contains(['[', '<', '`', '*', '~', '=']) {
        return text.to_owned();
    }
    let mut out = strip_mention_markup(text);
    if out.contains("](") {
        out = strip_markdown_links(&out);
    }
    if out.contains('<') {
        for tag in ["<u>", "</u>", "<U>", "</U>"] {
            if out.contains(tag) {
                out = out.replace(tag, "");
            }
        }
    }
    if out.contains('`') {
        out = strip_delimited(out, "`` ", " ``");
        out = strip_delimited(out, "``", "``");
        out = strip_delimited(out, "`", "`");
    }
    for _ in 0..3 {
        let previous_len = out.len();
        for delimiter in ["***", "**", "~~", "==", "*"] {
            out = strip_delimited(out, delimiter, delimiter);
        }
        if out.len() == previous_len {
            break;
        }
    }
    out
}
/// Append only the visible prefix, collapsing whitespace across field and block boundaries.
#[derive(Default)]
struct Snippet {
    text: String,
    chars: usize,
}

impl Snippet {
    fn push(&mut self, field: &str, limit: usize) {
        if self.chars > limit {
            return;
        }
        for word in field.split_whitespace() {
            let separator = (!self.text.is_empty()).then_some(' ');
            for ch in separator.into_iter().chain(word.chars()) {
                self.chars += 1;
                if self.chars > limit {
                    self.text.push('…');
                    return;
                }
                self.text.push(ch);
            }
        }
    }
}

pub(super) fn truncate_snippet(text: &str, max_chars: usize) -> String {
    let mut snippet = Snippet::default();
    snippet.push(text, max_chars);
    snippet.text
}
/// Bilingual word count: counts Latin whitespace-separated words + CJK ideographs/kana characters.
pub(super) fn count_words_bilingual(text: &str) -> i64 {
    let mut count: i64 = 0;
    let mut in_ascii_word = false;
    for ch in text.chars() {
        let is_cjk = matches!(
            ch as u32,
            0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF66..=0xFF9F
        );
        if is_cjk {
            if in_ascii_word {
                in_ascii_word = false;
            }
            count += 1;
        } else if ch.is_alphanumeric() {
            if !in_ascii_word {
                in_ascii_word = true;
                count += 1;
            }
        } else {
            in_ascii_word = false;
        }
    }
    count
}

/// Re-encrypt every second-layer confidential field in an encrypted SQLite database from `old_dek` to `new_dek`.
/// Used during `.gcap` v4 cross-vault / cross-device restore so confidential objects remain readable while
/// preserving compatibility with the target vault's existing snapshots and `conf_dek`.
pub fn rekey_confidential_db_conn(
    conn: &mut Connection,
    old_dek: &[u8; 32],
    new_dek: &[u8; 32],
) -> AppResult<()> {
    if old_dek == new_dek {
        return Ok(());
    }
    let tx = conn.transaction()?;

    // 1. Re-encrypt confidential objects
    let conf_objects: Vec<(String, String, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, title, subtitle, properties_json FROM objects WHERE is_confidential = 1",
        )?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    {
        let mut upd = tx.prepare(
            "UPDATE objects SET title = ?1, subtitle = ?2, properties_json = ?3 WHERE id = ?4",
        )?;
        for (oid, raw_t, raw_s, raw_p) in &conf_objects {
            let pt = decrypt_field_if_encrypted(Some(old_dek), oid, "title", raw_t)?;
            let ps = decrypt_field_if_encrypted(Some(old_dek), oid, "subtitle", raw_s)?;
            let pp = decrypt_field_if_encrypted(Some(old_dek), oid, "properties", raw_p)?;
            let nt = encrypt_field_if_conf(true, Some(new_dek), oid, "title", &pt)?;
            let ns = encrypt_field_if_conf(true, Some(new_dek), oid, "subtitle", &ps)?;
            let np = encrypt_field_if_conf(true, Some(new_dek), oid, "properties", &pp)?;
            upd.execute(params![nt, ns, np, oid])?;
        }
    }

    // 2. Re-encrypt blocks belonging to confidential objects
    let conf_blocks: Vec<(String, String, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT b.id, b.object_id, b.content, b.props_json
             FROM blocks b
             JOIN objects o ON o.id = b.object_id
             WHERE o.is_confidential = 1",
        )?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    {
        let mut upd = tx.prepare("UPDATE blocks SET content = ?1, props_json = ?2 WHERE id = ?3")?;
        for (bid, oid, raw_c, raw_p) in &conf_blocks {
            let pc = decrypt_field_if_encrypted(Some(old_dek), oid, "block_content", raw_c)?;
            let pp = decrypt_field_if_encrypted(Some(old_dek), oid, "block_props", raw_p)?;
            let nc = encrypt_field_if_conf(true, Some(new_dek), oid, "block_content", &pc)?;
            let np = encrypt_field_if_conf(true, Some(new_dek), oid, "block_props", &pp)?;
            upd.execute(params![nc, np, bid])?;
        }
    }

    // 3. Re-encrypt outgoing link context snippets from confidential objects
    let conf_links: Vec<(String, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT l.id, l.source_object_id, l.context_snippet
             FROM object_links l
             JOIN objects o ON o.id = l.source_object_id
             WHERE o.is_confidential = 1",
        )?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    {
        let mut upd = tx.prepare("UPDATE object_links SET context_snippet = ?1 WHERE id = ?2")?;
        for (lid, oid, raw_snip) in &conf_links {
            let ps = decrypt_field_if_encrypted(Some(old_dek), oid, "link_snippet", raw_snip)?;
            let ns = encrypt_field_if_conf(true, Some(new_dek), oid, "link_snippet", &ps)?;
            upd.execute(params![ns, lid])?;
        }
    }

    // 4. Re-encrypt confidential revisions
    let conf_revs: Vec<(String, String, String, String, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, object_id, title, subtitle, properties_json, blocks_json
             FROM object_revisions
             WHERE is_confidential = 1",
        )?;
        stmt.query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    {
        let mut upd = tx.prepare(
            "UPDATE object_revisions
             SET title = ?1, subtitle = ?2, properties_json = ?3, blocks_json = ?4
             WHERE id = ?5",
        )?;
        for (rid, oid, rt, rs, rp, rb) in &conf_revs {
            let pt = decrypt_field_if_encrypted(Some(old_dek), oid, "rev_title", rt)?;
            let ps = decrypt_field_if_encrypted(Some(old_dek), oid, "rev_subtitle", rs)?;
            let pp = decrypt_field_if_encrypted(Some(old_dek), oid, "rev_properties", rp)?;
            let pb = decrypt_field_if_encrypted(Some(old_dek), oid, "rev_blocks", rb)?;
            let nt = encrypt_field_if_conf(true, Some(new_dek), oid, "rev_title", &pt)?;
            let ns = encrypt_field_if_conf(true, Some(new_dek), oid, "rev_subtitle", &ps)?;
            let np = encrypt_field_if_conf(true, Some(new_dek), oid, "rev_properties", &pp)?;
            let nb = encrypt_field_if_conf(true, Some(new_dek), oid, "rev_blocks", &pb)?;
            upd.execute(params![nt, ns, np, nb, rid])?;
        }
    }

    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Snippet, strip_inline_markdown, truncate_snippet};

    #[test]
    fn snippets_preserve_whole_characters_and_collapse_whitespace_across_blocks() {
        let mut excerpt = Snippet::default();
        for field in ["\n 雪 ", "  山\t", "  "] {
            excerpt.push(field, 3);
        }
        assert_eq!(excerpt.text, "雪 山");
        excerpt.push("雲", 3);
        excerpt.push("続き", 3);
        assert_eq!(excerpt.text, "雪 山…");
        assert_eq!(truncate_snippet("雪 山 雲 続き", 3), excerpt.text);
        assert_eq!(truncate_snippet(" \t", 0), "");
        assert_eq!(truncate_snippet("文字", 0), "…");
    }

    #[test]
    fn strip_inline_markdown_cleans_rich_syntax_and_keeps_plain_operators() {
        assert_eq!(
            strip_inline_markdown(
                "これは**太字**と*斜体*と<u>下線</u>と~~取消~~と==強調==と`code`と[資料](https://example.com)と@[[id1|設計書]]"
            ),
            "これは太字と斜体と下線と取消と強調とcodeと資料と@設計書"
        );
        assert_eq!(
            strip_inline_markdown("数式 2 * 3 = 6 と `` a`b ``"),
            "数式 2 * 3 = 6 と a`b"
        );
    }
}
