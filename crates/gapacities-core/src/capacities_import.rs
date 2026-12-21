//! Official Capacities Export (`.zip` & extracted folder) 2-Pass Encrypted Streaming Importer.
//!
//! Security & Fidelity Guarantees:
//! - **Zero Temporary Plaintext Files**: When importing from `.zip`, media/attachment entries stream
//!   directly from the ZIP deflate reader into `GCBLOB02` (`XChaCha20-Poly1305` staged ciphertext)
//!   and `SQLite3MC` (`ChaCha20-Poly1305`).
//! - **Full Capacities Schema & Block Fidelity**: Preserves custom & built-in Object Types, infers
//!   typed `PropertyDefinition`s (including `[[Select]]`, `[Label](url)`, and `0.5`-step ratings),
//!   merges 2-line compound media embeds (`![alt](Media/...)` + `[Title - Notes](...md)`), converts
//!   same-line Weblink card embeds, parses GFM Markdown tables & `h4` & 4-space block indents,
//!   separates genuine inline `#tags` from SNS trend `#` noise via verified ProseMirror `props.rich`,
//!   preserves original `createdAt`/`lastUpdated` timestamps, and resolves forward object links.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{BufReader, Read, Seek};
use std::path::{Path, PathBuf};

use rusqlite::params;
use serde_json::{json, Map, Value};
use zip::ZipArchive;

use crate::blob_store::MAX_BLOB_BYTES;
use crate::db::{
    new_id, normalize_iso_timestamp, now_iso, slugify, sniff_and_stage_reader, Database,
};
use crate::error::{AppError, AppResult};
use crate::models::{
    BlockInput, CapacitiesImportOptions, CreateObjectInput, CreateSpaceInput, CreateTagInput,
    FileAssetSummary, ImportBundleReport, ObjectType, PropertyDefinition, UpsertObjectTypeInput,
};
use crate::security;
use crate::vault_crypto;
use crate::win_fs::{self, OriginZone};

const MAX_ZIP_ENTRIES: usize = 25_000;
const MAX_CAP_MD_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB per Markdown note
const MAX_TOTAL_MD_BYTES: u64 = 256 * 1024 * 1024; // 256 MiB cumulative Markdown cap across archive
const MAX_FOLDER_WALK_DEPTH: usize = 8;
const IMPORT_BATCH_SIZE: usize = 80;

const TAG_PALETTE: &[&str] = &[
    "#2563EB", "#7C3AED", "#059669", "#D97706", "#DC2626", "#0891B2", "#4F46E5", "#DB2777",
    "#0D9488", "#EA580C", "#65A30D", "#9333EA",
];

// =========================================================================================
// Source Abstraction (Zero-Plaintext-Extraction ZIP or Local Directory)
// =========================================================================================

enum CapacitiesSource<R: Read + Seek> {
    Zip {
        archive: ZipArchive<R>,
        /// Normalized archive path (`Notes/...`) -> zip entry index
        index_by_path: HashMap<String, usize>,
        ordered_paths: Vec<String>,
    },
    Directory {
        /// Normalized archive path (`Notes/...`) -> verified local filesystem path
        file_by_path: HashMap<String, PathBuf>,
        ordered_paths: Vec<String>,
    },
}

impl<R: Read + Seek> CapacitiesSource<R> {
    fn paths(&self) -> &[String] {
        match self {
            CapacitiesSource::Zip { ordered_paths, .. } => ordered_paths,
            CapacitiesSource::Directory { ordered_paths, .. } => ordered_paths,
        }
    }

    fn has_path(&self, norm_path: &str) -> bool {
        match self {
            CapacitiesSource::Zip { index_by_path, .. } => index_by_path.contains_key(norm_path),
            CapacitiesSource::Directory { file_by_path, .. } => file_by_path.contains_key(norm_path),
        }
    }

    fn read_markdown_utf8(&mut self, norm_path: &str, vault_dir: &Path) -> AppResult<String> {
        match self {
            CapacitiesSource::Zip {
                archive,
                index_by_path,
                ..
            } => {
                let &idx = index_by_path
                    .get(norm_path)
                    .ok_or_else(|| AppError::NotFound(norm_path.to_string()))?;
                let entry = archive
                    .by_index(idx)
                    .map_err(|e| AppError::Validation(format!("ZIP読込エラー: {e}")))?;
                if entry.size() > MAX_CAP_MD_BYTES {
                    return Err(AppError::Validation(
                        "Markdownノートが上限（16 MiB）を超過しています。".into(),
                    ));
                }
                let mut buf = Vec::with_capacity((entry.size() as usize).min(256 * 1024));
                entry
                    .take(MAX_CAP_MD_BYTES + 1)
                    .read_to_end(&mut buf)?;
                if buf.len() as u64 > MAX_CAP_MD_BYTES {
                    return Err(AppError::Validation(
                        "Markdownノートの展開サイズが上限（16 MiB）を超過しています。".into(),
                    ));
                }
                String::from_utf8(buf).map_err(|_| {
                    AppError::Validation("UTF-8 以外の Markdown ノートは取り込めません。".into())
                })
            }
            CapacitiesSource::Directory { file_by_path, .. } => {
                let disk_path = file_by_path
                    .get(norm_path)
                    .ok_or_else(|| AppError::NotFound(norm_path.to_string()))?;
                let (file, meta) = win_fs::open_source_file_verified(disk_path, vault_dir)?;
                if meta.byte_len > MAX_CAP_MD_BYTES {
                    return Err(AppError::Validation(
                        "Markdownノートが上限（16 MiB）を超過しています。".into(),
                    ));
                }
                let mut buf = Vec::with_capacity((meta.byte_len as usize).min(256 * 1024));
                file.take(MAX_CAP_MD_BYTES + 1).read_to_end(&mut buf)?;
                if buf.len() as u64 > MAX_CAP_MD_BYTES {
                    return Err(AppError::Validation(
                        "Markdownノートのサイズが上限（16 MiB）を超過しています。".into(),
                    ));
                }
                String::from_utf8(buf).map_err(|_| {
                    AppError::Validation("UTF-8 以外の Markdown ノートは取り込めません。".into())
                })
            }
        }
    }

    fn stream_ingest_media(
        &mut self,
        db: &mut Database,
        space_id: &str,
        norm_path: &str,
    ) -> AppResult<FileAssetSummary> {
        let vault_dir = db.vault_dir.clone();
        let domain = db.domain_keys(space_id, false)?;
        let raw_filename = norm_path
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("attachment");

        match self {
            CapacitiesSource::Zip {
                archive,
                index_by_path,
                ..
            } => {
                let &idx = index_by_path
                    .get(norm_path)
                    .ok_or_else(|| AppError::NotFound(norm_path.to_string()))?;
                let entry = archive
                    .by_index(idx)
                    .map_err(|e| AppError::Validation(format!("ZIPメディア読込エラー: {e}")))?;
                let expected_len = entry.size();
                if expected_len > MAX_BLOB_BYTES {
                    return Err(AppError::Validation(
                        "メディアファイルが上限サイズ（4 GiB）を超過しています。".into(),
                    ));
                }
                let bounded_reader = entry.take(expected_len.saturating_add(1));
                let (cls, staged) = sniff_and_stage_reader(
                    &vault_dir,
                    &domain,
                    raw_filename,
                    bounded_reader,
                    expected_len,
                    None,
                )?;
                db.commit_staged_file_asset(
                    space_id,
                    false,
                    raw_filename,
                    OriginZone::Internet,
                    &cls,
                    staged,
                )
            }
            CapacitiesSource::Directory { file_by_path, .. } => {
                let disk_path = file_by_path
                    .get(norm_path)
                    .ok_or_else(|| AppError::NotFound(norm_path.to_string()))?;
                let (file, src_meta) = win_fs::open_source_file_verified(disk_path, &vault_dir)?;
                let (cls, staged) = sniff_and_stage_reader(
                    &vault_dir,
                    &domain,
                    &src_meta.original_filename,
                    file,
                    src_meta.byte_len,
                    None,
                )?;
                db.commit_staged_file_asset(
                    space_id,
                    false,
                    &src_meta.original_filename,
                    src_meta.origin_zone,
                    &cls,
                    staged,
                )
            }
        }
    }
}

/// Detect whether an extracted directory looks like a Capacities export bundle.
pub fn looks_like_capacities_folder(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    if dir.join("Notes").is_dir() {
        return true;
    }
    for sub in ["DailyNotes", "Weblinks", "Pages", "Images", "PDFs"] {
        if dir.join(sub).is_dir() {
            return true;
        }
    }
    false
}

fn normalize_virtual_archive_path(raw: &str) -> Option<String> {
    let replaced = raw.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in replaced.split('/') {
        let trimmed = seg.trim_matches('\0');
        if trimmed.is_empty() || trimmed == "." {
            continue;
        }
        if trimmed == ".." || trimmed.contains(':') {
            return None;
        }
        parts.push(trimmed);
    }
    if parts.is_empty() {
        return None;
    }
    // Strip optional single outer wrapper directory if it immediately contains `Notes/`
    if parts.len() >= 3 && parts[0] != "Notes" && parts[1] == "Notes" {
        parts.remove(0);
    }
    if parts[0] != "Notes" {
        let mut with_notes = Vec::with_capacity(parts.len() + 1);
        with_notes.push("Notes");
        with_notes.extend(parts);
        Some(with_notes.join("/"))
    } else {
        Some(parts.join("/"))
    }
}

fn is_media_archive_path(norm_path: &str) -> bool {
    norm_path
        .split('/')
        .any(|seg| seg.eq_ignore_ascii_case("Media"))
}

fn is_object_markdown_path(norm_path: &str) -> bool {
    if is_media_archive_path(norm_path) {
        return false;
    }
    let lower = norm_path.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".markdown")
}

fn extract_archive_export_timestamp(name_hint: &str) -> Option<String> {
    // Matches `Capacities (YYYY-MM-DD HH-MM-SS)` -> `YYYY-MM-DDTHH:MM:SSZ`
    let open = name_hint.find('(')?;
    let close = name_hint[open + 1..].find(')')? + open + 1;
    let inside = name_hint[open + 1..close].trim();
    let (date_part, time_part) = inside.split_once(' ')?;
    if security::validate_date_yyyy_mm_dd(date_part).is_err() {
        return None;
    }
    let t_segs: Vec<&str> = time_part.split('-').collect();
    if t_segs.len() == 3
        && t_segs
            .iter()
            .all(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit()))
    {
        return normalize_iso_timestamp(&format!(
            "{date_part}T{}:{}:{}Z",
            t_segs[0], t_segs[1], t_segs[2]
        ));
    }
    normalize_iso_timestamp(&format!("{date_part}T12:00:00Z"))
}

// =========================================================================================
// Public Entry Points
// =========================================================================================

pub fn import_capacities_bundle(
    db: &mut Database,
    src_path: &Path,
    options: &CapacitiesImportOptions,
    dek: Option<&[u8; 32]>,
) -> AppResult<ImportBundleReport> {
    vault_crypto::validate_local_disk_path(src_path)?;
    if !src_path.exists() {
        return Err(AppError::NotFound("Capacities import source".into()));
    }

    let name_hint = src_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();

    if src_path.is_file() {
        let (file, _meta) = win_fs::open_source_file_verified(src_path, &db.vault_dir)?;
        let reader = BufReader::new(file);
        return import_capacities_zip_reader(db, name_hint, reader, options, dek);
    }

    if src_path.is_dir() {
        let root_meta = fs::symlink_metadata(src_path)?;
        if root_meta.file_type().is_symlink() {
            return Err(AppError::Validation(
                "シンボリックリンクのフォルダは取り込めません。".into(),
            ));
        }
        let mut raw_files: Vec<(String, PathBuf)> = Vec::new();
        let mut visited = HashSet::new();
        collect_folder_entries(src_path, src_path, &mut raw_files, &mut visited, 0)?;
        if raw_files.is_empty() {
            return Err(AppError::Validation(
                "指定されたフォルダ内に Capacities エクスポートファイルが見つかりませんでした。".into(),
            ));
        }
        raw_files.sort_by(|a, b| a.0.cmp(&b.0));
        let mut file_by_path = HashMap::with_capacity(raw_files.len());
        let mut ordered_paths = Vec::with_capacity(raw_files.len());
        for (norm, p) in raw_files {
            if !file_by_path.contains_key(&norm) {
                ordered_paths.push(norm.clone());
                file_by_path.insert(norm, p);
            }
        }
        let mut source: CapacitiesSource< std::io::Cursor<&[u8]> > = CapacitiesSource::Directory {
            file_by_path,
            ordered_paths,
        };
        let fallback_ts = extract_archive_export_timestamp(name_hint).unwrap_or_else(now_iso);
        return execute_two_pass_import(db, &mut source, &fallback_ts, options, dek);
    }

    Err(AppError::Validation(
        "有効な Capacities .zip ファイルまたはフォルダを選択してください。".into(),
    ))
}

pub fn import_capacities_zip_reader<R: Read + Seek>(
    db: &mut Database,
    archive_name_hint: &str,
    reader: R,
    options: &CapacitiesImportOptions,
    dek: Option<&[u8; 32]>,
) -> AppResult<ImportBundleReport> {
    let mut archive = ZipArchive::new(reader)
        .map_err(|e| AppError::Validation(format!("有効な ZIP アーカイブではありません: {e}")))?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(AppError::Validation(format!(
            "ZIP 内のエントリ数が上限（{MAX_ZIP_ENTRIES} 件）を超過しています。"
        )));
    }

    let mut index_by_path: HashMap<String, usize> = HashMap::new();
    let mut ordered_paths: Vec<String> = Vec::new();
    for i in 0..archive.len() {
        let entry = archive
            .by_index_raw(i)
            .map_err(|e| AppError::Validation(format!("ZIPヘッダ読込エラー: {e}")))?;
        if entry.is_dir() {
            continue;
        }
        let raw_name = entry.name().to_string();
        if raw_name.starts_with("__MACOSX/") {
            continue;
        }
        if let Some(norm) = normalize_virtual_archive_path(&raw_name)
            && !index_by_path.contains_key(&norm)
        {
            ordered_paths.push(norm.clone());
            index_by_path.insert(norm, i);
        }
    }
    ordered_paths.sort();

    if ordered_paths.is_empty() {
        return Err(AppError::Validation(
            "ZIP アーカイブ内に取り込み可能なファイルが見つかりませんでした。".into(),
        ));
    }

    let mut source = CapacitiesSource::Zip {
        archive,
        index_by_path,
        ordered_paths,
    };
    let fallback_ts = extract_archive_export_timestamp(archive_name_hint).unwrap_or_else(now_iso);
    execute_two_pass_import(db, &mut source, &fallback_ts, options, dek)
}

fn collect_folder_entries(
    root: &Path,
    cur: &Path,
    out: &mut Vec<(String, PathBuf)>,
    visited: &mut HashSet<PathBuf>,
    depth: usize,
) -> AppResult<()> {
    if depth > MAX_FOLDER_WALK_DEPTH || out.len() >= MAX_ZIP_ENTRIES {
        return Ok(());
    }
    let Ok(canon) = fs::canonicalize(cur) else {
        return Ok(());
    };
    if !visited.insert(canon) {
        return Ok(());
    }
    let Ok(rd) = fs::read_dir(cur) else {
        return Ok(());
    };
    for entry in rd.flatten() {
        if out.len() >= MAX_ZIP_ENTRIES {
            break;
        }
        let p = entry.path();
        let Ok(sym) = fs::symlink_metadata(&p) else {
            continue;
        };
        if sym.file_type().is_symlink() {
            continue;
        }
        let Some(fname) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if fname.starts_with('.') {
            continue;
        }
        if sym.is_dir() {
            collect_folder_entries(root, &p, out, visited, depth + 1)?;
        } else if sym.is_file()
            && let Ok(rel) = p.strip_prefix(root)
        {
            let rel_str = rel.to_string_lossy();
            if let Some(norm) = normalize_virtual_archive_path(&rel_str) {
                out.push((norm, p));
            }
        }
    }
    Ok(())
}

