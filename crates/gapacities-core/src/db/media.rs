//! Gapacities Storage Engine v2 — Logical File Assets, Typed Owner References,
//! Strict Text/Image Preview Classification, Confidentiality Domain Migration, & Safe GC.

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::atomic::AtomicU64;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use unicode_normalization::UnicodeNormalization;

use crate::blob_store::{self, DomainAttachmentKeys, StagedEncryptedBlob, DEFAULT_BLOB_SUITE};
use crate::error::{AppError, AppResult};
use crate::models::*;
use crate::security;
use crate::sync_primitives::{record_sync_change_conn, ChangeOp};
use crate::vault_crypto::LockedKey;
use crate::win_fs::{self, OriginZone};

use super::helpers::{new_id, now_iso};
use super::Database;

const MAX_TEXT_PREVIEW_LINES: usize = 20_000;
const MAX_TEXT_PREVIEW_LINE_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone)]
pub struct PreviewClassification {
    pub preview_kind: &'static str, // "image" | "text" | "card"
    pub mime_hint: &'static str,
    pub original_ext: String,
    pub fallback_reason: Option<String>,
}

pub struct AuthorizedBlobAccess {
    pub summary: FileAssetSummary,
    pub blob_id_hex: String,
    pub dek: LockedKey,
    pub domain: DomainAttachmentKeys,
    pub byte_len: u64,
    pub content_hmac: [u8; 32],
}

pub fn normalize_asset_search_name(display_name: &str) -> String {
    display_name.nfkc().collect::<String>().to_lowercase()
}

fn format_human_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", (bytes as f64) / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.2} MB", (bytes as f64) / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", (bytes as f64) / (1024.0 * 1024.0 * 1024.0))
    }
}

fn looks_like_binary_header(head: &[u8]) -> bool {
    head.starts_with(b"MZ")
        || head.starts_with(b"\x7fELF")
        || head.starts_with(b"PK\x03\x04")
        || head.starts_with(b"%PDF-")
        || head.starts_with(b"\x89PNG\r\n\x1a\n")
        || head.starts_with(b"\xff\xd8\xff")
        || head.starts_with(b"GIF87a")
        || head.starts_with(b"GIF89a")
        || (head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP")
}

/// Classify a file at ingestion time using ONLY its extension + magic header hint (never runs deep parsers!).
/// Extension and magic bytes MUST agree for `"image"`; renaming `.pdf` or `.exe` to `.png` yields `"card"`.
pub fn classify_file_preview(filename: &str, head_bytes: &[u8], byte_len: u64) -> PreviewClassification {
    let ext = win_fs::extract_lowercase_ext(filename);

    // 1. Raster Images: require BOTH matching extension AND matching magic header!
    let magic_mime = if head_bytes.len() >= 8 && &head_bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        Some(("png", "image/png"))
    } else if head_bytes.len() >= 3 && &head_bytes[0..3] == b"\xff\xd8\xff" {
        Some(("jpeg", "image/jpeg"))
    } else if head_bytes.len() >= 6
        && (&head_bytes[0..6] == b"GIF87a" || &head_bytes[0..6] == b"GIF89a")
    {
        Some(("gif", "image/gif"))
    } else if head_bytes.len() >= 12
        && &head_bytes[0..4] == b"RIFF"
        && &head_bytes[8..12] == b"WEBP"
    {
        Some(("webp", "image/webp"))
    } else {
        None
    };

    let is_img_ext = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp");
    if is_img_ext {
        if let Some((detected_family, mime)) = magic_mime {
            let ext_matches = match ext.as_str() {
                "png" => detected_family == "png",
                "jpg" | "jpeg" => detected_family == "jpeg",
                "gif" => detected_family == "gif",
                "webp" => detected_family == "webp",
                _ => false,
            };
            if ext_matches {
                if byte_len == 0 || byte_len > security::MAX_MEDIA_BYTES as u64 {
                    return PreviewClassification {
                        preview_kind: "card",
                        mime_hint: mime,
                        original_ext: ext,
                        fallback_reason: Some(
                            "画像サイズが表示上限（32 MiB）を超過しています。原本はそのまま書き出せます。".into(),
                        ),
                    };
                }
                return PreviewClassification {
                    preview_kind: "image",
                    mime_hint: mime,
                    original_ext: ext,
                    fallback_reason: None,
                };
            }
        }
        // Mismatched extension vs magic header -> safe fallback card!
        return PreviewClassification {
            preview_kind: "card",
            mime_hint: "application/octet-stream",
            original_ext: ext,
            fallback_reason: Some(
                "拡張子と画像データのヘッダー形式が一致しないため、安全のためカード表示に切り替えました。".into(),
            ),
        };
    }

    // 2. Safe Read-Only Plain Text / Config / Source Snippets (rendered strictly as React text nodes)
    let text_mime = match ext.as_str() {
        "txt" | "log" | "ini" | "conf" => Some("text/plain"),
        "md" | "markdown" => Some("text/markdown"),
        "csv" => Some("text/csv"),
        "tsv" => Some("text/tab-separated-values"),
        "json" | "jsonl" => Some("application/json"),
        "toml" => Some("application/toml"),
        "yaml" | "yml" => Some("application/yaml"),
        "sql" => Some("application/sql"),
        "rs" | "ts" | "tsx" | "js" | "py" | "go" | "c" | "cpp" | "h" | "java" | "cs" | "sh"
        | "ps1" | "bat" => Some("text/plain"),
        _ => None,
    };

    if let Some(mime) = text_mime {
        if looks_like_binary_header(head_bytes) || head_bytes.contains(&0) {
            return PreviewClassification {
                preview_kind: "card",
                mime_hint: "application/octet-stream",
                original_ext: ext,
                fallback_reason: Some("バイナリデータを含むためテキスト表示の対象外です。".into()),
            };
        }
        if byte_len > security::MAX_TEXT_PREVIEW_BYTES as u64 {
            return PreviewClassification {
                preview_kind: "card",
                mime_hint: mime,
                original_ext: ext,
                fallback_reason: Some(
                    "テキスト表示上限（512 KiB）を超過しています。書き出して閲覧してください。".into(),
                ),
            };
        }
        return PreviewClassification {
            preview_kind: "text",
            mime_hint: mime,
            original_ext: ext,
            fallback_reason: None,
        };
    }

    // 3. All other file formats (PDF, Office, Archives, SVG, HTML, Executables, Audio/Video, Unknown) -> Safe Card
    let generic_mime = match ext.as_str() {
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "7z" => "application/x-7z-compressed",
        "gz" | "tgz" => "application/gzip",
        "tar" => "application/x-tar",
        "doc" | "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" | "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" | "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "svg" => "image/svg+xml",
        "html" | "htm" => "text/html",
        "mp3" | "wav" | "flac" | "m4a" | "ogg" => "audio/mpeg",
        "mp4" | "mkv" | "webm" | "mov" => "video/mp4",
        "exe" | "msi" | "dll" => "application/x-msdownload",
        _ => "application/octet-stream",
    };

    PreviewClassification {
        preview_kind: "card",
        mime_hint: generic_mime,
        original_ext: ext,
        fallback_reason: Some("このファイル形式はアプリ内プレビューの対象外です（暗号化保管済み）。".into()),
    }
}

