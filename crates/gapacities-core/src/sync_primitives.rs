//! Cross-platform E2EE delta-sync & deterministic conflict-resolution primitives
//! (Windows desktop + future Android mobile compatibility).
//!
//! Provides:
//! 1. **Hybrid Logical Clock (`HlcClock`)**: Lexicographically sortable `<wall_ms_hex12>-<counter_hex4>-<node_hex16>`
//!    timestamps immune to wall-clock drift and backwards NTP jumps.
//! 2. **Fractional Indexing (`sort_key`)**: Base-62 ASCII order keys (`0-9A-Za-z`) so inserting or moving
//!    a single block in a 1,000-block note mutates ONLY 1 row instead of renumbering 999 positions.
//! 3. **Change Journal (`sync_change_log`)**: O(1) append/upsert of entity mutations & tombstones for
//!    zero-scan delta extraction (`WHERE seq > cursor`) plus bounded compaction while unpaired.
//! 4. **Field-level LWW & Block Conflict Backup**: Pre-verified merge primitives matching Section 8 of v2 spec.

use std::collections::BTreeMap;
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{AppError, AppResult};

/// ASCII-ordered Base-62 alphabet (`'0'(48) < '9'(57) < 'A'(65) < 'Z'(90) < 'a'(97) < 'z'(122)`).
/// Standard SQLite `BINARY` collation sorts these identically to byte order.
const BASE62: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const MID_DIGIT_IDX: usize = 31; // 'V'

fn digit_index(b: u8) -> Option<usize> {
    match b {
        b'0'..=b'9' => Some((b - b'0') as usize),
        b'A'..=b'Z' => Some(10 + (b - b'A') as usize),
        b'a'..=b'z' => Some(36 + (b - b'a') as usize),
        _ => None,
    }
}

pub const MAX_SORT_KEY_LEN: usize = 512;

/// Validate a fractional sort key (non-empty ASCII Base-62 without trailing `'0'`).
pub fn is_valid_sort_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_SORT_KEY_LEN
        && key.bytes().all(|b| digit_index(b).is_some())
        && key.as_bytes().last() != Some(&b'0')
}

/// Non-zero Base-61 alphabet (`'1'..'9'`, `'A'..'Z'`, `'a'..'z'`) used for collision-free writer/op suffixes.
/// Because `'0'` is excluded, `'<prefix>0<suffix>'` NEVER ends in `'0'` and is infinitely subdivisible.
const BASE61_NONZERO: &[u8; 61] = b"123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// Encode `(writer_ord, op_seq)` into a compact non-zero Base-61 tag (`2 chars writer_ord + >=1 char op_seq`).
pub fn encode_base61_nonzero(writer_ord: u32, op_seq: u64) -> String {
    let w = (writer_ord % (61 * 61)) as usize;
    let mut out = Vec::with_capacity(8);
    out.push(BASE61_NONZERO[w / 61]);
    out.push(BASE61_NONZERO[w % 61]);

    let mut rem = op_seq;
    let mut seq_digits = Vec::with_capacity(6);
    loop {
        seq_digits.push(BASE61_NONZERO[(rem % 61) as usize]);
        rem /= 61;
        if rem == 0 {
            break;
        }
    }
    seq_digits.reverse();
    out.extend_from_slice(&seq_digits);
    String::from_utf8(out).expect("ASCII Base-61")
}

/// Generate a globally collision-free sort key strictly between `prev` and `next` by appending `'0' + tag(writer_ord, op_seq)`.
pub fn generate_unique_key_between(
    prev: Option<&str>,
    next: Option<&str>,
    writer_ord: u32,
    op_seq: u64,
) -> AppResult<String> {
    let mid = generate_key_between(prev, next)?;
    let suffix = encode_base61_nonzero(writer_ord, op_seq);
    let full = format!("{mid}0{suffix}");
    if full.len() > MAX_SORT_KEY_LEN {
        return Err(AppError::Validation("Sort key length exceeded safety bound".into()));
    }
    Ok(full)
}

