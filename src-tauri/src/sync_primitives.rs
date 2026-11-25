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

/// Validate a fractional sort key (non-empty ASCII Base-62 without trailing `'0'`).
pub fn is_valid_sort_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key.bytes().all(|b| digit_index(b).is_some())
        && key.as_bytes().last() != Some(&b'0')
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