/// Strictly authenticate and validate UTF-8 text for read-only plain text rendering:
/// - Rejects > 512 KiB, NUL bytes, invalid UTF-8, unexpected C0/C1 control chars, > 20,000 lines, or lines > 32 KiB.
/// - Visibly escapes Unicode Bidi override characters (`⟦U+202E⟧`) to neutralize Trojan Source tricks.
pub fn decode_strict_utf8_text_preview(
    summary: &FileAssetSummary,
    raw_bytes: &[u8],
) -> TextPreviewPayload {
    let fail = |reason: &str| TextPreviewPayload {
        asset_id: summary.id.clone(),
        display_name: summary.display_name.clone(),
        original_ext: summary.original_ext.clone(),
        size_bytes: summary.size_bytes,
        total_lines: 0,
        text: String::new(),
        previewable: false,
        fallback_reason: Some(reason.to_string()),
    };

    if raw_bytes.len() > security::MAX_TEXT_PREVIEW_BYTES {
        return fail("テキスト表示上限（512 KiB）を超過しています。書き出して閲覧してください。");
    }
    if raw_bytes.contains(&0) {
        return fail("NUL バイトを含むためプレーンテキストとして表示できません。");
    }

    let body = raw_bytes
        .strip_prefix(&[0xEF, 0xBB, 0xBF])
        .unwrap_or(raw_bytes);
    let Ok(utf8_str) = std::str::from_utf8(body) else {
        return fail("厳密な UTF-8 文字コードではないためアプリ内表示の対象外です（原本は完全保持）。");
    };

    let mut sanitized = String::with_capacity(utf8_str.len());
    let mut line_count: usize = 1;
    let mut current_line_bytes: usize = 0;

    let mut chars = utf8_str.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            line_count += 1;
            if line_count > MAX_TEXT_PREVIEW_LINES {
                return fail("行数が表示上限（20,000 行）を超過しています。書き出して閲覧してください。");
            }
            current_line_bytes = 0;
            sanitized.push('\n');
            continue;
        }
        if ch == '\n' {
            line_count += 1;
            if line_count > MAX_TEXT_PREVIEW_LINES {
                return fail("行数が表示上限（20,000 行）を超過しています。書き出して閲覧してください。");
            }
            current_line_bytes = 0;
            sanitized.push('\n');
            continue;
        }
        if win_fs::is_bidi_control_char(ch) {
            let marker = format!("⟦U+{:04X}⟧", ch as u32);
            current_line_bytes += marker.len();
            sanitized.push_str(&marker);
            continue;
        }
        if ch.is_control() && ch != '\t' {
            return fail("予期しない制御文字が含まれているため安全のためカード表示としました。");
        }
        current_line_bytes += ch.len_utf8();
        if current_line_bytes > MAX_TEXT_PREVIEW_LINE_BYTES {
            return fail("1行の長さが上限（32 KiB）を超過しています。書き出して閲覧してください。");
        }
        sanitized.push(ch);
    }

    TextPreviewPayload {
        asset_id: summary.id.clone(),
        display_name: summary.display_name.clone(),
        original_ext: summary.original_ext.clone(),
        size_bytes: summary.size_bytes,
        total_lines: if sanitized.is_empty() { 0 } else { line_count },
        text: sanitized,
        previewable: true,
        fallback_reason: None,
    }
}

/// Extract typed `(slot_key, asset_id)` references from an object's cover, properties, and blocks.
pub(super) fn extract_object_asset_slots(
    cover_media_id: Option<&str>,
    properties: &Value,
    blocks: &[PreparedBlockRef<'_>],
) -> Vec<(String, String)> {
    let mut slots: Vec<(String, String)> = Vec::new();
    if let Some(cid) = cover_media_id.map(str::trim).filter(|s| !s.is_empty()) {
        slots.push(("cover".to_string(), cid.to_string()));
    }
    if let Some(pid) = properties
        .get("primaryAssetId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        slots.push(("primary_file".to_string(), pid.to_string()));
    }
    if let Some(fid) = properties
        .get("faviconAssetId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        slots.push(("favicon".to_string(), fid.to_string()));
    }
    for b in blocks {
        if matches!(b.block_type, "image" | "attachment")
            && let Ok(v) = serde_json::from_str::<Value>(b.plain_props)
        {
            let aid_opt = v
                .get("assetId")
                .and_then(|x| x.as_str())
                .or_else(|| v.get("mediaId").and_then(|x| x.as_str()))
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(aid) = aid_opt {
                slots.push((format!("block:{}", b.id), aid.to_string()));
            }
        }
    }
    slots
}

pub(super) struct PreparedBlockRef<'a> {
    pub(super) id: &'a str,
    pub(super) block_type: &'a str,
    pub(super) plain_props: &'a str,
}

/// Synchronize `object_asset_refs` differentially inside the caller's transaction:
/// - Enforces that every referenced `asset_id` belongs to the SAME `(space_id, protection)`!
/// - Deletes only removed slots (SQLite trigger queues `gc_candidates`) and inserts/updates changed slots.
pub(super) fn sync_object_asset_refs_conn(
    conn: &Connection,
    space_id: &str,
    object_id: &str,
    is_confidential: bool,
    desired_slots: &[(String, String)],
    hlc: &str,
) -> AppResult<()> {
    let expected_prot = i64::from(is_confidential);

    // Validate every target asset belongs to `(space_id, expected_prot)`
    {
        let mut check_stmt = conn.prepare_cached(
            "SELECT EXISTS(
                SELECT 1 FROM file_assets
                WHERE id = ?1 AND space_id = ?2 AND protection = ?3
             )",
        )?;
        for (_slot, aid) in desired_slots {
            let valid: bool = check_stmt
                .query_row(params![aid, space_id, expected_prot], |r| {
                    Ok(r.get::<_, i64>(0)? != 0)
                })?;
            if !valid {
                return Err(AppError::Validation(
                    "指定された添付ファイルは存在しないか、スペース・機密保護区分が一致しません。".into(),
                ));
            }
        }
    }

    let existing: HashMap<String, String> = {
        let mut stmt = conn.prepare_cached(
            "SELECT slot_key, asset_id FROM object_asset_refs WHERE object_id = ?1",
        )?;
        let rows = stmt.query_map(params![object_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut m = HashMap::new();
        for r in rows {
            let (k, v) = r?;
            m.insert(k, v);
        }
        m
    };

    let desired_map: HashMap<&str, &str> = desired_slots
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();

    // 1. Delete detached slots
    {
        let mut del = conn.prepare_cached(
            "DELETE FROM object_asset_refs WHERE object_id = ?1 AND slot_key = ?2",
        )?;
        for old_slot in existing.keys() {
            if !desired_map.contains_key(old_slot.as_str()) {
                del.execute(params![object_id, old_slot])?;
                let ref_key = format!("{object_id}:{old_slot}");
                record_sync_change_conn(
                    conn,
                    "object_asset_ref",
                    &ref_key,
                    Some(space_id),
                    ChangeOp::Delete,
                    hlc,
                )?;
            }
        }
    }

    // 2. Insert or update changed slots
    {
        let mut ups = conn.prepare_cached(
            "INSERT INTO object_asset_refs (object_id, slot_key, asset_id, hlc)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(object_id, slot_key) DO UPDATE SET
                 asset_id = excluded.asset_id,
                 hlc = excluded.hlc",
        )?;
        for (slot, aid) in desired_slots {
            if existing.get(slot.as_str()).map(String::as_str) != Some(aid.as_str()) {
                ups.execute(params![object_id, slot, aid, hlc])?;
                let ref_key = format!("{object_id}:{slot}");
                record_sync_change_conn(
                    conn,
                    "object_asset_ref",
                    &ref_key,
                    Some(space_id),
                    ChangeOp::Upsert,
                    hlc,
                )?;
            }
        }
    }

    Ok(())
}

/// Record structured `revision_asset_refs` for a newly created `object_revisions` row.
pub(super) fn sync_revision_asset_refs_conn(
    conn: &Connection,
    space_id: &str,
    revision_id: &str,
    is_confidential: bool,
    cover_media_id: Option<&str>,
    plain_props_str: &str,
    plain_blocks: &[BlockInput],
) -> AppResult<()> {
    let props: Value = serde_json::from_str(plain_props_str).unwrap_or_else(|_| json!({}));
    let serialized_props: Vec<(String, String)> = plain_blocks
        .iter()
        .enumerate()
        .map(|(idx, b)| {
            let bid = b
                .id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("revblk_{idx}"));
            (bid, serde_json::to_string(&b.props).unwrap_or_default())
        })
        .collect();
    let refs: Vec<PreparedBlockRef<'_>> = plain_blocks
        .iter()
        .zip(serialized_props.iter())
        .map(|(b, (bid, pstr))| PreparedBlockRef {
            id: bid.as_str(),
            block_type: b.block_type.as_str(),
            plain_props: pstr.as_str(),
        })
        .collect();

    let slots = extract_object_asset_slots(cover_media_id, &props, &refs);
    if slots.is_empty() {
        return Ok(());
    }
    let expected_prot = i64::from(is_confidential);
    let mut exists_stmt = conn.prepare_cached(
        "SELECT display_name FROM file_assets WHERE id = ?1 AND space_id = ?2 AND protection = ?3",
    )?;
    let mut ins = conn.prepare_cached(
        "INSERT OR REPLACE INTO revision_asset_refs (revision_id, slot_key, asset_id, snapshot_name)
         VALUES (?1, ?2, ?3, ?4)",
    )?;
    for (slot, aid) in slots {
        if let Some(stored_name) = exists_stmt
            .query_row(params![&aid, space_id, expected_prot], |r| {
                r.get::<_, String>(0)
            })
            .optional()?
        {
            ins.execute(params![revision_id, slot, aid, stored_name])?;
        }
    }
    Ok(())
}