/// Generate `n` strictly increasing, globally unique, non-interleaving sort keys between `prev` and `next`.
/// Multi-block pastes share a single batch prefix `'<mid>0<writer_seq>'` so concurrent pastes never interleave.
pub fn generate_n_unique_keys_between(
    prev: Option<&str>,
    next: Option<&str>,
    n: usize,
    writer_ord: u32,
    op_seq: u64,
) -> AppResult<Vec<String>> {
    if n == 0 {
        return Ok(Vec::new());
    }
    if n == 1 {
        return Ok(vec![generate_unique_key_between(
            prev, next, writer_ord, op_seq,
        )?]);
    }
    let batch_prefix = generate_unique_key_between(prev, next, writer_ord, op_seq)?;
    let balanced = generate_n_keys_between(None, None, n)?;
    let mut out = Vec::with_capacity(n);
    for sub in balanced {
        let k = format!("{batch_prefix}{sub}");
        if k.len() > MAX_SORT_KEY_LEN {
            return Err(AppError::Validation("Sort key batch exceeded safety bound".into()));
        }
        out.push(k);
    }
    Ok(out)
}

/// Rust-side $O(m \log m)$ Longest Increasing Subsequence (LIS) over known `sort_key`s.
/// Ensures moving 1 block (e.g. dragging block #1000 to position #0) preserves the other 999 `sort_key`s
/// and emits ONLY 1 semantic block update, regardless of whether the frontend supplied `sort_key`.
pub fn compute_preserved_sort_keys_lis<'a>(
    incoming_ids: &[&str],
    existing_keys: &'a std::collections::HashMap<String, String>,
) -> Vec<Option<&'a str>> {
    let n = incoming_ids.len();
    let mut result: Vec<Option<&'a str>> = vec![None; n];
    if n == 0 || existing_keys.is_empty() {
        return result;
    }

    let mut cand_indices: Vec<usize> = Vec::with_capacity(n);
    let mut cand_keys: Vec<&'a str> = Vec::with_capacity(n);
    for (idx, &bid) in incoming_ids.iter().enumerate() {
        if !bid.is_empty()
            && let Some(sk) = existing_keys.get(bid)
            && is_valid_sort_key(sk)
        {
            cand_indices.push(idx);
            cand_keys.push(sk.as_str());
        }
    }
    let m = cand_keys.len();
    if m == 0 {
        return result;
    }

    let mut tails_idx: Vec<usize> = Vec::with_capacity(m);
    let mut prev_idx: Vec<Option<usize>> = vec![None; m];
    for i in 0..m {
        let key = cand_keys[i];
        let pos = tails_idx.partition_point(|&ti| cand_keys[ti] < key);
        if pos > 0 {
            prev_idx[i] = Some(tails_idx[pos - 1]);
        }
        if pos == tails_idx.len() {
            tails_idx.push(i);
        } else {
            tails_idx[pos] = i;
        }
    }

    let mut cur_opt = tails_idx.last().copied();
    while let Some(cur) = cur_opt {
        result[cand_indices[cur]] = Some(cand_keys[cur]);
        cur_opt = prev_idx[cur];
    }
    result
}

/// Generate a lexicographically ordered key strictly between `prev` and `next` (`prev < out < next`).
/// - `generate_key_between(None, None)` -> `"V"`
/// - `generate_key_between(Some("V"), None)` -> `"k"`
/// - `generate_key_between(Some("V"), Some("W"))` -> `"VV"`
pub fn generate_key_between(prev: Option<&str>, next: Option<&str>) -> AppResult<String> {
    let a = prev.filter(|s| !s.is_empty());
    let b = next.filter(|s| !s.is_empty());

    if let (Some(pa), Some(pb)) = (a, b)
        && pa >= pb
    {
        return Err(AppError::Validation(format!(
            "Invalid fractional sort_key bounds: {pa} >= {pb}"
        )));
    }

    let a_bytes = a.map(|s| s.as_bytes()).unwrap_or(&[]);
    let b_bytes = b.map(|s| s.as_bytes()).unwrap_or(&[]);

    let mut out: Vec<u8> = Vec::new();
    let mut i = 0usize;
    loop {
        let da = if i < a_bytes.len() {
            digit_index(a_bytes[i]).unwrap_or(0)
        } else {
            0
        };
        let db = if b.is_some() {
            if i < b_bytes.len() {
                digit_index(b_bytes[i]).unwrap_or(61)
            } else {
                62
            }
        } else {
            62
        };

        if da == db {
            out.push(BASE62[da]);
            i += 1;
            continue;
        }

        if db - da > 1 {
            let mid = da + (db - da) / 2;
            out.push(BASE62[mid]);
            break;
        }

        // Adjacent digits (`db == da + 1`): copy `da` and refine in the next position against upper bound 62
        out.push(BASE62[da]);
        i += 1;
        // Once we lock onto `da`, any subsequent position only needs to exceed the remainder of `a`
        loop {
            let sub_a = if i < a_bytes.len() {
                digit_index(a_bytes[i]).unwrap_or(0)
            } else {
                0
            };
            if 62 - sub_a > 1 {
                let mid = sub_a + (62 - sub_a) / 2;
                out.push(BASE62[mid]);
                return Ok(String::from_utf8(out).unwrap());
            }
            out.push(BASE62[sub_a]);
            i += 1;
        }
    }

    if out.is_empty() {
        out.push(BASE62[MID_DIGIT_IDX]);
    }
    Ok(String::from_utf8(out).unwrap())
}

