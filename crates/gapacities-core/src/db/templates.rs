use std::collections::{HashMap, HashSet};

use chrono::{Datelike, Days, Local, NaiveDate, Timelike};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::models::*;
use crate::security;
use crate::sync_primitives::{record_sync_change_conn, ChangeOp};

use super::helpers::{
    count_words_bilingual, encrypt_field_if_conf, extract_property_links, format_daily_title,
    local_today_ymd, new_id, now_iso, prepare_blocks_payload, strip_inline_markdown,
    strip_mention_markup, sync_object_links_conn, truncate_snippet,
};
use super::media::{
    extract_object_asset_slots, sync_object_asset_refs_conn, sync_revision_asset_refs_conn,
    sync_template_asset_refs_conn, PreparedBlockRef,
};
use super::objects::{collect_props_asset_ids, remap_props_assets};
use super::search::{rebuild_object_fts_conn, write_object_fts_conn};
use super::taxonomy::replace_inline_tag_tokens;
use super::Database;

#[derive(Debug, Clone)]
pub struct TemplateVarContext {
    pub now: chrono::DateTime<Local>,
    pub target_date: NaiveDate,
    pub lang: String,
}

impl TemplateVarContext {
    pub fn for_today(lang: impl Into<String>) -> Self {
        let now = Local::now();
        Self {
            target_date: now.date_naive(),
            now,
            lang: lang.into(),
        }
    }

    pub fn for_date_str(date_ymd: Option<&str>, lang: impl Into<String>) -> Self {
        let now = Local::now();
        let target_date = date_ymd
            .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok())
            .unwrap_or_else(|| now.date_naive());
        Self {
            now,
            target_date,
            lang: lang.into(),
        }
    }
}

fn add_one_month_clamped(date: NaiveDate) -> NaiveDate {
    let (next_year, next_month) = if date.month() == 12 {
        (date.year() + 1, 1)
    } else {
        (date.year(), date.month() + 1)
    };
    for day in (28..=date.day()).rev() {
        if let Some(valid) = NaiveDate::from_ymd_opt(next_year, next_month, day) {
            return valid;
        }
    }
    NaiveDate::from_ymd_opt(next_year, next_month, 1).unwrap_or(date)
}

/// Resolve relative date tokens (`$today`, `$tomorrow`, `$yesterday`, `$next_week`, `$next_month`, or `@...` aliases)
/// used inside template `date` properties and `todo` block `dueDate` fields.
pub fn resolve_relative_date_token(raw: &str, target_date: NaiveDate) -> Option<String> {
    let norm = raw.trim().to_ascii_lowercase();
    let resolved = match norm.as_str() {
        "$today" | "@today" => target_date,
        "$yesterday" | "@yesterday" => target_date.checked_sub_days(Days::new(1)).unwrap_or(target_date),
        "$tomorrow" | "@tomorrow" => target_date.checked_add_days(Days::new(1)).unwrap_or(target_date),
        "$next_week" | "@next_week" => target_date.checked_add_days(Days::new(7)).unwrap_or(target_date),
        "$next_month" | "@next_month" => add_one_month_clamped(target_date),
        _ => return None,
    };
    Some(resolved.format("%Y-%m-%d").to_string())
}

fn weekday_names(weekday: chrono::Weekday, is_ja: bool) -> (&'static str, &'static str) {
    use chrono::Weekday::*;
    if is_ja {
        match weekday {
            Mon => ("月", "月曜日"),
            Tue => ("火", "火曜日"),
            Wed => ("水", "水曜日"),
            Thu => ("木", "木曜日"),
            Fri => ("金", "金曜日"),
            Sat => ("土", "土曜日"),
            Sun => ("日", "日曜日"),
        }
    } else {
        match weekday {
            Mon => ("Mon", "Monday"),
            Tue => ("Tue", "Tuesday"),
            Wed => ("Wed", "Wednesday"),
            Thu => ("Thu", "Thursday"),
            Fri => ("Fri", "Friday"),
            Sat => ("Sat", "Saturday"),
            Sun => ("Sun", "Sunday"),
        }
    }
}

fn month_names(month: u32, is_ja: bool) -> (&'static str, &'static str) {
    if is_ja {
        match month {
            1 => ("1月", "1月"),
            2 => ("2月", "2月"),
            3 => ("3月", "3月"),
            4 => ("4月", "4月"),
            5 => ("5月", "5月"),
            6 => ("6月", "6月"),
            7 => ("7月", "7月"),
            8 => ("8月", "8月"),
            9 => ("9月", "9月"),
            10 => ("10月", "10月"),
            11 => ("11月", "11月"),
            _ => ("12月", "12月"),
        }
    } else {
        match month {
            1 => ("Jan", "January"),
            2 => ("Feb", "February"),
            3 => ("Mar", "March"),
            4 => ("Apr", "April"),
            5 => ("May", "May"),
            6 => ("Jun", "June"),
            7 => ("Jul", "July"),
            8 => ("Aug", "August"),
            9 => ("Sep", "September"),
            10 => ("Oct", "October"),
            11 => ("Nov", "November"),
            _ => ("Dec", "December"),
        }
    }
}