// =========================================================================================
// Capacities YAML Frontmatter Parser
// =========================================================================================

#[derive(Debug, Clone, PartialEq)]
pub enum CapYamlValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    List(Vec<CapYamlValue>),
}

impl CapYamlValue {
    #[cfg(test)]
    fn as_str(&self) -> Option<&str> {
        match self {
            CapYamlValue::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn to_clean_string(&self) -> Option<String> {
        match self {
            CapYamlValue::Null => None,
            CapYamlValue::Bool(b) => Some(b.to_string()),
            CapYamlValue::Number(n) => {
                if n.fract() == 0.0 {
                    Some(format!("{}", *n as i64))
                } else {
                    Some(format!("{n}"))
                }
            }
            CapYamlValue::String(s) => {
                let t = s.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(t.to_string())
                }
            }
            CapYamlValue::List(_) => None,
        }
    }
}

pub fn parse_capacities_frontmatter(raw: &str) -> (BTreeMap<String, CapYamlValue>, &str) {
    let mut map = BTreeMap::new();
    let trimmed = raw.trim_start_matches('\u{feff}');
    let after_open = if let Some(s) = trimmed.strip_prefix("---\r\n") {
        s
    } else if let Some(s) = trimmed.strip_prefix("---\n") {
        s
    } else {
        return (map, trimmed);
    };

    let mut offset = 0usize;
    let mut closing: Option<(usize, usize)> = None;
    for line in after_open.split_inclusive('\n') {
        let stripped = line.trim_end_matches(['\r', '\n']);
        if stripped == "---" {
            closing = Some((offset, offset + line.len()));
            break;
        }
        offset += line.len();
    }
    let Some((yaml_end, body_start)) = closing else {
        return (map, trimmed);
    };

    let yaml_block = &after_open[..yaml_end];
    let body = after_open[body_start..]
        .trim_start_matches('\r')
        .trim_start_matches('\n');

    let lines: Vec<&str> = yaml_block
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .collect();
    let mut idx = 0usize;

    while idx < lines.len() {
        let line = lines[idx];
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            idx += 1;
            continue;
        }
        // Top-level YAML keys sit at indent 0
        if line.starts_with(' ') || line.starts_with('\t') {
            idx += 1;
            continue;
        }
        let Some((raw_k, raw_v)) = line.split_once(':') else {
            idx += 1;
            continue;
        };
        let key = raw_k.trim().trim_matches(['\'', '"']).to_string();
        if key.is_empty() {
            idx += 1;
            continue;
        }
        let val_rest = raw_v.trim();

        // 1. Block scalar (`>-`, `>`, `|-`, `|`)
        if matches!(val_rest, ">-" | ">" | "|-" | "|") {
            let folded = val_rest.starts_with('>');
            idx += 1;
            let mut block_lines: Vec<&str> = Vec::new();
            let mut base_indent: Option<usize> = None;
            while idx < lines.len() {
                let nl = lines[idx];
                if nl.trim().is_empty() {
                    block_lines.push("");
                    idx += 1;
                    continue;
                }
                let ind = nl.chars().take_while(|c| *c == ' ').count();
                if ind == 0 {
                    break;
                }
                let b_ind = *base_indent.get_or_insert(ind);
                let slice_at = b_ind.min(nl.len());
                block_lines.push(&nl[slice_at..]);
                idx += 1;
            }
            while block_lines.last() == Some(&"") {
                block_lines.pop();
            }
            let joined = if folded {
                fold_yaml_lines(&block_lines)
            } else {
                block_lines.join("\n")
            };
            map.insert(key, CapYamlValue::String(joined));
            continue;
        }

        // 2. Empty rest -> possibly followed by `- item` sequence or indented scalar
        if val_rest.is_empty() {
            idx += 1;
            let mut items: Vec<CapYamlValue> = Vec::new();
            while idx < lines.len() {
                let nl = lines[idx];
                if nl.trim().is_empty() {
                    idx += 1;
                    continue;
                }
                let ltrim = nl.trim_start();
                let ind = nl.len() - ltrim.len();
                if let Some(item_str) = ltrim.strip_prefix("- ") {
                    items.push(parse_yaml_scalar(item_str.trim()));
                    idx += 1;
                } else if ltrim == "-" {
                    idx += 1;
                } else if ind > 0 && items.is_empty() {
                    // Single indented continuation scalar
                    let s = ltrim.trim();
                    map.insert(key.clone(), parse_yaml_scalar(s));
                    idx += 1;
                    break;
                } else {
                    break;
                }
            }
            if !map.contains_key(&key) {
                if !items.is_empty() {
                    map.insert(key, CapYamlValue::List(items));
                } else {
                    map.insert(key, CapYamlValue::Null);
                }
            }
            continue;
        }

        // 3. Multi-line single-quoted string starting on this line (`'foo\n  bar'`)
        if val_rest.starts_with('\'') && !has_closing_single_quote(val_rest) {
            let mut acc = val_rest[1..].to_string();
            idx += 1;
            while idx < lines.len() {
                let nl = lines[idx].trim();
                acc.push(' ');
                if let Some(stripped) = strip_closing_single_quote_line(nl) {
                    acc.push_str(&stripped);
                    idx += 1;
                    break;
                } else {
                    acc.push_str(&nl.replace("''", "'"));
                    idx += 1;
                }
            }
            map.insert(key, CapYamlValue::String(acc));
            continue;
        }

        // 4. Inline array `[a, b, c]`
        if val_rest.starts_with('[') && val_rest.ends_with(']') {
            let inner = &val_rest[1..val_rest.len() - 1];
            let list = split_yaml_inline_array(inner)
                .into_iter()
                .map(|part| parse_yaml_scalar(&part))
                .filter(|v| *v != CapYamlValue::Null)
                .collect();
            map.insert(key, CapYamlValue::List(list));
            idx += 1;
            continue;
        }

        // 5. Inline scalar
        map.insert(key, parse_yaml_scalar(val_rest));
        idx += 1;
    }

    (map, body)
}

fn fold_yaml_lines(lines: &[&str]) -> String {
    let mut out = String::new();
    let mut prev_blank = false;
    for (i, &l) in lines.iter().enumerate() {
        if l.is_empty() {
            out.push('\n');
            prev_blank = true;
        } else {
            if i > 0 && !prev_blank {
                out.push(' ');
            }
            out.push_str(l);
            prev_blank = false;
        }
    }
    out
}

fn has_closing_single_quote(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'\'' {
        return false;
    }
    let mut i = 1usize;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                i += 2;
                continue;
            }
            return i == bytes.len() - 1;
        }
        i += 1;
    }
    false
}

fn strip_closing_single_quote_line(s: &str) -> Option<String> {
    if let Some(without_end) = s.strip_suffix('\'')
        && !without_end.ends_with('\'')
    {
        return Some(without_end.replace("''", "'"));
    }
    None
}

fn split_yaml_inline_array(inner: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some(q) = quote {
            if ch == '\\' && q == '"' {
                cur.push(ch);
                if let Some(nxt) = chars.next() {
                    cur.push(nxt);
                }
                continue;
            }
            if ch == q {
                if q == '\'' && chars.peek() == Some(&'\'') {
                    cur.push('\'');
                    cur.push('\'');
                    let _ = chars.next();
                    continue;
                }
                quote = None;
            }
            cur.push(ch);
        } else {
            match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    cur.push(ch);
                }
                ',' => {
                    let t = cur.trim();
                    if !t.is_empty() {
                        out.push(t.to_string());
                    }
                    cur.clear();
                }
                _ => cur.push(ch),
            }
        }
    }
    let t = cur.trim();
    if !t.is_empty() {
        out.push(t.to_string());
    }
    out
}

fn parse_yaml_scalar(raw: &str) -> CapYamlValue {
    let s = raw.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("null") || s == "~" {
        return CapYamlValue::Null;
    }
    if s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2 {
        return CapYamlValue::String(s[1..s.len() - 1].replace("''", "'"));
    }
    if s.starts_with('"') && s.ends_with('"') && s.len() >= 2 {
        let mut unescaped = String::with_capacity(s.len() - 2);
        let mut chars = s[1..s.len() - 1].chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => unescaped.push('\n'),
                    Some('r') => unescaped.push('\r'),
                    Some('t') => unescaped.push('\t'),
                    Some('"') => unescaped.push('"'),
                    Some('\\') => unescaped.push('\\'),
                    Some(other) => {
                        unescaped.push('\\');
                        unescaped.push(other);
                    }
                    None => unescaped.push('\\'),
                }
            } else {
                unescaped.push(c);
            }
        }
        return CapYamlValue::String(unescaped);
    }
    if s.eq_ignore_ascii_case("true") {
        return CapYamlValue::Bool(true);
    }
    if s.eq_ignore_ascii_case("false") {
        return CapYamlValue::Bool(false);
    }
    // Numeric scalar (avoid treating leading-zero strings like `0012` as numbers)
    let is_leading_zero_code = s.len() > 1
        && s.starts_with('0')
        && !s.starts_with("0.")
        && s.bytes().all(|b| b.is_ascii_digit());
    if !is_leading_zero_code
        && let Ok(num) = s.parse::<f64>()
        && num.is_finite()
    {
        return CapYamlValue::Number(num);
    }
    CapYamlValue::String(s.to_string())
}

// =========================================================================================
// URL / Path Decoding & Balanced-Parentheses Markdown / WikiLink Scanners
// =========================================================================================

fn percent_decode_path(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn resolve_relative_archive_path(base_md_path: &str, raw_rel_target: &str) -> Option<String> {
    let t = raw_rel_target.trim();
    if t.is_empty()
        || t.starts_with("http://")
        || t.starts_with("https://")
        || t.starts_with("mailto:")
        || t.starts_with("data:")
        || t.starts_with('#')
    {
        return None;
    }
    let without_frag = t.split('#').next().unwrap_or(t).trim();
    if without_frag.is_empty() {
        return None;
    }
    let decoded = percent_decode_path(without_frag).replace('\\', "/");
    let mut stack: Vec<&str> = base_md_path.split('/').collect();
    if !stack.is_empty() {
        stack.pop(); // parent directory of `base_md_path`
    }
    for seg in decoded.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if stack.is_empty() {
                return None;
            }
            stack.pop();
        } else {
            stack.push(seg);
        }
    }
    if stack.is_empty() {
        None
    } else {
        Some(stack.join("/"))
    }
}

#[derive(Debug, Clone)]
struct ScannedMdLink {
    is_image: bool,
    label: String,
    target: String,
    end_byte: usize,
}

/// Scans `[label](target)` or `![alt](target)` starting at `start_byte` with balanced parentheses
/// inside `target` (essential for Capacities filenames like `../Images/Untitled%20(108).md`).
fn scan_markdown_link_at(s: &str, start_byte: usize) -> Option<ScannedMdLink> {
    let rest = &s[start_byte..];
    let (is_image, bracket_offset) = if rest.starts_with("![") {
        (true, 1usize)
    } else if rest.starts_with('[') && !rest.starts_with("[[") {
        (false, 0usize)
    } else {
        return None;
    };

    let bytes = rest.as_bytes();
    let mut i = bracket_offset + 1;
    let mut sq_depth = 1usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i += 2;
                continue;
            }
            b'\n' => return None,
            b'[' => sq_depth += 1,
            b']' => {
                sq_depth -= 1;
                if sq_depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }
    if sq_depth != 0 || i + 1 >= bytes.len() || bytes[i + 1] != b'(' {
        return None;
    }
    let label = rest[bracket_offset + 1..i].to_string();

    let target_start = i + 2;
    let mut j = target_start;
    let mut paren_depth = 1usize;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => {
                j += 2;
                continue;
            }
            b'\n' => return None,
            b'(' => paren_depth += 1,
            b')' => {
                paren_depth -= 1;
                if paren_depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        j += 1;
    }
    if paren_depth != 0 {
        return None;
    }
    let target = rest[target_start..j].trim().to_string();
    Some(ScannedMdLink {
        is_image,
        label,
        target,
        end_byte: start_byte + j + 1,
    })
}

#[derive(Debug, Clone)]
struct ScannedWikiLink {
    target_title: String,
    display_label: String,
    end_byte: usize,
}

fn scan_wikilink_at(s: &str, start_byte: usize) -> Option<ScannedWikiLink> {
    let rest = &s[start_byte..];
    if !rest.starts_with("[[") || rest.starts_with("[[[") {
        return None;
    }
    let inner_rest = &rest[2..];
    let close_rel = inner_rest.find("]]")?;
    let inner = &inner_rest[..close_rel];
    if inner.is_empty() || inner.contains('\n') {
        return None;
    }
    let (raw_target, raw_label) = match inner.split_once('|') {
        Some((t, l)) => (t.trim(), l.trim()),
        None => (inner.trim(), inner.trim()),
    };
    if raw_target.is_empty() {
        return None;
    }
    Some(ScannedWikiLink {
        target_title: raw_target.to_string(),
        display_label: clean_capacities_link_label(raw_label, raw_target),
        end_byte: start_byte + 2 + close_rel + 2,
    })
}