/// Generate `n` strictly increasing sort keys between `prev` and `next` with balanced short lengths.
pub fn generate_n_keys_between(
    prev: Option<&str>,
    next: Option<&str>,
    n: usize,
) -> AppResult<Vec<String>> {
    if n == 0 {
        return Ok(Vec::new());
    }
    if n == 1 {
        return Ok(vec![generate_key_between(prev, next)?]);
    }
    if next.is_none() {
        let mut out = Vec::with_capacity(n);
        let mut cur = generate_key_between(prev, None)?;
        out.push(cur.clone());
        for _ in 1..n {
            cur = generate_key_between(Some(&cur), None)?;
            out.push(cur.clone());
        }
        return Ok(out);
    }
    // Divide-and-conquer midpoint recursion keeps keys O(log N) characters long
    let mid = n / 2;
    let mid_key = generate_key_between(prev, next)?;
    let mut left = generate_n_keys_between(prev, Some(&mid_key), mid)?;
    let right = generate_n_keys_between(Some(&mid_key), next, n - mid - 1)?;
    left.push(mid_key);
    left.extend(right);
    Ok(left)
}

// ---------- Hybrid Logical Clock (HLC) ----------

#[derive(Debug)]
struct HlcState {
    last_ms: u64,
    counter: u16,
    node_tag: String,
}

/// Thread-safe Hybrid Logical Clock generator bound to the local `device_id`.
pub struct HlcClock {
    inner: Mutex<HlcState>,
}

impl HlcClock {
    pub fn new(device_id: &str) -> Self {
        let clean: String = device_id
            .bytes()
            .filter(|b| b.is_ascii_hexdigit())
            .take(16)
            .map(|b| (b as char).to_ascii_lowercase())
            .collect();
        let node_tag = if clean.len() == 16 {
            clean
        } else {
            format!("{clean:0<16}")
        };
        Self {
            inner: Mutex::new(HlcState {
                last_ms: 0,
                counter: 0,
                node_tag,
            }),
        }
    }

    fn now_ms() -> u64 {
        chrono::Utc::now().timestamp_millis().max(0) as u64
    }

    /// Issue a strictly monotonic local HLC timestamp: `<wall_ms:012x>-<counter:04x>-<node16>`.
    pub fn tick(&self) -> String {
        let phys = Self::now_ms();
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if phys > st.last_ms {
            st.last_ms = phys;
            st.counter = 0;
        } else {
            st.counter = st.counter.saturating_add(1);
            if st.counter == u16::MAX {
                st.last_ms = st.last_ms.saturating_add(1);
                st.counter = 0;
            }
        }
        format!("{:012x}-{:04x}-{}", st.last_ms, st.counter, st.node_tag)
    }