/// Synchronize `template_asset_refs` for a non-confidential template (`protection = 0`).
pub(super) fn sync_template_asset_refs_conn(
    conn: &Connection,
    space_id: &str,
    template_id: &str,
    cover_media_id: Option<&str>,
    properties: &Value,
    blocks: &[BlockInput],
) -> AppResult<()> {
    conn.prepare_cached("DELETE FROM template_asset_refs WHERE template_id = ?1")?
        .execute(params![template_id])?;

    let serialized_props: Vec<(String, String)> = blocks
        .iter()
        .enumerate()
        .map(|(idx, b)| {
            let bid = b
                .id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("tplblk_{idx}"));
            (bid, serde_json::to_string(&b.props).unwrap_or_default())
        })
        .collect();
    let refs: Vec<PreparedBlockRef<'_>> = blocks
        .iter()
        .zip(serialized_props.iter())
        .map(|(b, (bid, pstr))| PreparedBlockRef {
            id: bid.as_str(),
            block_type: b.block_type.as_str(),
            plain_props: pstr.as_str(),
        })
        .collect();
    let slots = extract_object_asset_slots(cover_media_id, properties, &refs);
    if slots.is_empty() {
        return Ok(());
    }
    let mut check_stmt = conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM file_assets WHERE id = ?1 AND space_id = ?2 AND protection = 0)",
    )?;
    let mut ins = conn.prepare_cached(
        "INSERT OR REPLACE INTO template_asset_refs (template_id, slot_key, asset_id)
         VALUES (?1, ?2, ?3)",
    )?;
    for (slot, aid) in slots {
        let ok: bool = check_stmt
            .query_row(params![&aid, space_id], |r| Ok(r.get::<_, i64>(0)? != 0))?;
        if ok {
            ins.execute(params![template_id, slot, aid])?;
        }
    }
    Ok(())
}