fn clean_capacities_link_label(raw_label: &str, fallback_title: &str) -> String {
    let stripped = raw_label
        .trim()
        .strip_suffix(" - Notes")
        .unwrap_or_else(|| raw_label.trim())
        .trim();
    let chosen = if stripped.is_empty() {
        fallback_title.trim()
    } else {
        stripped
    };
    chosen
        .replace(['|', '[', ']'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

// =========================================================================================
// Pass 0 Data Structures & Boilerplate / Noise Classifiers
// =========================================================================================

#[derive(Debug, Clone)]
struct ParsedCapNote {
    norm_path: String,
    folder_plural: String,
    cap_type: String,
    title: String,
    subtitle: String,
    yaml_tags: Vec<String>,
    created_at_yaml: Option<String>,
    updated_at_yaml: Option<String>,
    daily_date: Option<String>,
    preview_image_raw: Option<String>,
    self_media_norm_path: Option<String>,
    raw_custom_props: BTreeMap<String, CapYamlValue>,
    body_lines: Vec<String>,
}

fn parse_cap_note_document(norm_path: &str, raw_text: &str) -> ParsedCapNote {
    let cleaned = raw_text
        .replace('\u{feff}', "")
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\u{200b}', "");

    let (fm, body_str) = parse_capacities_frontmatter(&cleaned);

    let segs: Vec<&str> = norm_path.split('/').collect();
    let folder_plural = if segs.len() >= 3 && segs[0] == "Notes" {
        segs[1].to_string()
    } else {
        "Pages".to_string()
    };
    let file_stem = norm_path
        .rsplit('/')
        .next()
        .unwrap_or("Untitled")
        .trim_end_matches(".md")
        .trim_end_matches(".markdown")
        .to_string();

    let cap_type = fm
        .get("type")
        .and_then(|v| v.to_clean_string())
        .unwrap_or_else(|| singularize_folder_type(&folder_plural));

    let mut title = fm
        .get("title")
        .and_then(|v| v.to_clean_string())
        .unwrap_or_default();
    let subtitle = fm
        .get("description")
        .or_else(|| fm.get("subtitle"))
        .and_then(|v| v.to_clean_string())
        .unwrap_or_default();

    let yaml_tags: Vec<String> = match fm.get("tags") {
        Some(CapYamlValue::List(items)) => items
            .iter()
            .filter_map(|v| v.to_clean_string())
            .map(|s| s.trim_start_matches('#').trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        Some(other) => other
            .to_clean_string()
            .map(|s| {
                s.split(',')
                    .map(|p| p.trim().trim_start_matches('#').to_string())
                    .filter(|p| !p.is_empty())
                    .collect()
            })
            .unwrap_or_default(),
        None => Vec::new(),
    };

    let created_at_yaml = fm
        .get("createdAt")
        .or_else(|| fm.get("created_at"))
        .and_then(|v| v.to_clean_string())
        .and_then(|s| normalize_iso_timestamp(&s));
    let updated_at_yaml = fm
        .get("lastUpdated")
        .or_else(|| fm.get("updatedAt"))
        .or_else(|| fm.get("updated_at"))
        .and_then(|v| v.to_clean_string())
        .and_then(|s| normalize_iso_timestamp(&s));

    let daily_date = if cap_type.eq_ignore_ascii_case("DailyNote")
        || cap_type.eq_ignore_ascii_case("daily_note")
    {
        fm.get("date")
            .and_then(|v| v.to_clean_string())
            .and_then(|s| extract_yyyy_mm_dd(&s))
            .or_else(|| extract_yyyy_mm_dd(&title))
            .or_else(|| extract_yyyy_mm_dd(&file_stem))
    } else {
        None
    };

    let preview_image_raw = fm
        .get("previewImage")
        .and_then(|v| v.to_clean_string())
        .filter(|s| !s.is_empty());

    let reserved_keys: HashSet<&str> = [
        "type",
        "title",
        "subtitle",
        "description",
        "tags",
        "createdAt",
        "created_at",
        "lastUpdated",
        "updatedAt",
        "updated_at",
        "date",
        "previewImage",
        "icon",
        "coverColor",
        "hideCover",
    ]
    .into_iter()
    .collect();

    let mut raw_custom_props = BTreeMap::new();
    for (k, v) in fm {
        if reserved_keys.contains(k.as_str()) || v == CapYamlValue::Null {
            continue;
        }
        raw_custom_props.insert(k, v);
    }

    // Strip leading `# <Full Title>` and media self-line `Media: ...`
    let raw_lines: Vec<&str> = body_str.lines().collect();
    let mut cursor = 0usize;
    while cursor < raw_lines.len() && raw_lines[cursor].trim().is_empty() {
        cursor += 1;
    }
    if cursor < raw_lines.len()
        && let Some(h1_title) = raw_lines[cursor].trim().strip_prefix("# ")
    {
        let h1_clean = h1_title.trim();
        if !h1_clean.is_empty() && (title.is_empty() || h1_clean.chars().count() > title.chars().count()) {
            title = h1_clean.to_string();
        }
        cursor += 1;
    }
    if title.is_empty() {
        title = if let Some(ref d) = daily_date {
            d.clone()
        } else {
            file_stem
        };
    }

    while cursor < raw_lines.len() && raw_lines[cursor].trim().is_empty() {
        cursor += 1;
    }

    let mut self_media_norm_path: Option<String> = None;
    if cursor < raw_lines.len() {
        let first_after_title = raw_lines[cursor].trim();
        if let Some(after_media_prefix) = first_after_title.strip_prefix("Media:") {
            let media_rest = after_media_prefix.trim();
            if media_rest.eq_ignore_ascii_case("Not Included") {
                cursor += 1;
            } else if let Some(link) = scan_markdown_link_at(media_rest, 0) {
                self_media_norm_path = resolve_relative_archive_path(norm_path, &link.target);
                cursor += 1;
            }
        }
    }

    while cursor < raw_lines.len() && raw_lines[cursor].trim().is_empty() {
        cursor += 1;
    }

    let mut body_lines: Vec<String> = raw_lines[cursor..]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    while body_lines.last().is_some_and(|l| l.trim().is_empty()) {
        body_lines.pop();
    }

    ParsedCapNote {
        norm_path: norm_path.to_string(),
        folder_plural,
        cap_type,
        title,
        subtitle,
        yaml_tags,
        created_at_yaml,
        updated_at_yaml,
        daily_date,
        preview_image_raw,
        self_media_norm_path,
        raw_custom_props,
        body_lines,
    }
}

fn singularize_folder_type(folder: &str) -> String {
    match folder {
        "DailyNotes" => "DailyNote".into(),
        "Pages" => "Page".into(),
        "Weblinks" => "Weblink".into(),
        "Images" => "Image".into(),
        "PDFs" => "PDF".into(),
        "Audios" => "Audio".into(),
        "Files" => "File".into(),
        "Books" => "Book".into(),
        "Meetings" => "Meeting".into(),
        "Tasks" => "Task".into(),
        "Codes" => "Code".into(),
        "Prompts" => "Prompt".into(),
        "AtomicNotes" => "AtomicNote".into(),
        "Ideas" => "Idea".into(),
        "Definitions" => "Definition".into(),
        other => other.strip_suffix('s').unwrap_or(other).to_string(),
    }
}

fn extract_yyyy_mm_dd(s: &str) -> Option<String> {
    let prefix = s.trim().get(0..10)?;
    if security::validate_date_yyyy_mm_dd(prefix).is_ok() {
        Some(prefix.to_string())
    } else {
        None
    }
}

fn should_skip_boilerplate_or_empty_log(note: &ParsedCapNote) -> bool {
    let joined = note.body_lines.join("\n");

    // 1. Capacities unmodified starter English tutorial notes
    if (note.title == "📖 How to Use This Definitions Object"
        || note.title == "🗂️ How to Use This Atomic Note Object")
        && joined.contains("Welcome to your ")
    {
        return true;
    }
    if note.title == "📅 Meeting Object" && joined.contains("The **Meeting** object helps you") {
        return true;
    }

    // 2. Empty auto-generated Daily Note placeholders (preserving any note that also has user content)
    if note.daily_date.is_some() && joined.contains("Daily note not created yet.") {
        let non_empty: Vec<String> = note
            .body_lines
            .iter()
            .flat_map(|l| l.split("\\n"))
            .map(|l| l.trim().trim_matches(['*', '_']).trim().to_string())
            .filter(|l| !l.is_empty() && l != "---")
            .collect();
        if !non_empty.is_empty()
            && non_empty.len() <= 8
            && non_empty.iter().all(|l| {
                l.eq_ignore_ascii_case("Daily note not created yet.")
                    || (l.ends_with("Auto-generated)") && l.starts_with('('))
                    || (l.contains("(# 20") && l.ends_with(')'))
                    || (l.starts_with("# 20") && l.chars().count() <= 20)
                    || (l.starts_with("20") && l.ends_with(" current") && l.chars().count() <= 20)
            })
        {
            return true;
        }
    }

    false
}

fn is_sns_trend_noise_line(line: &str) -> bool {
    if !line.contains('#') && !line.contains("ハッシュタグ") && !line.contains("トレンド") {
        return false;
    }
    let stripped: String = line.chars().filter(|c| *c != '*' && *c != '_').collect();
    stripped.contains("注目ハッシュタグ:")
        || stripped.contains("注目ハッシュタグ：")
        || stripped.contains("Xトレンド:")
        || stripped.contains("Xトレンド：")
        || stripped.contains("トレンドワード:")
        || stripped.contains("トレンドワード：")
}

// =========================================================================================
// Inline `#tag` Extraction, Normalization, and Verified `props.rich` Protection
// =========================================================================================

fn is_valid_tag_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
        || ch == '_'
        || ch == '-'
        || ('\u{3040}'..='\u{30ff}').contains(&ch)
        || ('\u{3400}'..='\u{9fff}').contains(&ch)
}

fn is_genuine_tag_name(name: &str) -> bool {
    if name.is_empty() || name.chars().count() > 60 {
        return false;
    }
    // Reject pure digits like `#1`, `#100`
    if name.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    name.chars().all(is_valid_tag_char)
}

fn is_tag_boundary_before(prev: Option<char>) -> bool {
    match prev {
        None => true,
        Some(c) => {
            c.is_whitespace()
                || matches!(
                    c,
                    '。' | '、'
                        | '！'
                        | '？'
                        | '（'
                        | '）'
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '「'
                        | '」'
                        | '『'
                        | '』'
                        | '【'
                        | '】'
                        | '〈'
                        | '〉'
                        | '《'
                        | '》'
                )
        }
    }
}

/// Mask byte ranges inside inline `` `code` ``, Markdown `[label](url)`, `@[[id|label]]`, and `https?://...`
/// so `#` characters inside code or URLs/anchors are never touched as tags.
fn compute_protected_inline_mask(line: &str) -> Vec<bool> {
    let bytes = line.as_bytes();
    let mut masked = vec![false; bytes.len()];
    let mut i = 0usize;
    while i < bytes.len() {
        // Inline code
        if bytes[i] == b'`' {
            if let Some(rel_end) = line[i + 1..].find('`') {
                let end = i + 1 + rel_end + 1;
                for m in &mut masked[i..end] {
                    *m = true;
                }
                i = end;
                continue;
            }
        }
        // @[[id|label]]
        if line[i..].starts_with("@[[")
            && let Some(rel_end) = line[i + 3..].find("]]")
        {
            let end = i + 3 + rel_end + 2;
            for m in &mut masked[i..end] {
                *m = true;
            }
            i = end;
            continue;
        }
        // [[WikiLink]]
        if let Some(wl) = scan_wikilink_at(line, i) {
            for m in &mut masked[i..wl.end_byte] {
                *m = true;
            }
            i = wl.end_byte;
            continue;
        }
        // [label](target) or ![alt](target)
        if let Some(ml) = scan_markdown_link_at(line, i) {
            for m in &mut masked[i..ml.end_byte] {
                *m = true;
            }
            i = ml.end_byte;
            continue;
        }
        // Bare http(s) URL
        if line[i..].starts_with("http://") || line[i..].starts_with("https://") {
            let mut end = i;
            while end < bytes.len() && !bytes[end].is_ascii_whitespace() && !matches!(bytes[end], b')' | b']' | b'"' | b'\'' | b'<' | b'>') {
                end += 1;
            }
            for m in &mut masked[i..end] {
                *m = true;
            }
            i = end;
            continue;
        }
        i += line[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }
    masked
}

/// Normalizes Capacities spaceless trailing inline tags (e.g. `買い物メモ#todo` -> `買い物メモ #todo`)
/// on non-noise lines, and extracts genuine `#tag` names.
fn normalize_and_extract_inline_tags(line: &str, out_tags: &mut Vec<String>) -> String {
    if is_sns_trend_noise_line(line) || !line.contains('#') {
        return line.to_string();
    }
    let ltrim = line.trim_start();
    if ltrim.starts_with('#') && ltrim.chars().take_while(|c| *c == '#').count() <= 6 {
        let hashes = ltrim.chars().take_while(|c| *c == '#').count();
        if ltrim[hashes..].starts_with(' ') {
            // Markdown heading marker `# `, still allow trailing `#tag` later on the line
        }
    }

    let masked = compute_protected_inline_mask(line);
    let mut result = String::with_capacity(line.len() + 8);
    let mut byte_idx = 0usize;
    let mut prev_char: Option<char> = None;

    while byte_idx < line.len() {
        let ch = line[byte_idx..].chars().next().unwrap();
        let ch_len = ch.len_utf8();

        if ch == '#' && !masked[byte_idx] && prev_char != Some('#') {
            let name_start = byte_idx + 1;
            let mut name_end = name_start;
            while name_end < line.len() && !masked[name_end] {
                let nc = line[name_end..].chars().next().unwrap();
                if is_valid_tag_char(nc) {
                    name_end += nc.len_utf8();
                } else {
                    break;
                }
            }
            let candidate = &line[name_start..name_end];
            if is_genuine_tag_name(candidate) {
                let boundary_ok = is_tag_boundary_before(prev_char);
                // Also recognize Capacities spaceless trailing `#tag` after non-ASCII text
                // (e.g. `買い物メモ#todo` at end of line or followed by whitespace/`#`)
                let after_char = line[name_end..].chars().next();
                let trailing_after_cjk = !boundary_ok
                    && prev_char.is_some_and(|p| !p.is_ascii_alphanumeric() && p != '/' && p != '&' && p != ':')
                    && (after_char.is_none()
                        || after_char.is_some_and(|a| a.is_whitespace() || a == '#'));

                if boundary_ok || trailing_after_cjk {
                    if trailing_after_cjk {
                        result.push(' ');
                    }
                    result.push('#');
                    result.push_str(candidate);
                    out_tags.push(candidate.to_string());
                    prev_char = candidate.chars().last();
                    byte_idx = name_end;
                    continue;
                }
            }
        }

        result.push(ch);
        prev_char = Some(ch);
        byte_idx += ch_len;
    }

    result
}

/// Checks whether `content` contains any `#token` at a frontend `INLINE_PARSE_RE` boundary
/// whose name is NOT in `allowed_tags_lower`. When true, we attach verified `props.rich` so
/// ProseMirror keeps those `#` strings as plain text instead of rendering fake tag chips.
fn has_unregistered_hash_token(content: &str, allowed_tags_lower: &HashSet<String>) -> bool {
    if !content.contains('#') {
        return false;
    }
    let masked = compute_protected_inline_mask(content);
    let mut byte_idx = 0usize;
    let mut prev_char: Option<char> = None;
    while byte_idx < content.len() {
        let ch = content[byte_idx..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        if ch == '#' && !masked[byte_idx] && is_tag_boundary_before(prev_char) {
            let name_start = byte_idx + 1;
            let mut name_end = name_start;
            while name_end < content.len() {
                let nc = content[name_end..].chars().next().unwrap();
                if is_valid_tag_char(nc) {
                    name_end += nc.len_utf8();
                } else {
                    break;
                }
            }
            if name_end > name_start {
                let tok = &content[name_start..name_end];
                if !allowed_tags_lower.contains(&tok.to_lowercase()) {
                    return true;
                }
            }
        }
        prev_char = Some(ch);
        byte_idx += ch_len;
    }
    false
}

/// Builds a verified ProseMirror `props.rich` JSON array matching `serializer.ts`'s exact
/// `deserializeVerifiedRichFragment` contract, converting ONLY `allowed_tags_lower` (when
/// `allow_any_tags` is true) into `tag` nodes while preserving bold/italic/code/links/`@[[id|lbl]]`
/// and keeping non-tag `#strings` as plain text.
fn build_verified_rich_ast(
    content: &str,
    allowed_tags_lower: &HashSet<String>,
    allow_tags_on_block: bool,
) -> Value {
    let nodes = parse_inline_to_pm_json(content, allowed_tags_lower, allow_tags_on_block, &[]);
    if serialize_pm_json_to_markdown(&nodes) == content {
        Value::Array(nodes)
    } else {
        // Bulletproof fallback: plain text + hard_break nodes ALWAYS reconstruct `content` verbatim!
        let mut fallback = Vec::new();
        for (idx, line) in content.split('\n').enumerate() {
            if idx > 0 {
                fallback.push(json!({ "type": "hard_break" }));
            }
            if !line.is_empty() {
                fallback.push(json!({ "type": "text", "text": line }));
            }
        }
        Value::Array(fallback)
    }
}

fn push_pm_text(out: &mut Vec<Value>, text: &str, marks: &[Value]) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.get("type").and_then(|v| v.as_str()) == Some("text")
    {
        let last_marks = last
            .get("marks")
            .and_then(|v| v.as_array())
            .map(|a| a.as_slice())
            .unwrap_or(&[]);
        if last_marks == marks
            && let Some(prev_t) = last.get("text").and_then(|v| v.as_str())
        {
            let combined = format!("{prev_t}{text}");
            last["text"] = Value::String(combined);
            return;
        }
    }
    if marks.is_empty() {
        out.push(json!({ "type": "text", "text": text }));
    } else {
        out.push(json!({ "type": "text", "text": text, "marks": marks }));
    }
}

fn parse_inline_to_pm_json(
    text: &str,
    allowed_tags_lower: &HashSet<String>,
    allow_tags: bool,
    inherited_marks: &[Value],
) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for (line_idx, line) in text.split('\n').enumerate() {
        if line_idx > 0 {
            out.push(json!({ "type": "hard_break" }));
        }
        parse_single_line_pm_json(line, allowed_tags_lower, allow_tags, inherited_marks, &mut out);
    }
    out
}

fn parse_single_line_pm_json(
    line: &str,
    allowed_tags_lower: &HashSet<String>,
    allow_tags: bool,
    marks: &[Value],
    out: &mut Vec<Value>,
) {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut plain_start = 0usize;

    while i < bytes.len() {
        // 1. @[[objId|label]]
        if line[i..].starts_with("@[[")
            && let Some(rel_close) = line[i + 3..].find("]]")
        {
            let inner = &line[i + 3..i + 3 + rel_close];
            if let Some((oid, lbl)) = inner.split_once('|')
                && !oid.is_empty()
                && !lbl.is_empty()
                && !inner.contains('\n')
            {
                push_pm_text(out, &line[plain_start..i], marks);
                out.push(json!({
                    "type": "mention",
                    "attrs": { "objectId": oid, "label": lbl }
                }));
                i = i + 3 + rel_close + 2;
                plain_start = i;
                continue;
            }
        }

        // 2. Inline code `` `...` ``
        if bytes[i] == b'`'
            && let Some(rel_end) = line[i + 1..].find('`')
            && rel_end > 0
        {
            push_pm_text(out, &line[plain_start..i], marks);
            push_pm_text(out, &line[i + 1..i + 1 + rel_end], &[json!({ "type": "code" })]);
            i = i + 1 + rel_end + 1;
            plain_start = i;
            continue;
        }

        // 3. External Markdown link `[label](https://...)`
        if bytes[i] == b'['
            && let Some(ml) = scan_markdown_link_at(line, i)
            && !ml.is_image
            && (ml.target.starts_with("http://") || ml.target.starts_with("https://"))
            && !ml.target.contains(char::is_whitespace)
        {
            push_pm_text(out, &line[plain_start..i], marks);
            let mut next_marks = marks.to_vec();
            next_marks.push(json!({ "type": "link", "attrs": { "href": ml.target } }));
            parse_single_line_pm_json(&ml.label, allowed_tags_lower, allow_tags, &next_marks, out);
            i = ml.end_byte;
            plain_start = i;
            continue;
        }

        // 4. Bold `**...**`
        if line[i..].starts_with("**")
            && !line[i..].starts_with("***")
            && let Some(rel_end) = line[i + 2..].find("**")
            && rel_end > 0
        {
            push_pm_text(out, &line[plain_start..i], marks);
            let mut next_marks = marks.to_vec();
            if !next_marks.iter().any(|m| m.get("type").and_then(|v| v.as_str()) == Some("bold")) {
                next_marks.push(json!({ "type": "bold" }));
            }
            parse_single_line_pm_json(
                &line[i + 2..i + 2 + rel_end],
                allowed_tags_lower,
                allow_tags,
                &next_marks,
                out,
            );
            i = i + 2 + rel_end + 2;
            plain_start = i;
            continue;
        }

        // 5. Genuine `#tag` (only when `allow_tags` is true and in `allowed_tags_lower`)
        if bytes[i] == b'#' && allow_tags && marks.is_empty() {
            let prev_ch = line[..i].chars().next_back();
            if is_tag_boundary_before(prev_ch) {
                let name_start = i + 1;
                let mut name_end = name_start;
                while name_end < bytes.len() {
                    let nc = line[name_end..].chars().next().unwrap();
                    if is_valid_tag_char(nc) {
                        name_end += nc.len_utf8();
                    } else {
                        break;
                    }
                }
                if name_end > name_start {
                    let cand = &line[name_start..name_end];
                    if allowed_tags_lower.contains(&cand.to_lowercase()) {
                        push_pm_text(out, &line[plain_start..i], marks);
                        out.push(json!({
                            "type": "tag",
                            "attrs": { "name": cand }
                        }));
                        i = name_end;
                        plain_start = i;
                        continue;
                    }
                }
            }
        }

        i += line[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }

    push_pm_text(out, &line[plain_start..], marks);
}

fn serialize_pm_json_to_markdown(nodes: &[Value]) -> String {
    let mut out = String::new();
    for node in nodes {
        match node.get("type").and_then(|v| v.as_str()).unwrap_or("") {
            "hard_break" => out.push('\n'),
            "mention" => {
                let oid = node["attrs"]["objectId"].as_str().unwrap_or("");
                let lbl = node["attrs"]["label"].as_str().unwrap_or("");
                out.push_str(&format!("@[[{oid}|{lbl}]]"));
            }
            "tag" => {
                let name = node["attrs"]["name"].as_str().unwrap_or("");
                out.push('#');
                out.push_str(name);
            }
            "text" => {
                let mut s = node.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
                if let Some(marks) = node.get("marks").and_then(|v| v.as_array()) {
                    let has_code = marks
                        .iter()
                        .any(|m| m.get("type").and_then(|v| v.as_str()) == Some("code"));
                    if has_code {
                        s = format!("`{s}`");
                    } else {
                        let has = |name: &str| {
                            marks
                                .iter()
                                .any(|m| m.get("type").and_then(|v| v.as_str()) == Some(name))
                        };
                        if has("highlight") {
                            s = format!("=={s}==");
                        }
                        if has("strike") {
                            s = format!("~~{s}~~");
                        }
                        if has("underline") {
                            s = format!("<u>{s}</u>");
                        }
                        if has("italic") {
                            s = format!("*{s}*");
                        }
                        if has("bold") {
                            s = format!("**{s}**");
                        }
                        if let Some(href) = marks.iter().find_map(|m| {
                            if m.get("type").and_then(|v| v.as_str()) == Some("link") {
                                m["attrs"]["href"].as_str()
                            } else {
                                None
                            }
                        }) {
                            s = format!("[{s}]({href})");
                        }
                    }
                }
                out.push_str(&s);
            }
            _ => {}
        }
    }
    out
}

// =========================================================================================
// Object Type Presets & Property Schema Inference
// =========================================================================================

struct CapTypePreset {
    slug: &'static str,
    name: &'static str,
    plural: &'static str,
    icon: &'static str,
    color: &'static str,
    layout: &'static str,
    ui_config: Value,
}

fn preset_for_cap_type(cap_type: &str, folder_plural: &str) -> (String, String, String, &'static str, &'static str, &'static str, Value) {
    let presets: &[(&str, CapTypePreset)] = &[
        (
            "DailyNote",
            CapTypePreset {
                slug: "daily_note",
                name: "Daily Note",
                plural: "Daily Notes",
                icon: "calendar",
                color: "#2563EB",
                layout: "standard",
                ui_config: json!({}),
            },
        ),
        (
            "Page",
            CapTypePreset {
                slug: "page",
                name: "Page",
                plural: "Pages",
                icon: "file-text",
                color: "#64748B",
                layout: "standard",
                ui_config: json!({}),
            },
        ),
        (
            "Weblink",
            CapTypePreset {
                slug: "weblink",
                name: "Weblink",
                plural: "Weblinks",
                icon: "globe",
                color: "#0284C7",
                layout: "standard",
                ui_config: json!({ "defaultView": "gallery", "cardShowCover": true }),
            },
        ),
        (
            "File",
            CapTypePreset {
                slug: "file",
                name: "File",
                plural: "Files",
                icon: "paperclip",
                color: "#475569",
                layout: "standard",
                ui_config: json!({ "defaultView": "list" }),
            },
        ),
        (
            "Image",
            CapTypePreset {
                slug: "image",
                name: "Image",
                plural: "Images",
                icon: "image",
                color: "#0EA5E9",
                layout: "standard",
                ui_config: json!({ "defaultView": "gallery", "cardShowCover": true }),
            },
        ),
        (
            "PDF",
            CapTypePreset {
                slug: "pdf",
                name: "PDF",
                plural: "PDFs",
                icon: "file-text",
                color: "#EF4444",
                layout: "standard",
                ui_config: json!({ "defaultView": "list" }),
            },
        ),
        (
            "Audio",
            CapTypePreset {
                slug: "audio",
                name: "Audio",
                plural: "Audios",
                icon: "music",
                color: "#8B5CF6",
                layout: "standard",
                ui_config: json!({ "defaultView": "list" }),
            },
        ),
        (
            "Book",
            CapTypePreset {
                slug: "book",
                name: "Book",
                plural: "Books",
                icon: "book-open",
                color: "#D97706",
                layout: "standard",
                ui_config: json!({ "defaultView": "gallery" }),
            },
        ),
        (
            "Meeting",
            CapTypePreset {
                slug: "meeting",
                name: "Meeting",
                plural: "Meetings",
                icon: "users",
                color: "#0891B2",
                layout: "standard",
                ui_config: json!({}),
            },
        ),
        (
            "Task",
            CapTypePreset {
                slug: "task",
                name: "Task",
                plural: "Tasks",
                icon: "check-square",
                color: "#16A34A",
                layout: "standard",
                ui_config: json!({ "defaultView": "list" }),
            },
        ),
        (
            "Person",
            CapTypePreset {
                slug: "person",
                name: "Person",
                plural: "People",
                icon: "user",
                color: "#DB2777",
                layout: "profile",
                ui_config: json!({ "defaultView": "gallery" }),
            },
        ),
        (
            "Project",
            CapTypePreset {
                slug: "project",
                name: "Project",
                plural: "Projects",
                icon: "rocket",
                color: "#7C3AED",
                layout: "standard",
                ui_config: json!({}),
            },
        ),
        (
            "Concept",
            CapTypePreset {
                slug: "concept",
                name: "Concept",
                plural: "Concepts",
                icon: "compass",
                color: "#0D9488",
                layout: "encyclopedia",
                ui_config: json!({}),
            },
        ),
        (
            "Code",
            CapTypePreset {
                slug: "code",
                name: "Code",
                plural: "Codes",
                icon: "code",
                color: "#10B981",
                layout: "standard",
                ui_config: json!({ "defaultView": "table", "defaultWideLayout": true }),
            },
        ),
        (
            "Prompt",
            CapTypePreset {
                slug: "prompt",
                name: "Prompt",
                plural: "Prompts",
                icon: "terminal",
                color: "#6366F1",
                layout: "standard",
                ui_config: json!({ "defaultView": "gallery" }),
            },
        ),
        (
            "AtomicNote",
            CapTypePreset {
                slug: "atomic_note",
                name: "AtomicNote",
                plural: "AtomicNotes",
                icon: "notebook",
                color: "#14B8A6",
                layout: "index_card",
                ui_config: json!({ "defaultView": "wall" }),
            },
        ),
        (
            "Idea",
            CapTypePreset {
                slug: "idea",
                name: "Idea",
                plural: "Ideas",
                icon: "lightbulb",
                color: "#EAB308",
                layout: "index_card",
                ui_config: json!({ "defaultView": "wall" }),
            },
        ),
    ];

    for (k, p) in presets {
        if k.eq_ignore_ascii_case(cap_type) || p.slug.eq_ignore_ascii_case(cap_type) {
            return (
                p.slug.to_string(),
                p.name.to_string(),
                p.plural.to_string(),
                p.icon,
                p.color,
                p.layout,
                p.ui_config.clone(),
            );
        }
    }

    let fallback_slug = slugify(cap_type);
    let plural = if !folder_plural.is_empty() && folder_plural != "Notes" {
        folder_plural.to_string()
    } else {
        format!("{cap_type}s")
    };
    (
        fallback_slug,
        cap_type.to_string(),
        plural,
        "layers",
        "#6366F1",
        "standard",
        json!({ "defaultView": "gallery" }),
    )
}

#[derive(Default)]
struct PropAccumulator {
    seen_order: usize,
    total_non_empty: usize,
    bool_count: usize,
    num_count: usize,
    all_nums_in_rating_range: bool,
    date_count: usize,
    url_count: usize,
    list_count: usize,
    wikilink_select_count: usize,
    distinct_scalars: BTreeSet<String>,
}

fn normalize_prop_key_for_type(type_slug: &str, raw_key: &str) -> String {
    if type_slug == "weblink" {
        match raw_key {
            "domain" => return "source".to_string(),
            "readingStatus" => return "readStatus".to_string(),
            _ => {}
        }
    }
    raw_key.to_string()
}

fn unwrap_wikilink_scalar(s: &str) -> Option<String> {
    let wl = scan_wikilink_at(s.trim(), 0)?;
    if wl.end_byte == s.trim().len() {
        Some(wl.display_label)
    } else {
        None
    }
}

fn looks_like_url_or_labeled_url(s: &str) -> bool {
    let t = s.trim();
    if t.starts_with("http://") || t.starts_with("https://") {
        return !t.contains(char::is_whitespace);
    }
    if let Some(ml) = scan_markdown_link_at(t, 0)
        && !ml.is_image
        && ml.end_byte == t.len()
    {
        return ml.target.starts_with("http://") || ml.target.starts_with("https://");
    }
    false
}

fn humanize_prop_label(key: &str) -> String {
    match key {
        "url" => "URL".into(),
        "iframeUrl" => "Embed URL".into(),
        "source" => "Source".into(),
        "readStatus" => "Status".into(),
        "author" => "Author".into(),
        "medium" => "Medium".into(),
        "recommendedBy" => "Recommended By".into(),
        "status" => "Status".into(),
        _ => key.to_string(),
    }
}

fn convert_prop_value_and_accumulate(
    key: &str,
    raw_val: &CapYamlValue,
    acc: &mut PropAccumulator,
) -> Option<Value> {
    match raw_val {
        CapYamlValue::Null => None,
        CapYamlValue::Bool(b) => {
            acc.total_non_empty += 1;
            acc.bool_count += 1;
            Some(Value::Bool(*b))
        }
        CapYamlValue::Number(n) => {
            acc.total_non_empty += 1;
            acc.num_count += 1;
            if !(*n >= 0.0 && *n <= 5.0) {
                acc.all_nums_in_rating_range = false;
            }
            if n.fract() == 0.0 {
                Some(json!(*n as i64))
            } else {
                Some(json!(*n))
            }
        }
        CapYamlValue::List(items) => {
            let strs: Vec<String> = items
                .iter()
                .filter_map(|it| it.to_clean_string())
                .map(|s| unwrap_wikilink_scalar(&s).unwrap_or(s))
                .filter(|s| !s.is_empty())
                .collect();
            if strs.is_empty() {
                return None;
            }
            acc.total_non_empty += 1;
            acc.list_count += 1;
            for s in &strs {
                if s.chars().count() <= 40 && acc.distinct_scalars.len() <= 32 {
                    acc.distinct_scalars.insert(s.clone());
                }
            }
            Some(json!(strs))
        }
        CapYamlValue::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            // Ignore Capacities internal cloud PDF preview UUID placeholders (`[[uuid_preview]]`)
            if key == "previewImage" || trimmed.ends_with("_preview]]") {
                return None;
            }
            acc.total_non_empty += 1;
            if let Some(unwrapped) = unwrap_wikilink_scalar(trimmed) {
                acc.wikilink_select_count += 1;
                if unwrapped.chars().count() <= 48 && acc.distinct_scalars.len() <= 32 {
                    acc.distinct_scalars.insert(unwrapped.clone());
                }
                return Some(Value::String(unwrapped));
            }
            if looks_like_url_or_labeled_url(trimmed) {
                acc.url_count += 1;
                return Some(Value::String(trimmed.to_string()));
            }
            if let Some(ymd) = extract_yyyy_mm_dd(trimmed)
                && (trimmed.len() == 10 || trimmed.contains("T00:00:00"))
            {
                acc.date_count += 1;
                return Some(Value::String(ymd));
            }
            if trimmed.chars().count() <= 36 && acc.distinct_scalars.len() <= 32 {
                acc.distinct_scalars.insert(trimmed.to_string());
            }
            Some(Value::String(trimmed.to_string()))
        }
    }
}

fn infer_property_definition(key: &str, acc: &PropAccumulator, show_in_card: bool) -> PropertyDefinition {
    let lower_k = key.to_lowercase();
    let total = acc.total_non_empty.max(1);

    let (prop_type, options): (&str, Vec<String>) = if acc.list_count > 0 && acc.list_count == total {
        ("multi_select", acc.distinct_scalars.iter().cloned().collect())
    } else if acc.bool_count == total {
        ("checkbox", Vec::new())
    } else if acc.num_count == total {
        if (lower_k.contains("rating") || key.contains("評価")) && acc.all_nums_in_rating_range {
            ("rating", Vec::new())
        } else {
            ("number", Vec::new())
        }
    } else if lower_k == "url" || lower_k == "iframeurl" || acc.url_count == total {
        ("url", Vec::new())
    } else if acc.date_count == total {
        ("date", Vec::new())
    } else if acc.wikilink_select_count > 0 && acc.wikilink_select_count == total {
        ("select", acc.distinct_scalars.iter().cloned().collect())
    } else if (lower_k == "status" || lower_k == "medium" || lower_k == "priority")
        && !acc.distinct_scalars.is_empty()
        && acc.distinct_scalars.len() <= 10
    {
        ("select", acc.distinct_scalars.iter().cloned().collect())
    } else {
        ("text", Vec::new())
    };

    PropertyDefinition {
        key: key.to_string(),
        label: humanize_prop_label(key),
        prop_type: prop_type.to_string(),
        options,
        show_in_card,
    }
}

// =========================================================================================
// Markdown Body -> Gapacities Rich Blocks Converter (Pass 2)
// =========================================================================================

#[derive(Clone)]
struct AllocatedObjectMeta {
    id: String,
    title: String,
    type_slug: String,
}

struct BodyConvertEnv<'a> {
    path_to_obj: &'a HashMap<String, AllocatedObjectMeta>,
    title_to_obj: &'a HashMap<String, AllocatedObjectMeta>,
    media_owner_by_media_path: &'a HashMap<String, AllocatedObjectMeta>,
    ingested_media: &'a HashMap<String, FileAssetSummary>,
    allowed_tags_lower: &'a HashSet<String>,
}

impl<'a> BodyConvertEnv<'a> {
    fn resolve_md_target(&self, current_md_path: &str, raw_target: &str) -> Option<&'a AllocatedObjectMeta> {
        let resolved = resolve_relative_archive_path(current_md_path, raw_target)?;
        if !is_object_markdown_path(&resolved) {
            return None;
        }
        self.path_to_obj.get(&resolved)
    }

    fn resolve_wikilink_title(&self, target_title: &str) -> Option<&'a AllocatedObjectMeta> {
        let key = target_title.trim().to_lowercase();
        self.title_to_obj.get(&key)
    }
}