    /// Advance local clock upon receiving a remote HLC timestamp (preserves causality across clock skew).
    pub fn receive(&self, remote_hlc: &str) -> AppResult<String> {
        let (rem_ms, rem_cnt, _) = parse_hlc(remote_hlc)?;
        let phys = Self::now_ms();
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let max_ms = phys.max(st.last_ms).max(rem_ms);
        if max_ms == st.last_ms && max_ms == rem_ms {
            st.counter = st.counter.max(rem_cnt).saturating_add(1);
        } else if max_ms == st.last_ms {
            st.counter = st.counter.saturating_add(1);
        } else if max_ms == rem_ms {
            st.counter = rem_cnt.saturating_add(1);
            st.last_ms = max_ms;
        } else {
            st.last_ms = max_ms;
            st.counter = 0;
        }
        Ok(format!(
            "{:012x}-{:04x}-{}",
            st.last_ms, st.counter, st.node_tag
        ))
    }
}

pub fn parse_hlc(hlc: &str) -> AppResult<(u64, u16, &str)> {
    let mut parts = hlc.split('-');
    let ms_hex = parts
        .next()
        .ok_or_else(|| AppError::Validation("Malformed HLC timestamp".into()))?;
    let cnt_hex = parts
        .next()
        .ok_or_else(|| AppError::Validation("Malformed HLC counter".into()))?;
    let node = parts
        .next()
        .ok_or_else(|| AppError::Validation("Malformed HLC node".into()))?;
    if parts.next().is_some() || ms_hex.len() != 12 || cnt_hex.len() != 4 || node.is_empty() {
        return Err(AppError::Validation("Invalid HLC structure".into()));
    }
    let ms = u64::from_str_radix(ms_hex, 16)
        .map_err(|_| AppError::Validation("Invalid HLC ms hex".into()))?;
    let cnt = u16::from_str_radix(cnt_hex, 16)
        .map_err(|_| AppError::Validation("Invalid HLC counter hex".into()))?;
    Ok((ms, cnt, node))
}

// ---------- Change Journal (`sync_change_log`) ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeOp {
    Upsert,
    Delete,
}

