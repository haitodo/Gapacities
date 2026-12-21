//! Cloudflare R2 & Workers Free Tier Monitor for Gapacities (Dedicated Account Architecture).
//!
//! Two-tier zero-quota-cost architecture:
//! 1. **Authoritative Account GraphQL Analytics** (`POST https://api.cloudflare.com/client/v4/graphql`):
//!    Queries Cloudflare directly from the client device (`reqwest` with `native-tls` on Windows and
//!    `rustls` + `webpki-root-certs` on Android) using a read-only `Account Analytics: Read` API token
//!    wrapped with the vault's hardware/2FA `VMK` (`XChaCha20-Poly1305`) inside `app_settings`.
//!    Consumes **zero** R2 Class A/B operations and **zero** Worker invocations, and never leaves the device.
//! 2. **Zero-Network Local Vault R2 Ledger** (`VaultR2Ledger`):
//!    Because Gapacities' R2 objects (`head`, `commits/<sha256>`, `packs/<id>`, `blobs/<id>`) are
//!    content-addressed and append-only on a dedicated Cloudflare account, every synced device can
//!    estimate Vault R2 storage (`10 GB-month` limit) with near-exact fidelity even without an API token,
//!    plus track per-device monthly Class A / Class B operations and daily Worker requests.
//! 3. **Configurable R2 Pay-As-You-Go Hard Brake** (default 90%: `9.0 GB`, `900,000` Class A, `9,000,000` Class B):
//!    Automatically pauses R2 uploads before crossing free-tier thresholds while keeping all note edits
//!    safely committed in local encrypted SQLite and `sync_outbox`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use chrono::{Datelike, Duration as ChronoDuration, FixedOffset, NaiveDate, TimeZone, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::db::now_iso;
use crate::error::{AppError, AppResult};
use crate::runtime::VaultRuntime;
use crate::security;

pub const CF_GRAPHQL_ENDPOINT: &str = "https://api.cloudflare.com/client/v4/graphql";

// Official Cloudflare Free Tier Limits (decimal bytes matching Cloudflare R2 / Workers billing)
pub const R2_FREE_STORAGE_BYTES: u64 = 10_000_000_000; // 10 GB-month
pub const R2_FREE_MONTHLY_CLASS_A: u64 = 1_000_000; // 1,000,000 Class A ops / month
pub const R2_FREE_MONTHLY_CLASS_B: u64 = 10_000_000; // 10,000,000 Class B ops / month
pub const WORKERS_FREE_DAILY_REQUESTS: u64 = 100_000; // 100,000 requests / UTC day
pub const WORKERS_FREE_CPU_LIMIT_MS: f64 = 10.0; // 10 ms CPU / invocation on Workers Free

// Refresh TTLs (never polled by a tight timer; checked on UI open or piggybacked after sync)
pub const CF_USAGE_UI_CACHE_TTL_MS: i64 = 5 * 60_000; // 5 minutes on Settings / Popover open
pub const CF_USAGE_BG_SYNC_TTL_MS: i64 = 15 * 60_000; // 15 minutes when piggybacked onto sync
pub const CF_BILLABLE_CACHE_TTL_MS: i64 = 24 * 3_600_000; // 24 hours for optional Billable Usage API
const STALE_OVERVIEW_WINDOW_MS: i64 = 2 * 3_600_000; // 2 hours freshness window for live header badge

// Alert thresholds (%)
pub const QUOTA_NOTICE_PCT: f64 = 70.0;
pub const QUOTA_WARNING_PCT: f64 = 85.0;
pub const QUOTA_CRITICAL_PCT: f64 = 95.0;
pub const DEFAULT_HARD_BRAKE_PCT: u8 = 90;

// Strictly device-local `app_settings` keys (never harvested into `sync_outbox`)
const KV_CF_ACCOUNT_ID: &str = "cf.account_id";
const KV_CF_ANALYTICS_TOKEN_ENC: &str = "cf.analytics_token_enc";
const KV_CF_BILLABLE_ENABLED: &str = "cf.billable_enabled";
const KV_CF_HARD_BRAKE_ENABLED: &str = "cf.hard_brake_enabled";
const KV_CF_HARD_BRAKE_PCT: &str = "cf.hard_brake_pct";
const KV_CF_USAGE_RAW_GQL_JSON: &str = "cf.usage_raw_gql_json";
const KV_CF_USAGE_FETCHED_AT: &str = "cf.usage_fetched_at";
const KV_CF_BILLABLE_SNAPSHOT_JSON: &str = "cf.billable_snapshot_json";
const KV_CF_BILLABLE_FETCHED_AT: &str = "cf.billable_fetched_at";
const KV_CF_VAULT_R2_LEDGER_JSON: &str = "cf.vault_r2_ledger_json";
const KV_CF_LAST_BRAKE_REASON: &str = "cf.last_brake_reason";

const CF_TOKEN_AAD: &[u8] = b"gapacities.v3.cf_analytics_token";

// Lock-free accumulators incremented by `WorkerHttpTransport` during unlocked HTTP I/O
// and drained into `VaultR2Ledger` whenever `VaultRuntime` is next locked.
static PENDING_TRANSPORT_CLASS_A: AtomicU64 = AtomicU64::new(0);
static PENDING_TRANSPORT_CLASS_B: AtomicU64 = AtomicU64::new(0);
static PENDING_TRANSPORT_WORKER_REQS: AtomicU64 = AtomicU64::new(0);