fn compute_cap_indent(leading_spaces: usize) -> usize {
    match leading_spaces {
        0..=1 => 0,
        2..=4 => 1,
        5..=8 => 2,
        9..=12 => 3,
        _ => 4,
    }
}

fn normalize_code_language(raw: &str) -> String {
    let token = raw
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match token.as_str() {
        "" | "text" | "plain" | "txt" => "plaintext".into(),
        "sh" | "shell" | "zsh" | "console" => "bash".into(),
        "js" | "mjs" | "cjs" => "javascript".into(),
        "ts" | "mts" => "typescript".into(),
        "py" => "python".into(),
        "yml" => "yaml".into(),
        "cs" | "c#" => "csharp".into(),
        "c++" => "cpp".into(),
        "md" => "markdown".into(),
        other => other.chars().take(24).collect(),
    }
}

pub(crate) fn split_gfm_table_row(line: &str) -> Vec<String> {
    let mut s = line.trim();
    if let Some(rest) = s.strip_prefix('|') {
        s = rest;
    }
    if s.ends_with('|') && !s.ends_with("\\|") {
        s = &s[..s.len() - 1];
    }
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut in_code = false;
    let mut bracket_depth = 0usize;
    let mut chars = s.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\\'
            && let Some(&nxt) = chars.peek()
            && (nxt == '|' || nxt == '\\')
        {
            cur.push(nxt);
            let _ = chars.next();
            continue;
        }
        if ch == '`' {
            in_code = !in_code;
            cur.push(ch);
            continue;
        }
        if !in_code {
            if ch == '[' {
                bracket_depth += 1;
            } else if ch == ']' {
                bracket_depth = bracket_depth.saturating_sub(1);
            } else if ch == '|' && bracket_depth == 0 {
                cells.push(cur.trim().to_string());
                cur.clear();
                continue;
            }
        }
        cur.push(ch);
    }
    cells.push(cur.trim().to_string());
    cells
}