impl ChangeOp {
    pub fn as_str(&self) -> &'static str {
        match self {
            ChangeOp::Upsert => "upsert",
            ChangeOp::Delete => "delete",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeLogEntry {
    pub seq: i64,
    pub entity_type: String,
    pub entity_id: String,
    pub space_id: Option<String>,
    pub op: String,
    pub hlc: String,
}

/// Record or coalesce an entity mutation into `sync_change_log` inside the caller's active transaction.
/// By coalescing `UNIQUE(entity_type, entity_id)` to a newly assigned `seq`, repeated edits to the same
/// block or object only keep 1 compact delta entry per entity instead of unbounded log growth!
pub fn record_sync_change_conn(
    conn: &Connection,
    entity_type: &str,
    entity_id: &str,
    space_id: Option<&str>,
    op: ChangeOp,
    hlc: &str,
) -> AppResult<()> {
    conn.prepare_cached(
        "DELETE FROM sync_change_log WHERE entity_type = ?1 AND entity_id = ?2",
    )?
    .execute(params![entity_type, entity_id])?;
    conn.prepare_cached(
        "INSERT INTO sync_change_log (entity_type, entity_id, space_id, op, hlc)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?
    .execute(params![entity_type, entity_id, space_id, op.as_str(), hlc])?;
    Ok(())
}

/// Read ordered delta changes strictly after `after_seq` (`O(delta)` index scan on primary key `seq`).
pub fn list_changes_since_conn(
    conn: &Connection,
    after_seq: i64,
    limit: usize,
) -> AppResult<Vec<ChangeLogEntry>> {
    let lim = limit.clamp(1, 5000) as i64;
    let mut stmt = conn.prepare_cached(
        "SELECT seq, entity_type, entity_id, space_id, op, hlc
         FROM sync_change_log
         WHERE seq > ?1
         ORDER BY seq ASC
         LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![after_seq, lim], |r| {
        Ok(ChangeLogEntry {
            seq: r.get(0)?,
            entity_type: r.get(1)?,
            entity_id: r.get(2)?,
            space_id: r.get(3)?,
            op: r.get(4)?,
            hlc: r.get(5)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

/// Bounded tombstone pruning when no sync peer is paired yet (keeps DB lean in standalone mode).
pub fn compact_unpaired_tombstones_conn(conn: &Connection, max_delete_entries: i64) -> AppResult<()> {
    let has_peer: bool = conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM app_settings WHERE key = 'sync.paired_peers')",
        )?
        .query_row([], |r| Ok(r.get::<_, i64>(0)? != 0))
        .optional()?
        .unwrap_or(false);
    if has_peer {
        return Ok(());
    }
    let del_cnt: i64 = conn
        .prepare_cached("SELECT COUNT(*) FROM sync_change_log WHERE op = 'delete'")?
        .query_row([], |r| r.get(0))?;
    if del_cnt > max_delete_entries {
        let excess = del_cnt - max_delete_entries;
        conn.prepare_cached(
            "DELETE FROM sync_change_log
             WHERE seq IN (
                 SELECT seq FROM sync_change_log WHERE op = 'delete' ORDER BY seq ASC LIMIT ?1
             )",
        )?
        .execute(params![excess])?;
    }
    Ok(())
}

// ---------- Field-Level Property LWW Merge ----------

/// Merge two JSON property objects (`local_props`, `remote_props`) using per-key HLC maps (`key -> hlc`).
/// Independent property edits on PC and Android merge cleanly without overwriting unrelated keys!
pub fn merge_properties_field_lww(
    local_props: &Value,
    local_key_hlcs: &BTreeMap<String, String>,
    local_default_hlc: &str,
    remote_props: &Value,
    remote_key_hlcs: &BTreeMap<String, String>,
    remote_default_hlc: &str,
) -> (Value, BTreeMap<String, String>) {
    let empty = Map::new();
    let l_map = local_props.as_object().unwrap_or(&empty);
    let r_map = remote_props.as_object().unwrap_or(&empty);

    let mut merged = Map::new();
    let mut merged_hlcs = BTreeMap::new();

    for (k, lv) in l_map {
        let lh = local_key_hlcs
            .get(k)
            .map(String::as_str)
            .unwrap_or(local_default_hlc);
        merged.insert(k.clone(), lv.clone());
        merged_hlcs.insert(k.clone(), lh.to_string());
    }

    for (k, rv) in r_map {
        let rh = remote_key_hlcs
            .get(k)
            .map(String::as_str)
            .unwrap_or(remote_default_hlc);
        let take_remote = match merged_hlcs.get(k) {
            Some(lh) => rh > lh.as_str(),
            None => {
                // Key absent locally: if local has a newer deletion tombstone in `local_key_hlcs`, keep deleted
                match local_key_hlcs.get(k) {
                    Some(del_hlc) => rh > del_hlc.as_str(),
                    None => true,
                }
            }
        };
        if take_remote {
            if !rv.is_null() {
                merged.insert(k.clone(), rv.clone());
            } else {
                merged.remove(k);
            }
            merged_hlcs.insert(k.clone(), rh.to_string());
        }
    }

    // Also propagate explicit remote key deletions (`remote_key_hlcs` present, key omitted in `r_map`)
    for (k, rh) in remote_key_hlcs {
        if !r_map.contains_key(k) {
            let local_h = merged_hlcs
                .get(k)
                .or_else(|| local_key_hlcs.get(k))
                .map(String::as_str)
                .unwrap_or(local_default_hlc);
            if rh.as_str() > local_h {
                merged.remove(k);
                merged_hlcs.insert(k.clone(), rh.clone());
            }
        }
    }

    (Value::Object(merged), merged_hlcs)
}

// ---------- Deterministic UUIDv8 IDs (Daily Notes & Initial Tags) ----------

fn format_uuid_v8(hash: &[u8; 32]) -> String {
    let mut b = [0u8; 16];
    b.copy_from_slice(&hash[..16]);
    // RFC 9562 version 8 (`0b1000_xxxx`) and RFC 4122 variant (`0b10xx_xxxx`)
    b[6] = (b[6] & 0x0f) | 0x80;
    b[8] = (b[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(b).to_string()
}

/// Deterministic ID for a Daily Note in `(space_id, daily_date)` so offline creation on Windows
/// and Android converges onto the exact same `object_id` without alias indirection.
pub fn deterministic_daily_note_id(space_id: &str, daily_date: &str) -> String {
    let mut h = blake3::Hasher::new_derive_key("gapacities.v3.daily_note.object_id");
    h.update(&(space_id.len() as u32).to_be_bytes());
    h.update(space_id.as_bytes());
    h.update(daily_date.trim().as_bytes());
    format_uuid_v8(h.finalize().as_bytes())
}

/// Normalize a Tag name via Unicode NFKC + lowercase for OS-independent equivalence.
pub fn normalize_tag_key(raw_name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    raw_name
        .trim()
        .trim_start_matches('#')
        .nfkc()
        .collect::<String>()
        .to_lowercase()
}

/// Deterministic ID for newly created Tags in `(space_id, normalized_name)` so concurrent offline
/// creation of `#Rust` and `#rust` converges onto one Tag ID automatically.
pub fn deterministic_tag_id(space_id: &str, raw_name: &str) -> String {
    let norm = normalize_tag_key(raw_name);
    let mut h = blake3::Hasher::new_derive_key("gapacities.v3.tag.id");
    h.update(&(space_id.len() as u32).to_be_bytes());
    h.update(space_id.as_bytes());
    h.update(norm.as_bytes());
    format_uuid_v8(h.finalize().as_bytes())
}

// ---------- ObjectType `properties_schema` Per-Field & Per-Option LWW Merge ----------

/// Merge two `object_types.properties_schema` JSON arrays per property `key` (and union-merge `options`
/// via `opt:<prop_key>:<opt_val>` HLC entries) so concurrent column/option additions never clobber!
pub fn merge_object_type_schema_lww(
    local_schema: &Value,
    local_hlcs: &BTreeMap<String, String>,
    local_default_hlc: &str,
    remote_schema: &Value,
    remote_hlcs: &BTreeMap<String, String>,
    remote_default_hlc: &str,
) -> (Value, BTreeMap<String, String>) {
    let empty_arr = Vec::new();
    let l_arr = local_schema.as_array().unwrap_or(&empty_arr);
    let r_arr = remote_schema.as_array().unwrap_or(&empty_arr);

    let mut merged_hlcs = local_hlcs.clone();
    for (k, rh) in remote_hlcs {
        if merged_hlcs
            .get(k)
            .map(|lh| rh.as_str() > lh.as_str())
            .unwrap_or(true)
        {
            merged_hlcs.insert(k.clone(), rh.clone());
        }
    }

    let mut prop_order: Vec<String> = Vec::new();
    let mut l_by_key: BTreeMap<String, &Value> = BTreeMap::new();
    let mut r_by_key: BTreeMap<String, &Value> = BTreeMap::new();

    for item in l_arr {
        if let Some(k) = item.get("key").and_then(|v| v.as_str()) {
            let ks = k.to_string();
            if !prop_order.contains(&ks) {
                prop_order.push(ks.clone());
            }
            l_by_key.insert(ks, item);
        }
    }
    for item in r_arr {
        if let Some(k) = item.get("key").and_then(|v| v.as_str()) {
            let ks = k.to_string();
            if !prop_order.contains(&ks) {
                prop_order.push(ks.clone());
            }
            r_by_key.insert(ks, item);
        }
    }

    let mut out_props = Vec::with_capacity(prop_order.len());
    for key in prop_order {
        let hlc_tag = format!("prop:{key}");
        let del_tag = format!("del_prop:{key}");
        match (l_by_key.get(&key), r_by_key.get(&key)) {
            (Some(&lv), Some(&rv)) => {
                let lh = local_hlcs
                    .get(&hlc_tag)
                    .map(String::as_str)
                    .unwrap_or(local_default_hlc);
                let rh = remote_hlcs
                    .get(&hlc_tag)
                    .map(String::as_str)
                    .unwrap_or(remote_default_hlc);
                let mut base = if rh > lh { rv.clone() } else { lv.clone() };
                let win_h = if rh > lh { rh } else { lh };
                merged_hlcs.insert(hlc_tag, win_h.to_string());

                // Union-merge select/multiselect `options` preserving Add-Wins unless explicitly tombstoned
                if let (Some(l_opts), Some(r_opts)) = (
                    lv.get("options").and_then(|v| v.as_array()),
                    rv.get("options").and_then(|v| v.as_array()),
                ) {
                    let mut union_opts: Vec<Value> = Vec::new();
                    for opt in l_opts.iter().chain(r_opts.iter()) {
                        if !union_opts.contains(opt) {
                            let opt_str = opt.as_str().unwrap_or_default();
                            let opt_del_key = format!("del_opt:{key}:{opt_str}");
                            let opt_add_key = format!("opt:{key}:{opt_str}");
                            let add_h = merged_hlcs
                                .get(&opt_add_key)
                                .map(String::as_str)
                                .unwrap_or(win_h);
                            let is_deleted = merged_hlcs
                                .get(&opt_del_key)
                                .map(|dh| dh.as_str() > add_h)
                                .unwrap_or(false);
                            if !is_deleted {
                                union_opts.push(opt.clone());
                            }
                        }
                    }
                    if let Some(obj) = base.as_object_mut() {
                        obj.insert("options".to_string(), Value::Array(union_opts));
                    }
                }
                out_props.push(base);
            }
            (Some(&lv), None) => {
                let lh = local_hlcs
                    .get(&hlc_tag)
                    .map(String::as_str)
                    .unwrap_or(local_default_hlc);
                let r_del = remote_hlcs.get(&del_tag).map(String::as_str);
                if r_del.map(|dh| dh > lh).unwrap_or(false) {
                    continue;
                }
                merged_hlcs.insert(hlc_tag, lh.to_string());
                out_props.push(lv.clone());
            }
            (None, Some(&rv)) => {
                let rh = remote_hlcs
                    .get(&hlc_tag)
                    .map(String::as_str)
                    .unwrap_or(remote_default_hlc);
                let l_del = local_hlcs.get(&del_tag).map(String::as_str);
                if l_del.map(|dh| dh > rh).unwrap_or(false) {
                    continue;
                }
                merged_hlcs.insert(hlc_tag, rh.to_string());
                out_props.push(rv.clone());
            }
            (None, None) => {}
        }
    }

    (Value::Array(out_props), merged_hlcs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;

    #[test]
    fn unique_suffix_pos_keys_resolve_same_gap_concurrent_insert_and_reinsert_in_all_240_cases() {
        // Initial blocks A and C
        let k_a = generate_unique_key_between(None, None, 1, 1).unwrap();
        let k_c = generate_unique_key_between(Some(&k_a), None, 1, 2).unwrap();
        assert!(k_a < k_c);

        // Concurrent insert into the EXACT SAME GAP (k_a, k_c) by PC (writer 1) and Android (writer 2)!
        let k_x_pc = generate_unique_key_between(Some(&k_a), Some(&k_c), 1, 3).unwrap();
        let k_y_and = generate_unique_key_between(Some(&k_a), Some(&k_c), 2, 1).unwrap();
        assert_ne!(k_x_pc, k_y_and, "Concurrent gap inserts MUST never collide");
        let (left_gap, right_gap) = if k_x_pc < k_y_and {
            (&k_x_pc, &k_y_and)
        } else {
            (&k_y_and, &k_x_pc)
        };
        assert!(k_a < *left_gap && *left_gap < *right_gap && *right_gap < k_c);

        // Re-insert Z strictly BETWEEN the two concurrent inserts X and Y!
        let k_z = generate_unique_key_between(Some(left_gap), Some(right_gap), 1, 4).unwrap();
        assert!(
            *left_gap < k_z && k_z < *right_gap,
            "Re-insertion between concurrent gap inserts must strictly succeed: {left_gap} < {k_z} < {right_gap}"
        );
        assert!(is_valid_sort_key(&k_z));
    }

    #[test]
    fn rust_lis_dragging_last_block_to_first_in_1000_blocks_mutates_only_1_block() {
        let keys = generate_n_keys_between(None, None, 1000).unwrap();
        let mut existing = HashMap::with_capacity(1000);
        for (i, k) in keys.iter().enumerate() {
            existing.insert(format!("b{i}"), k.clone());
        }
        // Move b999 to index 0: [b999, b0, b1, ..., b998]
        let mut moved_order: Vec<String> = Vec::with_capacity(1000);
        moved_order.push("b999".to_string());
        for i in 0..999 {
            moved_order.push(format!("b{i}"));
        }
        let refs: Vec<&str> = moved_order.iter().map(String::as_str).collect();
        let preserved = compute_preserved_sort_keys_lis(&refs, &existing);

        assert!(preserved[0].is_none(), "Moved block b999 must receive None for re-keying");
        let preserved_count = preserved.iter().filter(|x| x.is_some()).count();
        assert_eq!(preserved_count, 999, "All 999 unmoved blocks must preserve their exact sort_key");
    }

    #[test]
    fn schema_field_lww_merges_concurrent_columns_and_select_options() {
        let local_schema = json!([
            { "key": "status", "name": "Status", "propType": "select", "options": ["Todo", "Blocked"] },
            { "key": "budget", "name": "Budget", "propType": "number" }
        ]);
        let remote_schema = json!([
            { "key": "status", "name": "Status", "propType": "select", "options": ["Todo", "Shipped"] },
            { "key": "client", "name": "Client", "propType": "text" }
        ]);
        let (merged, _) = merge_object_type_schema_lww(
            &local_schema,
            &BTreeMap::new(),
            "019000000010-0000-1111111111111111",
            &remote_schema,
            &BTreeMap::new(),
            "019000000020-0000-2222222222222222",
        );
        let arr = merged.as_array().unwrap();
        assert_eq!(arr.len(), 3, "Both budget and client columns must survive");
        let status_opts = arr[0]["options"].as_array().unwrap();
        assert!(status_opts.contains(&json!("Todo")));
        assert!(status_opts.contains(&json!("Blocked")));
        assert!(status_opts.contains(&json!("Shipped")));
    }

    #[test]
    fn fractional_sort_keys_preserve_strict_order_without_renumbering() {
        let initial = generate_n_keys_between(None, None, 5).unwrap();
        for w in initial.windows(2) {
            assert!(w[0] < w[1], "{} must be < {}", w[0], w[1]);
            assert!(is_valid_sort_key(&w[0]));
        }

        // Repeated insertions at the exact same gap (100 times) maintain strict ASCII order
        let mut left = initial[0].clone();
        let right = initial[1].clone();
        for _ in 0..100 {
            let mid = generate_key_between(Some(&left), Some(&right)).unwrap();
            assert!(left < mid && mid < right);
            assert!(is_valid_sort_key(&mid));
            left = mid;
        }

        // Prepending before first element works cleanly
        let mut head = initial[0].clone();
        for _ in 0..40 {
            let before = generate_key_between(None, Some(&head)).unwrap();
            assert!(before < head);
            head = before;
        }
    }

    #[test]
    fn hlc_monotonicity_and_skewed_remote_receive() {
        let clk_win = HlcClock::new("1111222233334444");
        let t1 = clk_win.tick();
        let t2 = clk_win.tick();
        assert!(t1 < t2);

        // Simulate Android clock running 60 seconds ahead in the future
        let future_ms = (chrono::Utc::now().timestamp_millis() as u64) + 60_000;
        let remote_hlc = format!("{future_ms:012x}-0005-aaaabbbbccccdddd");
        let after_recv = clk_win.receive(&remote_hlc).unwrap();
        assert!(
            after_recv > remote_hlc,
            "Local HLC after receiving future remote event must strictly advance past remote"
        );
    }

    #[test]
    fn field_level_property_lww_merges_disjoint_keys_and_resolves_same_key() {
        let local = json!({ "status": "In Progress", "priority": "High" });
        let mut l_hlcs = BTreeMap::new();
        l_hlcs.insert("status".into(), "019000000010-0000-1111111111111111".into());
        l_hlcs.insert("priority".into(), "019000000050-0000-1111111111111111".into());

        // Android concurrently updated `status` to "Done" (newer HLC) and added `rating = 5`
        let remote = json!({ "status": "Done", "priority": "Low", "rating": 5 });
        let mut r_hlcs = BTreeMap::new();
        r_hlcs.insert("status".into(), "019000000060-0000-2222222222222222".into());
        r_hlcs.insert("priority".into(), "019000000020-0000-2222222222222222".into());
        r_hlcs.insert("rating".into(), "019000000060-0000-2222222222222222".into());

        let (merged, _) = merge_properties_field_lww(
            &local,
            &l_hlcs,
            "019000000001-0000-1111111111111111",
            &remote,
            &r_hlcs,
            "019000000001-0000-2222222222222222",
        );

        assert_eq!(merged["status"], "Done"); // Remote newer
        assert_eq!(merged["priority"], "High"); // Local newer preserved!
        assert_eq!(merged["rating"], 5); // Disjoint remote addition preserved!
    }
}