/// Safe custom date/time formatter supporting Capacities / Day.js style tokens (`YYYY`, `YY`, `MMMM`, `MMM`,
/// `MM`, `M`, `DD`, `D`, `dddd`, `ddd`, `GGGG`, `WW`, `W`, `HH`, `mm`, `ss`, and `[literal]` escapes).
fn format_custom_date_pattern_for_date(
    pattern: &str,
    d: NaiveDate,
    ctx: &TemplateVarContext,
) -> String {
    let is_ja = ctx.lang == "ja";
    let t = ctx.now.time();
    let iso_wk = d.iso_week();
    let (wd_short, wd_long) = weekday_names(d.weekday(), is_ja);
    let (mo_short, mo_long) = month_names(d.month(), is_ja);

    let mut out = String::with_capacity(pattern.len() + 16);
    let bytes = pattern.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let rest = &pattern[i..];
        if rest.starts_with('[')
            && let Some(end_rel) = rest[1..].find(']')
        {
            out.push_str(&rest[1..1 + end_rel]);
            i += end_rel + 2;
            continue;
        }
        if rest.starts_with("YYYY") || rest.starts_with("yyyy") {
            out.push_str(&format!("{:04}", d.year()));
            i += 4;
        } else if rest.starts_with("GGGG") {
            out.push_str(&format!("{:04}", iso_wk.year()));
            i += 4;
        } else if rest.starts_with("MMMM") {
            out.push_str(mo_long);
            i += 4;
        } else if rest.starts_with("dddd") {
            out.push_str(wd_long);
            i += 4;
        } else if rest.starts_with("MMM") {
            out.push_str(mo_short);
            i += 3;
        } else if rest.starts_with("ddd") {
            out.push_str(wd_short);
            i += 3;
        } else if rest.starts_with("YY") {
            out.push_str(&format!("{:02}", d.year().rem_euclid(100)));
            i += 2;
        } else if rest.starts_with("MM") {
            out.push_str(&format!("{:02}", d.month()));
            i += 2;
        } else if rest.starts_with("DD") {
            out.push_str(&format!("{:02}", d.day()));
            i += 2;
        } else if rest.starts_with("WW") {
            out.push_str(&format!("{:02}", iso_wk.week()));
            i += 2;
        } else if rest.starts_with("HH") {
            out.push_str(&format!("{:02}", t.hour()));
            i += 2;
        } else if rest.starts_with("mm") {
            out.push_str(&format!("{:02}", t.minute()));
            i += 2;
        } else if rest.starts_with("ss") {
            out.push_str(&format!("{:02}", t.second()));
            i += 2;
        } else if rest.starts_with('M') {
            out.push_str(&d.month().to_string());
            i += 1;
        } else if rest.starts_with('D') {
            out.push_str(&d.day().to_string());
            i += 1;
        } else if rest.starts_with('W') {
            out.push_str(&iso_wk.week().to_string());
            i += 1;
        } else if let Some(ch) = rest.chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn format_custom_date_pattern(pattern: &str, ctx: &TemplateVarContext) -> String {
    format_custom_date_pattern_for_date(pattern, ctx.target_date, ctx)
}

fn evaluate_single_token(expr: &str, ctx: &TemplateVarContext) -> Option<String> {
    let trimmed = expr.trim();
    if trimmed.is_empty() || trimmed.len() > 80 {
        return None;
    }
    let (key_raw, arg_opt) = match trimmed.split_once(':') {
        Some((k, a)) => (k.trim(), Some(a.trim())),
        None => (trimmed, None),
    };
    let key = key_raw.to_ascii_lowercase();
    let d = ctx.target_date;
    let is_ja = ctx.lang == "ja";

    match (key.as_str(), arg_opt) {
        ("date", None) | ("today", None) => Some(d.format("%Y-%m-%d").to_string()),
        ("date", Some(fmt)) | ("today", Some(fmt)) if !fmt.is_empty() => {
            Some(format_custom_date_pattern(fmt, ctx))
        }
        ("time", None) => Some(ctx.now.format("%H:%M").to_string()),
        ("time", Some(fmt)) if !fmt.is_empty() => Some(format_custom_date_pattern(fmt, ctx)),
        ("datetime", None) => Some(format!(
            "{} {}",
            d.format("%Y-%m-%d"),
            ctx.now.format("%H:%M")
        )),
        ("datetime", Some(fmt)) if !fmt.is_empty() => Some(format_custom_date_pattern(fmt, ctx)),
        ("yesterday", None) => Some(
            d.checked_sub_days(Days::new(1))
                .unwrap_or(d)
                .format("%Y-%m-%d")
                .to_string(),
        ),
        ("yesterday", Some(fmt)) if !fmt.is_empty() => {
            let prev = d.checked_sub_days(Days::new(1)).unwrap_or(d);
            Some(format_custom_date_pattern_for_date(fmt, prev, ctx))
        }
        ("tomorrow", None) => Some(
            d.checked_add_days(Days::new(1))
                .unwrap_or(d)
                .format("%Y-%m-%d")
                .to_string(),
        ),
        ("tomorrow", Some(fmt)) if !fmt.is_empty() => {
            let next = d.checked_add_days(Days::new(1)).unwrap_or(d);
            Some(format_custom_date_pattern_for_date(fmt, next, ctx))
        }
        ("weekday", None) => Some(weekday_names(d.weekday(), is_ja).0.to_string()),
        ("weekday_full", None) => Some(weekday_names(d.weekday(), is_ja).1.to_string()),
        ("week", None) => {
            let iw = d.iso_week();
            Some(format!("{:04}-W{:02}", iw.year(), iw.week()))
        }
        ("month", None) => Some(d.format("%Y-%m").to_string()),
        ("year", None) => Some(format!("{:04}", d.year())),
        _ => None,
    }
}

/// Expand Capacities-compatible template variables (`{{date}}`, `{{date:YYYY/MM/DD}}`, `{date:YYYY-MM-DD}`,
/// `{{time}}`, `{{weekday}}`, `{{tomorrow}}`, `{{yesterday}}`, etc.) while leaving unknown `{...}` tokens untouched.
pub fn resolve_template_variables(raw: &str, ctx: &TemplateVarContext) -> String {
    if !raw.contains('{') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len() + 16);
    let bytes = raw.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let rest = &raw[i..];
        // 1. Double-brace `{{ ... }}` syntax
        if rest.starts_with("{{")
            && let Some(close_rel) = rest[2..].find("}}")
        {
            let inner = &rest[2..2 + close_rel];
            if !inner.contains('\n')
                && let Some(val) = evaluate_single_token(inner, ctx)
            {
                out.push_str(&val);
                i += 4 + close_rel;
                continue;
            }
        }
        // 2. Single-brace Capacities `{date:...}` / `{date}` / `{time}` syntax
        if rest.starts_with('{')
            && !rest.starts_with("{{")
            && let Some(close_rel) = rest[1..].find('}')
        {
            let inner = &rest[1..1 + close_rel];
            if !inner.contains('{')
                && !inner.contains('\n')
                && let Some(val) = evaluate_single_token(inner, ctx)
            {
                out.push_str(&val);
                i += 2 + close_rel;
                continue;
            }
        }

        if let Some(ch) = rest.chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

pub(super) fn resolve_template_properties(props: &Value, ctx: &TemplateVarContext) -> Value {
    let Some(map) = props.as_object() else {
        return json!({});
    };
    let mut next = serde_json::Map::with_capacity(map.len());
    for (k, v) in map {
        let resolved_val = match v {
            Value::String(s) => {
                if let Some(rel_date) = resolve_relative_date_token(s, ctx.target_date) {
                    Value::String(rel_date)
                } else {
                    Value::String(resolve_template_variables(s, ctx))
                }
            }
            other => other.clone(),
        };
        next.insert(k.clone(), resolved_val);
    }
    Value::Object(next)
}

pub(super) fn resolve_template_blocks(
    blocks: &[BlockInput],
    ctx: &TemplateVarContext,
) -> Vec<BlockInput> {
    blocks
        .iter()
        .map(|b| {
            let is_code = b.block_type == "code";
            let content = if is_code {
                b.content.clone()
            } else {
                resolve_template_variables(&b.content, ctx)
            };
            let content_changed = content != b.content;
            let mut props = b.props.clone();
            if let Some(pmap) = props.as_object_mut() {
                if content_changed {
                    pmap.remove("rich");
                }
                if !is_code {
                    for text_key in ["details", "caption", "label"] {
                        if let Some(s) = pmap.get(text_key).and_then(|v| v.as_str()) {
                            let expanded = resolve_template_variables(s, ctx);
                            if expanded != s {
                                pmap.insert(text_key.to_string(), Value::String(expanded));
                                if text_key == "details" {
                                    pmap.remove("detailsRich");
                                }
                            }
                        }
                    }
                }
                if let Some(due_raw) = pmap.get("dueDate").and_then(|v| v.as_str()) {
                    if let Some(rel_due) = resolve_relative_date_token(due_raw, ctx.target_date) {
                        pmap.insert("dueDate".to_string(), Value::String(rel_due));
                    } else if due_raw.contains('{') {
                        let expanded = resolve_template_variables(due_raw, ctx);
                        pmap.insert("dueDate".to_string(), Value::String(expanded));
                    }
                }
            }
            BlockInput {
                id: None,
                sort_key: None,
                block_type: b.block_type.clone(),
                content,
                props,
            }
        })
        .collect()
}

pub(super) fn parse_string_id_vec(raw_json: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(raw_json)
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn is_effectively_untitled(title: &str) -> bool {
    let t = title.trim();
    t.is_empty() || t.eq_ignore_ascii_case("untitled") || t == "無題"
}

const SELECT_TEMPLATE_COLS: &str = "id, space_id, type_id, name, description, icon, default_title, subtitle,
     cover_color, cover_media_id, wide_mode, properties_json, tag_ids_json, collection_ids_json,
     blocks_json, sort_order, created_at, updated_at";

pub(super) fn map_template_full_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ObjectTemplate> {
    let p_str: String = r.get(11)?;
    let t_str: String = r.get(12)?;
    let c_str: String = r.get(13)?;
    let b_str: String = r.get(14)?;
    Ok(ObjectTemplate {
        id: r.get(0)?,
        space_id: r.get(1)?,
        type_id: r.get(2)?,
        name: r.get(3)?,
        description: r.get(4)?,
        icon: r.get(5)?,
        default_title: r.get(6)?,
        subtitle: r.get(7)?,
        cover_color: r.get(8)?,
        cover_media_id: r.get(9)?,
        wide_mode: r.get::<_, i64>(10)? != 0,
        properties: serde_json::from_str(&p_str).unwrap_or_else(|_| json!({})),
        tag_ids: parse_string_id_vec(&t_str),
        collection_ids: parse_string_id_vec(&c_str),
        blocks: serde_json::from_str(&b_str).unwrap_or_default(),
        sort_order: r.get(15)?,
        asset_refs: HashMap::new(),
        created_at: r.get(16)?,
        updated_at: r.get(17)?,
    })
}

impl Database {
    pub(super) fn active_language_code(&self) -> String {
        let raw: Option<String> = self
            .conn
            .prepare_cached("SELECT value_json FROM app_settings WHERE key = 'language'")
            .ok()
            .and_then(|mut s| s.query_row([], |r| r.get(0)).optional().ok().flatten());
        if let Some(v) = raw
            && serde_json::from_str::<String>(&v).ok().as_deref() == Some("en")
        {
            "en".to_string()
        } else {
            "ja".to_string()
        }
    }

    pub(super) fn filter_existing_tag_ids(&self, space_id: &str, ids: &[String]) -> AppResult<Vec<String>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self
            .conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM tags WHERE id = ?1 AND space_id = ?2)")?;
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for id in ids {
            let trimmed = id.trim();
            if trimmed.is_empty() || !seen.insert(trimmed.to_string()) {
                continue;
            }
            let exists: bool = stmt.query_row(params![trimmed, space_id], |r| Ok(r.get::<_, i64>(0)? != 0))?;
            if exists {
                out.push(trimmed.to_string());
            }
        }
        Ok(out)
    }

    pub(super) fn filter_existing_collection_ids(
        &self,
        space_id: &str,
        ids: &[String],
    ) -> AppResult<Vec<String>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM collections WHERE id = ?1 AND space_id = ?2)",
        )?;
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for id in ids {
            let trimmed = id.trim();
            if trimmed.is_empty() || !seen.insert(trimmed.to_string()) {
                continue;
            }
            let exists: bool =
                stmt.query_row(params![trimmed, space_id], |r| Ok(r.get::<_, i64>(0)? != 0))?;
            if exists {
                out.push(trimmed.to_string());
            }
        }
        Ok(out)
    }

    /// Fast 1-query summary list included in `SpaceBootstrap` so pickers, `/template`, and Empty-Object bars render in 0ms.
    pub fn list_template_summaries(&self, space_id: &str) -> AppResult<Vec<ObjectTemplateSummary>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, space_id, type_id, name, description, icon, default_title, subtitle,
                    cover_color, cover_media_id, wide_mode, tag_ids_json, collection_ids_json,
                    CASE WHEN json_valid(blocks_json) THEN json_array_length(blocks_json) ELSE 0 END AS blk_cnt,
                    sort_order, created_at, updated_at
             FROM object_templates
             WHERE space_id = ?1
             ORDER BY sort_order ASC, name ASC",
        )?;
        let rows = stmt.query_map(params![space_id], |r| {
            let t_str: String = r.get(11)?;
            let c_str: String = r.get(12)?;
            let cover_media: Option<String> = r.get(9)?;
            Ok(ObjectTemplateSummary {
                id: r.get(0)?,
                space_id: r.get(1)?,
                type_id: r.get(2)?,
                name: r.get(3)?,
                description: r.get(4)?,
                icon: r.get(5)?,
                default_title: r.get(6)?,
                subtitle: r.get(7)?,
                cover_color: r.get(8)?,
                has_cover_media: cover_media.is_some(),
                wide_mode: r.get::<_, i64>(10)? != 0,
                tag_ids: parse_string_id_vec(&t_str),
                collection_ids: parse_string_id_vec(&c_str),
                block_count: r.get::<_, i64>(13)?.max(0) as usize,
                sort_order: r.get(14)?,
                created_at: r.get(15)?,
                updated_at: r.get(16)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_templates(
        &self,
        space_id: &str,
        type_id: Option<&str>,
    ) -> AppResult<Vec<ObjectTemplate>> {
        let mut out = Vec::new();
        if let Some(tid) = type_id {
            let sql = format!(
                "SELECT {SELECT_TEMPLATE_COLS}
                 FROM object_templates
                 WHERE space_id = ?1 AND type_id = ?2
                 ORDER BY sort_order ASC, name ASC"
            );
            let mut stmt = self.conn.prepare_cached(&sql)?;
            for r in stmt.query_map(params![space_id, tid], map_template_full_row)? {
                out.push(r?);
            }
        } else {
            let sql = format!(
                "SELECT {SELECT_TEMPLATE_COLS}
                 FROM object_templates
                 WHERE space_id = ?1
                 ORDER BY sort_order ASC, name ASC"
            );
            let mut stmt = self.conn.prepare_cached(&sql)?;
            for r in stmt.query_map(params![space_id], map_template_full_row)? {
                out.push(r?);
            }
        }
        Ok(out)
    }

    pub fn get_template(&self, template_id: &str) -> AppResult<ObjectTemplate> {
        let sql = format!("SELECT {SELECT_TEMPLATE_COLS} FROM object_templates WHERE id = ?1");
        let mut tpl = self
            .conn
            .prepare_cached(&sql)?
            .query_row(params![template_id], map_template_full_row)
            .optional()?
            .ok_or_else(|| AppError::NotFound("template".into()))?;
        tpl.asset_refs = self.load_template_asset_refs_map(&tpl.id)?;
        Ok(tpl)
    }

    pub fn upsert_template(&mut self, input: UpsertTemplateInput) -> AppResult<ObjectTemplate> {
        let name = security::validate_non_empty(&input.name, 80, "template name")?;
        let icon = security::validate_non_empty(&input.icon, 40, "icon")?;
        security::validate_text_len(&input.description, 400, "description")?;
        security::validate_text_len(&input.default_title, 240, "default title")?;
        security::validate_text_len(&input.subtitle, 500, "subtitle")?;

        // Verify target Object Type belongs to `space_id`
        let type_exists: bool = self
            .conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM object_types WHERE id = ?1 AND space_id = ?2)",
            )?
            .query_row(params![&input.type_id, &input.space_id], |r| {
                Ok(r.get::<_, i64>(0)? != 0)
            })?;
        if !type_exists {
            return Err(AppError::NotFound("object type".into()));
        }

        let existing = match input.id.as_deref() {
            Some(tid) => {
                let sql = format!(
                    "SELECT {SELECT_TEMPLATE_COLS} FROM object_templates WHERE id = ?1 AND space_id = ?2"
                );
                Some(
                    self.conn
                        .prepare_cached(&sql)?
                        .query_row(params![tid, &input.space_id], map_template_full_row)
                        .optional()?
                        .ok_or_else(|| AppError::NotFound("template".into()))?,
                )
            }
            None => None,
        };

        let cover_color = match input.cover_color {
            Some(Some(c)) if !c.trim().is_empty() => Some(security::validate_color(&c)?),
            Some(_) => None,
            None => existing.as_ref().and_then(|e| e.cover_color.clone()),
        };

        let cover_media_id = match input.cover_media_id {
            Some(Some(cid)) if !cid.trim().is_empty() => Some(cid.trim().to_string()),
            Some(_) => None,
            None => existing.as_ref().and_then(|e| e.cover_media_id.clone()),
        };

        if let Some(ref cid) = cover_media_id {
            let valid_cover: bool = self
                .conn
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM file_assets WHERE id = ?1 AND space_id = ?2 AND protection = 0)",
                )?
                .query_row(params![cid, &input.space_id], |r| Ok(r.get::<_, i64>(0)? != 0))?;
            if !valid_cover {
                return Err(AppError::Validation(
                    "テンプレートのカバー画像は通常保護区分（非機密）のファイルのみ指定できます。".into(),
                ));
            }
        }

        let wide_mode = input
            .wide_mode
            .unwrap_or_else(|| existing.as_ref().map(|e| e.wide_mode).unwrap_or(false));

        let tag_ids = match input.tag_ids {
            Some(ref raw) => self.filter_existing_tag_ids(&input.space_id, raw)?,
            None => existing
                .as_ref()
                .map(|e| e.tag_ids.clone())
                .unwrap_or_default(),
        };
        let collection_ids = match input.collection_ids {
            Some(ref raw) => self.filter_existing_collection_ids(&input.space_id, raw)?,
            None => existing
                .as_ref()
                .map(|e| e.collection_ids.clone())
                .unwrap_or_default(),
        };

        // Normalize blocks (validate block types & ensure clean payload)
        let mut clean_blocks: Vec<BlockInput> = Vec::with_capacity(input.blocks.len().max(1));
        for b in &input.blocks {
            let btype = security::validate_block_type(&b.block_type)?;
            security::validate_text_len(&b.content, 50_000, "block content")?;
            clean_blocks.push(BlockInput {
                id: b.id.clone(),
                sort_key: None,
                block_type: btype.to_string(),
                content: b.content.clone(),
                props: b.props.clone(),
            });
        }
        if clean_blocks.is_empty() {
            clean_blocks.push(BlockInput {
                id: None,
                sort_key: None,
                block_type: "paragraph".into(),
                content: String::new(),
                props: json!({}),
            });
        }

        let props_val = if input.properties.is_object() {
            input.properties
        } else {
            json!({})
        };
        let props_str = serde_json::to_string(&props_val)?;
        let tags_str = serde_json::to_string(&tag_ids)?;
        let cols_str = serde_json::to_string(&collection_ids)?;
        let blocks_str = serde_json::to_string(&clean_blocks)?;
        let now = now_iso();
        let hlc = self.hlc.tick();

        let sort_order = match input.sort_order {
            Some(so) => so,
            None => match existing.as_ref() {
                Some(e) => e.sort_order,
                None => {
                    let max_ord: i64 = self
                        .conn
                        .prepare_cached(
                            "SELECT COALESCE(MAX(sort_order), -1) FROM object_templates WHERE space_id = ?1 AND type_id = ?2",
                        )?
                        .query_row(params![&input.space_id, &input.type_id], |r| r.get(0))?;
                    max_ord + 1
                }
            },
        };

        let sp = self.conn.savepoint()?;
        let id = if let Some(prev) = existing {
            sp.execute(
                "UPDATE object_templates
                 SET type_id = ?1, name = ?2, description = ?3, icon = ?4, default_title = ?5,
                     subtitle = ?6, cover_color = ?7, cover_media_id = ?8, wide_mode = ?9,
                     properties_json = ?10, tag_ids_json = ?11, collection_ids_json = ?12,
                     blocks_json = ?13, sort_order = ?14, hlc = ?15, updated_at = ?16
                 WHERE id = ?17 AND space_id = ?18",
                params![
                    &input.type_id,
                    &name,
                    input.description.trim(),
                    &icon,
                    input.default_title.trim(),
                    input.subtitle.trim(),
                    &cover_color,
                    &cover_media_id,
                    if wide_mode { 1 } else { 0 },
                    &props_str,
                    &tags_str,
                    &cols_str,
                    &blocks_str,
                    sort_order,
                    &hlc,
                    &now,
                    &prev.id,
                    &input.space_id
                ],
            )?;
            if prev.type_id != input.type_id {
                sp.execute(
                    "UPDATE object_types SET default_template_id = NULL, updated_at = ?1
                     WHERE id = ?2 AND default_template_id = ?3",
                    params![&now, &prev.type_id, &prev.id],
                )?;
            }
            prev.id
        } else {
            let tid = new_id();
            sp.execute(
                "INSERT INTO object_templates
                 (id, space_id, type_id, name, description, icon, default_title, subtitle,
                  cover_color, cover_media_id, wide_mode, properties_json, tag_ids_json,
                  collection_ids_json, blocks_json, sort_order, hlc, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
                params![
                    &tid,
                    &input.space_id,
                    &input.type_id,
                    &name,
                    input.description.trim(),
                    &icon,
                    input.default_title.trim(),
                    input.subtitle.trim(),
                    &cover_color,
                    &cover_media_id,
                    if wide_mode { 1 } else { 0 },
                    &props_str,
                    &tags_str,
                    &cols_str,
                    &blocks_str,
                    sort_order,
                    &hlc,
                    &now,
                    &now
                ],
            )?;
            tid
        };

        sync_template_asset_refs_conn(
            &sp,
            &input.space_id,
            &id,
            cover_media_id.as_deref(),
            &props_val,
            &clean_blocks,
        )?;

        if let Some(make_default) = input.set_as_default {
            if make_default {
                sp.execute(
                    "UPDATE object_types SET default_template_id = ?1, hlc = ?2, updated_at = ?3
                     WHERE id = ?4 AND space_id = ?5",
                    params![&id, &hlc, &now, &input.type_id, &input.space_id],
                )?;
            } else {
                sp.execute(
                    "UPDATE object_types SET default_template_id = NULL, hlc = ?1, updated_at = ?2
                     WHERE id = ?3 AND space_id = ?4 AND default_template_id = ?5",
                    params![&hlc, &now, &input.type_id, &input.space_id, &id],
                )?;
            }
            record_sync_change_conn(
                &sp,
                "object_type",
                &input.type_id,
                Some(&input.space_id),
                ChangeOp::Upsert,
                &hlc,
            )?;
        }

        record_sync_change_conn(
            &sp,
            "object_template",
            &id,
            Some(&input.space_id),
            ChangeOp::Upsert,
            &hlc,
        )?;
        sp.commit()?;

        self.get_template(&id)
    }

    /// Partial metadata & properties patch for an existing template without touching `blocks_json`.
    /// Eliminates race conditions between debounced metadata inputs and ProseMirror block saves.
    pub fn update_template_meta(&mut self, input: UpdateTemplateMetaInput) -> AppResult<ObjectTemplate> {
        let sql = format!("SELECT {SELECT_TEMPLATE_COLS} FROM object_templates WHERE id = ?1");
        let existing = self
            .conn
            .prepare_cached(&sql)?
            .query_row(params![&input.id], map_template_full_row)
            .optional()?
            .ok_or_else(|| AppError::NotFound("template".into()))?;

        let type_id = match input.type_id {
            Some(ref tid) if !tid.trim().is_empty() => {
                let clean_tid = tid.trim().to_string();
                let type_exists: bool = self
                    .conn
                    .prepare_cached(
                        "SELECT EXISTS(SELECT 1 FROM object_types WHERE id = ?1 AND space_id = ?2)",
                    )?
                    .query_row(params![&clean_tid, &existing.space_id], |r| {
                        Ok(r.get::<_, i64>(0)? != 0)
                    })?;
                if !type_exists {
                    return Err(AppError::NotFound("object type".into()));
                }
                clean_tid
            }
            _ => existing.type_id.clone(),
        };

        let name = match input.name {
            Some(ref n) if !n.trim().is_empty() => {
                security::validate_non_empty(n, 80, "template name")?
            }
            _ => existing.name.clone(),
        };

        let icon = match input.icon {
            Some(ref ic) if !ic.trim().is_empty() => {
                security::validate_non_empty(ic, 40, "icon")?
            }
            _ => existing.icon.clone(),
        };

        let description = match input.description {
            Some(ref d) => {
                security::validate_text_len(d, 400, "description")?;
                d.trim().to_string()
            }
            None => existing.description.clone(),
        };

        let default_title = match input.default_title {
            Some(ref dt) => {
                security::validate_text_len(dt, 240, "default title")?;
                dt.trim().to_string()
            }
            None => existing.default_title.clone(),
        };

        let subtitle = match input.subtitle {
            Some(ref sub) => {
                security::validate_text_len(sub, 500, "subtitle")?;
                sub.trim().to_string()
            }
            None => existing.subtitle.clone(),
        };

        let cover_color = match input.cover_color {
            Some(Some(c)) if !c.trim().is_empty() => Some(security::validate_color(&c)?),
            Some(_) => None,
            None => existing.cover_color.clone(),
        };

        let cover_media_id = match input.cover_media_id {
            Some(Some(cid)) if !cid.trim().is_empty() => Some(cid.trim().to_string()),
            Some(_) => None,
            None => existing.cover_media_id.clone(),
        };

        if let Some(ref cid) = cover_media_id {
            let valid_cover: bool = self
                .conn
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM file_assets WHERE id = ?1 AND space_id = ?2 AND protection = 0)",
                )?
                .query_row(params![cid, &existing.space_id], |r| Ok(r.get::<_, i64>(0)? != 0))?;
            if !valid_cover {
                return Err(AppError::Validation(
                    "テンプレートのカバー画像は通常保護区分（非機密）のファイルのみ指定できます。".into(),
                ));
            }
        }

        let wide_mode = input.wide_mode.unwrap_or(existing.wide_mode);
        let props_val = match input.properties {
            Some(p) if p.is_object() => p,
            Some(_) => json!({}),
            None => existing.properties.clone(),
        };
        let tag_ids = match input.tag_ids {
            Some(ref raw) => self.filter_existing_tag_ids(&existing.space_id, raw)?,
            None => existing.tag_ids.clone(),
        };
        let collection_ids = match input.collection_ids {
            Some(ref raw) => self.filter_existing_collection_ids(&existing.space_id, raw)?,
            None => existing.collection_ids.clone(),
        };
        let sort_order = input.sort_order.unwrap_or(existing.sort_order);

        let props_str = serde_json::to_string(&props_val)?;
        let tags_str = serde_json::to_string(&tag_ids)?;
        let cols_str = serde_json::to_string(&collection_ids)?;
        let now = now_iso();
        let hlc = self.hlc.tick();

        let sp = self.conn.savepoint()?;
        sp.execute(
            "UPDATE object_templates
             SET type_id = ?1, name = ?2, description = ?3, icon = ?4, default_title = ?5,
                 subtitle = ?6, cover_color = ?7, cover_media_id = ?8, wide_mode = ?9,
                 properties_json = ?10, tag_ids_json = ?11, collection_ids_json = ?12,
                 sort_order = ?13, hlc = ?14, updated_at = ?15
             WHERE id = ?16 AND space_id = ?17",
            params![
                &type_id,
                &name,
                &description,
                &icon,
                &default_title,
                &subtitle,
                &cover_color,
                &cover_media_id,
                if wide_mode { 1 } else { 0 },
                &props_str,
                &tags_str,
                &cols_str,
                sort_order,
                &hlc,
                &now,
                &existing.id,
                &existing.space_id,
            ],
        )?;

        if existing.type_id != type_id {
            sp.execute(
                "UPDATE object_types SET default_template_id = NULL, hlc = ?1, updated_at = ?2
                 WHERE id = ?3 AND default_template_id = ?4",
                params![&hlc, &now, &existing.type_id, &existing.id],
            )?;
            record_sync_change_conn(
                &sp,
                "object_type",
                &existing.type_id,
                Some(&existing.space_id),
                ChangeOp::Upsert,
                &hlc,
            )?;
        }

        sync_template_asset_refs_conn(
            &sp,
            &existing.space_id,
            &existing.id,
            cover_media_id.as_deref(),
            &props_val,
            &existing.blocks,
        )?;
        record_sync_change_conn(
            &sp,
            "object_template",
            &existing.id,
            Some(&existing.space_id),
            ChangeOp::Upsert,
            &hlc,
        )?;
        sp.commit()?;

        self.get_template(&existing.id)
    }

    /// Dedicated block-only persistence for templates (used directly by `BlockEditor` when `ownerKind == "template"`).
    /// Never overwrites template metadata, default title, properties, or tags.
    pub fn save_template_blocks(
        &mut self,
        template_id: &str,
        blocks: Vec<BlockInput>,
    ) -> AppResult<ObjectTemplate> {
        let row: Option<(String, Option<String>, String)> = self
            .conn
            .prepare_cached(
                "SELECT space_id, cover_media_id, properties_json FROM object_templates WHERE id = ?1",
            )?
            .query_row(params![template_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let Some((space_id, cover_media_id, props_raw)) = row else {
            return Err(AppError::NotFound("template".into()));
        };
        let props_val: Value = serde_json::from_str(&props_raw).unwrap_or_else(|_| json!({}));

        let mut clean_blocks: Vec<BlockInput> = Vec::with_capacity(blocks.len().max(1));
        for b in &blocks {
            let btype = security::validate_block_type(&b.block_type)?;
            security::validate_text_len(&b.content, 50_000, "block content")?;
            clean_blocks.push(BlockInput {
                id: b.id.clone(),
                sort_key: None,
                block_type: btype.to_string(),
                content: b.content.clone(),
                props: b.props.clone(),
            });
        }
        if clean_blocks.is_empty() {
            clean_blocks.push(BlockInput {
                id: None,
                sort_key: None,
                block_type: "paragraph".into(),
                content: String::new(),
                props: json!({}),
            });
        }

        let blocks_str = serde_json::to_string(&clean_blocks)?;
        let now = now_iso();
        let hlc = self.hlc.tick();

        let sp = self.conn.savepoint()?;
        sp.execute(
            "UPDATE object_templates
             SET blocks_json = ?1, hlc = ?2, updated_at = ?3
             WHERE id = ?4 AND space_id = ?5",
            params![&blocks_str, &hlc, &now, template_id, &space_id],
        )?;
        sync_template_asset_refs_conn(
            &sp,
            &space_id,
            template_id,
            cover_media_id.as_deref(),
            &props_val,
            &clean_blocks,
        )?;
        record_sync_change_conn(
            &sp,
            "object_template",
            template_id,
            Some(&space_id),
            ChangeOp::Upsert,
            &hlc,
        )?;
        sp.commit()?;

        self.get_template(template_id)
    }

    pub fn duplicate_template(&mut self, template_id: &str) -> AppResult<ObjectTemplate> {
        let orig = self.get_template(template_id)?;
        let copy_name = {
            let candidate = format!("{} (Copy)", orig.name);
            if candidate.chars().count() <= 80 {
                candidate
            } else {
                orig.name.chars().take(73).collect::<String>() + " (Copy)"
            }
        };
        self.upsert_template(UpsertTemplateInput {
            id: None,
            space_id: orig.space_id,
            type_id: orig.type_id,
            name: copy_name,
            description: orig.description,
            icon: orig.icon,
            default_title: orig.default_title,
            subtitle: orig.subtitle,
            cover_color: Some(orig.cover_color),
            cover_media_id: Some(orig.cover_media_id),
            wide_mode: Some(orig.wide_mode),
            properties: orig.properties,
            tag_ids: Some(orig.tag_ids),
            collection_ids: Some(orig.collection_ids),
            blocks: orig
                .blocks
                .into_iter()
                .map(|mut b| {
                    b.id = None;
                    b.sort_key = None;
                    b
                })
                .collect(),
            sort_order: None,
            set_as_default: Some(false),
        })
    }

    pub fn set_default_template(
        &mut self,
        space_id: &str,
        type_id: &str,
        template_id: Option<&str>,
    ) -> AppResult<ObjectType> {
        let cleaned_tpl = template_id.map(str::trim).filter(|s| !s.is_empty());
        if let Some(tid) = cleaned_tpl {
            let valid: bool = self
                .conn
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM object_templates WHERE id = ?1 AND space_id = ?2 AND type_id = ?3)",
                )?
                .query_row(params![tid, space_id, type_id], |r| Ok(r.get::<_, i64>(0)? != 0))?;
            if !valid {
                return Err(AppError::Validation(
                    "指定されたテンプレートはこの Object Type に属していません。".into(),
                ));
            }
        }
        let now = now_iso();
        let hlc = self.hlc.tick();
        let tx = self.conn.transaction()?;
        let changed = tx.execute(
            "UPDATE object_types SET default_template_id = ?1, hlc = ?2, updated_at = ?3
             WHERE id = ?4 AND space_id = ?5",
            params![cleaned_tpl, &hlc, &now, type_id, space_id],
        )?;
        if changed == 0 {
            return Err(AppError::NotFound("object type".into()));
        }
        record_sync_change_conn(&tx, "object_type", type_id, Some(space_id), ChangeOp::Upsert, &hlc)?;
        tx.commit()?;

        self.list_object_types(space_id)?
            .into_iter()
            .find(|ot| ot.id == type_id)
            .ok_or_else(|| AppError::NotFound("object type".into()))
    }

    pub fn delete_template(&mut self, template_id: &str) -> AppResult<()> {
        let meta: Option<(String, String)> = self
            .conn
            .prepare_cached("SELECT space_id, type_id FROM object_templates WHERE id = ?1")?
            .query_row(params![template_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((space_id, type_id)) = meta else {
            return Ok(());
        };

        let now = now_iso();
        let hlc = self.hlc.tick();
        let tx = self.conn.transaction()?;

        // Clear default_template_id and any weekdayTemplateIds pointing to this template
        tx.execute(
            "UPDATE object_types SET default_template_id = NULL, hlc = ?1, updated_at = ?2
             WHERE id = ?3 AND default_template_id = ?4",
            params![&hlc, &now, &type_id, template_id],
        )?;
        if let Ok(raw_ui) = tx
            .prepare_cached("SELECT ui_config_json FROM object_types WHERE id = ?1")?
            .query_row(params![&type_id], |r| r.get::<_, String>(0))
            && let Ok(mut ui_val) = serde_json::from_str::<Value>(&raw_ui)
            && let Some(wk_map) = ui_val
                .as_object_mut()
                .and_then(|m| m.get_mut("weekdayTemplateIds"))
                .and_then(|v| v.as_object_mut())
        {
            let before_len = wk_map.len();
            wk_map.retain(|_, v| v.as_str() != Some(template_id));
            if wk_map.len() != before_len {
                let next_ui = serde_json::to_string(&ui_val)?;
                tx.execute(
                    "UPDATE object_types SET ui_config_json = ?1, updated_at = ?2 WHERE id = ?3",
                    params![next_ui, &now, &type_id],
                )?;
            }
        }

        tx.execute("DELETE FROM object_templates WHERE id = ?1", params![template_id])?;
        record_sync_change_conn(
            &tx,
            "object_template",
            template_id,
            Some(&space_id),
            ChangeOp::Delete,
            &hlc,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Save an existing Object as a reusable Template, enforcing the Normal/Confidential cryptographic boundary.
    pub fn save_object_as_template(
        &mut self,
        input: SaveObjectAsTemplateInput,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectTemplate> {
        let detail = self.get_object_detail(&input.object_id, dek)?;
        let obj = detail.object;

        if obj.is_confidential && !input.allow_declassify_confidential {
            return Err(AppError::Validation(
                "機密オブジェクトをテンプレートとして保存するには、通常領域（非機密）への変換確認が必要です。".into(),
            ));
        }

        let mut cover_media_id = if input.include_cover {
            obj.cover_media_id.clone()
        } else {
            None
        };
        let cover_color = if input.include_cover {
            obj.cover_color.clone()
        } else {
            None
        };
        let mut properties = if input.include_properties {
            obj.properties.clone()
        } else {
            json!({})
        };
        // Strip per-file primaryAssetId when saving a standalone File object as a template
        if let Some(pmap) = properties.as_object_mut() {
            pmap.remove("primaryAssetId");
        }

        let mut blocks: Vec<BlockInput> = detail
            .blocks
            .into_iter()
            .map(|b| BlockInput {
                id: None,
                sort_key: None,
                block_type: b.block_type,
                content: b.content,
                props: b.props,
            })
            .collect();

        // If source object was confidential (`protection = 1`) and user explicitly approved declassification,
        // clone any referenced assets into the normal (`protection = 0`) domain so template asset refs succeed!
        if obj.is_confidential {
            let mut conf_assets: HashSet<String> = HashSet::new();
            if let Some(ref cid) = cover_media_id {
                conf_assets.insert(cid.clone());
            }
            collect_props_asset_ids(&properties, &mut conf_assets);
            for b in &blocks {
                if matches!(b.block_type.as_str(), "image" | "attachment") {
                    collect_props_asset_ids(&b.props, &mut conf_assets);
                }
            }

            let mut remap: HashMap<String, String> = HashMap::new();
            for old_aid in conf_assets {
                let new_aid =
                    self.clone_asset_to_protection_domain(&obj.space_id, &old_aid, false)?;
                if new_aid != old_aid {
                    remap.insert(old_aid, new_aid);
                }
            }
            if let Some(ref cid) = cover_media_id
                && let Some(new_cid) = remap.get(cid)
            {
                cover_media_id = Some(new_cid.clone());
            }
            remap_props_assets(&mut properties, &remap);
            for b in &mut blocks {
                if matches!(b.block_type.as_str(), "image" | "attachment") {
                    remap_props_assets(&mut b.props, &remap);
                }
            }
        }

        let default_title = input.default_title.unwrap_or_default();

        self.upsert_template(UpsertTemplateInput {
            id: None,
            space_id: obj.space_id,
            type_id: obj.type_id,
            name: input.name,
            description: input.description,
            icon: obj.icon.unwrap_or(obj.type_icon),
            default_title,
            subtitle: obj.subtitle,
            cover_color: Some(cover_color),
            cover_media_id: Some(cover_media_id),
            wide_mode: Some(obj.wide_mode),
            properties,
            tag_ids: Some(if input.include_tags { obj.tag_ids } else { vec![] }),
            collection_ids: Some(if input.include_collections {
                obj.collection_ids
            } else {
                vec![]
            }),
            blocks,
            sort_order: None,
            set_as_default: Some(input.set_as_default),
        })
    }

    /// Remap a template's normal (`protection = 0`) assets into the confidential (`protection = 1`) domain when
    /// instantiating or applying a template onto a confidential object.
    pub(super) fn remap_template_assets_for_confidential(
        &mut self,
        space_id: &str,
        cover_media_id: &mut Option<String>,
        properties: &mut Value,
        blocks: &mut [BlockInput],
    ) -> AppResult<HashMap<String, FileAssetSummary>> {
        let mut src_assets: HashSet<String> = HashSet::new();
        if let Some(cid) = cover_media_id.as_ref() {
            src_assets.insert(cid.clone());
        }
        collect_props_asset_ids(properties, &mut src_assets);
        for b in blocks.iter() {
            if matches!(b.block_type.as_str(), "image" | "attachment") {
                collect_props_asset_ids(&b.props, &mut src_assets);
            }
        }
        if src_assets.is_empty() {
            return Ok(HashMap::new());
        }

        let mut remap: HashMap<String, String> = HashMap::new();
        let mut out_summaries: HashMap<String, FileAssetSummary> = HashMap::new();
        let store_online = self.verify_store_online();

        for old_aid in src_assets {
            let new_aid = self.clone_asset_to_protection_domain(space_id, &old_aid, true)?;
            if let Ok(access) =
                self.load_authorized_blob_by_asset_id(&new_aid, space_id, true, store_online)
            {
                out_summaries.insert(new_aid.clone(), access.summary);
            }
            if new_aid != old_aid {
                remap.insert(old_aid, new_aid);
            }
        }

        if let Some(cid) = cover_media_id.as_ref()
            && let Some(next_cid) = remap.get(cid)
        {
            *cover_media_id = Some(next_cid.clone());
        }
        remap_props_assets(properties, &remap);
        for b in blocks.iter_mut() {
            if matches!(b.block_type.as_str(), "image" | "attachment") {
                remap_props_assets(&mut b.props, &remap);
            }
        }
        Ok(out_summaries)
    }

    pub fn create_object_from_template(
        &mut self,
        template_id: &str,
        title_override: Option<String>,
        daily_date: Option<String>,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectDetail> {
        let tpl = self.get_template(template_id)?;
        let valid_daily = match daily_date {
            Some(ref d) if !d.trim().is_empty() => Some(security::validate_date_yyyy_mm_dd(d)?),
            _ => None,
        };
        let lang = self.active_language_code();
        let ctx = TemplateVarContext::for_date_str(valid_daily.as_deref(), lang);

        let title = if let Some(ov) = title_override.filter(|s| !s.trim().is_empty()) {
            resolve_template_variables(ov.trim(), &ctx)
        } else if !tpl.default_title.trim().is_empty() {
            resolve_template_variables(tpl.default_title.trim(), &ctx)
        } else if let Some(ref dd) = valid_daily {
            format_daily_title(dd)
        } else {
            "Untitled".to_string()
        };

        let subtitle = resolve_template_variables(&tpl.subtitle, &ctx);
        let properties = resolve_template_properties(&tpl.properties, &ctx);
        let fresh_blocks = resolve_template_blocks(&tpl.blocks, &ctx);
        let tag_ids = self.filter_existing_tag_ids(&tpl.space_id, &tpl.tag_ids)?;
        let collection_ids =
            self.filter_existing_collection_ids(&tpl.space_id, &tpl.collection_ids)?;

        let id = self.create_object_id_with_options(
            CreateObjectInput {
                space_id: tpl.space_id,
                type_id: tpl.type_id,
                title,
                subtitle: if subtitle.is_empty() {
                    None
                } else {
                    Some(subtitle)
                },
                icon: Some(tpl.icon),
                cover_color: tpl.cover_color,
                cover_media_id: tpl.cover_media_id,
                daily_date: valid_daily,
                properties: Some(properties),
                tag_ids: Some(tag_ids),
                collection_ids: Some(collection_ids),
                initial_blocks: if fresh_blocks.is_empty() {
                    None
                } else {
                    Some(fresh_blocks)
                },
            },
            false,
            true,
            tpl.wide_mode,
            dek,
        )?;
        self.get_object_detail(&id, dek)
    }

    /// Resolve which default template (weekday-specific first for Daily Notes, else `default_template_id`)
    /// applies to `(space_id, type_id)` on `daily_date`.
    pub fn resolve_effective_default_template_id(
        &self,
        space_id: &str,
        type_id: &str,
        daily_date: Option<&str>,
    ) -> AppResult<Option<String>> {
        let row: Option<(String, Option<String>, String)> = self
            .conn
            .prepare_cached(
                "SELECT slug, default_template_id, ui_config_json
                 FROM object_types WHERE id = ?1 AND space_id = ?2",
            )?
            .query_row(params![type_id, space_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        let Some((slug, default_tpl_id, ui_json)) = row else {
            return Ok(None);
        };

        if slug == "daily_note"
            && let Some(d_str) = daily_date
            && let Ok(nd) = NaiveDate::parse_from_str(d_str, "%Y-%m-%d")
            && let Ok(ui_val) = serde_json::from_str::<Value>(&ui_json)
        {
            // Sunday = 0 .. Saturday = 6 (matches JS `Date.getDay()`)
            let wd_key = nd.weekday().num_days_from_sunday().to_string();
            if let Some(wk_tid) = ui_val
                .get("weekdayTemplateIds")
                .and_then(|v| v.get(&wd_key))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let exists: bool = self
                    .conn
                    .prepare_cached(
                        "SELECT EXISTS(SELECT 1 FROM object_templates WHERE id = ?1 AND space_id = ?2 AND type_id = ?3)",
                    )?
                    .query_row(params![wk_tid, space_id, type_id], |r| {
                        Ok(r.get::<_, i64>(0)? != 0)
                    })?;
                if exists {
                    return Ok(Some(wk_tid.to_string()));
                }
            }
        }

        if let Some(tid) = default_tpl_id.filter(|s| !s.trim().is_empty()) {
            let exists: bool = self
                .conn
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM object_templates WHERE id = ?1 AND space_id = ?2 AND type_id = ?3)",
                )?
                .query_row(params![&tid, space_id, type_id], |r| {
                    Ok(r.get::<_, i64>(0)? != 0)
                })?;
            if exists {
                return Ok(Some(tid));
            }
        }
        Ok(None)
    }

    /// Apply a template onto an existing object (empty object 1-click starter OR existing page append with auto revision checkpoint).
    pub fn apply_template_to_object(
        &mut self,
        input: ApplyTemplateInput,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectDetail> {
        let mut existing = self.get_object_summary_unmasked(&input.object_id, dek)?;
        if existing.is_confidential && dek.is_none() {
            return Err(AppError::VaultLocked);
        }
        let cur_blocks = self.load_blocks(&input.object_id, dek)?;
        let tpl = self.get_template(&input.template_id)?;
        if tpl.space_id != existing.space_id {
            return Err(AppError::Validation(
                "異なるスペースのテンプレートは適用できません。".into(),
            ));
        }

        let lang = self.active_language_code();
        let ctx = TemplateVarContext::for_date_str(existing.daily_date.as_deref(), lang);

        let mut tpl_cover_media = tpl.cover_media_id.clone();
        let mut tpl_props = resolve_template_properties(&tpl.properties, &ctx);
        let mut tpl_blocks = resolve_template_blocks(&tpl.blocks, &ctx);

        if existing.is_confidential {
            self.remap_template_assets_for_confidential(
                &existing.space_id,
                &mut tpl_cover_media,
                &mut tpl_props,
                &mut tpl_blocks,
            )?;
        }

        let is_cur_empty = cur_blocks.is_empty()
            || (cur_blocks.len() == 1
                && cur_blocks[0].block_type == "paragraph"
                && cur_blocks[0].content.trim().is_empty());

        let replace_blocks = match input.mode.as_deref() {
            Some("replace") => true,
            Some("append") => false,
            _ => is_cur_empty,
        };

        let now = now_iso();
        let hlc = self.hlc.tick();

        // Capture mandatory pre-apply safety revision whenever existing object already had content
        let pre_checkpoint = if !is_cur_empty {
            let cur_props_str = serde_json::to_string(&existing.properties)?;
            let cur_block_inputs: Vec<BlockInput> = cur_blocks
                .iter()
                .map(|b| BlockInput {
                    id: Some(b.id.clone()),
                    sort_key: Some(b.sort_key.clone()),
                    block_type: b.block_type.clone(),
                    content: b.content.clone(),
                    props: b.props.clone(),
                })
                .collect();
            let cur_blocks_json = serde_json::to_string(&cur_block_inputs)?;
            let summary = if existing.is_confidential {
                "[Encrypted revision]".to_string()
            } else {
                let preview: String = cur_blocks
                    .iter()
                    .map(|b| strip_mention_markup(&b.content))
                    .filter(|s| !s.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                truncate_snippet(&format!("テンプレート適用前: {preview}"), 120)
            };
            Some((
                encrypt_field_if_conf(
                    existing.is_confidential,
                    dek,
                    &existing.id,
                    "rev_title",
                    &existing.title,
                )?,
                encrypt_field_if_conf(
                    existing.is_confidential,
                    dek,
                    &existing.id,
                    "rev_subtitle",
                    &existing.subtitle,
                )?,
                encrypt_field_if_conf(
                    existing.is_confidential,
                    dek,
                    &existing.id,
                    "rev_properties",
                    &cur_props_str,
                )?,
                encrypt_field_if_conf(
                    existing.is_confidential,
                    dek,
                    &existing.id,
                    "rev_blocks",
                    &cur_blocks_json,
                )?,
                cur_block_inputs.len() as i64,
                summary,
                cur_props_str,
                cur_block_inputs,
            ))
        } else {
            None
        };

        // Merge title, subtitle, icon, cover, wide_mode, properties, tags, collections
        if existing.daily_date.is_none()
            && is_effectively_untitled(&existing.title)
            && !tpl.default_title.trim().is_empty()
        {
            let next_t = resolve_template_variables(tpl.default_title.trim(), &ctx);
            if !next_t.trim().is_empty() {
                security::validate_text_len(&next_t, 240, "title")?;
                existing.title = next_t;
            }
        }
        if existing.subtitle.trim().is_empty() && !tpl.subtitle.trim().is_empty() {
            let next_sub = resolve_template_variables(tpl.subtitle.trim(), &ctx);
            security::validate_text_len(&next_sub, 500, "subtitle")?;
            existing.subtitle = next_sub;
        }
        if existing.icon.is_none() && !tpl.icon.trim().is_empty() {
            existing.icon = Some(tpl.icon.clone());
        }
        if existing.cover_media_id.is_none() && tpl_cover_media.is_some() {
            existing.cover_media_id = tpl_cover_media;
        }
        if let Some(ref c) = tpl.cover_color
            && is_cur_empty
        {
            existing.cover_color = Some(c.clone());
        }
        if is_cur_empty && tpl.wide_mode {
            existing.wide_mode = true;
        }

        let raw_phlcs: String = self
            .conn
            .prepare_cached("SELECT prop_hlcs_json FROM objects WHERE id = ?1")?
            .query_row(params![&existing.id], |r| r.get(0))
            .unwrap_or_else(|_| "{}".into());
        let mut prop_hlcs: std::collections::BTreeMap<String, String> =
            serde_json::from_str(&raw_phlcs).unwrap_or_default();

        if let (Some(cur_map), Some(tpl_map)) =
            (existing.properties.as_object_mut(), tpl_props.as_object())
        {
            for (k, tv) in tpl_map {
                let should_fill = match cur_map.get(k) {
                    None | Some(Value::Null) => true,
                    Some(Value::String(s)) => s.trim().is_empty(),
                    Some(Value::Array(arr)) => arr.is_empty(),
                    _ => false,
                };
                if should_fill {
                    cur_map.insert(k.clone(), tv.clone());
                    prop_hlcs.insert(k.clone(), hlc.clone());
                }
            }
        }

        let valid_tpl_tags = self.filter_existing_tag_ids(&existing.space_id, &tpl.tag_ids)?;
        let valid_tpl_cols =
            self.filter_existing_collection_ids(&existing.space_id, &tpl.collection_ids)?;

        let combined_blocks: Vec<BlockInput> = if replace_blocks {
            tpl_blocks
        } else {
            let mut merged: Vec<BlockInput> = cur_blocks
                .iter()
                .map(|b| BlockInput {
                    id: Some(b.id.clone()),
                    sort_key: Some(b.sort_key.clone()),
                    block_type: b.block_type.clone(),
                    content: b.content.clone(),
                    props: b.props.clone(),
                })
                .collect();
            merged.extend(tpl_blocks);
            merged
        };

        let prepared = prepare_blocks_payload(
            &existing.id,
            existing.is_confidential,
            dek,
            combined_blocks,
        )?;

        let props_plain = serde_json::to_string(&existing.properties)?;
        let prop_hlcs_str = serde_json::to_string(&prop_hlcs)?;
        let stored_title = encrypt_field_if_conf(
            existing.is_confidential,
            dek,
            &existing.id,
            "title",
            &existing.title,
        )?;
        let stored_sub = encrypt_field_if_conf(
            existing.is_confidential,
            dek,
            &existing.id,
            "subtitle",
            &existing.subtitle,
        )?;
        let stored_props = encrypt_field_if_conf(
            existing.is_confidential,
            dek,
            &existing.id,
            "properties",
            &props_plain,
        )?;

        let mut stored_blocks = Vec::with_capacity(prepared.blocks.len());
        for b in prepared.blocks {
            let stored_content = encrypt_field_if_conf(
                existing.is_confidential,
                dek,
                &existing.id,
                "block_content",
                &b.plain_content,
            )?;
            let stored_b_props = encrypt_field_if_conf(
                existing.is_confidential,
                dek,
                &existing.id,
                "block_props",
                &b.plain_props,
            )?;
            stored_blocks.push((
                b.id,
                b.position,
                b.sort_key,
                b.block_type,
                stored_content,
                stored_b_props,
                b.plain_props,
            ));
        }

        let block_refs: Vec<PreparedBlockRef<'_>> = stored_blocks
            .iter()
            .map(|(bid, _, _, btype, _, _, plain_p)| PreparedBlockRef {
                id: bid.as_str(),
                block_type: btype.as_str(),
                plain_props: plain_p.as_str(),
            })
            .collect();
        let desired_slots = extract_object_asset_slots(
            existing.cover_media_id.as_deref(),
            &existing.properties,
            &block_refs,
        );

        let tx = self.conn.transaction()?;

        if let Some((rt, rs, rp, rb, bcnt, summary, cur_props_str, cur_block_inputs)) =
            pre_checkpoint
        {
            let rev_id = new_id();
            tx.prepare_cached(
                "INSERT INTO object_revisions
                 (id, object_id, revision, title, subtitle, properties_json, blocks_json, block_count, is_confidential, is_conflict_backup, summary, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, ?11)",
            )?
            .execute(params![
                &rev_id,
                &existing.id,
                existing.revision,
                rt,
                rs,
                rp,
                rb,
                bcnt,
                if existing.is_confidential { 1 } else { 0 },
                summary,
                &now
            ])?;
            sync_revision_asset_refs_conn(
                &tx,
                &existing.space_id,
                &rev_id,
                existing.is_confidential,
                existing.cover_media_id.as_deref(),
                &cur_props_str,
                &cur_block_inputs,
            )?;
        }

        sync_object_asset_refs_conn(
            &tx,
            &existing.space_id,
            &existing.id,
            existing.is_confidential,
            &desired_slots,
            &hlc,
        )?;

        tx.prepare_cached(
            "UPDATE objects
             SET title = ?1, subtitle = ?2, icon = ?3, cover_color = ?4, cover_media_id = ?5,
                 wide_mode = ?6, properties_json = ?7, prop_hlcs_json = ?8,
                 word_count = ?9, excerpt = ?10, revision = revision + 1, hlc = ?11, updated_at = ?12
             WHERE id = ?13",
        )?
        .execute(params![
            stored_title,
            stored_sub,
            &existing.icon,
            &existing.cover_color,
            &existing.cover_media_id,
            if existing.wide_mode { 1 } else { 0 },
            stored_props,
            prop_hlcs_str,
            prepared.word_count,
            prepared.excerpt,
            &hlc,
            &now,
            &existing.id
        ])?;

        // Record tombstones for replaced empty blocks if their IDs changed
        let new_id_set: HashSet<&str> = stored_blocks.iter().map(|(bid, ..)| bid.as_str()).collect();
        for old_b in &cur_blocks {
            if !new_id_set.contains(old_b.id.as_str()) {
                record_sync_change_conn(
                    &tx,
                    "block",
                    &old_b.id,
                    Some(&existing.space_id),
                    ChangeOp::Delete,
                    &hlc,
                )?;
            }
        }

        tx.prepare_cached("DELETE FROM blocks WHERE object_id = ?1")?
            .execute(params![&existing.id])?;
        {
            let mut bstmt = tx.prepare_cached(
                "INSERT INTO blocks (id, object_id, position, sort_key, block_type, content, props_json, hlc, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            for (bid, pos, skey, btype, content, props_str, _) in &stored_blocks {
                bstmt.execute(params![
                    bid,
                    &existing.id,
                    pos,
                    skey,
                    btype,
                    content,
                    props_str,
                    &hlc,
                    &now,
                    &now
                ])?;
                record_sync_change_conn(
                    &tx,
                    "block",
                    bid,
                    Some(&existing.space_id),
                    ChangeOp::Upsert,
                    &hlc,
                )?;
            }
        }

        {
            let mut tstmt = tx.prepare_cached(
                "INSERT OR IGNORE INTO object_tags (object_id, tag_id, hlc) VALUES (?1, ?2, ?3)",
            )?;
            for tid in &valid_tpl_tags {
                if tstmt.execute(params![&existing.id, tid, &hlc])? > 0 {
                    record_sync_change_conn(
                        &tx,
                        "object_tag",
                        &format!("{}:{tid}", existing.id),
                        Some(&existing.space_id),
                        ChangeOp::Upsert,
                        &hlc,
                    )?;
                }
            }
        }
        {
            let mut cstmt = tx.prepare_cached(
                "INSERT OR IGNORE INTO collection_objects (collection_id, object_id, position, hlc) VALUES (?1, ?2, 0, ?3)",
            )?;
            for cid in &valid_tpl_cols {
                if cstmt.execute(params![cid, &existing.id, &hlc])? > 0 {
                    record_sync_change_conn(
                        &tx,
                        "collection_object",
                        &format!("{cid}:{}", existing.id),
                        Some(&existing.space_id),
                        ChangeOp::Upsert,
                        &hlc,
                    )?;
                }
            }
        }

        let mut all_links = prepared.extracted_links;
        let link_ctx = if !prepared.fts_body.trim().is_empty() {
            prepared.fts_body.as_str()
        } else {
            existing.title.as_str()
        };
        all_links.extend(extract_property_links(
            &existing.id,
            existing.is_confidential,
            dek,
            &existing.properties,
            link_ctx,
        )?);
        sync_object_links_conn(&tx, &existing.space_id, &existing.id, all_links, &now)?;
        write_object_fts_conn(
            &tx,
            &existing.id,
            &existing.space_id,
            &existing.title,
            &existing.subtitle,
            &prepared.fts_body,
            existing.is_confidential,
        )?;
        record_sync_change_conn(
            &tx,
            "object",
            &existing.id,
            Some(&existing.space_id),
            ChangeOp::Upsert,
            &hlc,
        )?;
        tx.commit()?;

        let _ = rebuild_object_fts_conn(&self.conn, &existing.id, dek);
        self.get_object_detail(&existing.id, dek)
    }

    /// Expand a template's blocks (with variable resolution & confidential asset domain migration if needed)
    /// for inline `/template` insertion at the caret inside `BlockEditor`.
    pub fn expand_template_for_editor(
        &mut self,
        object_id: Option<&str>,
        template_id: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ExpandTemplateBlocksResult> {
        let mut tpl = self.get_template(template_id)?;
        let (daily_date, is_conf) = if let Some(oid) = object_id.filter(|s| !s.trim().is_empty()) {
            let row: Option<(String, Option<String>, bool)> = self
                .conn
                .prepare_cached(
                    "SELECT space_id, daily_date, is_confidential FROM objects WHERE id = ?1",
                )?
                .query_row(params![oid], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0))
                })
                .optional()?;
            if let Some((obj_space, dd, conf)) = row {
                if obj_space != tpl.space_id {
                    return Err(AppError::Validation(
                        "異なるスペースのテンプレートは展開できません。".into(),
                    ));
                }
                if conf && dek.is_none() {
                    return Err(AppError::VaultLocked);
                }
                (dd, conf)
            } else {
                (None, false)
            }
        } else {
            (None, false)
        };

        let lang = self.active_language_code();
        let ctx = TemplateVarContext::for_date_str(daily_date.as_deref(), lang);
        let mut blocks = resolve_template_blocks(&tpl.blocks, &ctx);

        let asset_refs = if is_conf {
            let mut dummy_cover = None;
            let mut dummy_props = json!({});
            self.remap_template_assets_for_confidential(
                &tpl.space_id,
                &mut dummy_cover,
                &mut dummy_props,
                &mut blocks,
            )?
        } else {
            std::mem::take(&mut tpl.asset_refs)
        };

        let tag_ids = self.filter_existing_tag_ids(&tpl.space_id, &tpl.tag_ids)?;
        Ok(ExpandTemplateBlocksResult {
            blocks,
            asset_refs,
            tag_ids,
        })
    }

    /// Build a read-only in-memory preview of a brand-new object (or Daily Note) draft
    /// with default/explicit template variables resolved, without writing any row or
    /// sync changelog entry to SQLite.
    pub fn preview_object_draft(
        &self,
        input: PreviewObjectDraftInput,
    ) -> AppResult<ObjectDraftPreview> {
        let valid_daily = match input.daily_date {
            Some(ref d) if !d.trim().is_empty() => Some(security::validate_date_yyyy_mm_dd(d)?),
            _ => None,
        };

        let explicit_tpl = if let Some(ref tid) = input.template_id
            && !tid.trim().is_empty()
        {
            let tpl = self.get_template(tid.trim())?;
            if tpl.space_id != input.space_id {
                return Err(AppError::Validation(
                    "異なるスペースのテンプレートは使用できません。".into(),
                ));
            }
            Some(tpl)
        } else {
            None
        };

        let target_type_id = if let Some(ref tpl) = explicit_tpl {
            tpl.type_id.clone()
        } else if let Some(ref tid) = input.type_id
            && !tid.trim().is_empty()
        {
            tid.trim().to_string()
        } else if valid_daily.is_some() {
            self.conn
                .prepare_cached(
                    "SELECT id FROM object_types WHERE space_id = ?1 AND slug = 'daily_note' LIMIT 1",
                )?
                .query_row(params![&input.space_id], |r| r.get::<_, String>(0))?
        } else {
            return Err(AppError::Validation(
                "typeId or templateId is required".into(),
            ));
        };

        let (type_slug, type_name, type_icon, type_color, ui_json): (
            String,
            String,
            String,
            String,
            String,
        ) = self
            .conn
            .prepare_cached(
                "SELECT slug, name, icon, color, ui_config_json
                 FROM object_types
                 WHERE id = ?1 AND space_id = ?2",
            )?
            .query_row(params![&target_type_id, &input.space_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .optional()?
            .ok_or_else(|| AppError::NotFound("object type".into()))?;

        let resolved_tpl: Option<ObjectTemplate> = if let Some(tpl) = explicit_tpl {
            Some(tpl)
        } else if !input.skip_default_template {
            let should_apply = if type_slug == "daily_note" {
                serde_json::from_str::<Value>(&ui_json)
                    .ok()
                    .and_then(|v| v.get("autoApplyDailyTemplate").and_then(|b| b.as_bool()))
                    .unwrap_or(false)
            } else {
                true
            };
            if should_apply {
                if let Some(def_tid) = self.resolve_effective_default_template_id(
                    &input.space_id,
                    &target_type_id,
                    if type_slug == "daily_note" {
                        valid_daily.as_deref()
                    } else {
                        None
                    },
                )? {
                    self.get_template(&def_tid).ok()
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        let lang = self.active_language_code();
        let ctx = TemplateVarContext::for_date_str(valid_daily.as_deref(), lang);

        let mut title = String::new();
        let mut subtitle = String::new();
        let mut icon: Option<String> = if type_slug == "daily_note" {
            Some("calendar".into())
        } else {
            None
        };
        let mut cover_color: Option<String> = if type_slug == "daily_note" {
            Some("#D97706".into())
        } else {
            Some(type_color.clone())
        };
        let mut cover_media_id: Option<String> = None;
        let mut wide_mode = false;
        let mut properties = json!({});
        let mut tag_ids: Vec<String> = Vec::new();
        let mut collection_ids: Vec<String> = Vec::new();
        let mut block_inputs: Vec<BlockInput> = Vec::new();
        let mut asset_refs: HashMap<String, FileAssetSummary> = HashMap::new();
        let mut source_template_id: Option<String> = None;

        if let Some(mut tpl) = resolved_tpl {
            source_template_id = Some(tpl.id.clone());
            if !tpl.default_title.trim().is_empty() {
                title = resolve_template_variables(tpl.default_title.trim(), &ctx);
            }
            if !tpl.subtitle.is_empty() {
                subtitle = resolve_template_variables(&tpl.subtitle, &ctx);
            }
            if !tpl.icon.trim().is_empty() {
                icon = Some(tpl.icon);
            }
            if tpl.cover_color.is_some() {
                cover_color = tpl.cover_color;
            }
            cover_media_id = tpl.cover_media_id;
            wide_mode = tpl.wide_mode;
            properties = resolve_template_properties(&tpl.properties, &ctx);
            tag_ids = self.filter_existing_tag_ids(&input.space_id, &tpl.tag_ids)?;
            collection_ids =
                self.filter_existing_collection_ids(&input.space_id, &tpl.collection_ids)?;
            block_inputs = resolve_template_blocks(&tpl.blocks, &ctx);
            asset_refs = std::mem::take(&mut tpl.asset_refs);
        }

        if let Some(ov) = input.title_override.filter(|s| !s.trim().is_empty()) {
            title = resolve_template_variables(ov.trim(), &ctx);
        } else if title.trim().is_empty()
            && let Some(ref dd) = valid_daily
        {
            title = format_daily_title(dd);
        }

        if block_inputs.is_empty() {
            block_inputs.push(BlockInput {
                id: None,
                sort_key: None,
                block_type: "paragraph".into(),
                content: String::new(),
                props: json!({}),
            });
        }

        let now = now_iso();
        let created_day = valid_daily.clone().unwrap_or_else(local_today_ymd);
        let mut blocks = Vec::with_capacity(block_inputs.len());
        let mut word_count: i64 = 0;
        let mut excerpt_parts: Vec<String> = Vec::new();
        for (idx, b) in block_inputs.into_iter().enumerate() {
            let plain = if b.block_type == "code" {
                b.content.clone()
            } else {
                strip_inline_markdown(&strip_mention_markup(&b.content))
            };
            if b.block_type != "attachment" && b.block_type != "image" && !plain.trim().is_empty() {
                word_count += count_words_bilingual(&plain);
                if excerpt_parts.len() < 4 {
                    excerpt_parts.push(plain.trim().to_string());
                }
            }
            blocks.push(Block {
                id: b.id.filter(|s| !s.trim().is_empty()).unwrap_or_else(new_id),
                object_id: String::new(),
                position: idx as i64,
                sort_key: String::new(),
                block_type: b.block_type,
                content: b.content,
                props: b.props,
                created_at: now.clone(),
                updated_at: now.clone(),
            });
        }
        let excerpt = truncate_snippet(&excerpt_parts.join(" "), 180);

        let object = ObjectSummary {
            id: String::new(),
            space_id: input.space_id,
            type_id: target_type_id,
            type_slug,
            type_name,
            type_icon,
            type_color,
            title,
            subtitle,
            icon,
            cover_color,
            cover_media_id,
            wide_mode,
            daily_date: valid_daily,
            properties,
            excerpt,
            pinned: false,
            is_confidential: false,
            is_deleted: false,
            deleted_at: None,
            word_count,
            backlink_count: 0,
            revision: 0,
            created_day,
            tag_ids,
            collection_ids,
            created_at: now.clone(),
            updated_at: now,
        };

        Ok(ObjectDraftPreview {
            detail: ObjectDetail {
                object,
                blocks,
                backlinks: Vec::new(),
                outgoing_links: Vec::new(),
                asset_refs,
                has_conflict_backups: false,
            },
            source_template_id,
        })
    }
}

/// Keep `object_templates.tag_ids_json` and inline `#tag` tokens inside `blocks_json` consistent
/// when tags are renamed, merged, or deleted in `taxonomy.rs`.
pub(super) fn sync_template_tag_mutation_conn(
    conn: &Connection,
    space_id: &str,
    remove_or_source_tag_id: Option<&str>,
    replacement_tag_id: Option<&str>,
    old_inline_name: Option<&str>,
    new_inline_name: Option<&str>,
    hlc: &str,
) -> AppResult<()> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, tag_ids_json, blocks_json FROM object_templates WHERE space_id = ?1",
    )?;
    let rows: Vec<(String, String, String)> = stmt
        .query_map(params![space_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let now = now_iso();
    for (tid, raw_tags, raw_blocks) in rows {
        let mut changed = false;
        let mut next_tags = parse_string_id_vec(&raw_tags);

        if let Some(src_id) = remove_or_source_tag_id
            && next_tags.iter().any(|x| x == src_id)
        {
            next_tags.retain(|x| x != src_id);
            if let Some(dst_id) = replacement_tag_id
                && !next_tags.iter().any(|x| x == dst_id)
            {
                next_tags.push(dst_id.to_string());
            }
            changed = true;
        }

        let mut next_blocks_str = raw_blocks.clone();
        if let (Some(old_n), Some(new_n)) = (old_inline_name, new_inline_name)
            && old_n != new_n
            && raw_blocks.contains('#')
            && let Ok(mut bvec) = serde_json::from_str::<Vec<BlockInput>>(&raw_blocks)
        {
            let mut b_changed = false;
            for b in &mut bvec {
                if b.block_type != "code"
                    && let Some(rep) = replace_inline_tag_tokens(&b.content, old_n, new_n)
                {
                    b.content = rep;
                    b_changed = true;
                }
            }
            if b_changed {
                next_blocks_str = serde_json::to_string(&bvec)?;
                changed = true;
            }
        }

        if changed {
            let next_tags_str = serde_json::to_string(&next_tags)?;
            conn.prepare_cached(
                "UPDATE object_templates
                 SET tag_ids_json = ?1, blocks_json = ?2, hlc = ?3, updated_at = ?4
                 WHERE id = ?5",
            )?
            .execute(params![next_tags_str, next_blocks_str, hlc, &now, &tid])?;
            record_sync_change_conn(
                conn,
                "object_template",
                &tid,
                Some(space_id),
                ChangeOp::Upsert,
                hlc,
            )?;
        }
    }
    Ok(())
}