pub(crate) fn parse_gfm_delimiter_alignments(line: &str, expected_cols: usize) -> Option<Vec<&'static str>> {
    let trimmed = line.trim();
    if !trimmed.contains('|') || !trimmed.contains('-') {
        return None;
    }
    let cells = split_gfm_table_row(trimmed);
    if cells.len() != expected_cols || cells.is_empty() {
        return None;
    }
    let mut aligns = Vec::with_capacity(cells.len());
    for c in cells {
        let t = c.trim();
        let left_colon = t.starts_with(':');
        let right_colon = t.ends_with(':');
        let core = t.strip_prefix(':').unwrap_or(t);
        let core = core.strip_suffix(':').unwrap_or(core);
        if core.is_empty() || !core.bytes().all(|b| b == b'-') {
            return None;
        }
        aligns.push(match (left_colon, right_colon) {
            (true, true) => "center",
            (false, true) => "right",
            _ => "left",
        });
    }
    Some(aligns)
}

pub(crate) fn unescape_gfm_table_br(cell: &str) -> String {
    let mut out = String::with_capacity(cell.len());
    let mut rest = cell;
    while let Some(pos) = rest.find('<') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        if let Some(gt) = after.find('>') {
            let tag = after[..gt].trim();
            if tag.eq_ignore_ascii_case("br")
                || tag.eq_ignore_ascii_case("br/")
                || tag.eq_ignore_ascii_case("br /")
            {
                out.push('\n');
                rest = &after[gt + 1..];
                continue;
            }
        }
        out.push('<');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn escape_gfm_table_cell(s: &str) -> String {
    let clean = s.replace("\r\n", "\n").replace('\n', "<br>");
    let mut out = String::with_capacity(clean.len());
    let mut in_code = false;
    let mut bracket_depth = 0usize;
    for ch in clean.chars() {
        if ch == '`' {
            in_code = !in_code;
            out.push(ch);
            continue;
        }
        if !in_code {
            if ch == '[' {
                bracket_depth += 1;
            } else if ch == ']' {
                bracket_depth = bracket_depth.saturating_sub(1);
            } else if ch == '|' && bracket_depth == 0 {
                out.push_str("\\|");
                continue;
            }
        }
        out.push(ch);
    }
    out
}

pub(crate) fn format_gfm_table_markdown(headers: &[String], alignments: &[&str], rows: &[Vec<String>]) -> String {
    let header_line = format!(
        "| {} |",
        headers
            .iter()
            .map(|h| escape_gfm_table_cell(h))
            .collect::<Vec<_>>()
            .join(" | ")
    );
    let delim_line = format!(
        "| {} |",
        alignments
            .iter()
            .map(|a| match *a {
                "center" => ":---:",
                "right" => "---:",
                _ => "---",
            })
            .collect::<Vec<_>>()
            .join(" | ")
    );
    let mut out = vec![header_line, delim_line];
    for r in rows {
        let cells: Vec<String> = (0..headers.len())
            .map(|idx| escape_gfm_table_cell(r.get(idx).map(String::as_str).unwrap_or("")))
            .collect();
        out.push(format!("| {} |", cells.join(" | ")));
    }
    out.join("\n")
}

/// Parses a standalone object reference line (either `[Label](rel.md)` or `[[Title|Alias]]`).
fn match_standalone_object_link<'a>(
    trimmed_line: &str,
    current_md_path: &str,
    env: &'a BodyConvertEnv<'a>,
) -> Option<(&'a AllocatedObjectMeta, String)> {
    if let Some(wl) = scan_wikilink_at(trimmed_line, 0)
        && wl.end_byte == trimmed_line.len()
        && let Some(target) = env.resolve_wikilink_title(&wl.target_title)
    {
        return Some((target, wl.display_label));
    }
    if let Some(ml) = scan_markdown_link_at(trimmed_line, 0)
        && !ml.is_image
        && ml.end_byte == trimmed_line.len()
        && let Some(target) = env.resolve_md_target(current_md_path, &ml.target)
    {
        return Some((target, clean_capacities_link_label(&ml.label, &target.title)));
    }
    None
}

/// Parses Capacities' same-line compound Weblink/Note embed:
/// `[ExtTitle](https://...)[ExtTitle - Notes](../Weblinks/ExtTitle.md)` or `[ExtTitle](https://...)[[ExtTitle|...]]`
fn scan_compound_ext_and_note_link<'a>(
    s: &str,
    start_byte: usize,
    current_md_path: &str,
    env: &'a BodyConvertEnv<'a>,
) -> Option<(&'a AllocatedObjectMeta, String, usize)> {
    let first = scan_markdown_link_at(s, start_byte)?;
    if first.is_image
        || (!first.target.starts_with("http://") && !first.target.starts_with("https://"))
    {
        return None;
    }
    let mut next_idx = first.end_byte;
    while next_idx < s.len() && s.as_bytes()[next_idx] == b' ' {
        // Only consume at most 1 space if the second token is an explicit `- Notes` companion link
        if s[next_idx + 1..].starts_with('[') {
            next_idx += 1;
            break;
        }
        break;
    }
    if let Some(wl) = scan_wikilink_at(s, next_idx)
        && (next_idx == first.end_byte || s[next_idx..wl.end_byte].contains(" - Notes"))
        && let Some(target) = env.resolve_wikilink_title(&wl.target_title)
    {
        let label = clean_capacities_link_label(&first.label, &target.title);
        return Some((target, label, wl.end_byte));
    }
    if let Some(ml2) = scan_markdown_link_at(s, next_idx)
        && !ml2.is_image
        && (next_idx == first.end_byte || ml2.label.ends_with(" - Notes"))
        && let Some(target) = env.resolve_md_target(current_md_path, &ml2.target)
    {
        let label = clean_capacities_link_label(&first.label, &target.title);
        return Some((target, label, ml2.end_byte));
    }
    None
}

/// Rewrites inline Capacities links (`[Label](...md)`, `[[Title|Alias]]`, compound Weblink pairs)
/// into `@[[uuid|CleanLabel]]` and normalizes genuine inline `#tags` while skipping code spans.
fn rewrite_inline_links_and_tags(
    raw_line: &str,
    current_md_path: &str,
    env: &BodyConvertEnv<'_>,
    inline_tags_out: &mut Vec<String>,
) -> String {
    let bytes = raw_line.as_bytes();
    let mut rewritten = String::with_capacity(raw_line.len() + 16);
    let mut i = 0usize;

    while i < bytes.len() {
        // Preserve inline code verbatim
        if bytes[i] == b'`'
            && let Some(rel_end) = raw_line[i + 1..].find('`')
        {
            let end = i + 1 + rel_end + 1;
            rewritten.push_str(&raw_line[i..end]);
            i = end;
            continue;
        }

        // 1. Compound `[Title](https://...)[Title - Notes](../Weblinks/...)` inline
        if let Some((target, label, end_b)) =
            scan_compound_ext_and_note_link(raw_line, i, current_md_path, env)
        {
            rewritten.push_str(&format!("@[[{}|{}]]", target.id, label));
            i = end_b;
            continue;
        }

        // 2. `[[Title]]` / `[[Title|Alias]]`
        if let Some(wl) = scan_wikilink_at(raw_line, i) {
            if let Some(target) = env.resolve_wikilink_title(&wl.target_title) {
                rewritten.push_str(&format!("@[[{}|{}]]", target.id, wl.display_label));
            } else {
                rewritten.push_str(&wl.display_label);
            }
            i = wl.end_byte;
            continue;
        }

        // 3. `[Label](rel.md)` or inline `![alt](Media/...)`
        if let Some(ml) = scan_markdown_link_at(raw_line, i) {
            if !ml.is_image {
                if let Some(target) = env.resolve_md_target(current_md_path, &ml.target) {
                    let clean_lbl = clean_capacities_link_label(&ml.label, &target.title);
                    rewritten.push_str(&format!("@[[{}|{}]]", target.id, clean_lbl));
                    i = ml.end_byte;
                    continue;
                } else if resolve_relative_archive_path(current_md_path, &ml.target)
                    .is_some_and(|p| is_object_markdown_path(&p))
                {
                    // Link pointed to an intentionally skipped tutorial sample -> keep readable label
                    let clean_lbl = clean_capacities_link_label(&ml.label, &ml.label);
                    rewritten.push_str(&clean_lbl);
                    i = ml.end_byte;
                    continue;
                }
            }
        }

        let ch = raw_line[i..].chars().next().unwrap();
        rewritten.push(ch);
        i += ch.len_utf8();
    }

    normalize_and_extract_inline_tags(&rewritten, inline_tags_out)
}

fn attach_verified_rich_if_needed(
    content: &str,
    mut props_map: Map<String, Value>,
    is_noise_block: bool,
    allowed_tags_lower: &HashSet<String>,
) -> Value {
    if is_noise_block || has_unregistered_hash_token(content, allowed_tags_lower) {
        let rich = build_verified_rich_ast(content, allowed_tags_lower, !is_noise_block);
        props_map.insert("rich".to_string(), rich);
    }
    Value::Object(props_map)
}

fn make_props_with_indent(indent: usize) -> Map<String, Value> {
    let mut m = Map::new();
    if indent > 0 {
        m.insert("indent".into(), json!(indent));
    }
    m
}