/// Sniff up to 16 leading bytes from `reader` without losing them, then chain back into a unified `Read`.
pub fn sniff_and_stage_reader<R: Read>(
    vault_dir: &Path,
    domain: &DomainAttachmentKeys,
    raw_filename: &str,
    mut reader: R,
    expected_byte_len: u64,
    epoch_guard: Option<(&AtomicU64, u64)>,
) -> AppResult<(PreviewClassification, StagedEncryptedBlob)> {
    let head_cap = (expected_byte_len.min(16)) as usize;
    let mut head = vec![0u8; head_cap];
    let mut got = 0usize;
    while got < head_cap {
        match reader.read(&mut head[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    head.truncate(got);

    let classification = classify_file_preview(raw_filename, &head, expected_byte_len);
    let chained = Cursor::new(head).chain(reader);
    let staged = blob_store::stream_encrypt_to_staging(
        vault_dir,
        domain,
        DEFAULT_BLOB_SUITE,
        1,
        chained,
        expected_byte_len,
        epoch_guard,
    )?;
    Ok((classification, staged))
}

impl Database {
    fn decode_asset_display_name(
        &self,
        space_id: &str,
        asset_id: &str,
        protection: u8,
        raw_display_name: &str,
    ) -> String {
        if protection == 0 {
            return raw_display_name.to_string();
        }
        let Ok(domain) = self.domain_keys(space_id, true) else {
            return "機密ファイル".to_string();
        };
        domain
            .decrypt_meta_str(asset_id, "display_name", raw_display_name)
            .unwrap_or_else(|_| "機密ファイル".to_string())
    }

    #[allow(clippy::too_many_arguments)]
    fn build_asset_summary(
        &self,
        id: String,
        space_id: String,
        protection: u8,
        raw_display_name: String,
        original_ext: String,
        mime_hint: String,
        preview_kind: String,
        origin_zone: i64,
        byte_len: i64,
        disk_len: i64,
        created_at: String,
        updated_at: String,
        store_online: bool,
    ) -> FileAssetSummary {
        let display_name =
            self.decode_asset_display_name(&space_id, &id, protection, &raw_display_name);
        let is_executable = win_fs::is_dangerous_executable_ext(&display_name)
            || (!original_ext.is_empty()
                && win_fs::is_dangerous_executable_ext(&format!("file.{original_ext}")));
        let preview_reason = if !store_online {
            Some("添付ファイルの保存先が未接続またはアクセス不能です。".into())
        } else if preview_kind == "card" {
            if byte_len as u64 > security::MAX_MEDIA_BYTES as u64
                && matches!(
                    original_ext.as_str(),
                    "png" | "jpg" | "jpeg" | "gif" | "webp"
                )
            {
                Some("画像表示上限（32 MiB）を超過しています。原本を書き出して閲覧できます。".into())
            } else if byte_len as u64 > security::MAX_TEXT_PREVIEW_BYTES as u64
                && matches!(
                    original_ext.as_str(),
                    "txt" | "md" | "markdown" | "csv" | "tsv" | "json" | "toml" | "yaml" | "yml" | "log"
                )
            {
                Some("テキスト表示上限（512 KiB）を超過しています。原本を書き出して閲覧できます。".into())
            } else {
                Some("アプリ内プレビューの対象外形式です（暗号化保管済み）。".into())
            }
        } else {
            None
        };

        FileAssetSummary {
            id,
            space_id,
            protection,
            display_name,
            original_ext,
            mime_hint,
            size_bytes: byte_len,
            disk_bytes: disk_len,
            preview_kind,
            preview_reason,
            origin_zone,
            is_executable,
            store_available: store_online,
            created_at,
            updated_at,
        }
    }

    /// Commit a pre-staged `GCBLOB02` blob + new logical `file_assets` row in a short atomic savepoint.
    /// Deduplicates `blobs` within `(space_id, protection, content_hmac)` while ALWAYS creating a distinct
    /// logical `file_assets` record preserving the caller's exact filename and `OriginZone`!
    pub fn commit_staged_file_asset(
        &mut self,
        space_id: &str,
        is_confidential: bool,
        raw_display_name: &str,
        origin_zone: OriginZone,
        classification: &PreviewClassification,
        staged: StagedEncryptedBlob,
    ) -> AppResult<FileAssetSummary> {
        // Verify store identity marker before publishing
        if let Some(expected_store_id) = self.primary_store_id()? {
            blob_store::verify_store_marker(&self.vault_dir, &expected_store_id)?;
        } else {
            let sid = blob_store::ensure_store_initialized(&self.vault_dir)?;
            self.register_store_id(&sid)?;
        }

        let protection = u8::from(is_confidential);
        let safe_display = win_fs::normalize_imported_display_name(raw_display_name);
        let asset_id = new_id();
        let now = now_iso();
        let hlc = self.hlc.tick();
        let domain = self.domain_keys(space_id, is_confidential)?;

        let (stored_name, norm_name) = if is_confidential {
            (
                domain.encrypt_meta_str(&asset_id, "display_name", &safe_display)?,
                None,
            )
        } else {
            (
                safe_display.clone(),
                Some(normalize_asset_search_name(&safe_display)),
            )
        };

        // Check whether an identical `(space_id, protection, content_hmac)` blob already exists in `'ready'` state
        let existing_blob: Option<(String, i64, i64, u8, String)> = self
            .conn
            .prepare_cached(
                "SELECT blob_id, byte_len, disk_len, suite_id, state
                 FROM blobs
                 WHERE space_id = ?1 AND protection = ?2 AND content_hmac = ?3
                 LIMIT 1",
            )?
            .query_row(
                params![space_id, i64::from(protection), staged.content_hmac.as_slice()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)? as u8,
                        r.get::<_, String>(4)?,
                    ))
                },
            )
            .optional()?;

        let (effective_blob_id, byte_len, disk_len, published_new_blob) =
            if let Some((ex_bid, ex_plain, ex_disk, ex_suite, ex_state)) = existing_blob {
                if ex_state != "ready" {
                    return Err(AppError::Conflict(
                        "同一内容の添付ファイルが現在保守処理中です。もう一度お試しください。".into(),
                    ));
                }
                // O(1) header & size verification on disk (never silently succeed on missing/corrupt store!)
                blob_store::quick_verify_existing_gblob(
                    &self.vault_dir,
                    &ex_bid,
                    ex_plain as u64,
                    ex_suite,
                )?;
                drop(staged); // Auto-deletes redundant staging ciphertext!
                (ex_bid, ex_plain, ex_disk, false)
            } else {
                let bid = staged.blob_id_hex.clone();
                let plen = staged.plain_len as i64;
                let dlen = staged.disk_len as i64;
                let suite = staged.suite_id;
                let wdek = staged.wrapped_dek.clone();
                let kver = staged.key_ver;
                let hmac = staged.content_hmac;

                staged.publish(&self.vault_dir)?;

                let sp = self.conn.savepoint()?;
                let ins_res = sp.execute(
                    "INSERT INTO blobs
                     (blob_id, space_id, protection, content_hmac, byte_len, disk_len, suite_id, wrapped_dek, key_ver, state, hlc, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'ready', ?10, ?11)",
                    params![
                        &bid,
                        space_id,
                        i64::from(protection),
                        hmac.as_slice(),
                        plen,
                        dlen,
                        i64::from(suite),
                        wdek,
                        i64::from(kver),
                        &hlc,
                        &now,
                    ],
                );
                match ins_res {
                    Ok(_) => {
                        record_sync_change_conn(
                            &sp,
                            "blob",
                            &bid,
                            Some(space_id),
                            ChangeOp::Upsert,
                            &hlc,
                        )?;
                        sp.commit()?;
                        (bid, plen, dlen, true)
                    }
                    Err(e) => {
                        let _ = blob_store::remove_gblob_file(&self.vault_dir, &bid);
                        return Err(e.into());
                    }
                }
            };

        let sp = self.conn.savepoint()?;
        if let Err(e) = sp.execute(
            "INSERT INTO file_assets
             (id, space_id, protection, blob_id, display_name, normalized_name, original_ext, mime_hint, preview_kind, origin_zone, hlc, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                &asset_id,
                space_id,
                i64::from(protection),
                &effective_blob_id,
                &stored_name,
                norm_name,
                &classification.original_ext,
                classification.mime_hint,
                classification.preview_kind,
                origin_zone.as_i64(),
                &hlc,
                &now,
                &now,
            ],
        ) {
            if published_new_blob {
                let _ = sp.execute("DELETE FROM blobs WHERE blob_id = ?1", params![&effective_blob_id]);
                let _ = blob_store::remove_gblob_file(&self.vault_dir, &effective_blob_id);
            }
            return Err(e.into());
        }
        record_sync_change_conn(
            &sp,
            "file_asset",
            &asset_id,
            Some(space_id),
            ChangeOp::Upsert,
            &hlc,
        )?;
        sp.commit()?;

        Ok(self.build_asset_summary(
            asset_id,
            space_id.to_string(),
            protection,
            stored_name,
            classification.original_ext.clone(),
            classification.mime_hint.to_string(),
            classification.preview_kind.to_string(),
            origin_zone.as_i64(),
            byte_len,
            disk_len,
            now.clone(),
            now,
            true,
        ))
    }

    /// Store an in-memory file buffer (used for clipboard PNG paste, Weblink covers/favicons, & bundle imports).
    pub fn store_bytes_as_file_asset(
        &mut self,
        space_id: &str,
        is_confidential: bool,
        filename: &str,
        bytes: &[u8],
        origin_zone: OriginZone,
    ) -> AppResult<FileAssetSummary> {
        let domain = self.domain_keys(space_id, is_confidential)?;
        let (cls, staged) = sniff_and_stage_reader(
            &self.vault_dir,
            &domain,
            filename,
            Cursor::new(bytes),
            bytes.len() as u64,
            None,
        )?;
        self.commit_staged_file_asset(
            space_id,
            is_confidential,
            filename,
            origin_zone,
            &cls,
            staged,
        )
    }

    /// Store a verified raster image from memory (validates strict raster magic & size, returns `MediaAssetPayload`).
    pub fn store_image_asset(
        &mut self,
        space_id: &str,
        filename: &str,
        bytes: &[u8],
    ) -> AppResult<MediaAssetPayload> {
        let safe_name = win_fs::normalize_imported_display_name(filename);
        let mime = security::sniff_safe_image_mime(bytes)?;
        // Ensure filename has matching raster extension so strict extension+magic policy accepts it
        let ext = match mime {
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            _ => "png",
        };
        let cur_ext = win_fs::extract_lowercase_ext(&safe_name);
        let effective_name = if matches!(cur_ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp")
        {
            safe_name
        } else {
            format!("{safe_name}.{ext}")
        };
        let summary = self.store_bytes_as_file_asset(
            space_id,
            false,
            &effective_name,
            bytes,
            OriginZone::Internet,
        )?;
        Ok(MediaAssetPayload {
            id: summary.id,
            filename: summary.display_name,
            mime_type: summary.mime_hint,
            size_bytes: summary.size_bytes,
            sha256: security::sha256_hex(bytes),
        })
    }

    pub fn store_image_asset_with_protection(
        &mut self,
        space_id: &str,
        is_confidential: bool,
        filename: &str,
        bytes: &[u8],
        origin_zone: OriginZone,
    ) -> AppResult<FileAssetSummary> {
        let safe_name = win_fs::normalize_imported_display_name(filename);
        let mime = security::sniff_safe_image_mime(bytes)?;
        let ext = match mime {
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            _ => "png",
        };
        let cur_ext = win_fs::extract_lowercase_ext(&safe_name);
        let effective_name = if matches!(cur_ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp")
        {
            safe_name
        } else {
            format!("{safe_name}.{ext}")
        };
        self.store_bytes_as_file_asset(space_id, is_confidential, &effective_name, bytes, origin_zone)
    }

    /// Create a standalone builtin `File` object wrapping an already-committed `FileAssetSummary`.
    pub fn create_standalone_file_object(
        &mut self,
        space_id: &str,
        asset: &FileAssetSummary,
        is_confidential: bool,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectDetail> {
        let file_type_id: String = self
            .conn
            .prepare_cached("SELECT id FROM object_types WHERE space_id = ?1 AND slug = 'file' LIMIT 1")?
            .query_row(params![space_id], |r| r.get(0))?;

        let fmt_label = if asset.original_ext.is_empty() {
            "FILE".to_string()
        } else {
            asset.original_ext.to_ascii_uppercase()
        };
        let props = json!({
            "primaryAssetId": asset.id,
            "fileExt": fmt_label,
            "fileSize": format_human_bytes(asset.size_bytes.max(0) as u64),
            "status": "Reference",
        });

        self.create_object_with_confidential(
            CreateObjectInput {
                space_id: space_id.to_string(),
                type_id: file_type_id,
                title: asset.display_name.clone(),
                subtitle: None,
                icon: Some(if asset.preview_kind == "image" {
                    "image".into()
                } else if asset.preview_kind == "text" {
                    "file-code".into()
                } else {
                    "paperclip".into()
                }),
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: Some(props),
                tag_ids: None,
                collection_ids: None,
                initial_blocks: None,
            },
            is_confidential,
            dek,
        )
    }

    /// Single-query batch load of all typed asset references (`slot_key -> FileAssetSummary`) for `get_object_detail`.
    /// Zero per-attachment SQL roundtrips and zero per-file `stat` calls!
    pub fn load_object_asset_refs_map(
        &self,
        object_id: &str,
    ) -> AppResult<HashMap<String, FileAssetSummary>> {
        let store_online = self.verify_store_online();
        let mut stmt = self.conn.prepare_cached(
            "SELECT r.slot_key, a.id, a.space_id, a.protection, a.display_name,
                    a.original_ext, a.mime_hint, a.preview_kind, a.origin_zone,
                    b.byte_len, b.disk_len, a.created_at, a.updated_at
             FROM object_asset_refs r
             JOIN file_assets a ON a.id = r.asset_id
             JOIN blobs b ON b.blob_id = a.blob_id
             WHERE r.object_id = ?1",
        )?;
        let rows = stmt.query_map(params![object_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)? as u8,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, i64>(8)?,
                r.get::<_, i64>(9)?,
                r.get::<_, i64>(10)?,
                r.get::<_, String>(11)?,
                r.get::<_, String>(12)?,
            ))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (
                slot_key,
                id,
                space_id,
                prot,
                raw_name,
                ext,
                mime,
                pkind,
                zone,
                blen,
                dlen,
                created_at,
                updated_at,
            ) = row?;
            let summary = self.build_asset_summary(
                id,
                space_id,
                prot,
                raw_name,
                ext,
                mime,
                pkind,
                zone,
                blen,
                dlen,
                created_at,
                updated_at,
                store_online,
            );
            out.entry(summary.id.clone()).or_insert_with(|| summary.clone());
            out.insert(slot_key, summary);
        }
        Ok(out)
    }

    /// Single-query batch load of all typed asset references for `get_template` (keyed by both `slot_key` and `asset_id`).
    pub fn load_template_asset_refs_map(
        &self,
        template_id: &str,
    ) -> AppResult<HashMap<String, FileAssetSummary>> {
        let store_online = self.verify_store_online();
        let mut stmt = self.conn.prepare_cached(
            "SELECT r.slot_key, a.id, a.space_id, a.protection, a.display_name,
                    a.original_ext, a.mime_hint, a.preview_kind, a.origin_zone,
                    b.byte_len, b.disk_len, a.created_at, a.updated_at
             FROM template_asset_refs r
             JOIN file_assets a ON a.id = r.asset_id
             JOIN blobs b ON b.blob_id = a.blob_id
             WHERE r.template_id = ?1",
        )?;
        let rows = stmt.query_map(params![template_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)? as u8,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, i64>(8)?,
                r.get::<_, i64>(9)?,
                r.get::<_, i64>(10)?,
                r.get::<_, String>(11)?,
                r.get::<_, String>(12)?,
            ))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (
                slot_key,
                id,
                space_id,
                prot,
                raw_name,
                ext,
                mime,
                pkind,
                zone,
                blen,
                dlen,
                created_at,
                updated_at,
            ) = row?;
            let summary = self.build_asset_summary(
                id,
                space_id,
                prot,
                raw_name,
                ext,
                mime,
                pkind,
                zone,
                blen,
                dlen,
                created_at,
                updated_at,
                store_online,
            );
            out.entry(summary.id.clone()).or_insert_with(|| summary.clone());
            out.insert(slot_key, summary);
        }
        Ok(out)
    }

    /// Verify caller authorization for `(space_id, owner_kind, owner_id, asset_id)` and unwrap the per-blob DEK.
    /// Never reveals whether an unauthorized `asset_id` exists in another space or confidential context!
    pub fn authorize_asset_access(
        &self,
        scope: &AssetOwnerScope,
        dek_unlocked: bool,
    ) -> AppResult<AuthorizedBlobAccess> {
        let store_online = self.verify_store_online();
        let permitted: bool = match scope.owner_kind.as_str() {
            "object" => {
                let Some(ref oid) = scope.owner_id else {
                    return Err(AppError::NotFound("asset reference".into()));
                };
                self.conn
                    .prepare_cached(
                        "SELECT EXISTS(
                            SELECT 1 FROM object_asset_refs r
                            JOIN objects o ON o.id = r.object_id
                            WHERE r.object_id = ?1 AND r.asset_id = ?2 AND o.space_id = ?3
                         )",
                    )?
                    .query_row(params![oid, &scope.asset_id, &scope.space_id], |r| {
                        Ok(r.get::<_, i64>(0)? != 0)
                    })?
            }
            "revision" => {
                let Some(ref rid) = scope.owner_id else {
                    return Err(AppError::NotFound("asset reference".into()));
                };
                self.conn
                    .prepare_cached(
                        "SELECT EXISTS(
                            SELECT 1 FROM revision_asset_refs rr
                            JOIN object_revisions rev ON rev.id = rr.revision_id
                            JOIN objects o ON o.id = rev.object_id
                            WHERE rr.revision_id = ?1 AND rr.asset_id = ?2 AND o.space_id = ?3
                         )",
                    )?
                    .query_row(params![rid, &scope.asset_id, &scope.space_id], |r| {
                        Ok(r.get::<_, i64>(0)? != 0)
                    })?
            }
            "template" => {
                let Some(ref tid) = scope.owner_id else {
                    return Err(AppError::NotFound("asset reference".into()));
                };
                self.conn
                    .prepare_cached(
                        "SELECT EXISTS(
                            SELECT 1 FROM template_asset_refs tr
                            JOIN object_templates t ON t.id = tr.template_id
                            WHERE tr.template_id = ?1 AND tr.asset_id = ?2 AND t.space_id = ?3
                         )",
                    )?
                    .query_row(params![tid, &scope.asset_id, &scope.space_id], |r| {
                        Ok(r.get::<_, i64>(0)? != 0)
                    })?
            }
            "picker" => self
                .conn
                .prepare_cached(
                    "SELECT EXISTS(
                        SELECT 1 FROM file_assets
                        WHERE id = ?1 AND space_id = ?2 AND protection = 0
                     )",
                )?
                .query_row(params![&scope.asset_id, &scope.space_id], |r| {
                    Ok(r.get::<_, i64>(0)? != 0)
                })?,
            _ => false,
        };

        if !permitted {
            return Err(AppError::NotFound("asset reference".into()));
        }

        self.load_authorized_blob_by_asset_id(&scope.asset_id, &scope.space_id, dek_unlocked, store_online)
    }

    pub fn load_authorized_blob_by_asset_id(
        &self,
        asset_id: &str,
        expected_space_id: &str,
        dek_unlocked: bool,
        store_online: bool,
    ) -> AppResult<AuthorizedBlobAccess> {
        let row = self
            .conn
            .prepare_cached(
                "SELECT a.id, a.space_id, a.protection, a.display_name, a.original_ext,
                        a.mime_hint, a.preview_kind, a.origin_zone, a.created_at, a.updated_at,
                        b.blob_id, b.byte_len, b.disk_len, b.wrapped_dek, b.key_ver, b.content_hmac, b.state
                 FROM file_assets a
                 JOIN blobs b ON b.blob_id = a.blob_id
                 WHERE a.id = ?1 AND a.space_id = ?2",
            )?
            .query_row(params![asset_id, expected_space_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)? as u8,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, i64>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?,
                    r.get::<_, String>(10)?,
                    r.get::<_, i64>(11)?,
                    r.get::<_, i64>(12)?,
                    r.get::<_, String>(13)?,
                    r.get::<_, i64>(14)? as u32,
                    r.get::<_, Vec<u8>>(15)?,
                    r.get::<_, String>(16)?,
                ))
            })
            .optional()?
            .ok_or_else(|| AppError::NotFound("asset reference".into()))?;

        let (
            id,
            space_id,
            prot,
            raw_name,
            ext,
            mime,
            pkind,
            zone,
            created_at,
            updated_at,
            blob_id_hex,
            byte_len,
            disk_len,
            wrapped_dek,
            key_ver,
            hmac_vec,
            state,
        ) = row;

        if prot == 1 && !dek_unlocked {
            return Err(AppError::VaultLocked);
        }
        if state != "ready" {
            return Err(AppError::NotFound("asset blob unavailable".into()));
        }
        if hmac_vec.len() != 32 {
            return Err(AppError::Integrity("Corrupted blob content_hmac length".into()));
        }
        let mut content_hmac = [0u8; 32];
        content_hmac.copy_from_slice(&hmac_vec);

        let domain = self.domain_keys(&space_id, prot == 1)?;
        let dek = domain.unwrap_dek(&blob_id_hex, key_ver, &wrapped_dek)?;

        let summary = self.build_asset_summary(
            id,
            space_id,
            prot,
            raw_name,
            ext,
            mime,
            pkind,
            zone,
            byte_len,
            disk_len,
            created_at,
            updated_at,
            store_online,
        );

        Ok(AuthorizedBlobAccess {
            summary,
            blob_id_hex,
            dek,
            domain,
            byte_len: byte_len as u64,
            content_hmac,
        })
    }

    /// Rename a logical `file_asset` (updates `normalized_name` or re-encrypts confidential name).
    /// Note: changing extension in display name NEVER expands `preview_kind` beyond what was verified at ingest!
    pub fn rename_file_asset(
        &mut self,
        space_id: &str,
        asset_id: &str,
        new_name: &str,
        dek_unlocked: bool,
    ) -> AppResult<FileAssetSummary> {
        let safe_name = win_fs::sanitize_and_validate_export_filename(new_name)?;
        let prot: u8 = self
            .conn
            .prepare_cached(
                "SELECT protection FROM file_assets WHERE id = ?1 AND space_id = ?2",
            )?
            .query_row(params![asset_id, space_id], |r| Ok(r.get::<_, i64>(0)? as u8))?;
        if prot == 1 && !dek_unlocked {
            return Err(AppError::VaultLocked);
        }
        let domain = self.domain_keys(space_id, prot == 1)?;
        let (stored_name, norm_name) = if prot == 1 {
            (
                domain.encrypt_meta_str(asset_id, "display_name", &safe_name)?,
                None,
            )
        } else {
            (safe_name.clone(), Some(normalize_asset_search_name(&safe_name)))
        };
        let now = now_iso();
        let hlc = self.hlc.tick();

        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE file_assets SET display_name = ?1, normalized_name = ?2, hlc = ?3, updated_at = ?4
             WHERE id = ?5 AND space_id = ?6",
            params![stored_name, norm_name, &hlc, &now, asset_id, space_id],
        )?;
        record_sync_change_conn(
            &tx,
            "file_asset",
            asset_id,
            Some(space_id),
            ChangeOp::Upsert,
            &hlc,
        )?;
        tx.commit()?;

        let access = self.load_authorized_blob_by_asset_id(
            asset_id,
            space_id,
            dek_unlocked,
            self.verify_store_online(),
        )?;
        Ok(access.summary)
    }

    /// Prefix search over non-confidential (`protection = 0`) `file_assets` in `space_id` using `idx_file_assets_picker`
    /// with keyset pagination (`limit <= 100`). Zero confidential filenames ever appear here!
    pub fn search_reusable_file_assets(
        &self,
        space_id: &str,
        query: &str,
        limit: usize,
        after_cursor: Option<(&str, &str)>,
    ) -> AppResult<Vec<FileAssetSummary>> {
        let lim = limit.clamp(1, 100) as i64;
        let norm_prefix = normalize_asset_search_name(query.trim());
        let store_online = self.verify_store_online();

        let mut out = Vec::new();
        if norm_prefix.is_empty() {
            let (after_name, after_id) = after_cursor.unwrap_or(("", ""));
            let mut stmt = self.conn.prepare_cached(
                "SELECT a.id, a.space_id, a.protection, a.display_name, a.original_ext,
                        a.mime_hint, a.preview_kind, a.origin_zone, b.byte_len, b.disk_len,
                        a.created_at, a.updated_at
                 FROM file_assets a
                 JOIN blobs b ON b.blob_id = a.blob_id
                 WHERE a.space_id = ?1 AND a.protection = 0 AND a.normalized_name IS NOT NULL
                   AND (a.normalized_name > ?2 OR (a.normalized_name = ?2 AND a.id > ?3))
                 ORDER BY a.normalized_name ASC, a.id ASC
                 LIMIT ?4",
            )?;
            let rows = stmt.query_map(params![space_id, after_name, after_id, lim], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)? as u8,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, i64>(7)?,
                    r.get::<_, i64>(8)?,
                    r.get::<_, i64>(9)?,
                    r.get::<_, String>(10)?,
                    r.get::<_, String>(11)?,
                ))
            })?;
            for row in rows {
                let (id, sid, prot, rname, ext, mime, pk, z, bl, dl, ca, ua) = row?;
                out.push(self.build_asset_summary(
                    id, sid, prot, rname, ext, mime, pk, z, bl, dl, ca, ua, store_online,
                ));
            }
        } else {
            // Strict Unicode range upper bound for prefix scan (`prefix` .. `prefix + \u{10FFFF}`)
            let upper = format!("{norm_prefix}\u{10FFFF}");
            let (after_name, after_id) = after_cursor.unwrap_or((norm_prefix.as_str(), ""));
            let mut stmt = self.conn.prepare_cached(
                "SELECT a.id, a.space_id, a.protection, a.display_name, a.original_ext,
                        a.mime_hint, a.preview_kind, a.origin_zone, b.byte_len, b.disk_len,
                        a.created_at, a.updated_at
                 FROM file_assets a
                 JOIN blobs b ON b.blob_id = a.blob_id
                 WHERE a.space_id = ?1 AND a.protection = 0 AND a.normalized_name IS NOT NULL
                   AND a.normalized_name >= ?2 AND a.normalized_name < ?3
                   AND (a.normalized_name > ?4 OR (a.normalized_name = ?4 AND a.id > ?5))
                 ORDER BY a.normalized_name ASC, a.id ASC
                 LIMIT ?6",
            )?;
            let rows = stmt.query_map(
                params![space_id, &norm_prefix, &upper, after_name, after_id, lim],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)? as u8,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, i64>(7)?,
                        r.get::<_, i64>(8)?,
                        r.get::<_, i64>(9)?,
                        r.get::<_, String>(10)?,
                        r.get::<_, String>(11)?,
                    ))
                },
            )?;
            for row in rows {
                let (id, sid, prot, rname, ext, mime, pk, z, bl, dl, ca, ua) = row?;
                out.push(self.build_asset_summary(
                    id, sid, prot, rname, ext, mime, pk, z, bl, dl, ca, ua, store_online,
                ));
            }
        }
        Ok(out)
    }

    /// Re-encrypt a single `file_asset` into the opposite protection domain (`0 <-> 1`), returning the newly
    /// created `asset_id` in the target domain (leaves the source asset untouched for any other owners/snapshots!).
    pub(super) fn clone_asset_to_protection_domain(
        &mut self,
        space_id: &str,
        src_asset_id: &str,
        target_confidential: bool,
    ) -> AppResult<String> {
        let access =
            self.load_authorized_blob_by_asset_id(src_asset_id, space_id, true, true)?;
        if (access.summary.protection == 1) == target_confidential {
            return Ok(src_asset_id.to_string());
        }

        // Stream-decrypt source blob to a temporary staging file / pipe and stream-encrypt under target domain!
        let staging_dir = self.vault_dir.join(blob_store::STAGING_DIR_NAME);
        let (mut tmp_plain, tmp_plain_path) =
            win_fs::create_exclusive_staging_file(&staging_dir, ".mig")?;
        let decrypt_res = blob_store::stream_decrypt_verified_blob(
            &self.vault_dir,
            &access.domain,
            &access.blob_id_hex,
            &access.dek,
            access.byte_len,
            &access.content_hmac,
            None,
            &mut tmp_plain,
        );
        if let Err(e) = decrypt_res {
            drop(tmp_plain);
            let _ = std::fs::remove_file(&tmp_plain_path);
            return Err(e);
        }
        use std::io::{Seek, SeekFrom};
        tmp_plain.seek(SeekFrom::Start(0))?;

        let target_domain = self.domain_keys(space_id, target_confidential)?;
        let staged_res = blob_store::stream_encrypt_to_staging(
            &self.vault_dir,
            &target_domain,
            DEFAULT_BLOB_SUITE,
            1,
            &mut tmp_plain,
            access.byte_len,
            None,
        );
        // Zeroize / remove temporary migration file immediately
        drop(tmp_plain);
        let _ = std::fs::remove_file(&tmp_plain_path);
        let staged = staged_res?;

        let cls = PreviewClassification {
            preview_kind: match access.summary.preview_kind.as_str() {
                "image" => "image",
                "text" => "text",
                _ => "card",
            },
            mime_hint: Box::leak(access.summary.mime_hint.clone().into_boxed_str()),
            original_ext: access.summary.original_ext.clone(),
            fallback_reason: None,
        };

        let new_summary = self.commit_staged_file_asset(
            space_id,
            target_confidential,
            &access.summary.display_name,
            OriginZone::from_i64(access.summary.origin_zone),
            &cls,
            staged,
        )?;
        Ok(new_summary.id)
    }

    /// Legacy compatibility read (verifies non-confidential or unlocked access for internal callers like MD export).
    pub fn load_image_bytes(
        &self,
        media_id: &str,
    ) -> AppResult<(String, String, i64, String, Vec<u8>)> {
        let space_id: String = self
            .conn
            .prepare_cached("SELECT space_id FROM file_assets WHERE id = ?1")?
            .query_row(params![media_id], |r| r.get(0))?;
        let access = self.load_authorized_blob_by_asset_id(media_id, &space_id, true, true)?;
        let bytes = blob_store::read_verified_blob_bounded(
            &self.vault_dir,
            &access.domain,
            &access.blob_id_hex,
            &access.dek,
            access.byte_len,
            &access.content_hmac,
            security::MAX_MEDIA_BYTES,
            None,
        )?;
        let sha = security::sha256_hex(&bytes);
        Ok((
            access.summary.display_name,
            access.summary.mime_hint,
            access.summary.size_bytes,
            sha,
            bytes.to_vec(),
        ))
    }

    pub fn load_image_asset(&self, media_id: &str) -> AppResult<MediaAssetPayload> {
        let space_id: String = self
            .conn
            .prepare_cached("SELECT space_id FROM file_assets WHERE id = ?1")?
            .query_row(params![media_id], |r| r.get(0))?;
        let access = self.load_authorized_blob_by_asset_id(media_id, &space_id, true, true)?;
        Ok(MediaAssetPayload {
            id: access.summary.id,
            filename: access.summary.display_name,
            mime_type: access.summary.mime_hint,
            size_bytes: access.summary.size_bytes,
            sha256: access.blob_id_hex,
        })
    }

    /// O(1) physical disk bytes of all `'ready'` blobs from `vault_storage_stats` (zero directory scans!).
    pub fn total_ready_blob_disk_bytes(&self) -> u64 {
        self.conn
            .prepare_cached("SELECT ready_disk_bytes FROM vault_storage_stats WHERE id = 1")
            .and_then(|mut s| s.query_row([], |r| r.get::<_, i64>(0)))
            .unwrap_or(0)
            .max(0) as u64
    }

    /// Background / maintenance GC sweep:
    /// 1. Removes unreferenced `file_assets` queued in `gc_candidates`.
    /// 2. Transitions unreferenced `blobs` NOT pinned by `snapshot_retained_blobs` or `active_lease_blobs`
    ///    into `'deleting'`, removes `.gblob` from disk, and finalizes deletion idempotently.
    pub fn run_gc_sweep(
        &mut self,
        snapshot_retained_blobs: &HashSet<String>,
        active_lease_blobs: &HashSet<String>,
    ) -> AppResult<usize> {
        // Resume any prior interrupted `'deleting'` blobs first
        let pending_deleting: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT blob_id FROM blobs WHERE state = 'deleting'")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let mut reclaimed = 0usize;
        for bid in pending_deleting {
            if !snapshot_retained_blobs.contains(&bid) && !active_lease_blobs.contains(&bid) {
                let _ = blob_store::remove_gblob_file(&self.vault_dir, &bid);
                let hlc = self.hlc.tick();
                let tx = self.conn.transaction()?;
                tx.execute("DELETE FROM blobs WHERE blob_id = ?1 AND state = 'deleting'", params![&bid])?;
                record_sync_change_conn(&tx, "blob", &bid, None, ChangeOp::Delete, &hlc)?;
                tx.commit()?;
                reclaimed += 1;
            }
        }

        let candidates: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT asset_id FROM gc_candidates LIMIT 500")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        if !candidates.is_empty() {
            let hlc = self.hlc.tick();
            let tx = self.conn.transaction()?;
            {
                let mut in_use_stmt = tx.prepare_cached(
                    "SELECT
                        EXISTS(SELECT 1 FROM object_asset_refs WHERE asset_id = ?1)
                        OR EXISTS(SELECT 1 FROM revision_asset_refs WHERE asset_id = ?1)
                        OR EXISTS(SELECT 1 FROM template_asset_refs WHERE asset_id = ?1)
                        OR EXISTS(SELECT 1 FROM objects WHERE cover_media_id = ?1)
                        OR EXISTS(SELECT 1 FROM object_templates WHERE cover_media_id = ?1)",
                )?;
                let mut get_blob_stmt = tx.prepare_cached(
                    "SELECT space_id FROM file_assets WHERE id = ?1",
                )?;
                let mut del_asset_stmt =
                    tx.prepare_cached("DELETE FROM file_assets WHERE id = ?1")?;
                let mut dequeue_stmt =
                    tx.prepare_cached("DELETE FROM gc_candidates WHERE asset_id = ?1")?;

                for aid in &candidates {
                    let still_referenced: bool =
                        in_use_stmt.query_row(params![aid], |r| Ok(r.get::<_, i64>(0)? != 0))?;
                    if !still_referenced {
                        if let Some(sid) = get_blob_stmt
                            .query_row(params![aid], |r| r.get::<_, String>(0))
                            .optional()?
                        {
                            del_asset_stmt.execute(params![aid])?;
                            record_sync_change_conn(
                                &tx,
                                "file_asset",
                                aid,
                                Some(&sid),
                                ChangeOp::Delete,
                                &hlc,
                            )?;
                        }
                    }
                    dequeue_stmt.execute(params![aid])?;
                }
            }
            tx.commit()?;
        }

        // Find all unreferenced `'ready'` blobs (including blobs previously held only by older snapshots!)
        let orphan_ready_blobs: Vec<String> = {
            let mut stmt = self.conn.prepare_cached(
                "SELECT b.blob_id
                 FROM blobs b
                 WHERE b.state = 'ready'
                   AND NOT EXISTS (SELECT 1 FROM file_assets a WHERE a.blob_id = b.blob_id)
                 LIMIT 500",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };

        // Exclusively transition unpinned orphan blobs to `'deleting'` before unlinking files
        let mut to_unlink: Vec<String> = Vec::new();
        if !orphan_ready_blobs.is_empty() {
            let tx = self.conn.transaction()?;
            {
                let mut mark_deleting = tx.prepare_cached(
                    "UPDATE blobs SET state = 'deleting'
                     WHERE blob_id = ?1 AND state = 'ready'
                       AND NOT EXISTS(SELECT 1 FROM file_assets WHERE blob_id = ?1)",
                )?;
                for bid in orphan_ready_blobs {
                    if snapshot_retained_blobs.contains(&bid) || active_lease_blobs.contains(&bid) {
                        continue;
                    }
                    let changed = mark_deleting.execute(params![&bid])?;
                    if changed > 0 {
                        to_unlink.push(bid);
                    }
                }
            }
            tx.commit()?;
        }

        for bid in to_unlink {
            let _ = blob_store::remove_gblob_file(&self.vault_dir, &bid);
            let hlc = self.hlc.tick();
            let tx = self.conn.transaction()?;
            tx.execute(
                "DELETE FROM blobs WHERE blob_id = ?1 AND state = 'deleting'",
                params![&bid],
            )?;
            record_sync_change_conn(&tx, "blob", &bid, None, ChangeOp::Delete, &hlc)?;
            tx.commit()?;
            reclaimed += 1;
        }

        Ok(reclaimed)
    }

    /// Explicit maintenance sweep for physical `.gblob` files on disk that are no longer tracked
    /// in the active DB's `blobs` table (e.g. blobs from a deleted space that were previously pinned
    /// by older local snapshots until those snapshots were purged).
    /// Must only be invoked while holding exclusive vault write access and with verified
    /// `snapshot_retained_blobs`.
    pub fn reclaim_orphaned_gblob_files(
        &self,
        snapshot_retained_blobs: &HashSet<String>,
        active_lease_blobs: &HashSet<String>,
    ) -> AppResult<usize> {
        let blobs_root = self.vault_dir.join(blob_store::BLOBS_DIR_NAME);
        if !blobs_root.is_dir() {
            return Ok(0);
        }
        let db_blobs: HashSet<String> = {
            let mut stmt = self.conn.prepare_cached("SELECT blob_id FROM blobs")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<HashSet<_>>>()?
        };

        let mut reclaimed = 0usize;
        for shard in std::fs::read_dir(&blobs_root)?.flatten() {
            let shard_path = shard.path();
            if !shard_path.is_dir() {
                continue;
            }
            let Ok(files) = std::fs::read_dir(&shard_path) else {
                continue;
            };
            for file in files.flatten() {
                let Some(fname) = file.file_name().to_str().map(str::to_string) else {
                    continue;
                };
                let Some(bid) = fname.strip_suffix(".gblob") else {
                    continue;
                };
                if crate::vault_crypto::parse_hex_id_128(bid).is_err() {
                    continue;
                }
                if db_blobs.contains(bid)
                    || snapshot_retained_blobs.contains(bid)
                    || active_lease_blobs.contains(bid)
                {
                    continue;
                }
                if blob_store::remove_gblob_file(&self.vault_dir, bid).is_ok() {
                    reclaimed += 1;
                }
            }
        }
        Ok(reclaimed)
    }
}