/// Record R2 Class A / Class B operations and Worker invocations executed by `WorkerHttpTransport`
/// without requiring a database lock during network I/O.
pub fn record_transport_usage(class_a: u64, class_b: u64, worker_requests: u64) {
    if class_a > 0 {
        PENDING_TRANSPORT_CLASS_A.fetch_add(class_a, Ordering::Relaxed);
    }
    if class_b > 0 {
        PENDING_TRANSPORT_CLASS_B.fetch_add(class_b, Ordering::Relaxed);
    }
    if worker_requests > 0 {
        PENDING_TRANSPORT_WORKER_REQS.fetch_add(worker_requests, Ordering::Relaxed);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudflareMonitorConfig {
    pub account_id: String,
    pub has_api_token: bool,
    #[serde(default)]
    pub billable_enabled: bool,
    #[serde(default = "default_true")]
    pub hard_brake_enabled: bool,
    #[serde(default = "default_hard_brake_pct")]
    pub hard_brake_pct: u8,
}

fn default_true() -> bool {
    true
}

fn default_hard_brake_pct() -> u8 {
    DEFAULT_HARD_BRAKE_PCT
}

impl Default for CloudflareMonitorConfig {
    fn default() -> Self {
        Self {
            account_id: String::new(),
            has_api_token: false,
            billable_enabled: false,
            hard_brake_enabled: true,
            hard_brake_pct: DEFAULT_HARD_BRAKE_PCT,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveCloudflareMonitorConfigInput {
    pub account_id: String,
    /// `None` or empty preserves existing token; `"__CLEAR__"` deletes stored token; otherwise encrypts & saves.
    #[serde(default)]
    pub api_token: Option<String>,
    #[serde(default)]
    pub billable_enabled: bool,
    #[serde(default = "default_true")]
    pub hard_brake_enabled: bool,
    #[serde(default = "default_hard_brake_pct")]
    pub hard_brake_pct: u8,
}

/// Persistent O(1) local ledger stored in `app_settings` (`cf.vault_r2_ledger_json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct StoredVaultR2Ledger {
    sync_vault_id_hex: String,
    head_bytes: u64,
    max_accounted_commit_seq: u64,
    commit_count: u64,
    commits_bytes: u64,
    pack_count: u64,
    packs_bytes: u64,
    /// All immutable `blob_id -> encrypted_disk_len` ever uploaded to or observed from R2
    /// (retained even after local note deletion since R2 objects are immutable).
    ever_synced_blobs: BTreeMap<String, u64>,
    local_month_ym: String,
    local_month_class_a: u64,
    local_month_class_b: u64,
    local_day_ymd: String,
    local_day_worker_requests: u64,
    updated_at_ms: i64,
}

/// Public summary of the local zero-network R2 Vault Ledger.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VaultR2LedgerSummary {
    pub sync_initialized: bool,
    pub head_seq: u64,
    pub head_bytes: u64,
    pub commit_count: u64,
    pub commits_bytes: u64,
    pub pack_count: u64,
    pub packs_bytes: u64,
    pub blob_count: u64,
    pub blobs_bytes: u64,
    pub estimated_total_r2_bytes: u64,
    pub pending_upload_bytes: u64,
    pub this_device_month_class_a: u64,
    pub this_device_month_class_b: u64,
    pub this_device_today_worker_requests: u64,
    pub updated_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudflareQuotaMetric {
    pub id: String,
    pub service: String,     // "R2" | "Workers"
    pub label: String,
    pub unit: String,        // "bytes" | "ops" | "requests"
    pub reset_cycle: String, // "daily_utc" | "monthly_utc"
    pub used: u64,
    pub free_limit: u64,
    pub usage_pct: f64,
    pub is_estimated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projected_end_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projected_end_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_hours_to_limit: Option<f64>,
    pub overage_policy: String, // "payg_guarded" | "hard_stop"
    pub estimated_overage_usd: f64,
    pub status: String, // "ok" | "notice" | "warning" | "critical"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CpuWindow {
    pub requests: u64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub exceeded: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CpuProfile {
    pub http: Option<CpuWindow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CfWorkersCpuMetric {
    pub script_name: Option<String>,
    pub cpu_p50_ms: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_p95_ms: Option<f64>,
    pub cpu_p99_ms: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<CpuProfile>,
    pub cpu_limit_ms: f64,
    pub errors_today: u64,
    pub subrequests_today: u64,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CfDailyUsagePoint {
    pub date: String,
    pub r2_storage_bytes: u64,
    pub r2_class_a_ops: u64,
    pub r2_class_b_ops: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CfBillableSummary {
    pub fetched_at: i64,
    pub current_period_usd: f64,
    pub item_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_end: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CfQuotaAlert {
    pub level: String, // "notice" | "warning" | "critical"
    pub metric_id: String,
    pub title: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct QuotaOverview {
    pub level: String, // "ok" | "notice" | "warning" | "critical" | "unknown"
    pub compact: String,
    pub message: String,
    pub r2_storage_bytes: Option<u64>,
    pub r2_storage_limit_bytes: u64,
    pub r2_class_a_ops: Option<u64>,
    pub r2_class_a_limit_ops: u64,
    pub r2_class_b_ops: Option<u64>,
    pub r2_class_b_limit_ops: u64,
    pub workers_requests_today: Option<u64>,
    pub workers_requests_limit: u64,
    pub is_estimated_storage: bool,
    pub hard_brake_active: bool,
    pub hard_brake_reason: Option<String>,
    pub measured_at: Option<i64>,
    pub expires_at: Option<i64>,
    pub details: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudflareUsageReport {
    pub overview: QuotaOverview,
    pub source: String, // "graphql" | "local_vault_ledger" | "unconfigured"
    pub configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id_masked: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<i64>,
    pub is_cached: bool,
    pub overall_status: String,
    pub next_daily_reset_at: i64,
    pub next_monthly_reset_at: i64,
    pub hard_brake_enabled: bool,
    pub hard_brake_pct: u8,
    pub metrics: Vec<CloudflareQuotaMetric>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workers_cpu: Option<CfWorkersCpuMetric>,
    pub daily_history_30d: Vec<CfDailyUsagePoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billable: Option<CfBillableSummary>,
    pub vault_ledger: VaultR2LedgerSummary,
    pub alerts: Vec<CfQuotaAlert>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum R2OperationClass {
    ClassA,
    ClassB,
    Free,
}

/// Official Cloudflare R2 operation class mapping (`r2OperationsAdaptiveGroups.dimensions.actionType`).
/// `UsageSummary` is Class B per Cloudflare R2 pricing docs; `Delete*`/`Abort*` are free.
pub fn classify_r2_action_type(action_type: &str) -> R2OperationClass {
    let trimmed = action_type.trim();
    match trimmed {
        "DeleteObject"
        | "DeleteObjects"
        | "DeleteBucket"
        | "AbortMultipartUpload"
        | "DeleteBucketEncryption"
        | "DeleteBucketCors"
        | "DeleteBucketLifecycle" => R2OperationClass::Free,
        "GetObject"
        | "HeadObject"
        | "HeadBucket"
        | "UsageSummary"
        | "GetBucketEncryption"
        | "GetBucketCors"
        | "GetBucketLocation"
        | "GetBucketLifecycleConfiguration" => R2OperationClass::ClassB,
        "PutObject"
        | "CopyObject"
        | "ListObjects"
        | "ListObjectsV2"
        | "ListBuckets"
        | "PutBucket"
        | "CreateMultipartUpload"
        | "UploadPart"
        | "UploadPartCopy"
        | "CompleteMultipartUpload"
        | "ListMultipartUploads"
        | "ListParts"
        | "LifecycleStorageTierTransition"
        | "PutBucketEncryption"
        | "PutBucketCors"
        | "PutBucketLifecycleConfiguration" => R2OperationClass::ClassA,
        other => {
            let lower = other.to_ascii_lowercase();
            if lower.starts_with("delete") || lower.starts_with("abort") {
                R2OperationClass::Free
            } else if lower.starts_with("get") || lower.starts_with("head") {
                R2OperationClass::ClassB
            } else {
                R2OperationClass::ClassA
            }
        }
    }
}

pub fn quota_status_for_pct(pct: f64) -> &'static str {
    if pct >= QUOTA_CRITICAL_PCT {
        "critical"
    } else if pct >= QUOTA_WARNING_PCT {
        "warning"
    } else if pct >= QUOTA_NOTICE_PCT {
        "notice"
    } else {
        "ok"
    }
}

fn status_severity_rank(status: &str) -> u8 {
    match status {
        "critical" => 3,
        "warning" => 2,
        "notice" => 1,
        _ => 0,
    }
}

pub fn mask_account_id(account_id: &str) -> Option<String> {
    let clean = account_id.trim();
    if clean.is_empty() {
        return None;
    }
    if clean.len() <= 8 {
        return Some(clean.to_string());
    }
    Some(format!("{}…{}", &clean[..4], &clean[clean.len() - 4..]))
}

pub fn validate_account_id(raw: &str) -> AppResult<String> {
    let clean = raw.trim().to_ascii_lowercase();
    if clean.len() != 32 || !clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(AppError::Validation(
            "Cloudflare Account ID は 32 文字の 16 進数文字列で指定してください。".into(),
        ));
    }
    Ok(clean)
}

pub fn compute_utc_reset_bounds(now_ms: i64) -> (i64, i64, i64, i64, u32) {
    let dt = Utc
        .timestamp_millis_opt(now_ms)
        .single()
        .unwrap_or_else(Utc::now);
    let today = dt.date_naive();
    let day_start = Utc
        .from_utc_datetime(&today.and_hms_opt(0, 0, 0).unwrap())
        .timestamp_millis();
    let next_day_start = day_start + 86_400_000;

    let month_first = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap();
    let next_month_first = if today.month() == 12 {
        NaiveDate::from_ymd_opt(today.year() + 1, 1, 1).unwrap()
    } else {
        NaiveDate::from_ymd_opt(today.year(), today.month() + 1, 1).unwrap()
    };
    let month_start = Utc
        .from_utc_datetime(&month_first.and_hms_opt(0, 0, 0).unwrap())
        .timestamp_millis();
    let next_month_start = Utc
        .from_utc_datetime(&next_month_first.and_hms_opt(0, 0, 0).unwrap())
        .timestamp_millis();
    let days_in_month = ((next_month_start - month_start) / 86_400_000).max(28) as u32;

    (
        day_start,
        next_day_start,
        month_start,
        next_month_start,
        days_in_month,
    )
}

fn format_jst_stamp(ms: i64) -> String {
    let jst = FixedOffset::east_opt(9 * 3600).unwrap();
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| t.with_timezone(&jst).format("%m/%d %H:%M").to_string())
        .unwrap_or_else(|| "—".into())
}

fn compact_pct(p: f64) -> String {
    if p > 0.0 && p < 1.0 {
        "<1%".into()
    } else {
        format!("{}%", p.floor() as u64)
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn format_decimal_bytes(bytes: u64) -> String {
    if bytes < 1_000 {
        format!("{bytes} B")
    } else if bytes < 1_000_000 {
        format!("{:.1} KB", bytes as f64 / 1e3)
    } else if bytes < 1_000_000_000 {
        format!("{:.1} MB", bytes as f64 / 1e6)
    } else {
        format!("{:.2} GB", bytes as f64 / 1e9)
    }
}

// ============================================================================
// 1. Local SQLite KV & Vault R2 Ledger Management
// ============================================================================

fn read_kv(conn: &Connection, key: &str) -> AppResult<Option<String>> {
    conn.prepare_cached("SELECT value_json FROM app_settings WHERE key = ?1")?
        .query_row(params![key], |r| r.get(0))
        .optional()
        .map_err(Into::into)
}

fn write_kv(conn: &Connection, key: &str, val: &str) -> AppResult<()> {
    conn.execute(
        "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?1, ?2, ?3)",
        params![key, val, now_iso()],
    )?;
    Ok(())
}

fn delete_kv(conn: &Connection, key: &str) -> AppResult<()> {
    conn.execute("DELETE FROM app_settings WHERE key = ?1", params![key])?;
    Ok(())
}

fn utc_ym_and_ymd(now_ms: i64) -> (String, String) {
    let dt = Utc
        .timestamp_millis_opt(now_ms)
        .single()
        .unwrap_or_else(Utc::now);
    (
        dt.format("%Y-%m").to_string(),
        dt.format("%Y-%m-%d").to_string(),
    )
}

fn current_sync_vault_meta(conn: &Connection) -> (bool, String, u64) {
    conn.prepare_cached(
        "SELECT sync_vault_id_hex, last_verified_head_seq FROM sync_vault_state WHERE id = 1",
    )
    .ok()
    .and_then(|mut s| {
        s.query_row([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?.max(0) as u64,
            ))
        })
        .optional()
        .ok()
        .flatten()
    })
    .map(|(vid, seq)| (!vid.trim().is_empty(), vid, seq))
    .unwrap_or((false, String::new(), 0))
}

fn load_and_sync_ledger(conn: &Connection, now_ms: i64) -> AppResult<StoredVaultR2Ledger> {
    let (initialized, vid, _head_seq) = current_sync_vault_meta(conn);
    let mut ledger: StoredVaultR2Ledger = read_kv(conn, KV_CF_VAULT_R2_LEDGER_JSON)?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    let mut dirty = false;

    // Reset Vault-scoped counters if the user switched/re-initialized to a different Sync Vault ID
    if initialized && !ledger.sync_vault_id_hex.is_empty() && ledger.sync_vault_id_hex != vid {
        ledger = StoredVaultR2Ledger {
            sync_vault_id_hex: vid.clone(),
            ..Default::default()
        };
        dirty = true;
    } else if initialized && ledger.sync_vault_id_hex.is_empty() {
        ledger.sync_vault_id_hex = vid;
        dirty = true;
    }

    // Roll over UTC month / UTC day local device traffic counters
    let (ym, ymd) = utc_ym_and_ymd(now_ms);
    if ledger.local_month_ym != ym {
        ledger.local_month_ym = ym;
        ledger.local_month_class_a = 0;
        ledger.local_month_class_b = 0;
        dirty = true;
    }
    if ledger.local_day_ymd != ymd {
        ledger.local_day_ymd = ymd;
        ledger.local_day_worker_requests = 0;
        dirty = true;
    }

    // Drain atomic transport counters recorded during unlocked HTTP I/O
    let add_a = PENDING_TRANSPORT_CLASS_A.swap(0, Ordering::Relaxed);
    let add_b = PENDING_TRANSPORT_CLASS_B.swap(0, Ordering::Relaxed);
    let add_w = PENDING_TRANSPORT_WORKER_REQS.swap(0, Ordering::Relaxed);
    if add_a > 0 || add_b > 0 || add_w > 0 {
        ledger.local_month_class_a = ledger.local_month_class_a.saturating_add(add_a);
        ledger.local_month_class_b = ledger.local_month_class_b.saturating_add(add_b);
        ledger.local_day_worker_requests = ledger.local_day_worker_requests.saturating_add(add_w);
        dirty = true;
    }

    // Sweep any uploaded/remote blobs from `blobs` + `sync.uploaded_blobs` into `ever_synced_blobs`
    if initialized {
        let uploaded_set: std::collections::HashSet<String> = read_kv(conn, "sync.uploaded_blobs")?
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let mut stmt = conn.prepare_cached(
            "SELECT blob_id, disk_len, local_state FROM blobs WHERE state = 'ready'",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?.max(0) as u64,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (bid, disk_len, local_state) = row?;
            if uploaded_set.contains(&bid) || local_state == "remote_only" {
                let prev = ledger.ever_synced_blobs.get(&bid).copied();
                if prev != Some(disk_len) {
                    ledger.ever_synced_blobs.insert(bid, disk_len);
                    dirty = true;
                }
            }
        }
    }

    if dirty {
        ledger.updated_at_ms = now_ms;
        write_kv(
            conn,
            KV_CF_VAULT_R2_LEDGER_JSON,
            &serde_json::to_string(&ledger)?,
        )?;
    }

    Ok(ledger)
}

/// Record latest `SignedHead` JSON byte size observed from or pushed to R2.
pub fn record_observed_head_bytes(conn: &Connection, head_bytes_len: u64) -> AppResult<()> {
    let now_ms = Utc::now().timestamp_millis();
    let mut ledger = load_and_sync_ledger(conn, now_ms)?;
    if ledger.head_bytes != head_bytes_len && head_bytes_len > 0 {
        ledger.head_bytes = head_bytes_len;
        ledger.updated_at_ms = now_ms;
        write_kv(
            conn,
            KV_CF_VAULT_R2_LEDGER_JSON,
            &serde_json::to_string(&ledger)?,
        )?;
    }
    Ok(())
}

/// Record a verified commit and its `Op-Pack` byte lengths (`PackEnvelopeRef.byte_len`) into the
/// monotonic O(1) Vault R2 Ledger. Idempotent across repeated pulls (`commit_seq <= max_accounted_commit_seq`).
pub fn record_observed_commit_and_packs(
    conn: &Connection,
    commit_seq: u64,
    commit_raw_bytes: u64,
    pack_byte_lens: &[u64],
) -> AppResult<()> {
    if commit_seq == 0 {
        return Ok(());
    }
    let now_ms = Utc::now().timestamp_millis();
    let mut ledger = load_and_sync_ledger(conn, now_ms)?;
    if commit_seq <= ledger.max_accounted_commit_seq {
        return Ok(());
    }
    ledger.max_accounted_commit_seq = commit_seq;
    ledger.commit_count = ledger.commit_count.saturating_add(1);
    ledger.commits_bytes = ledger.commits_bytes.saturating_add(commit_raw_bytes);
    ledger.pack_count = ledger.pack_count.saturating_add(pack_byte_lens.len() as u64);
    for &plen in pack_byte_lens {
        ledger.packs_bytes = ledger.packs_bytes.saturating_add(plen);
    }
    ledger.updated_at_ms = now_ms;
    write_kv(
        conn,
        KV_CF_VAULT_R2_LEDGER_JSON,
        &serde_json::to_string(&ledger)?,
    )?;
    Ok(())
}

/// Flush pending transport counters and newly uploaded blobs at the end of a sync cycle.
pub fn flush_ledger_after_sync(conn: &Connection) -> AppResult<()> {
    let _ = load_and_sync_ledger(conn, Utc::now().timestamp_millis())?;
    Ok(())
}

pub fn set_last_hard_brake_reason(conn: &Connection, reason: Option<&str>) -> AppResult<()> {
    match reason.map(str::trim).filter(|s| !s.is_empty()) {
        Some(r) => write_kv(conn, KV_CF_LAST_BRAKE_REASON, r),
        None => delete_kv(conn, KV_CF_LAST_BRAKE_REASON),
    }
}

pub fn get_last_hard_brake_reason(conn: &Connection) -> AppResult<Option<String>> {
    Ok(read_kv(conn, KV_CF_LAST_BRAKE_REASON)?.filter(|s| !s.trim().is_empty()))
}

pub fn build_vault_r2_ledger_summary(
    conn: &Connection,
    now_ms: i64,
) -> AppResult<VaultR2LedgerSummary> {
    let (initialized, _vid, head_seq) = current_sync_vault_meta(conn);
    let ledger = load_and_sync_ledger(conn, now_ms)?;

    let blobs_bytes: u64 = ledger.ever_synced_blobs.values().copied().sum();
    let blob_count = ledger.ever_synced_blobs.len() as u64;

    // Account for any commits that existed before upgrading to a build with `cf_analytics`
    // using a conservative 1.5 KiB commit + 4 KiB PADME floor for unaccounted historical `head_seq`s.
    let unaccounted_seqs = head_seq.saturating_sub(ledger.max_accounted_commit_seq);
    let effective_commit_count = ledger.commit_count.saturating_add(unaccounted_seqs);
    let effective_commits_bytes = ledger
        .commits_bytes
        .saturating_add(unaccounted_seqs.saturating_mul(1536));
    let effective_packs_bytes = ledger
        .packs_bytes
        .saturating_add(unaccounted_seqs.saturating_mul(4096));
    let effective_head_bytes = if initialized && ledger.head_bytes == 0 && head_seq > 0 {
        1536
    } else {
        ledger.head_bytes
    };

    // Estimate pending upload bytes (un-uploaded local blobs + pending outbox operations)
    let uploaded_set: std::collections::HashSet<String> = read_kv(conn, "sync.uploaded_blobs")?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let mut unuploaded_blob_bytes = 0u64;
    if initialized {
        let mut stmt = conn.prepare_cached(
            "SELECT blob_id, disk_len FROM blobs WHERE state = 'ready' AND local_state = 'ready'",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as u64))
        })?;
        for row in rows {
            let (bid, dlen) = row?;
            if !uploaded_set.contains(&bid) && !ledger.ever_synced_blobs.contains_key(&bid) {
                unuploaded_blob_bytes = unuploaded_blob_bytes.saturating_add(dlen);
            }
        }
    }
    let pending_ops: u64 = conn
        .prepare_cached(
            "SELECT COUNT(*) FROM sync_outbox WHERE published_commit_seq IS NULL",
        )?
        .query_row([], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
        .max(0) as u64;
    let pending_pack_est = if pending_ops == 0 {
        0
    } else {
        (pending_ops.saturating_mul(512)).max(4096) + 1536
    };

    let estimated_total_r2_bytes = effective_head_bytes
        .saturating_add(effective_commits_bytes)
        .saturating_add(effective_packs_bytes)
        .saturating_add(blobs_bytes);

    Ok(VaultR2LedgerSummary {
        sync_initialized: initialized,
        head_seq,
        head_bytes: effective_head_bytes,
        commit_count: effective_commit_count,
        commits_bytes: effective_commits_bytes,
        pack_count: ledger.pack_count.max(unaccounted_seqs),
        packs_bytes: effective_packs_bytes,
        blob_count,
        blobs_bytes,
        estimated_total_r2_bytes,
        pending_upload_bytes: unuploaded_blob_bytes.saturating_add(pending_pack_est),
        this_device_month_class_a: ledger.local_month_class_a,
        this_device_month_class_b: ledger.local_month_class_b,
        this_device_today_worker_requests: ledger.local_day_worker_requests,
        updated_at_ms: (ledger.updated_at_ms > 0).then_some(ledger.updated_at_ms),
    })
}

// ============================================================================
// 2. Config & VMK-Encrypted Analytics API Token Storage
// ============================================================================

fn load_monitor_config_conn(
    conn: &Connection,
    vmk: Option<&[u8; 32]>,
) -> AppResult<CloudflareMonitorConfig> {
    let account_id = read_kv(conn, KV_CF_ACCOUNT_ID)?
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let has_api_token = match (read_kv(conn, KV_CF_ANALYTICS_TOKEN_ENC)?, vmk) {
        (Some(enc), Some(k)) if !enc.trim().is_empty() => {
            security::decrypt_token_to_bytes(k, &enc, CF_TOKEN_AAD)
                .map(|b| !b.is_empty())
                .unwrap_or(false)
        }
        _ => false,
    };
    let billable_enabled = read_kv(conn, KV_CF_BILLABLE_ENABLED)?
        .map(|v| v.trim() == "1" || v.trim().eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let hard_brake_enabled = read_kv(conn, KV_CF_HARD_BRAKE_ENABLED)?
        .map(|v| v.trim() != "0" && !v.trim().eq_ignore_ascii_case("false"))
        .unwrap_or(true);
    let hard_brake_pct = read_kv(conn, KV_CF_HARD_BRAKE_PCT)?
        .and_then(|v| v.trim().parse::<u8>().ok())
        .map(|p| p.clamp(50, 100))
        .unwrap_or(DEFAULT_HARD_BRAKE_PCT);

    Ok(CloudflareMonitorConfig {
        account_id,
        has_api_token,
        billable_enabled,
        hard_brake_enabled,
        hard_brake_pct,
    })
}

fn load_decrypted_api_token(
    conn: &Connection,
    vmk: &[u8; 32],
) -> AppResult<Option<Zeroizing<String>>> {
    let Some(enc) = read_kv(conn, KV_CF_ANALYTICS_TOKEN_ENC)? else {
        return Ok(None);
    };
    if enc.trim().is_empty() {
        return Ok(None);
    }
    // Gracefully treat VMK mismatch (e.g. `.gcap` backup restored onto a different device) as unset
    let Ok(bytes) = security::decrypt_token_to_bytes(vmk, &enc, CF_TOKEN_AAD) else {
        return Ok(None);
    };
    let s = String::from_utf8(bytes.to_vec())
        .map_err(|_| AppError::Crypto("Stored Cloudflare API token is not valid UTF-8".into()))?;
    if s.trim().is_empty() {
        Ok(None)
    } else {
        Ok(Some(Zeroizing::new(s.trim().to_string())))
    }
}

pub fn get_cloudflare_monitor_config(rt: &mut VaultRuntime) -> AppResult<CloudflareMonitorConfig> {
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let db = rt.db()?;
    load_monitor_config_conn(&db.conn, Some(vmk.as_bytes()))
}

pub fn save_cloudflare_monitor_config(
    rt: &mut VaultRuntime,
    input: SaveCloudflareMonitorConfigInput,
) -> AppResult<CloudflareMonitorConfig> {
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let clean_acct = if input.account_id.trim().is_empty() {
        String::new()
    } else {
        validate_account_id(&input.account_id)?
    };
    let clamped_pct = input.hard_brake_pct.clamp(50, 100);

    let db = rt.db()?;
    let prev_acct = read_kv(&db.conn, KV_CF_ACCOUNT_ID)?.unwrap_or_default();
    if clean_acct.is_empty() {
        delete_kv(&db.conn, KV_CF_ACCOUNT_ID)?;
    } else {
        write_kv(&db.conn, KV_CF_ACCOUNT_ID, &clean_acct)?;
    }

    if let Some(raw_tok) = input.api_token {
        let trimmed = Zeroizing::new(raw_tok.trim().to_string());
        if trimmed.as_str() == "__CLEAR__" {
            delete_kv(&db.conn, KV_CF_ANALYTICS_TOKEN_ENC)?;
            delete_kv(&db.conn, KV_CF_USAGE_RAW_GQL_JSON)?;
            delete_kv(&db.conn, KV_CF_USAGE_FETCHED_AT)?;
            delete_kv(&db.conn, KV_CF_BILLABLE_SNAPSHOT_JSON)?;
            delete_kv(&db.conn, KV_CF_BILLABLE_FETCHED_AT)?;
        } else if !trimmed.is_empty() {
            if trimmed.chars().any(char::is_control) {
                return Err(AppError::Validation(
                    "API トークンに制御文字を含めることはできません。".into(),
                ));
            }
            let enc = security::encrypt_bytes_to_token(
                vmk.as_bytes(),
                trimmed.as_bytes(),
                CF_TOKEN_AAD,
            )?;
            write_kv(&db.conn, KV_CF_ANALYTICS_TOKEN_ENC, &enc)?;
            // Force fresh GraphQL fetch on next query
            delete_kv(&db.conn, KV_CF_USAGE_FETCHED_AT)?;
        }
    }

    if prev_acct != clean_acct {
        delete_kv(&db.conn, KV_CF_USAGE_RAW_GQL_JSON)?;
        delete_kv(&db.conn, KV_CF_USAGE_FETCHED_AT)?;
        delete_kv(&db.conn, KV_CF_BILLABLE_SNAPSHOT_JSON)?;
        delete_kv(&db.conn, KV_CF_BILLABLE_FETCHED_AT)?;
    }

    write_kv(
        &db.conn,
        KV_CF_BILLABLE_ENABLED,
        if input.billable_enabled { "1" } else { "0" },
    )?;
    write_kv(
        &db.conn,
        KV_CF_HARD_BRAKE_ENABLED,
        if input.hard_brake_enabled { "1" } else { "0" },
    )?;
    write_kv(&db.conn, KV_CF_HARD_BRAKE_PCT, &clamped_pct.to_string())?;

    if !input.hard_brake_enabled {
        delete_kv(&db.conn, KV_CF_LAST_BRAKE_REASON)?;
    }

    load_monitor_config_conn(&db.conn, Some(vmk.as_bytes()))
}

// ============================================================================
// 3. Dedicated-Account GraphQL Query & Sans-I/O Parser
// ============================================================================

const GRAPHQL_QUERY: &str = r#"query GapacitiesFreeTierUsage(
  $accountTag: string!,
  $todayDate: Date!,
  $historyStartDate: Date!,
  $todayStartDt: Time!,
  $historyStartDt: Time!,
  $monthStartDt: Time!,
  $sinceDt: Time!,
  $nowDt: Time!
) {
  viewer {
    accounts(filter: { accountTag: $accountTag }) {
      r2OpsMonth: r2OperationsAdaptiveGroups(
        limit: 2000,
        filter: { datetime_geq: $monthStartDt, datetime_leq: $nowDt }
      ) {
        dimensions { actionType }
        sum { requests }
      }
      r2OpsDaily: r2OperationsAdaptiveGroups(
        limit: 3000,
        filter: { datetime_geq: $historyStartDt, datetime_leq: $nowDt }
      ) {
        dimensions { date actionType }
        sum { requests }
      }
      r2StorageHistory: r2StorageAdaptiveGroups(
        limit: 1000,
        filter: { date_geq: $historyStartDate, date_leq: $todayDate }
      ) {
        dimensions { date bucketName }
        max { payloadSize metadataSize objectCount }
      }
      cpuWindow: workersInvocationsAdaptive(
        limit: 200,
        filter: { datetime_geq: $sinceDt, datetime_leq: $nowDt }
      ) {
        dimensions { scriptName eventType }
        sum { requests }
        quantiles { cpuTimeP50 cpuTimeP95 cpuTimeP99 }
      }
      cpuStatus: workersInvocationsAdaptive(
        limit: 300,
        filter: { datetime_geq: $sinceDt, datetime_leq: $nowDt }
      ) {
        dimensions { scriptName eventType status }
        sum { requests }
      }
      workersToday: workersInvocationsAdaptive(
        limit: 200,
        filter: { datetime_geq: $todayStartDt, datetime_leq: $nowDt }
      ) {
        dimensions { scriptName }
        sum { requests errors subrequests }
      }
    }
  }
}"#;

pub fn build_graphql_usage_request_body(account_id: &str, now_ms: i64) -> AppResult<String> {
    let clean_acct = validate_account_id(account_id)?;
    let dt = Utc
        .timestamp_millis_opt(now_ms)
        .single()
        .unwrap_or_else(Utc::now);
    let today = dt.date_naive();
    let month_first = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap();
    // Cover at least 30 days AND every day of the current UTC month (max 31 days inclusive, within Cloudflare's 31-day cap)
    let history_start = (today - ChronoDuration::days(29)).min(month_first);

    let today_str = today.format("%Y-%m-%d").to_string();
    let history_start_str = history_start.format("%Y-%m-%d").to_string();
    let month_start_str = month_first.format("%Y-%m-%d").to_string();

    let today_start_dt = format!("{today_str}T00:00:00Z");
    let history_start_dt = format!("{history_start_str}T00:00:00Z");
    let month_start_dt = format!("{month_start_str}T00:00:00Z");
    let since_dt = (dt - ChronoDuration::days(1))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let now_dt = dt.format("%Y-%m-%dT%H:%M:%SZ").to_string();

    serde_json::to_string(&serde_json::json!({
        "query": GRAPHQL_QUERY,
        "variables": {
            "accountTag": clean_acct,
            "todayDate": today_str,
            "historyStartDate": history_start_str,
            "todayStartDt": today_start_dt,
            "historyStartDt": history_start_dt,
            "monthStartDt": month_start_dt,
            "sinceDt": since_dt,
            "nowDt": now_dt,
        }
    }))
    .map_err(Into::into)
}

pub fn build_billable_usage_url(account_id: &str) -> AppResult<String> {
    let clean_acct = validate_account_id(account_id)?;
    Ok(format!(
        "https://api.cloudflare.com/client/v4/accounts/{clean_acct}/billable-usage"
    ))
}

pub fn parse_billable_usage_response(
    resp_json: &str,
    now_ms: i64,
) -> Result<CfBillableSummary, String> {
    let val: serde_json::Value =
        serde_json::from_str(resp_json).map_err(|e| format!("Billable Usage JSON parse: {e}"))?;
    if val.get("success").and_then(|v| v.as_bool()) == Some(false) {
        let err_msg = val
            .get("errors")
            .and_then(|e| e.as_array())
            .and_then(|arr| arr.first())
            .and_then(|first| first.get("message"))
            .and_then(|m| m.as_str())
            .unwrap_or("Billing Read 権限がないか API が未有効です");
        return Err(err_msg.to_string());
    }

    let result = val.get("result").unwrap_or(&serde_json::Value::Null);
    let mut total_usd = 0.0f64;
    let mut item_count = 0usize;
    let mut period_start: Option<String> = None;
    let mut period_end: Option<String> = None;

    let mut accumulate_obj = |obj: &serde_json::Map<String, serde_json::Value>| {
        for key in [
            "amount",
            "cost",
            "billable_amount",
            "total_cost",
            "usd",
            "price",
        ] {
            if let Some(n) = obj.get(key).and_then(|v| v.as_f64()) {
                total_usd += n;
                break;
            }
        }
        if period_start.is_none() {
            period_start = obj
                .get("period_start")
                .or_else(|| obj.get("start_date"))
                .or_else(|| obj.get("from"))
                .and_then(|v| v.as_str())
                .map(str::to_string);
        }
        if period_end.is_none() {
            period_end = obj
                .get("period_end")
                .or_else(|| obj.get("end_date"))
                .or_else(|| obj.get("to"))
                .and_then(|v| v.as_str())
                .map(str::to_string);
        }
    };

    if let Some(arr) = result.as_array() {
        item_count = arr.len();
        for item in arr {
            if let Some(obj) = item.as_object() {
                accumulate_obj(obj);
            }
        }
    } else if let Some(obj) = result.as_object() {
        if let Some(items) = obj
            .get("items")
            .or_else(|| obj.get("usage"))
            .and_then(|v| v.as_array())
        {
            item_count = items.len();
            for item in items {
                if let Some(io) = item.as_object() {
                    accumulate_obj(io);
                }
            }
        } else {
            item_count = 1;
        }
        accumulate_obj(obj);
    }

    Ok(CfBillableSummary {
        fetched_at: now_ms,
        current_period_usd: round3(total_usd),
        item_count,
        period_start,
        period_end,
    })
}

fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + serde::Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn opt_u64_lenient<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match val {
        Some(serde_json::Value::Number(n)) => n
            .as_u64()
            .or_else(|| n.as_i64().map(|v| v.max(0) as u64))
            .or_else(|| n.as_f64().map(|v| v.max(0.0).round() as u64)),
        Some(serde_json::Value::String(s)) => s.trim().parse::<u64>().ok(),
        _ => None,
    })
}

#[derive(Deserialize, Default)]
struct GqlEnvelope {
    #[serde(default)]
    data: Option<GqlData>,
    #[serde(default, deserialize_with = "null_as_default")]
    errors: Vec<GqlError>,
}

#[derive(Deserialize, Default)]
struct GqlError {
    #[serde(default, deserialize_with = "null_as_default")]
    message: String,
}

#[derive(Deserialize, Default)]
struct GqlData {
    #[serde(default)]
    viewer: Option<GqlViewer>,
}

#[derive(Deserialize, Default)]
struct GqlViewer {
    #[serde(default, deserialize_with = "null_as_default")]
    accounts: Vec<GqlAccount>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct GqlAccount {
    #[serde(default, deserialize_with = "null_as_default")]
    r2_ops_month: Vec<GqlR2OpsRow>,
    #[serde(default, deserialize_with = "null_as_default")]
    r2_ops_daily: Vec<GqlR2OpsRow>,
    #[serde(default, deserialize_with = "null_as_default")]
    r2_storage_history: Vec<GqlR2StorageRow>,
    #[serde(default, deserialize_with = "null_as_default")]
    workers_today: Vec<GqlWorkersRow>,
    #[serde(default, deserialize_with = "null_as_default")]
    cpu_window: Vec<GqlWorkersRow>,
    #[serde(default, deserialize_with = "null_as_default")]
    cpu_status: Vec<GqlWorkersRow>,
}

#[derive(Deserialize, Default)]
struct GqlR2OpsRow {
    #[serde(default, deserialize_with = "null_as_default")]
    dimensions: GqlR2OpsDims,
    #[serde(default, deserialize_with = "null_as_default")]
    sum: GqlR2OpsSum,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct GqlR2OpsDims {
    #[serde(default, deserialize_with = "null_as_default")]
    date: String,
    #[serde(default, deserialize_with = "null_as_default")]
    action_type: String,
}

#[derive(Deserialize, Default)]
struct GqlR2OpsSum {
    #[serde(default, deserialize_with = "opt_u64_lenient")]
    requests: Option<u64>,
}

#[derive(Deserialize, Default)]
struct GqlR2StorageRow {
    #[serde(default, deserialize_with = "null_as_default")]
    dimensions: GqlR2StorageDims,
    #[serde(default, deserialize_with = "null_as_default")]
    max: GqlR2StorageMax,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct GqlR2StorageDims {
    #[serde(default, deserialize_with = "null_as_default")]
    date: String,
    #[serde(default, deserialize_with = "null_as_default")]
    bucket_name: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct GqlR2StorageMax {
    #[serde(default, deserialize_with = "opt_u64_lenient")]
    payload_size: Option<u64>,
    #[serde(default, deserialize_with = "opt_u64_lenient")]
    metadata_size: Option<u64>,
}

#[derive(Deserialize, Default)]
struct GqlWorkersRow {
    #[serde(default, deserialize_with = "null_as_default")]
    dimensions: GqlWorkersDims,
    #[serde(default, deserialize_with = "null_as_default")]
    sum: GqlWorkersSum,
    #[serde(default, deserialize_with = "null_as_default")]
    quantiles: GqlWorkersQuantiles,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct GqlWorkersDims {
    #[serde(default)]
    event_type: String,
    #[serde(default)]
    status: String,
    #[serde(default, deserialize_with = "null_as_default")]
    script_name: String,
}

#[derive(Deserialize, Default)]
struct GqlWorkersSum {
    #[serde(default, deserialize_with = "opt_u64_lenient")]
    requests: Option<u64>,
    #[serde(default, deserialize_with = "opt_u64_lenient")]
    errors: Option<u64>,
    #[serde(default, deserialize_with = "opt_u64_lenient")]
    subrequests: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct GqlWorkersQuantiles {
    /// Cloudflare GraphQL returns `cpuTimeP50` / `P95` / `P99` in **microseconds (µs)**.
    #[serde(default)]
    cpu_time_p50: Option<f64>,
    #[serde(default)]
    cpu_time_p95: Option<f64>,
    #[serde(default)]
    cpu_time_p99: Option<f64>,
}

fn project_pace(
    used: u64,
    limit: u64,
    elapsed_ms: i64,
    total_period_ms: i64,
    min_elapsed_clamp_ms: i64,
) -> (Option<u64>, Option<f64>, Option<f64>) {
    if total_period_ms <= 0 || limit == 0 {
        return (None, None, None);
    }
    let eff_elapsed = elapsed_ms.clamp(min_elapsed_clamp_ms, total_period_ms) as f64;
    let projected = ((used as f64) * (total_period_ms as f64 / eff_elapsed)).round() as u64;
    let projected_pct = (projected as f64 / limit as f64) * 100.0;
    let hours_to_limit = if used == 0 {
        None
    } else if used >= limit {
        Some(0.0)
    } else {
        let rate_per_hour = (used as f64) / (eff_elapsed / 3_600_000.0);
        if rate_per_hour > 0.0 {
            let h = (limit.saturating_sub(used) as f64) / rate_per_hour;
            if h <= 24.0 * 60.0 {
                Some(round1(h))
            } else {
                None
            }
        } else {
            None
        }
    };
    (Some(projected), Some(round1(projected_pct)), hours_to_limit)
}

/// Parse Cloudflare GraphQL JSON into a complete `CloudflareUsageReport` for Gapacities' dedicated account.
pub fn parse_graphql_usage_response(
    resp_json: &str,
    config: &CloudflareMonitorConfig,
    fetched_at_ms: i64,
    now_ms: i64,
    is_cached: bool,
    billable: Option<CfBillableSummary>,
    vault_ledger: VaultR2LedgerSummary,
    active_brake_reason: Option<String>,
) -> AppResult<CloudflareUsageReport> {
    let env: GqlEnvelope = serde_json::from_str(resp_json)
        .map_err(|e| AppError::Validation(format!("GraphQL JSON parse error: {e}")))?;

    let mut warnings: Vec<String> = env
        .errors
        .iter()
        .filter(|e| !e.message.trim().is_empty())
        .map(|e| e.message.trim().to_string())
        .collect();

    let Some(acct) = env.data.and_then(|d| d.viewer).and_then(|mut v| {
        if v.accounts.is_empty() {
            None
        } else {
            Some(v.accounts.swap_remove(0))
        }
    }) else {
        let msg = if warnings.is_empty() {
            "Cloudflare GraphQL API から統計を取得できませんでした（Account ID と Account Analytics: Read 権限を確認してください）。".to_string()
        } else {
            format!("Cloudflare GraphQL API エラー: {}", warnings.join(" / "))
        };
        return Err(AppError::Network(msg));
    };

    let (day_start_ms, _next_day_reset_ms, month_start_ms, next_month_reset_ms, days_in_month) =
        compute_utc_reset_bounds(fetched_at_ms);
    let dt = Utc
        .timestamp_millis_opt(fetched_at_ms)
        .single()
        .unwrap_or_else(Utc::now);
    let month_first_str = NaiveDate::from_ymd_opt(dt.year(), dt.month(), 1)
        .unwrap()
        .format("%Y-%m-%d")
        .to_string();

    // 1. Seed 30-day daily R2 trend chart
    let mut daily_map: BTreeMap<String, CfDailyUsagePoint> = BTreeMap::new();
    for offset in (0..30).rev() {
        let d = (dt.date_naive() - ChronoDuration::days(offset))
            .format("%Y-%m-%d")
            .to_string();
        daily_map.insert(
            d.clone(),
            CfDailyUsagePoint {
                date: d,
                r2_storage_bytes: 0,
                r2_class_a_ops: 0,
                r2_class_b_ops: 0,
            },
        );
    }

    // 2. Monthly R2 Class A & Class B operations (dedicated account total)
    let mut r2_class_a = 0u64;
    let mut r2_class_b = 0u64;
    for r in &acct.r2_ops_month {
        let reqs = r.sum.requests.unwrap_or(0);
        match classify_r2_action_type(&r.dimensions.action_type) {
            R2OperationClass::ClassA => r2_class_a = r2_class_a.saturating_add(reqs),
            R2OperationClass::ClassB => r2_class_b = r2_class_b.saturating_add(reqs),
            R2OperationClass::Free => {}
        }
    }

    for r in &acct.r2_ops_daily {
        let reqs = r.sum.requests.unwrap_or(0);
        if let Some(pt) = daily_map.get_mut(&r.dimensions.date) {
            match classify_r2_action_type(&r.dimensions.action_type) {
                R2OperationClass::ClassA => pt.r2_class_a_ops = pt.r2_class_a_ops.saturating_add(reqs),
                R2OperationClass::ClassB => pt.r2_class_b_ops = pt.r2_class_b_ops.saturating_add(reqs),
                R2OperationClass::Free => {}
            }
        }
    }

    // 3. R2 storage (daily peak sum across buckets in this dedicated account + GB-month projection)
    let mut r2_by_date_bucket: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
    for r in &acct.r2_storage_history {
        let bytes = r
            .max
            .payload_size
            .unwrap_or(0)
            .saturating_add(r.max.metadata_size.unwrap_or(0));
        let bmap = r2_by_date_bucket
            .entry(r.dimensions.date.clone())
            .or_default();
        let entry = bmap
            .entry(r.dimensions.bucket_name.trim().to_ascii_lowercase())
            .or_insert(0);
        *entry = (*entry).max(bytes);
    }

    let mut r2_month_daily_totals: BTreeMap<String, u64> = BTreeMap::new();
    let mut latest_r2_bytes = 0u64;
    for (date, bmap) in &r2_by_date_bucket {
        let day_total: u64 = bmap.values().copied().sum();
        latest_r2_bytes = day_total;
        if let Some(pt) = daily_map.get_mut(date) {
            pt.r2_storage_bytes = day_total;
        }
        if date.as_str() >= month_first_str.as_str() {
            r2_month_daily_totals.insert(date.clone(), day_total);
        }
    }
    // If Cloudflare's daily storage heartbeat hasn't emitted yet for a brand-new vault today,
    // incorporate the local verified Vault R2 Ledger as a floor so immediate uploads are reflected.
    latest_r2_bytes = latest_r2_bytes.max(vault_ledger.estimated_total_r2_bytes);
    if let Some(last_pt) = daily_map.values_mut().next_back()
        && last_pt.r2_storage_bytes == 0
        && latest_r2_bytes > 0
    {
        last_pt.r2_storage_bytes = latest_r2_bytes;
    }

    let observed_days = r2_month_daily_totals.len() as u32;
    let sum_observed: u128 = r2_month_daily_totals.values().map(|&v| v as u128).sum();
    let remaining_days = days_in_month.saturating_sub(observed_days);
    let projected_r2_gb_month_bytes = if observed_days == 0 {
        latest_r2_bytes
    } else {
        ((sum_observed + (latest_r2_bytes as u128) * (remaining_days as u128))
            / (days_in_month as u128)) as u64
    };
    let accrued_r2_gb_month_bytes = if observed_days == 0 {
        latest_r2_bytes
    } else {
        (sum_observed / (days_in_month as u128)) as u64
    };

    // 4. Workers daily requests & rolling 24h CPU quantiles (µs -> ms)
    let mut workers_reqs_today = 0u64;
    let mut workers_errors_today = 0u64;
    let mut workers_subreqs_today = 0u64;
    let mut primary_script_name: Option<String> = None;
    let mut best_script_reqs = 0u64;
    for r in &acct.workers_today {
        let reqs = r.sum.requests.unwrap_or(0);
        workers_reqs_today = workers_reqs_today.saturating_add(reqs);
        workers_errors_today = workers_errors_today.saturating_add(r.sum.errors.unwrap_or(0));
        workers_subreqs_today = workers_subreqs_today.saturating_add(r.sum.subrequests.unwrap_or(0));
        if reqs >= best_script_reqs && !r.dimensions.script_name.trim().is_empty() {
            best_script_reqs = reqs;
            primary_script_name = Some(r.dimensions.script_name.clone());
        }
    }

    let http_cpu_window = {
        let fetch_rows: Vec<&GqlWorkersRow> = acct
            .cpu_window
            .iter()
            .filter(|r| r.dimensions.event_type == "fetch" || r.dimensions.event_type.is_empty())
            .collect();
        if fetch_rows.is_empty() {
            None
        } else {
            let total_reqs: u64 = fetch_rows.iter().filter_map(|r| r.sum.requests).sum();
            let p50_us = fetch_rows
                .iter()
                .filter_map(|r| r.quantiles.cpu_time_p50)
                .fold(0.0_f64, f64::max);
            let p95_us = fetch_rows
                .iter()
                .filter_map(|r| r.quantiles.cpu_time_p95)
                .fold(0.0_f64, f64::max);
            let p99_us = fetch_rows
                .iter()
                .filter_map(|r| r.quantiles.cpu_time_p99)
                .fold(0.0_f64, f64::max);
            if primary_script_name.is_none() {
                primary_script_name = fetch_rows
                    .first()
                    .map(|r| r.dimensions.script_name.clone())
                    .filter(|s| !s.trim().is_empty());
            }
            let exceeded: u64 = acct
                .cpu_status
                .iter()
                .filter(|r| {
                    let st = r.dimensions.status.to_ascii_lowercase().replace('_', "");
                    st.contains("exceededcpu") || st.contains("cpuexceeded")
                })
                .map(|r| r.sum.requests.unwrap_or(0))
                .sum();
            Some(CpuWindow {
                requests: total_reqs,
                p50_ms: round3(p50_us / 1000.0),
                p95_ms: round3(p95_us / 1000.0),
                p99_ms: round3(p99_us / 1000.0),
                exceeded,
            })
        }
    };

    let elapsed_day_ms = (fetched_at_ms - day_start_ms).max(1);
    let elapsed_month_ms = (fetched_at_ms - month_start_ms).max(1);
    let total_month_ms = (next_month_reset_ms - month_start_ms).max(86_400_000);

    let mut metrics = Vec::with_capacity(4);

    // (1) R2 Storage (10 GB-month)
    let disp_r2_bytes = latest_r2_bytes.max(accrued_r2_gb_month_bytes);
    {
        let pct = round1((disp_r2_bytes as f64 / R2_FREE_STORAGE_BYTES as f64) * 100.0);
        let proj_pct = round1(
            (projected_r2_gb_month_bytes as f64 / R2_FREE_STORAGE_BYTES as f64) * 100.0,
        );
        let over_gb =
            (projected_r2_gb_month_bytes.saturating_sub(R2_FREE_STORAGE_BYTES) as f64) / 1e9;
        metrics.push(CloudflareQuotaMetric {
            id: "r2_storage".into(),
            service: "R2".into(),
            label: "R2 ストレージ (10 GB-month)".into(),
            unit: "bytes".into(),
            reset_cycle: "monthly_utc".into(),
            used: disp_r2_bytes,
            free_limit: R2_FREE_STORAGE_BYTES,
            usage_pct: pct,
            is_estimated: false,
            projected_end_used: Some(projected_r2_gb_month_bytes),
            projected_end_pct: Some(proj_pct),
            estimated_hours_to_limit: None,
            overage_policy: "payg_guarded".into(),
            estimated_overage_usd: round3(over_gb * 0.015),
            status: quota_status_for_pct(pct.max(proj_pct)).into(),
        });
    }

    // (2) R2 Class A (1,000,000 / month)
    {
        let pct = round1((r2_class_a as f64 / R2_FREE_MONTHLY_CLASS_A as f64) * 100.0);
        let (proj_u, proj_pct, hrs) = project_pace(
            r2_class_a,
            R2_FREE_MONTHLY_CLASS_A,
            elapsed_month_ms,
            total_month_ms,
            3_600_000,
        );
        let over_ops = proj_u
            .unwrap_or(r2_class_a)
            .saturating_sub(R2_FREE_MONTHLY_CLASS_A);
        metrics.push(CloudflareQuotaMetric {
            id: "r2_class_a".into(),
            service: "R2".into(),
            label: "R2 Class A (書き込み・Multipart)".into(),
            unit: "ops".into(),
            reset_cycle: "monthly_utc".into(),
            used: r2_class_a,
            free_limit: R2_FREE_MONTHLY_CLASS_A,
            usage_pct: pct,
            is_estimated: false,
            projected_end_used: proj_u,
            projected_end_pct: proj_pct,
            estimated_hours_to_limit: hrs,
            overage_policy: "payg_guarded".into(),
            estimated_overage_usd: round3((over_ops as f64 / 1_000_000.0) * 4.50),
            status: quota_status_for_pct(pct).into(),
        });
    }

    // (3) R2 Class B (10,000,000 / month)
    {
        let pct = round1((r2_class_b as f64 / R2_FREE_MONTHLY_CLASS_B as f64) * 100.0);
        let (proj_u, proj_pct, hrs) = project_pace(
            r2_class_b,
            R2_FREE_MONTHLY_CLASS_B,
            elapsed_month_ms,
            total_month_ms,
            3_600_000,
        );
        let over_ops = proj_u
            .unwrap_or(r2_class_b)
            .saturating_sub(R2_FREE_MONTHLY_CLASS_B);
        metrics.push(CloudflareQuotaMetric {
            id: "r2_class_b".into(),
            service: "R2".into(),
            label: "R2 Class B (読み取り・HEAD)".into(),
            unit: "ops".into(),
            reset_cycle: "monthly_utc".into(),
            used: r2_class_b,
            free_limit: R2_FREE_MONTHLY_CLASS_B,
            usage_pct: pct,
            is_estimated: false,
            projected_end_used: proj_u,
            projected_end_pct: proj_pct,
            estimated_hours_to_limit: hrs,
            overage_policy: "payg_guarded".into(),
            estimated_overage_usd: round3((over_ops as f64 / 1_000_000.0) * 0.36),
            status: quota_status_for_pct(pct).into(),
        });
    }

    // (4) Workers Daily Requests (100,000 / day)
    {
        let pct = round1((workers_reqs_today as f64 / WORKERS_FREE_DAILY_REQUESTS as f64) * 100.0);
        let (proj_u, proj_pct, hrs) = project_pace(
            workers_reqs_today,
            WORKERS_FREE_DAILY_REQUESTS,
            elapsed_day_ms,
            86_400_000,
            15 * 60_000,
        );
        metrics.push(CloudflareQuotaMetric {
            id: "workers_requests".into(),
            service: "Workers".into(),
            label: "Workers リクエスト (本日)".into(),
            unit: "requests".into(),
            reset_cycle: "daily_utc".into(),
            used: workers_reqs_today,
            free_limit: WORKERS_FREE_DAILY_REQUESTS,
            usage_pct: pct,
            is_estimated: false,
            projected_end_used: proj_u,
            projected_end_pct: proj_pct,
            estimated_hours_to_limit: hrs,
            overage_policy: "hard_stop".into(),
            estimated_overage_usd: 0.0,
            status: quota_status_for_pct(pct).into(),
        });
    }

    let cpu_p50_ms = http_cpu_window.as_ref().map(|w| w.p50_ms).unwrap_or(0.0);
    let cpu_p95_ms = http_cpu_window.as_ref().map(|w| w.p95_ms);
    let cpu_p99_ms = http_cpu_window.as_ref().map(|w| w.p99_ms).unwrap_or(0.0);
    let cpu_pct = (cpu_p99_ms / WORKERS_FREE_CPU_LIMIT_MS) * 100.0;
    let cpu_status = if let Some(ref w) = http_cpu_window {
        if w.exceeded > 0 {
            "critical"
        } else if w.p95_ms >= 8.5 {
            "warning"
        } else if cpu_pct >= 85.0 {
            "notice"
        } else {
            "ok"
        }
    } else {
        quota_status_for_pct(cpu_pct)
    }
    .to_string();

    let workers_cpu = Some(CfWorkersCpuMetric {
        script_name: primary_script_name,
        cpu_p50_ms,
        cpu_p95_ms,
        cpu_p99_ms,
        profile: http_cpu_window.map(|w| CpuProfile { http: Some(w) }),
        cpu_limit_ms: WORKERS_FREE_CPU_LIMIT_MS,
        errors_today: workers_errors_today,
        subrequests_today: workers_subreqs_today,
        status: cpu_status.clone(),
    });

    let mut alerts = Vec::new();
    let mut overall_status = "ok".to_string();
    let mut bump_overall = |st: &str| {
        if status_severity_rank(st) > status_severity_rank(&overall_status) {
            overall_status = st.to_string();
        }
    };

    for m in &metrics {
        bump_overall(&m.status);
        if m.status != "ok" {
            let level_ja = match m.status.as_str() {
                "critical" => "緊急 (95%超)",
                "warning" => "警告 (85%超)",
                _ => "注意 (70%超)",
            };
            alerts.push(CfQuotaAlert {
                level: m.status.clone(),
                metric_id: m.id.clone(),
                title: format!(
                    "{} {}: {} ({:.1}%)",
                    m.service, level_ja, m.label, m.usage_pct
                ),
                message: if m.overage_policy == "payg_guarded" {
                    if config.hard_brake_enabled {
                        format!(
                            "R2 は無料枠超過で従量課金対象となります（{}% 自動アップロード保護ガード有効）。",
                            config.hard_brake_pct
                        )
                    } else {
                        "R2 は無料枠超過で従量課金対象となります（自動保護ガードは現在オフです）。"
                            .into()
                    }
                } else {
                    "Workers 無料プラン上限に達すると次回リセット（日本時間 09:00）まで一時停止します（自動課金なし）。"
                        .into()
                },
            });
        }
    }

    bump_overall(&cpu_status);
    if cpu_status != "ok" {
        alerts.push(CfQuotaAlert {
            level: cpu_status,
            metric_id: "workers_cpu_p99".into(),
            title: format!(
                "Workers CPU 時間 P99 が高めです ({cpu_p99_ms:.2} ms / 10.0 ms)"
            ),
            message: "Workers Free の 1 リクエストあたり CPU 上限は 10 ms です。".into(),
        });
    }

    if let Some(ref reason) = active_brake_reason {
        bump_overall("warning");
        alerts.push(CfQuotaAlert {
            level: "warning".into(),
            metric_id: "r2_hard_brake".into(),
            title: format!("R2 {}% 無料枠保護ブレーキ作動中", config.hard_brake_pct),
            message: reason.clone(),
        });
    }

    warnings.dedup();
    let (_cur_day_start, cur_next_day_reset, _cur_month_start, cur_next_month_reset, _) =
        compute_utc_reset_bounds(now_ms);

    let mut report = CloudflareUsageReport {
        overview: QuotaOverview::default(),
        source: "graphql".into(),
        configured: true,
        account_id_masked: mask_account_id(&config.account_id),
        fetched_at: Some(fetched_at_ms),
        is_cached,
        overall_status,
        next_daily_reset_at: cur_next_day_reset,
        next_monthly_reset_at: cur_next_month_reset,
        hard_brake_enabled: config.hard_brake_enabled,
        hard_brake_pct: config.hard_brake_pct,
        metrics,
        workers_cpu,
        daily_history_30d: daily_map.into_values().collect(),
        billable,
        vault_ledger,
        alerts,
        warnings,
    };
    report.overview = make_overview(&report, now_ms, active_brake_reason);
    Ok(report)
}

/// Build a zero-token report directly from the local `VaultR2LedgerSummary`.
/// Because Gapacities runs on a dedicated Cloudflare account, `estimated_total_r2_bytes` closely
/// reflects actual R2 storage consumption even before configuring a GraphQL Analytics API token.
pub fn build_local_ledger_usage_report(
    config: &CloudflareMonitorConfig,
    now_ms: i64,
    vault_ledger: VaultR2LedgerSummary,
    active_brake_reason: Option<String>,
    warning: Option<String>,
) -> CloudflareUsageReport {
    let (_day_start, next_day_reset, _month_start, next_month_reset, _) =
        compute_utc_reset_bounds(now_ms);
    let configured = !config.account_id.trim().is_empty() && config.has_api_token;

    let mut metrics = Vec::new();
    let mut alerts = Vec::new();
    let mut overall_status = "ok".to_string();

    if vault_ledger.sync_initialized {
        let r2_bytes = vault_ledger.estimated_total_r2_bytes;
        let r2_pct = round1((r2_bytes as f64 / R2_FREE_STORAGE_BYTES as f64) * 100.0);
        let r2_st = quota_status_for_pct(r2_pct).to_string();
        if status_severity_rank(&r2_st) > status_severity_rank(&overall_status) {
            overall_status = r2_st.clone();
        }
        metrics.push(CloudflareQuotaMetric {
            id: "r2_storage".into(),
            service: "R2".into(),
            label: "R2 ストレージ (Vault 同期台帳からの推定)".into(),
            unit: "bytes".into(),
            reset_cycle: "monthly_utc".into(),
            used: r2_bytes,
            free_limit: R2_FREE_STORAGE_BYTES,
            usage_pct: r2_pct,
            is_estimated: true,
            projected_end_used: None,
            projected_end_pct: None,
            estimated_hours_to_limit: None,
            overage_policy: "payg_guarded".into(),
            estimated_overage_usd: 0.0,
            status: r2_st.clone(),
        });

        let ca = vault_ledger.this_device_month_class_a;
        let ca_pct = round1((ca as f64 / R2_FREE_MONTHLY_CLASS_A as f64) * 100.0);
        let ca_st = quota_status_for_pct(ca_pct).to_string();
        if status_severity_rank(&ca_st) > status_severity_rank(&overall_status) {
            overall_status = ca_st.clone();
        }
        metrics.push(CloudflareQuotaMetric {
            id: "r2_class_a".into(),
            service: "R2".into(),
            label: "R2 Class A (この端末の今月送信分)".into(),
            unit: "ops".into(),
            reset_cycle: "monthly_utc".into(),
            used: ca,
            free_limit: R2_FREE_MONTHLY_CLASS_A,
            usage_pct: ca_pct,
            is_estimated: true,
            projected_end_used: None,
            projected_end_pct: None,
            estimated_hours_to_limit: None,
            overage_policy: "payg_guarded".into(),
            estimated_overage_usd: 0.0,
            status: ca_st,
        });

        let cb = vault_ledger.this_device_month_class_b;
        let cb_pct = round1((cb as f64 / R2_FREE_MONTHLY_CLASS_B as f64) * 100.0);
        let cb_st = quota_status_for_pct(cb_pct).to_string();
        if status_severity_rank(&cb_st) > status_severity_rank(&overall_status) {
            overall_status = cb_st.clone();
        }
        metrics.push(CloudflareQuotaMetric {
            id: "r2_class_b".into(),
            service: "R2".into(),
            label: "R2 Class B (この端末の今月受信分)".into(),
            unit: "ops".into(),
            reset_cycle: "monthly_utc".into(),
            used: cb,
            free_limit: R2_FREE_MONTHLY_CLASS_B,
            usage_pct: cb_pct,
            is_estimated: true,
            projected_end_used: None,
            projected_end_pct: None,
            estimated_hours_to_limit: None,
            overage_policy: "payg_guarded".into(),
            estimated_overage_usd: 0.0,
            status: cb_st,
        });
    }

    if let Some(ref reason) = active_brake_reason {
        if status_severity_rank("warning") > status_severity_rank(&overall_status) {
            overall_status = "warning".into();
        }
        alerts.push(CfQuotaAlert {
            level: "warning".into(),
            metric_id: "r2_hard_brake".into(),
            title: format!("R2 {}% 無料枠保護ブレーキ作動中", config.hard_brake_pct),
            message: reason.clone(),
        });
    }

    let source = if vault_ledger.sync_initialized {
        "local_vault_ledger"
    } else {
        "unconfigured"
    }
    .to_string();

    let warnings: Vec<String> = warning.into_iter().collect();
    let mut report = CloudflareUsageReport {
        overview: QuotaOverview::default(),
        source,
        configured,
        account_id_masked: mask_account_id(&config.account_id),
        fetched_at: None,
        is_cached: true,
        overall_status,
        next_daily_reset_at: next_day_reset,
        next_monthly_reset_at: next_month_reset,
        hard_brake_enabled: config.hard_brake_enabled,
        hard_brake_pct: config.hard_brake_pct,
        metrics,
        workers_cpu: None,
        daily_history_30d: Vec::new(),
        billable: None,
        vault_ledger,
        alerts,
        warnings,
    };
    report.overview = make_overview(&report, now_ms, active_brake_reason);
    report
}

fn make_overview(
    report: &CloudflareUsageReport,
    now_ms: i64,
    active_brake_reason: Option<String>,
) -> QuotaOverview {
    let (day_start_ms, next_day_reset_ms, month_start_ms, next_month_reset_ms, _) =
        compute_utc_reset_bounds(now_ms);
    let fresh_gql = report.fetched_at.filter(|&at| {
        at > 0 && at <= now_ms + 60_000 && now_ms - at < STALE_OVERVIEW_WINDOW_MS
    });
    let same_utc_day = fresh_gql.filter(|&at| at >= day_start_ms);
    let same_utc_month = fresh_gql.filter(|&at| at >= month_start_ms);

    let find_metric = |id: &str| report.metrics.iter().find(|m| m.id == id);

    let (r2_bytes, is_estimated_storage) = if let Some(m) =
        same_utc_month.and_then(|_| find_metric("r2_storage").filter(|m| !m.is_estimated))
    {
        (Some(m.used), false)
    } else if report.vault_ledger.sync_initialized {
        (Some(report.vault_ledger.estimated_total_r2_bytes), true)
    } else {
        (None, false)
    };

    let class_a = same_utc_month
        .and_then(|_| find_metric("r2_class_a"))
        .filter(|m| !m.is_estimated)
        .map(|m| m.used);
    let class_b = same_utc_month
        .and_then(|_| find_metric("r2_class_b"))
        .filter(|m| !m.is_estimated)
        .map(|m| m.used);
    let workers_today = same_utc_day
        .and_then(|_| find_metric("workers_requests"))
        .filter(|m| !m.is_estimated)
        .map(|m| m.used);

    let r2_pct = r2_bytes.map(|b| (b as f64 * 100.0) / R2_FREE_STORAGE_BYTES as f64);

    let mut level = if r2_bytes.is_some() && class_a.is_some() {
        "ok".to_string()
    } else if r2_bytes.is_some() {
        "ok".to_string()
    } else {
        "unknown".to_string()
    };

    let mut compact = match r2_pct {
        Some(p) => format!("R2 {}", compact_pct(p)),
        None => "R2 —".into(),
    };

    let mut message = match (r2_bytes, class_a) {
        (Some(_), Some(_)) => "Cloudflare 無料枠に余裕があります".into(),
        (Some(_), None) if !report.configured => {
            "R2 容量は同期台帳からの推定値です（全端末の操作回数は Analytics 設定で確認可能）"
                .into()
        }
        (Some(_), None) => "Analytics の更新で最新の操作回数を取得できます".into(),
        _ => "R2 同期または Analytics の設定後に表示されます".into(),
    };

    let mut bump_warn = |new_level: &str, new_compact: String, new_msg: String| {
        if status_severity_rank(new_level) > status_severity_rank(&level) {
            level = new_level.to_string();
            compact = new_compact;
            message = new_msg;
        }
    };

    if let Some(p) = r2_pct {
        let st = quota_status_for_pct(p);
        if st != "ok" {
            bump_warn(
                st,
                format!("R2 {}", compact_pct(p)),
                format!("R2 ストレージを {} 使用中です", compact_pct(p)),
            );
        }
    }

    if same_utc_month.is_some() {
        for (id, short) in [
            ("r2_class_a", "Class A"),
            ("r2_class_b", "Class B"),
        ] {
            if let Some(m) = find_metric(id).filter(|m| !m.is_estimated)
                && m.status != "ok"
            {
                bump_warn(
                    &m.status,
                    format!("{short} {}", compact_pct(m.usage_pct)),
                    format!("{} を {} 使用中です", m.label, compact_pct(m.usage_pct)),
                );
            }
        }
    }

    if same_utc_day.is_some()
        && let Some(m) = find_metric("workers_requests").filter(|m| !m.is_estimated)
        && m.status != "ok"
    {
        bump_warn(
            &m.status,
            format!("Workers {}", compact_pct(m.usage_pct)),
            format!("{} を {} 使用中です", m.label, compact_pct(m.usage_pct)),
        );
    }

    if fresh_gql.is_some()
        && let Some(ref cpu) = report.workers_cpu
        && cpu.status != "ok"
    {
        bump_warn(
            &cpu.status,
            "CPU 注意".into(),
            format!(
                "Workers CPU 時間 P99 が {:.2} ms / {:.1} ms です",
                cpu.cpu_p99_ms, cpu.cpu_limit_ms
            ),
        );
    }

    let hard_brake_active = active_brake_reason.is_some();
    if let Some(ref reason) = active_brake_reason {
        bump_warn("critical", "送信保護中".into(), reason.clone());
    }

    let mut details = Vec::new();
    if report.vault_ledger.sync_initialized {
        details.push((
            "Vault 添付・履歴内訳".into(),
            format!(
                "添付 {} ({}件) · 履歴 {} ({} commits)",
                format_decimal_bytes(report.vault_ledger.blobs_bytes),
                report.vault_ledger.blob_count,
                format_decimal_bytes(
                    report
                        .vault_ledger
                        .commits_bytes
                        .saturating_add(report.vault_ledger.packs_bytes)
                        .saturating_add(report.vault_ledger.head_bytes)
                ),
                report.vault_ledger.commit_count
            ),
        ));
        if report.vault_ledger.pending_upload_bytes > 0 {
            details.push((
                "未送信データ推定".into(),
                format_decimal_bytes(report.vault_ledger.pending_upload_bytes),
            ));
        }
        if class_a.is_none() {
            details.push((
                "この端末の今月通信".into(),
                format!(
                    "Class A {} 回 · Class B {} 回",
                    report.vault_ledger.this_device_month_class_a,
                    report.vault_ledger.this_device_month_class_b
                ),
            ));
        }
    }

    if let Some(ref cpu) = report.workers_cpu.as_ref().filter(|_| fresh_gql.is_some())
        && let Some(ref http) = cpu.profile.as_ref().and_then(|p| p.http.as_ref())
    {
        details.push((
            "Workers CPU (24h)".into(),
            format!(
                "P50 {:.2} / P95 {:.2} / P99 {:.2} ms (超過 {}件)",
                http.p50_ms, http.p95_ms, http.p99_ms, http.exceeded
            ),
        ));
    }

    if let Some(ref b) = report.billable {
        details.push((
            "当月請求額".into(),
            format!("${:.3} USD", b.current_period_usd),
        ));
    }

    details.push((
        "保護ブレーキ".into(),
        if !report.hard_brake_enabled {
            "オフ".into()
        } else if hard_brake_active {
            format!("作動中 ({}% 上限)", report.hard_brake_pct)
        } else {
            format!("有効 (無料枠の {}% で自動保留)", report.hard_brake_pct)
        },
    ));

    if let Some(at) = report.fetched_at {
        details.push(("Analytics 取得".into(), format_jst_stamp(at)));
    } else if let Some(at) = report.vault_ledger.updated_at_ms {
        details.push(("同期台帳更新".into(), format_jst_stamp(at)));
    }

    let expires_at = [
        fresh_gql.map(|t| t + STALE_OVERVIEW_WINDOW_MS),
        Some(next_day_reset_ms.min(next_month_reset_ms)),
    ]
    .into_iter()
    .flatten()
    .min();

    QuotaOverview {
        level,
        compact,
        message,
        r2_storage_bytes: r2_bytes,
        r2_storage_limit_bytes: R2_FREE_STORAGE_BYTES,
        r2_class_a_ops: class_a,
        r2_class_a_limit_ops: R2_FREE_MONTHLY_CLASS_A,
        r2_class_b_ops: class_b,
        r2_class_b_limit_ops: R2_FREE_MONTHLY_CLASS_B,
        workers_requests_today: workers_today,
        workers_requests_limit: WORKERS_FREE_DAILY_REQUESTS,
        is_estimated_storage,
        hard_brake_active,
        hard_brake_reason: active_brake_reason,
        measured_at: report.fetched_at.or(report.vault_ledger.updated_at_ms),
        expires_at,
        details,
    }
}

// ============================================================================
// 4. Cached Lookup, Non-Blocking GraphQL Refresh & 90% Upload Hard Brake
// ============================================================================

fn load_cached_report_conn(
    conn: &Connection,
    vmk: Option<&[u8; 32]>,
    now_ms: i64,
) -> AppResult<CloudflareUsageReport> {
    let config = load_monitor_config_conn(conn, vmk)?;
    let ledger = build_vault_r2_ledger_summary(conn, now_ms)?;
    let brake_reason = get_last_hard_brake_reason(conn)?;

    let cached_billable = read_kv(conn, KV_CF_BILLABLE_SNAPSHOT_JSON)?
        .and_then(|s| serde_json::from_str::<CfBillableSummary>(&s).ok());
    let fetched_at = read_kv(conn, KV_CF_USAGE_FETCHED_AT)?
        .and_then(|s| s.trim().parse::<i64>().ok());

    if config.has_api_token
        && !config.account_id.is_empty()
        && let (Some(raw_gql), Some(at)) = (read_kv(conn, KV_CF_USAGE_RAW_GQL_JSON)?, fetched_at)
        && let Ok(rep) = parse_graphql_usage_response(
            &raw_gql,
            &config,
            at,
            now_ms,
            true,
            cached_billable,
            ledger.clone(),
            brake_reason.clone(),
        )
    {
        return Ok(rep);
    }

    Ok(build_local_ledger_usage_report(
        &config,
        now_ms,
        ledger,
        brake_reason,
        None,
    ))
}

/// Read the cached `CloudflareUsageReport` from local SQLite with **zero** network calls.
pub fn get_cached_cloudflare_usage_report(rt: &mut VaultRuntime) -> AppResult<CloudflareUsageReport> {
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let db = rt.db()?;
    load_cached_report_conn(&db.conn, Some(vmk.as_bytes()), Utc::now().timestamp_millis())
}

struct PreparedAnalyticsFetch {
    config: CloudflareMonitorConfig,
    token: Zeroizing<String>,
    need_graphql: bool,
    need_billable: bool,
    cached_billable: Option<CfBillableSummary>,
}

fn prepare_analytics_fetch_conn(
    conn: &Connection,
    vmk: &[u8; 32],
    now_ms: i64,
    ttl_ms: i64,
    force: bool,
) -> AppResult<Option<PreparedAnalyticsFetch>> {
    let config = load_monitor_config_conn(conn, Some(vmk))?;
    if config.account_id.trim().is_empty() || !config.has_api_token {
        return Ok(None);
    }
    let Some(token) = load_decrypted_api_token(conn, vmk)? else {
        return Ok(None);
    };

    let last_gql_at = read_kv(conn, KV_CF_USAGE_FETCHED_AT)?
        .and_then(|s| s.trim().parse::<i64>().ok());
    let has_raw = read_kv(conn, KV_CF_USAGE_RAW_GQL_JSON)?
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let need_graphql = force
        || !has_raw
        || last_gql_at.is_none_or(|at| now_ms.saturating_sub(at) >= ttl_ms);

    let cached_billable = read_kv(conn, KV_CF_BILLABLE_SNAPSHOT_JSON)?
        .and_then(|s| serde_json::from_str::<CfBillableSummary>(&s).ok());
    let last_bill_at = read_kv(conn, KV_CF_BILLABLE_FETCHED_AT)?
        .and_then(|s| s.trim().parse::<i64>().ok());
    let need_billable = config.billable_enabled
        && (force
            || cached_billable.is_none()
            || last_bill_at.is_none_or(|at| now_ms.saturating_sub(at) >= CF_BILLABLE_CACHE_TTL_MS));

    if !need_graphql && !need_billable {
        return Ok(None);
    }

    Ok(Some(PreparedAnalyticsFetch {
        config,
        token,
        need_graphql,
        need_billable,
        cached_billable,
    }))
}

fn execute_cloudflare_http_fetch(
    prep: &PreparedAnalyticsFetch,
    now_ms: i64,
) -> AppResult<(Option<String>, Option<CfBillableSummary>, Option<String>)> {
    let mut new_gql_raw = None;
    if prep.need_graphql {
        let body = build_graphql_usage_request_body(&prep.config.account_id, now_ms)?;
        let raw = crate::sync_engine::execute_external_http(|client| async move {
            let resp = client
                .post(CF_GRAPHQL_ENDPOINT)
                .header("Authorization", format!("Bearer {}", prep.token.as_str()))
                .header("Content-Type", "application/json")
                .timeout(Duration::from_secs(15))
                .body(body)
                .send()
                .await
                .map_err(|e| {
                    AppError::Network(format!("Cloudflare GraphQL API への接続に失敗しました: {e}"))
                })?;
            let status = resp.status();
            let text = resp.text().await.map_err(|e| {
                AppError::Network(format!("Cloudflare GraphQL API 応答の読み取り失敗: {e}"))
            })?;
            if status.as_u16() == 401 || status.as_u16() == 403 {
                return Err(AppError::AuthenticationFailed);
            }
            if !status.is_success() {
                return Err(AppError::Network(format!(
                    "Cloudflare GraphQL API が HTTP {status} を返しました"
                )));
            }
            Ok(text)
        })?;
        new_gql_raw = Some(raw);
    }

    let mut new_billable = None;
    let mut billable_warn = None;
    if prep.need_billable {
        let url = build_billable_usage_url(&prep.config.account_id)?;
        let res = crate::sync_engine::execute_external_http(|client| async move {
            let resp = client
                .get(url)
                .header("Authorization", format!("Bearer {}", prep.token.as_str()))
                .timeout(Duration::from_secs(12))
                .send()
                .await
                .map_err(|e| AppError::Network(format!("Billable Usage API 接続エラー: {e}")))?;
            let status = resp.status();
            let text = resp
                .text()
                .await
                .map_err(|e| AppError::Network(format!("Billable Usage API 応答エラー: {e}")))?;
            if !status.is_success() {
                return Err(AppError::Network(format!(
                    "Billable Usage API HTTP {status}"
                )));
            }
            Ok(text)
        });
        match res {
            Ok(raw_bill) => match parse_billable_usage_response(&raw_bill, now_ms) {
                Ok(summary) => new_billable = Some(summary),
                Err(w) => billable_warn = Some(format!("請求額 API: {w}")),
            },
            Err(e) => billable_warn = Some(format!("請求額 API を取得できませんでした ({e})")),
        }
    }

    Ok((new_gql_raw, new_billable, billable_warn))
}

/// Refresh (if TTL expired or `force = true`) and return `CloudflareUsageReport` WITHOUT holding
/// `Mutex<Option<VaultRuntime>>` across HTTPS requests to Cloudflare.
pub fn refresh_cloudflare_usage_report_shared(
    shared_rt: &Mutex<Option<VaultRuntime>>,
    force: bool,
) -> AppResult<CloudflareUsageReport> {
    refresh_with_ttl_shared(shared_rt, CF_USAGE_UI_CACHE_TTL_MS, force)
}

/// Opportunistic background refresh piggybacked onto completed R2 sync cycles (15-minute TTL).
pub fn maybe_piggyback_refresh_shared(shared_rt: &Mutex<Option<VaultRuntime>>) -> Option<CloudflareUsageReport> {
    refresh_with_ttl_shared(shared_rt, CF_USAGE_BG_SYNC_TTL_MS, false).ok()
}

fn refresh_with_ttl_shared(
    shared_rt: &Mutex<Option<VaultRuntime>>,
    ttl_ms: i64,
    force: bool,
) -> AppResult<CloudflareUsageReport> {
    let start_ms = Utc::now().timestamp_millis();

    // Phase 1: Short lock (~1 ms) to inspect cache TTL and decrypt API token
    let prep_opt = {
        let mut guard = shared_rt
            .lock()
            .map_err(|_| AppError::Database("Vault runtime mutex poisoned".into()))?;
        let rt = guard.as_mut().ok_or(AppError::VaultLocked)?;
        let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
        let db = rt.db()?;
        let prep = prepare_analytics_fetch_conn(&db.conn, vmk.as_bytes(), start_ms, ttl_ms, force)?;
        if prep.is_none() {
            return load_cached_report_conn(&db.conn, Some(vmk.as_bytes()), start_ms);
        }
        prep
    };

    let prep = prep_opt.unwrap();

    // Phase 2: Unlocked HTTPS fetch directly to `api.cloudflare.com`
    let fetch_res = execute_cloudflare_http_fetch(&prep, start_ms);

    // Phase 3: Short lock (~1 ms) to validate, persist snapshot, re-evaluate hard brake, and build report
    let done_ms = Utc::now().timestamp_millis();
    let mut guard = shared_rt
        .lock()
        .map_err(|_| AppError::Database("Vault runtime mutex poisoned".into()))?;
    let rt = guard.as_mut().ok_or(AppError::VaultLocked)?;
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let db = rt.db()?;

    match fetch_res {
        Ok((new_gql_opt, new_bill_opt, bill_warn)) => {
            if let Some(ref bill) = new_bill_opt {
                write_kv(
                    &db.conn,
                    KV_CF_BILLABLE_SNAPSHOT_JSON,
                    &serde_json::to_string(bill)?,
                )?;
                write_kv(&db.conn, KV_CF_BILLABLE_FETCHED_AT, &done_ms.to_string())?;
            }
            let effective_bill = new_bill_opt.or(prep.cached_billable);
            let ledger = build_vault_r2_ledger_summary(&db.conn, done_ms)?;
            let brake_reason = get_last_hard_brake_reason(&db.conn)?;

            if let Some(raw_gql) = new_gql_opt {
                // Validate parse BEFORE overwriting last good snapshot
                let mut parsed = parse_graphql_usage_response(
                    &raw_gql,
                    &prep.config,
                    done_ms,
                    done_ms,
                    false,
                    effective_bill,
                    ledger,
                    brake_reason,
                )?;
                write_kv(&db.conn, KV_CF_USAGE_RAW_GQL_JSON, &raw_gql)?;
                write_kv(&db.conn, KV_CF_USAGE_FETCHED_AT, &done_ms.to_string())?;
                // Clear stale hard-brake banner automatically if fresh GraphQL shows usage dropped below threshold (e.g. new month)
                if parsed.overview.hard_brake_active
                    && evaluate_upload_hard_brake(&db.conn, 0, 0)?.is_none()
                {
                    set_last_hard_brake_reason(&db.conn, None)?;
                    parsed.overview.hard_brake_active = false;
                    parsed.overview.hard_brake_reason = None;
                    parsed.alerts.retain(|a| a.metric_id != "r2_hard_brake");
                }
                if let Some(w) = bill_warn {
                    parsed.warnings.push(w);
                }
                Ok(parsed)
            } else {
                let mut cached = load_cached_report_conn(&db.conn, Some(vmk.as_bytes()), done_ms)?;
                if let Some(w) = bill_warn {
                    cached.warnings.push(w);
                }
                Ok(cached)
            }
        }
        Err(err) => {
            if force {
                return Err(err);
            }
            // On background / non-forced refresh failure, keep last good cached report with a soft warning
            let mut fallback = load_cached_report_conn(&db.conn, Some(vmk.as_bytes()), done_ms)?;
            fallback
                .warnings
                .push(format!("最新の Analytics 取得に失敗したためキャッシュを表示中 ({err})"));
            Ok(fallback)
        }
    }
}

/// Evaluate whether an R2 push adding `additional_bytes` and `additional_class_a` ops would exceed
/// the user's configured R2 Free Tier Hard Brake (default 90% = 9.0 GB / 900,000 Class A / 9,000,000 Class B).
///
/// Returns `Ok(Some(reason))` if uploads should be paused, or `Ok(None)` if safe to proceed.
pub fn evaluate_upload_hard_brake(
    conn: &Connection,
    additional_bytes: u64,
    additional_class_a: u64,
) -> AppResult<Option<String>> {
    let now_ms = Utc::now().timestamp_millis();
    let config = load_monitor_config_conn(conn, None)?;
    if !config.hard_brake_enabled {
        return Ok(None);
    }

    let pct_ratio = (config.hard_brake_pct.clamp(50, 100) as f64) / 100.0;
    let byte_cap = ((R2_FREE_STORAGE_BYTES as f64) * pct_ratio).floor() as u64;
    let class_a_cap = ((R2_FREE_MONTHLY_CLASS_A as f64) * pct_ratio).floor() as u64;
    let class_b_cap = ((R2_FREE_MONTHLY_CLASS_B as f64) * pct_ratio).floor() as u64;

    let ledger = build_vault_r2_ledger_summary(conn, now_ms)?;
    let (_, _, month_start_ms, _, _) = compute_utc_reset_bounds(now_ms);

    // Combine local Vault R2 Ledger with latest same-month GraphQL snapshot (if available)
    let mut observed_bytes = ledger.estimated_total_r2_bytes;
    let mut observed_class_a = ledger.this_device_month_class_a;
    let mut observed_class_b = ledger.this_device_month_class_b;

    if let (Some(raw_gql), Some(at)) = (
        read_kv(conn, KV_CF_USAGE_RAW_GQL_JSON)?,
        read_kv(conn, KV_CF_USAGE_FETCHED_AT)?.and_then(|s| s.trim().parse::<i64>().ok()),
    ) && at >= month_start_ms
        && let Ok(parsed) = parse_graphql_usage_response(
            &raw_gql,
            &config,
            at,
            now_ms,
            true,
            None,
            ledger,
            None,
        )
    {
        for m in &parsed.metrics {
            match m.id.as_str() {
                "r2_storage" => observed_bytes = observed_bytes.max(m.used),
                "r2_class_a" => observed_class_a = observed_class_a.max(m.used),
                "r2_class_b" => observed_class_b = observed_class_b.max(m.used),
                _ => {}
            }
        }
    }

    let projected_bytes = observed_bytes.saturating_add(additional_bytes);
    if projected_bytes >= byte_cap {
        return Ok(Some(format!(
            "R2 容量が無料枠の {}% 保護上限に達するため新規アップロードを自動保留しました ({} / {} 上限)。編集内容は端末内に安全に保存されています。",
            config.hard_brake_pct,
            format_decimal_bytes(projected_bytes),
            format_decimal_bytes(byte_cap)
        )));
    }

    let projected_class_a = observed_class_a.saturating_add(additional_class_a);
    if projected_class_a >= class_a_cap {
        return Ok(Some(format!(
            "今月の R2 Class A 書き込み回数が無料枠の {}% 保護上限に達するため新規アップロードを自動保留しました ({} / {} 回)。",
            config.hard_brake_pct, projected_class_a, class_a_cap
        )));
    }

    if observed_class_b >= class_b_cap {
        return Ok(Some(format!(
            "今月の R2 Class B 読み取り回数が無料枠の {}% 保護上限に達しています ({} / {} 回)。",
            config.hard_brake_pct, observed_class_b, class_b_cap
        )));
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r2_action_classification_matches_cloudflare_billing_rules() {
        assert_eq!(classify_r2_action_type("PutObject"), R2OperationClass::ClassA);
        assert_eq!(
            classify_r2_action_type("CreateMultipartUpload"),
            R2OperationClass::ClassA
        );
        assert_eq!(classify_r2_action_type("UploadPart"), R2OperationClass::ClassA);
        assert_eq!(
            classify_r2_action_type("CompleteMultipartUpload"),
            R2OperationClass::ClassA
        );
        assert_eq!(classify_r2_action_type("ListObjectsV2"), R2OperationClass::ClassA);
        assert_eq!(classify_r2_action_type("GetObject"), R2OperationClass::ClassB);
        assert_eq!(classify_r2_action_type("HeadObject"), R2OperationClass::ClassB);
        assert_eq!(classify_r2_action_type("UsageSummary"), R2OperationClass::ClassB);
        assert_eq!(classify_r2_action_type("DeleteObject"), R2OperationClass::Free);
        assert_eq!(
            classify_r2_action_type("AbortMultipartUpload"),
            R2OperationClass::Free
        );
    }

    #[test]
    fn graphql_request_covers_31st_of_month_within_cloudflare_31_day_limit() {
        let dec_31 = Utc
            .with_ymd_and_hms(2026, 12, 31, 15, 0, 0)
            .unwrap()
            .timestamp_millis();
        let body =
            build_graphql_usage_request_body("0123456789abcdef0123456789abcdef", dec_31).unwrap();
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["variables"]["historyStartDate"], "2026-12-01");
        assert_eq!(v["variables"]["todayDate"], "2026-12-31");
    }

    #[test]
    fn parses_dedicated_account_graphql_and_projects_gb_month_and_cpu() {
        let now = Utc
            .with_ymd_and_hms(2026, 12, 15, 12, 0, 0)
            .unwrap()
            .timestamp_millis();
        let gql = serde_json::json!({
            "data": {
                "viewer": {
                    "accounts": [{
                        "r2OpsMonth": [
                            { "dimensions": { "actionType": "PutObject" }, "sum": { "requests": 120_000 } },
                            { "dimensions": { "actionType": "GetObject" }, "sum": { "requests": 450_000 } },
                            { "dimensions": { "actionType": "DeleteObject" }, "sum": { "requests": 99_999 } }
                        ],
                        "r2OpsDaily": [
                            { "dimensions": { "date": "2026-12-15", "actionType": "PutObject" }, "sum": { "requests": 8_000 } },
                            { "dimensions": { "date": "2026-12-15", "actionType": "GetObject" }, "sum": { "requests": 30_000 } }
                        ],
                        "r2StorageHistory": [
                            {
                                "dimensions": { "date": "2026-12-14", "bucketName": "gapacities-sync" },
                                "max": { "payloadSize": 1_200_000_000_u64, "metadataSize": 5_000_000_u64, "objectCount": 420 }
                            },
                            {
                                "dimensions": { "date": "2026-12-15", "bucketName": "gapacities-sync" },
                                "max": { "payloadSize": 1_500_000_000_u64, "metadataSize": 5_000_000_u64, "objectCount": 510 }
                            }
                        ],
                        "workersToday": [
                            {
                                "dimensions": { "scriptName": "gapacities-r2-sync-gate" },
                                "sum": { "requests": 2_400, "errors": 0, "subrequests": 3_100 }
                            }
                        ],
                        "cpuWindow": [
                            {
                                "dimensions": { "scriptName": "gapacities-r2-sync-gate", "eventType": "fetch" },
                                "sum": { "requests": 4_200 },
                                "quantiles": { "cpuTimeP50": 1400.0, "cpuTimeP95": 3800.0, "cpuTimeP99": 5600.0 }
                            }
                        ],
                        "cpuStatus": []
                    }]
                }
            }
        });

        let cfg = CloudflareMonitorConfig {
            account_id: "0123456789abcdef0123456789abcdef".into(),
            has_api_token: true,
            ..Default::default()
        };
        let ledger = VaultR2LedgerSummary {
            sync_initialized: true,
            estimated_total_r2_bytes: 1_500_000_000,
            ..Default::default()
        };

        let rep = parse_graphql_usage_response(
            &gql.to_string(),
            &cfg,
            now,
            now,
            false,
            None,
            ledger,
            None,
        )
        .unwrap();

        assert_eq!(rep.overall_status, "ok");
        assert_eq!(rep.overview.level, "ok");
        assert_eq!(rep.overview.compact, "R2 15%");
        assert_eq!(rep.overview.r2_class_a_ops, Some(120_000));
        assert_eq!(rep.overview.r2_class_b_ops, Some(450_000));
        assert_eq!(rep.overview.workers_requests_today, Some(2_400));
        let cpu = rep.workers_cpu.unwrap();
        assert_eq!(cpu.cpu_p50_ms, 1.4);
        assert_eq!(cpu.cpu_p95_ms, Some(3.8));
        assert_eq!(cpu.cpu_p99_ms, 5.6);
        assert_eq!(rep.daily_history_30d.len(), 30);
    }

    #[test]
    fn vmk_encrypted_token_and_90_pct_hard_brake_work_end_to_end() {
        let dir = std::env::temp_dir().join(format!(
            "gap_cf_analytics_test_{}",
            crate::db::new_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut rt = VaultRuntime::open_or_create_hardware(
            &dir,
            &[0x5Au8; 32],
            "mock_hw_blob".into(),
            true,
        )
        .unwrap();

        // Save Account ID + Read Token (encrypted with VMK in `app_settings`)
        let saved = save_cloudflare_monitor_config(
            &mut rt,
            SaveCloudflareMonitorConfigInput {
                account_id: "0123456789ABCDEF0123456789ABCDEF".into(),
                api_token: Some("cf_test_readonly_analytics_token_12345".into()),
                billable_enabled: false,
                hard_brake_enabled: true,
                hard_brake_pct: 90,
            },
        )
        .unwrap();
        assert_eq!(saved.account_id, "0123456789abcdef0123456789abcdef");
        assert!(saved.has_api_token);

        // Raw SQLite entry MUST be encrypted (`enc:v2:...`), never plaintext!
        {
            let db = rt.db().unwrap();
            let raw_stored = read_kv(&db.conn, KV_CF_ANALYTICS_TOKEN_ENC)
                .unwrap()
                .unwrap();
            assert!(raw_stored.starts_with("enc:v2:"));
            assert!(!raw_stored.contains("cf_test_readonly"));
        }

        // Simulate initialized sync vault + large 8.8 GB observed commit/pack ledger
        {
            let db = rt.db().unwrap();
            db.conn
                .execute(
                    "INSERT INTO sync_vault_state (id, sync_vault_id_hex, root_trust_pubkey_b64, local_device_id, last_verified_head_seq, updated_at)
                     VALUES (1, ?1, 'pk', 'dev_1', 1, ?2)",
                    params!["a".repeat(64), now_iso()],
                )
                .unwrap();
            record_observed_head_bytes(&db.conn, 1024).unwrap();
            record_observed_commit_and_packs(&db.conn, 1, 2048, &[8_800_000_000]).unwrap();
            // Idempotent re-observation of seq 1 does NOT double-count!
            record_observed_commit_and_packs(&db.conn, 1, 2048, &[8_800_000_000]).unwrap();

            // +100 MB fits inside 9.0 GB (90% of 10 GB)
            assert!(evaluate_upload_hard_brake(&db.conn, 100_000_000, 5)
                .unwrap()
                .is_none());
            // +250 MB crosses 9.0 GB -> triggers 90% hard brake!
            let brake = evaluate_upload_hard_brake(&db.conn, 250_000_000, 5).unwrap();
            assert!(brake.is_some());
            assert!(brake.unwrap().contains("90%"));
        }

        // Tokenless fallback report reflects the 8.8 GB + head + commit ledger immediately
        let cached = get_cached_cloudflare_usage_report(&mut rt).unwrap();
        assert_eq!(cached.overview.r2_storage_bytes, Some(8_800_003_072));
        assert_eq!(cached.overview.level, "warning"); // 88% >= 85% warning!
    }
}