fn convert_note_body_to_blocks(
    note: &ParsedCapNote,
    env: &BodyConvertEnv<'_>,
    discovered_inline_tags: &mut Vec<String>,
) -> Vec<BlockInput> {
    let lines = &note.body_lines;
    let mut blocks: Vec<BlockInput> = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let raw_line = &lines[i];
        let rtrim = raw_line.trim_end();
        if rtrim.trim().is_empty() {
            i += 1;
            continue;
        }

        let leading_spaces = rtrim.chars().take_while(|c| *c == ' ').count();
        let indent = compute_cap_indent(leading_spaces);
        let ltrim = rtrim.trim_start();

        // 1. Fenced code block (``` or ~~~)
        if ltrim.starts_with("```") || ltrim.starts_with("~~~") {
            let fence_marker = if ltrim.starts_with("```") { "```" } else { "~~~" };
            let lang = normalize_code_language(&ltrim[3..]);
            i += 1;
            let mut code_lines: Vec<String> = Vec::new();
            while i < lines.len() {
                let cl = lines[i].trim_end();
                if cl.trim_start().starts_with(fence_marker) {
                    i += 1;
                    break;
                }
                let strip_n = leading_spaces.min(cl.chars().take_while(|c| *c == ' ').count());
                code_lines.push(cl[strip_n..].to_string());
                i += 1;
            }
            let mut p = make_props_with_indent(indent);
            p.insert("language".into(), Value::String(lang));
            blocks.push(BlockInput {
                id: Some(new_id()),
                sort_key: None,
                block_type: "code".into(),
                content: code_lines.join("\n"),
                props: Value::Object(p),
            });
            continue;
        }

        // 2. GFM Markdown table (`| col1 | col2 |` or `col1 | col2` followed by `| :-- | :-- |` / `-- | --`)
        if ltrim.contains('|') && i + 1 < lines.len() {
            let started_with_pipe = ltrim.starts_with('|');
            let raw_headers = split_gfm_table_row(ltrim);
            if let Some(alignments) =
                parse_gfm_delimiter_alignments(lines[i + 1].trim(), raw_headers.len())
            {
                let headers: Vec<String> = raw_headers
                    .into_iter()
                    .map(|c| {
                        let unbr = unescape_gfm_table_br(&c);
                        rewrite_inline_links_and_tags(
                            &unbr,
                            &note.norm_path,
                            env,
                            discovered_inline_tags,
                        )
                    })
                    .collect();
                i += 2;
                let mut rows: Vec<Vec<String>> = Vec::new();
                while i < lines.len() {
                    let row_trim = lines[i].trim();
                    if row_trim.is_empty() {
                        break;
                    }
                    let is_table_row = if started_with_pipe {
                        row_trim.starts_with('|')
                    } else {
                        row_trim.contains('|') && !is_structural_line_start(row_trim)
                    };
                    if !is_table_row {
                        break;
                    }
                    let parsed_cells = split_gfm_table_row(row_trim);
                    let mut norm_row = Vec::with_capacity(headers.len());
                    for col_i in 0..headers.len() {
                        let cell_raw = parsed_cells.get(col_i).map(String::as_str).unwrap_or("");
                        let unbr = unescape_gfm_table_br(cell_raw);
                        norm_row.push(rewrite_inline_links_and_tags(
                            &unbr,
                            &note.norm_path,
                            env,
                            discovered_inline_tags,
                        ));
                    }
                    rows.push(norm_row);
                    i += 1;
                }
                if rows.is_empty() {
                    rows.push(vec![String::new(); headers.len()]);
                }
                let md_table = format_gfm_table_markdown(&headers, &alignments, &rows);
                let mut p = make_props_with_indent(indent);
                p.insert("headers".into(), json!(headers));
                p.insert("alignments".into(), json!(alignments));
                p.insert("rows".into(), json!(rows));
                blocks.push(BlockInput {
                    id: Some(new_id()),
                    sort_key: None,
                    block_type: "table".into(),
                    content: md_table,
                    props: Value::Object(p),
                });
                continue;
            }
        }

        // 3. Divider (`---`, `***`, `___`)
        if matches!(ltrim, "---" | "***" | "___") {
            blocks.push(BlockInput {
                id: Some(new_id()),
                sort_key: None,
                block_type: "divider".into(),
                content: String::new(),
                props: Value::Object(make_props_with_indent(indent)),
            });
            i += 1;
            continue;
        }

        // 4. Standalone Media Embed `![alt](rel_media)` + optional adjacent `[Title - Notes](...md)`
        if let Some(img_link) = scan_markdown_link_at(ltrim, 0)
            && img_link.end_byte == ltrim.len()
            && let Some(media_norm_path) =
                resolve_relative_archive_path(&note.norm_path, &img_link.target)
            && is_media_archive_path(&media_norm_path)
        {
            // Look ahead to line `i + 1` for Capacities' companion note link
            let mut linked_obj: Option<&AllocatedObjectMeta> = None;
            if i + 1 < lines.len() {
                let next_trim = lines[i + 1].trim();
                if let Some((target_meta, _lbl)) =
                    match_standalone_object_link(next_trim, &note.norm_path, env)
                {
                    linked_obj = Some(target_meta);
                    i += 1; // Consume companion note link line!
                }
            }
            if linked_obj.is_none() {
                linked_obj = env.media_owner_by_media_path.get(&media_norm_path);
            }

            if let Some(summary) = env.ingested_media.get(&media_norm_path) {
                let raw_cap = img_link.label.trim();
                let caption = if raw_cap.is_empty()
                    || matches!(
                        raw_cap,
                        "Image" | "PDF" | "File" | "Audio" | "Untitled"
                    )
                    || raw_cap == summary.display_name
                {
                    String::new()
                } else {
                    raw_cap.to_string()
                };
                let mut p = make_props_with_indent(indent);
                p.insert("assetId".into(), Value::String(summary.id.clone()));
                p.insert("caption".into(), Value::String(caption));
                if let Some(lo) = linked_obj {
                    p.insert("refObjectId".into(), Value::String(lo.id.clone()));
                    p.insert("refObjectTitle".into(), Value::String(lo.title.clone()));
                }
                if summary.preview_kind == "image" {
                    p.insert("mediaId".into(), Value::String(summary.id.clone()));
                    blocks.push(BlockInput {
                        id: Some(new_id()),
                        sort_key: None,
                        block_type: "image".into(),
                        content: String::new(),
                        props: Value::Object(p),
                    });
                } else {
                    blocks.push(BlockInput {
                        id: Some(new_id()),
                        sort_key: None,
                        block_type: "attachment".into(),
                        content: String::new(),
                        props: Value::Object(p),
                    });
                }
                i += 1;
                continue;
            } else if let Some(lo) = linked_obj {
                // Media binary was omitted from Capacities export, preserve card link to media object
                let mut p = make_props_with_indent(indent);
                p.insert("refObjectId".into(), Value::String(lo.id.clone()));
                p.insert("display".into(), Value::String("small_card".into()));
                blocks.push(BlockInput {
                    id: Some(new_id()),
                    sort_key: None,
                    block_type: "object_ref".into(),
                    content: String::new(),
                    props: Value::Object(p),
                });
                i += 1;
                continue;
            }
        }

        // 5. Standalone compound Weblink / Note card embed (`[Title](https://...)[Title - Notes](...md)`)
        if let Some((target_meta, _lbl, end_b)) =
            scan_compound_ext_and_note_link(ltrim, 0, &note.norm_path, env)
            && end_b == ltrim.len()
        {
            let mut p = make_props_with_indent(indent);
            p.insert("refObjectId".into(), Value::String(target_meta.id.clone()));
            p.insert("display".into(), Value::String("wide_card".into()));
            blocks.push(BlockInput {
                id: Some(new_id()),
                sort_key: None,
                block_type: "object_ref".into(),
                content: String::new(),
                props: Value::Object(p),
            });
            i += 1;
            continue;
        }

        // 6. Standalone `- Notes` object card link line
        if (ltrim.contains(" - Notes]") || ltrim.contains(" - Notes|") || ltrim.contains("|"))
            && let Some((target_meta, _lbl)) =
                match_standalone_object_link(ltrim, &note.norm_path, env)
        {
            let display = if target_meta.type_slug == "weblink" {
                "wide_card"
            } else {
                "small_card"
            };
            let mut p = make_props_with_indent(indent);
            p.insert("refObjectId".into(), Value::String(target_meta.id.clone()));
            p.insert("display".into(), Value::String(display.into()));
            blocks.push(BlockInput {
                id: Some(new_id()),
                sort_key: None,
                block_type: "object_ref".into(),
                content: String::new(),
                props: Value::Object(p),
            });
            i += 1;
            continue;
        }

        // 7. Headings (`# ` .. `###### `)
        if let Some((h_type, h_rest)) = parse_heading_prefix(ltrim) {
            let noise = is_sns_trend_noise_line(h_rest);
            let content = rewrite_inline_links_and_tags(
                h_rest,
                &note.norm_path,
                env,
                discovered_inline_tags,
            );
            let props = attach_verified_rich_if_needed(
                &content,
                make_props_with_indent(indent),
                noise,
                env.allowed_tags_lower,
            );
            blocks.push(BlockInput {
                id: Some(new_id()),
                sort_key: None,
                block_type: h_type.into(),
                content,
                props,
            });
            i += 1;
            continue;
        }

        // 8. Lists: Todo (`- [x] ` / `- [ ] `), Bullet (`- ` / `* ` / `+ `), Numbered (`1. `)
        if let Some((list_kind, checked_opt, item_rest)) = parse_list_prefix(ltrim) {
            let mut raw_parts = vec![item_rest.to_string()];
            let mut noise = is_sns_trend_noise_line(item_rest);
            i += 1;
            // Absorb soft-break continuation lines indented deeper than the list marker that do NOT start a new block
            while i < lines.len() {
                let nxt = lines[i].trim_end();
                if nxt.trim().is_empty() {
                    break;
                }
                let nxt_spaces = nxt.chars().take_while(|c| *c == ' ').count();
                let nxt_ltrim = nxt.trim_start();
                if nxt_spaces <= leading_spaces || is_structural_line_start(nxt_ltrim) {
                    break;
                }
                if is_sns_trend_noise_line(nxt_ltrim) {
                    noise = true;
                }
                raw_parts.push(nxt_ltrim.to_string());
                i += 1;
            }
            let rewritten_parts: Vec<String> = raw_parts
                .iter()
                .map(|part| {
                    rewrite_inline_links_and_tags(
                        part,
                        &note.norm_path,
                        env,
                        discovered_inline_tags,
                    )
                })
                .collect();
            let content = rewritten_parts.join("\n");
            let mut p = make_props_with_indent(indent);
            if let Some(chk) = checked_opt {
                p.insert("checked".into(), Value::Bool(chk));
                p.insert("priority".into(), Value::String("medium".into()));
            }
            let props =
                attach_verified_rich_if_needed(&content, p, noise, env.allowed_tags_lower);
            blocks.push(BlockInput {
                id: Some(new_id()),
                sort_key: None,
                block_type: list_kind.into(),
                content,
                props,
            });
            continue;
        }

        // 9. Blockquotes & Callouts (`> ...`)
        if ltrim == ">" || ltrim.starts_with("> ") {
            let mut quote_lines: Vec<String> = Vec::new();
            let mut noise = false;
            while i < lines.len() {
                let ql = lines[i].trim_end().trim_start();
                let Some(rest) = ql
                    .strip_prefix("> ")
                    .or_else(|| if ql == ">" { Some("") } else { None })
                else {
                    break;
                };
                if is_sns_trend_noise_line(rest) {
                    noise = true;
                }
                quote_lines.push(rest.to_string());
                i += 1;
            }

            if let Some(first_q) = quote_lines.first()
                && let Some((tone, after_marker)) = parse_callout_admonition(first_q)
            {
                let mut callout_parts = Vec::new();
                if !after_marker.is_empty() {
                    callout_parts.push(after_marker.to_string());
                }
                for ql in quote_lines.iter().skip(1) {
                    callout_parts.push(ql.clone());
                }
                let rewritten: Vec<String> = callout_parts
                    .iter()
                    .map(|p| {
                        rewrite_inline_links_and_tags(
                            p,
                            &note.norm_path,
                            env,
                            discovered_inline_tags,
                        )
                    })
                    .collect();
                let content = rewritten.join("\n");
                let mut p = make_props_with_indent(indent);
                p.insert("tone".into(), Value::String(tone.into()));
                let props =
                    attach_verified_rich_if_needed(&content, p, noise, env.allowed_tags_lower);
                blocks.push(BlockInput {
                    id: Some(new_id()),
                    sort_key: None,
                    block_type: "callout".into(),
                    content,
                    props,
                });
            } else {
                let rewritten: Vec<String> = quote_lines
                    .iter()
                    .map(|p| {
                        rewrite_inline_links_and_tags(
                            p,
                            &note.norm_path,
                            env,
                            discovered_inline_tags,
                        )
                    })
                    .collect();
                let content = rewritten.join("\n");
                let props = attach_verified_rich_if_needed(
                    &content,
                    make_props_with_indent(indent),
                    noise,
                    env.allowed_tags_lower,
                );
                blocks.push(BlockInput {
                    id: Some(new_id()),
                    sort_key: None,
                    block_type: "quote".into(),
                    content,
                    props,
                });
            }
            continue;
        }

        // 10. Paragraph (coalesce contiguous plain lines separated by soft breaks `\n`)
        let mut para_lines: Vec<String> = vec![ltrim.to_string()];
        let mut noise = is_sns_trend_noise_line(ltrim);
        i += 1;
        while i < lines.len() {
            let nxt = lines[i].trim_end();
            if nxt.trim().is_empty() {
                break;
            }
            let nxt_spaces = nxt.chars().take_while(|c| *c == ' ').count();
            let nxt_indent = compute_cap_indent(nxt_spaces);
            let nxt_ltrim = nxt.trim_start();
            if nxt_indent != indent || is_structural_line_start(nxt_ltrim) {
                break;
            }
            // Stop before an unpiped GFM table (`A | B` followed by `-- | --`)
            if nxt_ltrim.contains('|')
                && i + 1 < lines.len()
                && parse_gfm_delimiter_alignments(
                    lines[i + 1].trim(),
                    split_gfm_table_row(nxt_ltrim).len(),
                )
                .is_some()
            {
                break;
            }
            // Stop before a standalone media embed or standalone compound card link
            if scan_markdown_link_at(nxt_ltrim, 0).is_some_and(|ml| ml.end_byte == nxt_ltrim.len() && ml.is_image) {
                break;
            }
            if scan_compound_ext_and_note_link(nxt_ltrim, 0, &note.norm_path, env)
                .is_some_and(|(_, _, end_b)| end_b == nxt_ltrim.len())
            {
                break;
            }
            if is_sns_trend_noise_line(nxt_ltrim) {
                noise = true;
            }
            para_lines.push(nxt_ltrim.to_string());
            i += 1;
        }

        let rewritten: Vec<String> = para_lines
            .iter()
            .map(|p| {
                rewrite_inline_links_and_tags(p, &note.norm_path, env, discovered_inline_tags)
            })
            .collect();
        let content = rewritten.join("\n");
        let props = attach_verified_rich_if_needed(
            &content,
            make_props_with_indent(indent),
            noise,
            env.allowed_tags_lower,
        );
        blocks.push(BlockInput {
            id: Some(new_id()),
            sort_key: None,
            block_type: "paragraph".into(),
            content,
            props,
        });
    }

    if blocks.is_empty() {
        blocks.push(BlockInput {
            id: Some(new_id()),
            sort_key: None,
            block_type: "paragraph".into(),
            content: String::new(),
            props: json!({}),
        });
    }

    blocks
}

fn parse_heading_prefix(ltrim: &str) -> Option<(&'static str, &str)> {
    let hashes = ltrim.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = ltrim[hashes..].strip_prefix(' ')?;
    let btype = match hashes {
        1 => "heading1",
        2 => "heading2",
        3 => "heading3",
        _ => "heading4",
    };
    Some((btype, rest.trim()))
}

fn parse_list_prefix(ltrim: &str) -> Option<(&'static str, Option<bool>, &str)> {
    if let Some(r) = ltrim
        .strip_prefix("- [x] ")
        .or_else(|| ltrim.strip_prefix("- [X] "))
        .or_else(|| ltrim.strip_prefix("* [x] "))
        .or_else(|| ltrim.strip_prefix("* [X] "))
    {
        return Some(("todo", Some(true), r));
    }
    if let Some(r) = ltrim
        .strip_prefix("- [ ] ")
        .or_else(|| ltrim.strip_prefix("* [ ] "))
    {
        return Some(("todo", Some(false), r));
    }
    if matches!(ltrim, "- [x]" | "- [X]") {
        return Some(("todo", Some(true), ""));
    }
    if ltrim == "- [ ]" {
        return Some(("todo", Some(false), ""));
    }
    if let Some(r) = ltrim
        .strip_prefix("- ")
        .or_else(|| ltrim.strip_prefix("* "))
        .or_else(|| ltrim.strip_prefix("+ "))
    {
        return Some(("bullet", None, r));
    }
    if matches!(ltrim, "-" | "*") {
        return Some(("bullet", None, ""));
    }
    let digits = ltrim.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0
        && let Some(r) = ltrim[digits..].strip_prefix(". ")
    {
        return Some(("numbered", None, r));
    }
    None
}

fn parse_callout_admonition(first_line: &str) -> Option<(&'static str, &str)> {
    let t = first_line.trim_start();
    if !t.starts_with("[!") {
        return None;
    }
    let close = t.find(']')?;
    let kind = t[2..close].trim().to_ascii_lowercase();
    let tone = match kind.as_str() {
        "tip" | "success" | "check" => "tip",
        "warning" | "caution" | "danger" | "important" | "alert" => "warning",
        "note" | "quote" => "note",
        _ => "info",
    };
    Some((tone, t[close + 1..].trim()))
}

fn is_structural_line_start(ltrim: &str) -> bool {
    ltrim.starts_with("```")
        || ltrim.starts_with("~~~")
        || ltrim.starts_with('|')
        || matches!(ltrim, "---" | "***" | "___")
        || ltrim == ">"
        || ltrim.starts_with("> ")
        || parse_heading_prefix(ltrim).is_some()
        || parse_list_prefix(ltrim).is_some()
}

// =========================================================================================
// Two-Pass Streaming Orchestrator
// =========================================================================================

fn execute_two_pass_import<R: Read + Seek>(
    db: &mut Database,
    source: &mut CapacitiesSource<R>,
    archive_fallback_ts: &str,
    options: &CapacitiesImportOptions,
    dek: Option<&[u8; 32]>,
) -> AppResult<ImportBundleReport> {
    let mut report = ImportBundleReport::default();

    // ---------------- Pass 0: Parse `.md` objects, filter boilerplate, & map references ----------------
    let all_paths = source.paths().to_vec();
    let md_paths: Vec<String> = all_paths
        .iter()
        .filter(|p| is_object_markdown_path(p))
        .cloned()
        .collect();

    if md_paths.is_empty() {
        return Err(AppError::Validation(
            "取り込み対象の Capacities Markdown ノートが見つかりませんでした。".into(),
        ));
    }

    let mut candidate_notes: Vec<ParsedCapNote> = Vec::with_capacity(md_paths.len());
    let mut total_md_bytes: u64 = 0;

    for md_path in &md_paths {
        match source.read_markdown_utf8(md_path, &db.vault_dir) {
            Ok(raw_utf8) => {
                total_md_bytes = total_md_bytes.saturating_add(raw_utf8.len() as u64);
                if total_md_bytes > MAX_TOTAL_MD_BYTES {
                    return Err(AppError::Validation(
                        "Markdownノートの合計サイズが上限（256 MiB）を超過しています。".into(),
                    ));
                }
                let note = parse_cap_note_document(md_path, &raw_utf8);
                if options.skip_boilerplate_and_empty_logs
                    && should_skip_boilerplate_or_empty_log(&note)
                {
                    report.skipped += 1;
                    continue;
                }
                candidate_notes.push(note);
            }
            Err(e) => {
                report.skipped += 1;
                if report.warnings.len() < 20 {
                    report.warnings.push(format!("{md_path}: {e}"));
                }
            }
        }
    }

    if candidate_notes.is_empty() {
        return Err(AppError::Validation(
            "有効なオブジェクトが0件でした（オプション設定を確認してください）。".into(),
        ));
    }

    // Build preliminary title -> path index (preferring `Images/` when resolving Weblink `previewImage: '[[Untitled]]'`)
    let mut image_path_by_title_lower: HashMap<String, String> = HashMap::new();
    let mut any_path_by_title_lower: HashMap<String, String> = HashMap::new();
    for n in &candidate_notes {
        let tkey = n.title.to_lowercase();
        any_path_by_title_lower
            .entry(tkey.clone())
            .or_insert_with(|| n.norm_path.clone());
        if n.cap_type.eq_ignore_ascii_case("Image") {
            image_path_by_title_lower
                .entry(tkey)
                .or_insert_with(|| n.norm_path.clone());
        }
    }

    // Scan all note bodies to find:
    //  1) Every `.md` path referenced in ANY note's body (`body_referenced_md_paths`)
    //  2) Earliest referencing DailyNote date (`earliest_daily_ref_by_path`) for notes lacking `createdAt`
    //  3) Every `/Media/` path referenced in ANY note's body (`referenced_media_paths`)
    let mut body_referenced_md_paths: HashSet<String> = HashSet::new();
    let mut earliest_daily_ref_by_path: HashMap<String, String> = HashMap::new();
    let mut needed_media_paths: BTreeSet<String> = BTreeSet::new();

    for n in &candidate_notes {
        if let Some(ref sm) = n.self_media_norm_path
            && source.has_path(sm)
        {
            needed_media_paths.insert(sm.clone());
        }
        for line in &n.body_lines {
            let mut i = 0usize;
            while i < line.len() {
                if let Some(wl) = scan_wikilink_at(line, i) {
                    if let Some(target_p) = any_path_by_title_lower.get(&wl.target_title.to_lowercase()) {
                        body_referenced_md_paths.insert(target_p.clone());
                        if let Some(ref d) = n.daily_date {
                            earliest_daily_ref_by_path
                                .entry(target_p.clone())
                                .and_modify(|cur| {
                                    if d < cur {
                                        *cur = d.clone();
                                    }
                                })
                                .or_insert_with(|| d.clone());
                        }
                    }
                    i = wl.end_byte;
                    continue;
                }
                if let Some(ml) = scan_markdown_link_at(line, i) {
                    if let Some(resolved) = resolve_relative_archive_path(&n.norm_path, &ml.target) {
                        if is_media_archive_path(&resolved) {
                            if source.has_path(&resolved) {
                                needed_media_paths.insert(resolved);
                            }
                        } else if is_object_markdown_path(&resolved) {
                            body_referenced_md_paths.insert(resolved.clone());
                            if let Some(ref d) = n.daily_date {
                                earliest_daily_ref_by_path
                                    .entry(resolved)
                                    .and_modify(|cur| {
                                        if d < cur {
                                            *cur = d.clone();
                                        }
                                    })
                                    .or_insert_with(|| d.clone());
                            }
                        }
                    }
                    i = ml.end_byte;
                    continue;
                }
                i += line[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            }
        }
    }

    // Resolve `Weblinks.previewImage` -> target Image `.md` path (and underlying `/Media/` path)
    let note_idx_by_path: HashMap<String, usize> = candidate_notes
        .iter()
        .enumerate()
        .map(|(idx, n)| (n.norm_path.clone(), idx))
        .collect();

    let mut weblink_cover_media_path_by_note_path: HashMap<String, String> = HashMap::new();
    let mut preview_target_image_md_paths: HashSet<String> = HashSet::new();

    for n in &candidate_notes {
        if !n.cap_type.eq_ignore_ascii_case("Weblink") {
            continue;
        }
        let Some(ref raw_prev) = n.preview_image_raw else {
            continue;
        };
        let target_img_md = if let Some(ml) = scan_markdown_link_at(raw_prev, 0) {
            resolve_relative_archive_path(&n.norm_path, &ml.target)
        } else if let Some(wl) = scan_wikilink_at(raw_prev, 0) {
            if wl.target_title.eq_ignore_ascii_case("untitled") {
                None
            } else {
                image_path_by_title_lower
                    .get(&wl.target_title.to_lowercase())
                    .cloned()
            }
        } else {
            None
        };
        if let Some(img_md_path) = target_img_md
            && let Some(&img_idx) = note_idx_by_path.get(&img_md_path)
            && let Some(ref media_p) = candidate_notes[img_idx].self_media_norm_path
            && source.has_path(media_p)
        {
            preview_target_image_md_paths.insert(img_md_path);
            needed_media_paths.insert(media_p.clone());
            weblink_cover_media_path_by_note_path.insert(n.norm_path.clone(), media_p.clone());
        }
    }

    // Filter out pure OGP Weblink thumbnail `Untitled` Image objects when `merge_weblink_preview_images` is enabled
    // (never hiding user-uploaded `source: upload` images)
    let notes: Vec<ParsedCapNote> = candidate_notes
        .into_iter()
        .filter(|n| {
            let is_user_upload = n
                .raw_custom_props
                .get("source")
                .and_then(|v| v.to_clean_string())
                .is_some_and(|s| s.eq_ignore_ascii_case("upload"));
            if options.merge_weblink_preview_images
                && !is_user_upload
                && n.cap_type.eq_ignore_ascii_case("Image")
                && preview_target_image_md_paths.contains(&n.norm_path)
                && !body_referenced_md_paths.contains(&n.norm_path)
                && n.yaml_tags.is_empty()
                && n.subtitle.is_empty()
                && n.body_lines.is_empty()
            {
                return false;
            }
            true
        })
        .collect();

    // ---------------- Pass 1: Target Space, Types & Schema, Media Ingestion, Tags, & IDs ----------------
    let target_space_id = if options.create_new_space {
        let requested_name = options
            .new_space_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Imported Notes");
        let created = db.create_space(CreateSpaceInput {
            name: requested_name.chars().take(80).collect(),
            icon: "sparkles".into(),
            color: "#6366F1".into(),
            description: "Imported notes and media".into(),
        })?;
        created.id
    } else if let Some(ref sid) = options.space_id {
        sid.clone()
    } else {
        db.list_spaces()?
            .first()
            .map(|s| s.id.clone())
            .ok_or_else(|| AppError::NotFound("space".into()))?
    };
    report.target_space_id = Some(target_space_id.clone());

    // Ensure Object Types & infer custom PropertyDefinitions per type
    let existing_types = db.list_object_types(&target_space_id)?;
    let type_by_slug: HashMap<String, ObjectType> = existing_types
        .iter()
        .map(|t| (t.slug.to_lowercase(), t.clone()))
        .collect();
    let slug_by_name_lower: HashMap<String, String> = existing_types
        .iter()
        .map(|t| (t.name.to_lowercase(), t.slug.to_lowercase()))
        .collect();

    // Group notes by resolved canonical slug to infer properties
    let mut prop_accum_by_slug: HashMap<String, BTreeMap<String, PropAccumulator>> = HashMap::new();
    let mut converted_props_by_note_path: HashMap<String, Map<String, Value>> =
        HashMap::with_capacity(notes.len());
    let mut resolved_slug_by_note_path: HashMap<String, String> =
        HashMap::with_capacity(notes.len());
    let mut type_meta_by_slug: BTreeMap<String, (String, String, &'static str, &'static str, &'static str, Value)> =
        BTreeMap::new();

    for n in &notes {
        let (preset_slug, preset_name, preset_plural, icon, color, layout, ui_cfg) =
            preset_for_cap_type(&n.cap_type, &n.folder_plural);
        let target_slug = slug_by_name_lower
            .get(&preset_name.to_lowercase())
            .cloned()
            .unwrap_or_else(|| preset_slug.to_lowercase());
        type_meta_by_slug
            .entry(target_slug.clone())
            .or_insert((preset_name, preset_plural, icon, color, layout, ui_cfg));
        resolved_slug_by_note_path.insert(n.norm_path.clone(), target_slug.clone());

        let type_props_acc = prop_accum_by_slug.entry(target_slug.clone()).or_default();
        let mut obj_props = Map::new();
        for (raw_k, raw_v) in &n.raw_custom_props {
            let norm_k = normalize_prop_key_for_type(&target_slug, raw_k);
            let next_order = type_props_acc.len();
            let acc = type_props_acc.entry(norm_k.clone()).or_insert_with(|| PropAccumulator {
                seen_order: next_order,
                all_nums_in_rating_range: true,
                ..Default::default()
            });
            if let Some(json_v) = convert_prop_value_and_accumulate(&norm_k, raw_v, acc) {
                obj_props.insert(norm_k, json_v);
            }
        }
        if target_slug == "task"
            && !obj_props.contains_key("completed")
            && let Some(st) = obj_props.get("status").and_then(|v| v.as_str())
        {
            let done = matches!(st.to_ascii_lowercase().as_str(), "done" | "completed" | "完了");
            obj_props.insert("completed".into(), Value::Bool(done));
        }
        converted_props_by_note_path.insert(n.norm_path.clone(), obj_props);
    }

    // Create missing ObjectTypes & merge newly discovered PropertyDefinitions into existing ones
    let mut type_id_by_slug: HashMap<String, String> = HashMap::new();
    for (slug, (name, plural, icon, color, layout, ui_cfg)) in type_meta_by_slug {
        let inferred_defs: Vec<PropertyDefinition> = if let Some(acc_map) = prop_accum_by_slug.get(&slug) {
            let mut ordered: Vec<(&String, &PropAccumulator)> = acc_map.iter().collect();
            ordered.sort_by_key(|(_, a)| a.seen_order);
            ordered
                .into_iter()
                .enumerate()
                .map(|(i, (k, acc))| infer_property_definition(k, acc, i < 4))
                .collect()
        } else {
            Vec::new()
        };

        if let Some(existing_ot) = type_by_slug.get(&slug).cloned() {
            let existing_keys: HashSet<String> = existing_ot
                .properties_schema
                .iter()
                .map(|p| p.key.clone())
                .collect();
            let mut merged_schema = existing_ot.properties_schema.clone();
            let mut added_any = false;
            for def in inferred_defs {
                if !existing_keys.contains(&def.key) {
                    merged_schema.push(def);
                    added_any = true;
                }
            }
            if added_any {
                let _ = db.upsert_object_type(UpsertObjectTypeInput {
                    id: Some(existing_ot.id.clone()),
                    space_id: target_space_id.clone(),
                    name: existing_ot.name,
                    plural_name: existing_ot.plural_name,
                    description: existing_ot.description,
                    icon: existing_ot.icon,
                    color: existing_ot.color,
                    layout: existing_ot.layout,
                    properties_schema: merged_schema,
                    ui_config: Some(existing_ot.ui_config),
                    default_template_id: None,
                })?;
            }
            type_id_by_slug.insert(slug, existing_ot.id);
        } else {
            // Insert custom Capacities ObjectType with clean deterministic slug (`image`, `pdf`, `code`, etc.)
            let new_tid = new_id();
            let now = now_iso();
            let max_order: i64 = db.conn.query_row(
                "SELECT COALESCE(MAX(sort_order), 10) FROM object_types WHERE space_id = ?1",
                params![&target_space_id],
                |r| r.get(0),
            )?;
            let schema_json = serde_json::to_string(&inferred_defs)?;
            let ui_json = serde_json::to_string(&ui_cfg)?;
            let safe_name: String = name.chars().take(60).collect();
            let safe_plural: String = plural.chars().take(60).collect();
            db.conn.execute(
                "INSERT INTO object_types
                 (id, space_id, slug, name, plural_name, description, icon, color, layout, is_builtin, sort_order, properties_schema, ui_config_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, '', ?6, ?7, ?8, 0, ?9, ?10, ?11, ?12, ?13)",
                params![
                    &new_tid,
                    &target_space_id,
                    &slug,
                    &safe_name,
                    &safe_plural,
                    icon,
                    color,
                    layout,
                    max_order + 1,
                    schema_json,
                    ui_json,
                    &now,
                    &now,
                ],
            )?;
            report.created_types += 1;
            type_id_by_slug.insert(slug, new_tid);
        }
    }

    // Stream-ingest all needed media/attachment files directly into `GCBLOB02` + `file_assets`
    let mut ingested_media: HashMap<String, FileAssetSummary> =
        HashMap::with_capacity(needed_media_paths.len());
    for media_path in &needed_media_paths {
        match source.stream_ingest_media(db, &target_space_id, media_path) {
            Ok(summary) => {
                report.imported_media += 1;
                ingested_media.insert(media_path.clone(), summary);
            }
            Err(e) => {
                if report.warnings.len() < 20 {
                    report.warnings.push(format!("Media {media_path}: {e}"));
                }
            }
        }
    }

    // Collect & ensure all genuine Tags (YAML frontmatter tags + genuine inline `#tags` on non-noise lines)
    let existing_tags = db.list_tags(&target_space_id)?;
    let mut tag_id_by_lower: HashMap<String, String> = existing_tags
        .iter()
        .map(|t| (t.name.to_lowercase(), t.id.clone()))
        .collect();
    let mut all_discovered_tags: Vec<String> = Vec::new();
    for n in &notes {
        all_discovered_tags.extend(n.yaml_tags.iter().cloned());
        let mut in_fence = false;
        for line in &n.body_lines {
            let lt = line.trim_start();
            if lt.starts_with("```") || lt.starts_with("~~~") {
                in_fence = !in_fence;
                continue;
            }
            if !in_fence {
                let _ = normalize_and_extract_inline_tags(line, &mut all_discovered_tags);
            }
        }
    }
    for raw_tname in all_discovered_tags {
        let clean = raw_tname.trim().trim_start_matches('#').trim();
        // Inline tokens were already validated during extraction. An explicit
        // YAML tag can contain spaces or punctuation, or consist of digits.
        if clean.is_empty() {
            continue;
        }
        let key = clean.to_lowercase();
        if tag_id_by_lower.contains_key(&key) {
            continue;
        }
        let color = TAG_PALETTE[(existing_tags.len() + report.created_tags) % TAG_PALETTE.len()];
        match db.create_tag(CreateTagInput {
            space_id: target_space_id.clone(),
            name: clean.to_string(),
            color: color.to_string(),
            description: String::new(),
            pinned: None,
        }) {
            Ok(created) => {
                tag_id_by_lower.insert(key, created.id);
                report.created_tags += 1;
            }
            Err(e) if report.warnings.len() < 20 => report.warnings.push(e.to_string()),
            Err(_) => {}
        }
    }
    let allowed_tags_lower: HashSet<String> = tag_id_by_lower.keys().cloned().collect();

    // Pre-allocate Object UUIDs and build path & title lookup tables for Pass 2
    let mut path_to_obj: HashMap<String, AllocatedObjectMeta> = HashMap::with_capacity(notes.len());
    let mut title_to_obj: HashMap<String, AllocatedObjectMeta> = HashMap::with_capacity(notes.len());
    let mut media_owner_by_media_path: HashMap<String, AllocatedObjectMeta> = HashMap::new();

    for n in &notes {
        let slug = resolved_slug_by_note_path
            .get(&n.norm_path)
            .cloned()
            .unwrap_or_else(|| "page".into());
        let meta = AllocatedObjectMeta {
            id: new_id(),
            title: n.title.clone(),
            type_slug: slug,
        };
        path_to_obj.insert(n.norm_path.clone(), meta.clone());
        let tkey = n.title.trim().to_lowercase();
        if !tkey.is_empty() && tkey != "untitled" {
            // Prefer non-media / richer notes if two objects share the same title
            title_to_obj.entry(tkey).or_insert_with(|| meta.clone());
        }
        if let Some(ref sm) = n.self_media_norm_path {
            media_owner_by_media_path.insert(sm.clone(), meta);
        }
    }
    // Second pass for `Untitled` fallback only if needed
    for n in &notes {
        let tkey = n.title.trim().to_lowercase();
        if tkey == "untitled"
            && let Some(meta) = path_to_obj.get(&n.norm_path)
        {
            title_to_obj.entry(tkey).or_insert_with(|| meta.clone());
        }
    }

    // ---------------- Pass 2: Block Parsing, Batch Object Creation, & Forward Link Sync ----------------
    let env = BodyConvertEnv {
        path_to_obj: &path_to_obj,
        title_to_obj: &title_to_obj,
        media_owner_by_media_path: &media_owner_by_media_path,
        ingested_media: &ingested_media,
        allowed_tags_lower: &allowed_tags_lower,
    };

    let mut created_object_ids: Vec<String> = Vec::with_capacity(notes.len());

    for chunk in notes.chunks(IMPORT_BATCH_SIZE) {
        db.conn.execute_batch("BEGIN IMMEDIATE;")?;
        let batch_res = (|| -> AppResult<()> {
            for n in chunk {
                let alloc = &path_to_obj[&n.norm_path];
                let type_id = type_id_by_slug
                    .get(&alloc.type_slug)
                    .cloned()
                    .ok_or_else(|| AppError::NotFound("object type".into()))?;

                let mut inline_tag_names: Vec<String> = Vec::new();
                let blocks = convert_note_body_to_blocks(n, &env, &mut inline_tag_names);

                // Combine YAML frontmatter tags + genuine inline `#tags` into `object_tags`
                let mut tag_ids: Vec<String> = Vec::new();
                let mut seen_tids: HashSet<String> = HashSet::new();
                for tname in n.yaml_tags.iter().chain(inline_tag_names.iter()) {
                    let clean = tname.trim().trim_start_matches('#').trim().to_lowercase();
                    if let Some(tid) = tag_id_by_lower.get(&clean)
                        && seen_tids.insert(tid.clone())
                    {
                        tag_ids.push(tid.clone());
                    }
                }

                let mut props_map = converted_props_by_note_path
                    .get(&n.norm_path)
                    .cloned()
                    .unwrap_or_default();

                // Attach `primaryAssetId` (and `cover_media_id` for Image objects & Weblink OGP thumbnails)
                let mut cover_media_id: Option<String> = None;
                if let Some(ref self_med) = n.self_media_norm_path
                    && let Some(summary) = ingested_media.get(self_med)
                {
                    props_map.insert("primaryAssetId".into(), Value::String(summary.id.clone()));
                    if !summary.original_ext.is_empty() {
                        props_map.insert(
                            "fileExt".into(),
                            Value::String(summary.original_ext.to_ascii_uppercase()),
                        );
                    }
                    if alloc.type_slug == "image" && summary.preview_kind == "image" {
                        cover_media_id = Some(summary.id.clone());
                    }
                }
                if alloc.type_slug == "weblink"
                    && let Some(cov_path) = weblink_cover_media_path_by_note_path.get(&n.norm_path)
                    && let Some(summary) = ingested_media.get(cov_path)
                    && summary.preview_kind == "image"
                {
                    cover_media_id = Some(summary.id.clone());
                }

                // Guard `UNIQUE(space_id, daily_date)` when importing into an already-populated Space
                let safe_daily_date = match n.daily_date {
                    Some(ref d) => {
                        let exists: bool = db
                            .conn
                            .prepare_cached(
                                "SELECT EXISTS(SELECT 1 FROM objects WHERE space_id = ?1 AND daily_date = ?2 AND deleted_at IS NULL)",
                            )?
                            .query_row(params![&target_space_id, d], |r| r.get(0))?;
                        if exists { None } else { Some(d.clone()) }
                    }
                    None => None,
                };

                // Resolve authentic `created_at` & `updated_at`
                let created_at = n
                    .created_at_yaml
                    .clone()
                    .or_else(|| n.daily_date.as_ref().map(|d| format!("{d}T12:00:00+00:00")))
                    .or_else(|| n.updated_at_yaml.clone())
                    .or_else(|| {
                        earliest_daily_ref_by_path
                            .get(&n.norm_path)
                            .map(|d| format!("{d}T12:00:00+00:00"))
                    })
                    .unwrap_or_else(|| archive_fallback_ts.to_string());
                let updated_at = n
                    .updated_at_yaml
                    .clone()
                    .unwrap_or_else(|| created_at.clone());

                let safe_title: String = n.title.chars().take(240).collect();
                let safe_subtitle: Option<String> = if n.subtitle.trim().is_empty() {
                    None
                } else {
                    Some(n.subtitle.chars().take(500).collect())
                };

                match db.create_object_id_with_timestamps(
                    Some(alloc.id.clone()),
                    CreateObjectInput {
                        space_id: target_space_id.clone(),
                        type_id,
                        title: safe_title,
                        subtitle: safe_subtitle,
                        icon: None,
                        cover_color: None,
                        cover_media_id,
                        daily_date: safe_daily_date,
                        properties: Some(Value::Object(props_map)),
                        tag_ids: if tag_ids.is_empty() { None } else { Some(tag_ids) },
                        collection_ids: None,
                        initial_blocks: Some(blocks),
                    },
                    true,
                    false,
                    alloc.type_slug == "code",
                    dek,
                    Some(&created_at),
                    Some(&updated_at),
                ) {
                    Ok(oid) => {
                        if alloc.type_slug == "weblink" {
                            report.imported_weblink_ids.push(oid.clone());
                        }
                        created_object_ids.push(oid);
                        report.imported_objects += 1;
                    }
                    Err(e) => {
                        report.skipped += 1;
                        if report.warnings.len() < 20 {
                            report.warnings.push(format!("{}: {e}", n.title));
                        }
                    }
                }
            }
            Ok(())
        })();

        match batch_res {
            Ok(()) => db.conn.execute_batch("COMMIT;")?,
            Err(e) => {
                let _ = db.conn.execute_batch("ROLLBACK;");
                return Err(e);
            }
        }
    }

    // Post-insert forward-link synchronization across all imported objects
    report.resolved_links =
        rebuild_links_for_imported_objects(db, &target_space_id, &created_object_ids)?;

    Ok(report)
}

/// Re-evaluates `object_links` after all batches have been committed so forward references
/// (Object A inserted in batch 1 linking to Object B inserted in batch 5) are 100% connected.
fn rebuild_links_for_imported_objects(
    db: &mut Database,
    space_id: &str,
    object_ids: &[String],
) -> AppResult<usize> {
    if object_ids.is_empty() {
        return Ok(0);
    }
    let mut total_links = 0usize;
    let now = now_iso();

    db.conn.execute_batch("BEGIN IMMEDIATE;")?;
    let res = (|| -> AppResult<()> {
        let mut blk_stmt = db.conn.prepare_cached(
            "SELECT id, block_type, content, props_json FROM blocks WHERE object_id = ?1 ORDER BY sort_key ASC, position ASC",
        )?;
        let mut del_stmt = db
            .conn
            .prepare_cached("DELETE FROM object_links WHERE source_object_id = ?1")?;
        let mut exists_stmt = db.conn.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM objects WHERE id = ?1 AND space_id = ?2 AND deleted_at IS NULL)",
        )?;
        let mut ins_stmt = db.conn.prepare_cached(
            "INSERT INTO object_links (id, space_id, source_object_id, target_object_id, source_block_id, link_kind, context_snippet, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;

        for oid in object_ids {
            del_stmt.execute(params![oid])?;
            let rows: Vec<(String, String, String, String)> = blk_stmt
                .query_map(params![oid], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            let mut seen_pairs: HashSet<(String, String)> = HashSet::new();
            for (bid, btype, content, props_str) in rows {
                let snippet: String = strip_mentions_for_snippet(&content)
                    .chars()
                    .take(220)
                    .collect();

                // 1. Inline `@[[target_id|label]]` mentions (paragraphs, lists, headings, tables, etc.)
                for target_id in scan_mention_ids(&content) {
                    if target_id == *oid || !seen_pairs.insert((target_id.clone(), bid.clone())) {
                        continue;
                    }
                    let exists: bool =
                        exists_stmt.query_row(params![&target_id, space_id], |r| r.get(0))?;
                    if exists {
                        ins_stmt.execute(params![
                            new_id(),
                            space_id,
                            oid,
                            &target_id,
                            &bid,
                            "mention",
                            &snippet,
                            &now,
                        ])?;
                        total_links += 1;
                    }
                }

                // 2. Embedded object/media references (`object_ref`, `image`, `attachment`)
                if matches!(btype.as_str(), "object_ref" | "image" | "attachment")
                    && let Ok(pv) = serde_json::from_str::<Value>(&props_str)
                    && let Some(ref_id) = pv.get("refObjectId").and_then(|v| v.as_str())
                    && !ref_id.is_empty()
                    && ref_id != oid
                    && seen_pairs.insert((ref_id.to_string(), bid.clone()))
                {
                    let exists: bool =
                        exists_stmt.query_row(params![ref_id, space_id], |r| r.get(0))?;
                    if exists {
                        let embed_snip = if snippet.is_empty() {
                            pv.get("caption")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.is_empty())
                                .unwrap_or("Embedded object")
                                .chars()
                                .take(220)
                                .collect()
                        } else {
                            snippet
                        };
                        ins_stmt.execute(params![
                            new_id(),
                            space_id,
                            oid,
                            ref_id,
                            &bid,
                            "embed",
                            embed_snip,
                            &now,
                        ])?;
                        total_links += 1;
                    }
                }
            }
        }
        Ok(())
    })();

    match res {
        Ok(()) => {
            db.conn.execute_batch("COMMIT;")?;
            Ok(total_links)
        }
        Err(e) => {
            let _ = db.conn.execute_batch("ROLLBACK;");
            Err(e)
        }
    }
}

fn scan_mention_ids(content: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut rest = content;
    while let Some(pos) = rest.find("@[[") {
        let after = &rest[pos + 3..];
        if let Some(close) = after.find("]]") {
            let inner = &after[..close];
            if let Some((oid, _lbl)) = inner.split_once('|') {
                let clean = oid.trim();
                if !clean.is_empty() {
                    ids.push(clean.to_string());
                }
            }
            rest = &after[close + 2..];
        } else {
            break;
        }
    }
    ids
}

fn strip_mentions_for_snippet(content: &str) -> String {
    let mut out = String::with_capacity(content.len());
    let mut rest = content;
    while let Some(pos) = rest.find("@[[") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 3..];
        if let Some(close) = after.find("]]") {
            let inner = &after[..close];
            if let Some((_oid, lbl)) = inner.split_once('|') {
                out.push('@');
                out.push_str(lbl);
            }
            rest = &after[close + 2..];
        } else {
            out.push_str(&rest[pos..]);
            return out;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_capacities_folded_yaml_arrays_and_numbers() {
        let raw = "---\ntype: Book\ntitle: >-\n  Sample Book:\n  Subtitle Here\nauthor: Jane Doe\nratingScore: 2.5\ntags:\n  - 読書\n  - 集中\nstatus: '[[Done]]'\nurl: '[公式サイト](https://example.com/book_(1))'\n---\n\n# Sample Book: Subtitle Here\n\nBody text\n";
        let (fm, body) = parse_capacities_frontmatter(raw);
        assert_eq!(fm.get("type").and_then(|v| v.as_str()), Some("Book"));
        assert_eq!(
            fm.get("title").and_then(|v| v.as_str()),
            Some("Sample Book: Subtitle Here")
        );
        assert_eq!(fm.get("ratingScore"), Some(&CapYamlValue::Number(2.5)));
        assert_eq!(
            fm.get("tags"),
            Some(&CapYamlValue::List(vec![
                CapYamlValue::String("読書".into()),
                CapYamlValue::String("集中".into()),
            ]))
        );
        assert_eq!(fm.get("status").and_then(|v| v.as_str()), Some("[[Done]]"));
        assert!(body.starts_with("# Sample Book"));
    }

    #[test]
    fn scans_balanced_parentheses_in_capacities_links() {
        let line = "![Untitled](../Images/Media/Untitled%20(12).jpeg)";
        let scanned = scan_markdown_link_at(line, 0).unwrap();
        assert!(scanned.is_image);
        assert_eq!(scanned.label, "Untitled");
        assert_eq!(scanned.target, "../Images/Media/Untitled%20(12).jpeg");
        assert_eq!(
            resolve_relative_archive_path("Notes/DailyNotes/2026-04-01.md", &scanned.target),
            Some("Notes/Images/Media/Untitled (12).jpeg".into())
        );
    }

    #[test]
    fn separates_genuine_tags_from_sns_trend_noise() {
        let mut tags = Vec::new();
        let norm = normalize_and_extract_inline_tags("買い物メモ#todo #重要", &mut tags);
        assert_eq!(norm, "買い物メモ #todo #重要");
        assert_eq!(tags, vec!["todo".to_string(), "重要".to_string()]);

        let mut noise_tags = Vec::new();
        let noise_line = "- **注目ハッシュタグ**: #トピックA #トピックB";
        let norm_noise = normalize_and_extract_inline_tags(noise_line, &mut noise_tags);
        assert_eq!(norm_noise, noise_line);
        assert!(noise_tags.is_empty());

        let allowed: HashSet<String> = ["todo".into(), "重要".into()].into_iter().collect();
        let rich = build_verified_rich_ast("**注目ハッシュタグ**: #トピックA #トピックB", &allowed, false);
        let arr = rich.as_array().unwrap();
        assert!(arr.iter().all(|n| n.get("type").and_then(|v| v.as_str()) != Some("tag")));
        assert_eq!(
            serialize_pm_json_to_markdown(arr),
            "**注目ハッシュタグ**: #トピックA #トピックB"
        );
    }

    #[test]
    fn parses_short_capacities_and_unpiped_gfm_table_delimiters() {
        // Capacities frequently emits `:--` (2 dashes) for short columns, and GFM allows 1+ dashes
        assert_eq!(
            parse_gfm_delimiter_alignments("| :------------- | :--------- | :-- | :--- |", 4),
            Some(vec!["left", "left", "left", "left"])
        );
        assert_eq!(
            parse_gfm_delimiter_alignments("| :- | :-: | -: | - |", 4),
            Some(vec!["left", "center", "right", "left"])
        );
        assert_eq!(
            parse_gfm_delimiter_alignments("-- | :--: | --:", 3),
            Some(vec!["left", "center", "right"])
        );
        assert_eq!(parse_gfm_delimiter_alignments("| ::-- | -- |", 2), None);
        assert_eq!(unescape_gfm_table_br("行1<br>行2<BR />行3"), "行1\n行2\n行3");
    }
}
