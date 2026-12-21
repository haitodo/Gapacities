//! Gapacities v3 Post-Quantum E2EE Synchronization Engine (`X-Wing` + `ECDSA P-256` + `XChaCha20-Poly1305` + `PADME`).
//!
//! Implements the frozen v3 architecture (`docs/Windows_Android_R2_Sync_Design.md`):
//! - Cloud-portable 3-primitive `SyncTransport` (`put_immutable`, `get_range`, `cas_head`) with both
//!   `InMemoryR2Transport` (deterministic CAS contention & fault injection) and `WorkerHttpTransport`
//!   (Cloudflare Worker stateless gate with `ECDSA P-256` Proof-of-Possession + 16 MiB Multipart Upload).
//! - Self-certifying `sync_vault_id = BLAKE3(root_trust_pubkey)`, QR + 256-bit `pairing_psk` hybrid PQ onboarding,
//!   device revocation with `key_epoch` rotation (`X-Wing`), and 2-of-3 Shamir all-device-loss disaster recovery.
//! - Two-channel (`Normal` vs `Confidential`) `PADME` 4 KiB+ padded packs with `BLAKE3` Merkle op-commitments,
//!   confidential promotion scrubbing (`MaskAsConfidential`), and deferred `sync_inbox` queuing while locked.
//! - Granular deterministic convergence: `placement_hlc` vs `content_hlc` block merge, same-block conflict backup
//!   into `object_revisions` (`is_conflict_backup = 1`), `merge_object_type_schema_lww`, `Causal-Frontier Purge` +
//!   `Editing-Peer Rescue` (`RescueRestoreObject`), Android on-demand `GCBLOB02` hydration, and anti-rollback/split-view quarantine.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64URL, Engine as _};
use chacha20poly1305::{
    aead::{AeadInPlace, KeyInit},
    Tag as ChaChaTag, XChaCha20Poly1305, XNonce,
};
use rand::{rngs::OsRng, RngCore};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::ast::{extract_inline_mention_ids, extract_inline_tag_ids};
use crate::blob_store::{self, DomainAttachmentKeys};
use crate::db::{new_id, now_iso};
use crate::error::{AppError, AppResult};
use crate::models::PropertyDefinition;
use crate::pq_crypto::{
    combine_recovery_shards_2_of_3, compute_merkle_root, compute_op_commitment,
    derive_self_certifying_vault_id, open_epoch_kek_xwing, padme_pad, padme_unpad,
    seal_epoch_kek_xwing, split_recovery_seed_2_of_3, verify_p256_signature_strict, P256KeyPair,
    SealedEpochKeyBundle, XWingKeyPair,
};
use crate::runtime::VaultRuntime;
use crate::security;
use crate::sync_primitives::{
    merge_object_type_schema_lww, merge_properties_field_lww,
};

fn compare_hlc(a: &str, b: &str) -> std::cmp::Ordering {
    a.cmp(b)
}
use crate::vault_crypto::{generate_hex_id_128, parse_hex_id_128, GenerationSubkeys, LockedKey};

pub const OWNER_RECOVERY_RECIPIENT_ID: &str = "owner_recovery";
pub const MULTIPART_PART_BYTES: usize = 16 * 1024 * 1024; // 16 MiB R2 Multipart chunk size
const KV_LAST_HARVESTED_SEQ: &str = "sync.last_harvested_seq";
const KV_SYNCED_NORMAL_OBJECTS: &str = "sync.synced_normal_objects";
const KV_UPLOADED_BLOBS: &str = "sync.uploaded_blobs";
const KV_OBJECT_BLOCK_WATERMARKS: &str = "sync.object_block_watermarks";
const KV_PENDING_INVITE: &str = "sync.pending_invite";
const KV_PENDING_JOIN: &str = "sync.pending_join";
const KV_JOIN_REPLAY_STARTED: &str = "sync.join_replay_started";
const KV_BOOTSTRAP_TOKEN: &str = "sync.bootstrap_token";

/// Global per-process single-flight lock ensuring background auto-sync and manual sync serialize
/// cleanly WITHOUT holding `VaultRuntime` across network transfers!
static SYNC_FLIGHT_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

/// Acquire the process-wide sync flight lock BEFORE locking `Mutex<Option<VaultRuntime>>`
/// so administrative head CAS operations (`approve_pairing_join`, `revoke_member_and_rotate_epoch`,
/// etc.) serialize cleanly with background `sync_now_shared` pushes without any AB/BA deadlock.
pub fn acquire_sync_flight_lock() -> AppResult<std::sync::MutexGuard<'static, ()>> {
    SYNC_FLIGHT_LOCK
        .lock()
        .map_err(|_| AppError::Io("Sync flight lock poisoned".into()))
}

/// Normalize an HTTP `ETag` header value into strong double-quoted format (`"<opaque>"`).
///
/// Edge proxies such as Cloudflare automatically compress `application/json` responses when
/// `Accept-Encoding: gzip, br, deflate` is sent, weakening strong R2 ETags (`"abc123"`) into
/// weak ETags (`W/"abc123"`). Sending `If-Match: W/"abc123"` back to a Worker that compares
/// `ifMatch !== existingHeadWrap.etag` causes deterministic HTTP 412 conflicts even with zero
/// concurrent writers.
fn normalize_strong_etag(raw: &str) -> String {
    let mut s = raw.trim();
    if s.is_empty() || s == "*" {
        return s.to_string();
    }
    if let Some(rest) = s.strip_prefix("W/").or_else(|| s.strip_prefix("w/")) {
        s = rest.trim();
    }
    if s.is_empty() || s == "*" {
        return s.to_string();
    }
    let inner = s
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(s);
    if inner.is_empty() {
        String::new()
    } else {
        format!("\"{inner}\"")
    }
}

fn extract_head_etag(headers: &reqwest::header::HeaderMap) -> Option<String> {
    let raw = headers
        .get("x-gap-head-etag")
        .or_else(|| headers.get("etag"))
        .and_then(|v| v.to_str().ok())?;
    let norm = normalize_strong_etag(raw);
    if norm.is_empty() {
        None
    } else {
        Some(norm)
    }
}

// ---------- Attachment Hydration Policy ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlobSyncPolicy {
    /// Desktop default: download & chunk-verify all `.gblob` attachments eagerly during sync.
    EagerAll,
    /// Mobile default: eagerly download blobs `<= max_eager_bytes` (e.g. thumbnails/small images),
    /// while registering larger blobs with `local_state = 'remote_only'` for on-demand Range hydration.
    LazyOverBytes(u64),
}

// ---------- Cloud-Portable 3-Primitive Transport ----------

#[derive(Debug, Clone)]
pub enum CasOutcome {
    Updated { etag: String },
    PreconditionFailed {
        current_head: Option<Vec<u8>>,
        current_etag: Option<String>,
    },
}

#[derive(Clone)]
pub struct WorkerAuthSigner {
    pub sync_vault_id_hex: String,
    pub device_id: String,
    pub sign_kp: P256KeyPair,
}

impl WorkerAuthSigner {
    pub fn build_headers(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> AppResult<Vec<(String, String)>> {
        let ts = chrono::Utc::now().timestamp();
        let (_, nonce_hex) = generate_hex_id_128();
        build_worker_pop_headers(
            &self.sync_vault_id_hex,
            &self.device_id,
            &self.sign_kp,
            method,
            path,
            ts,
            &nonce_hex,
            body,
        )
    }
}

pub fn canonical_worker_pop_message(
    vault_id_hex: &str,
    device_id: &str,
    method: &str,
    path: &str,
    timestamp_secs: i64,
    nonce_hex: &str,
    body_sha256_hex: &str,
) -> Vec<u8> {
    format!(
        "GAPACITIES-POP-V3\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
        vault_id_hex.to_ascii_lowercase(),
        device_id,
        method.to_ascii_uppercase(),
        path,
        timestamp_secs,
        nonce_hex.to_ascii_lowercase(),
        body_sha256_hex.to_ascii_lowercase()
    )
    .into_bytes()
}

#[allow(clippy::too_many_arguments)]
pub fn build_worker_pop_headers(
    vault_id_hex: &str,
    device_id: &str,
    sign_kp: &P256KeyPair,
    method: &str,
    path: &str,
    timestamp_secs: i64,
    nonce_hex: &str,
    body: &[u8],
) -> AppResult<Vec<(String, String)>> {
    let mut sha = Sha256::new();
    sha.update(body);
    let body_sha_hex = security::bytes_to_hex(&sha.finalize());
    let msg = canonical_worker_pop_message(
        vault_id_hex,
        device_id,
        method,
        path,
        timestamp_secs,
        nonce_hex,
        &body_sha_hex,
    );
    let sig = sign_kp.sign(&msg)?;
    Ok(vec![
        ("X-Gap-Vault-Id".into(), vault_id_hex.to_string()),
        ("X-Gap-Device-Id".into(), device_id.to_string()),
        ("X-Gap-Timestamp".into(), timestamp_secs.to_string()),
        ("X-Gap-Nonce".into(), nonce_hex.to_string()),
        ("X-Gap-Body-Sha256".into(), body_sha_hex),
        ("X-Gap-Signature".into(), B64URL.encode(sig)),
    ])
}

pub fn verify_worker_pop_headers(
    pubkey_sec1: &[u8],
    method: &str,
    path: &str,
    headers: &HashMap<String, String>,
    body: &[u8],
    now_secs: i64,
) -> AppResult<()> {
    let get_h = |k: &str| -> AppResult<&str> {
        headers
            .iter()
            .find(|(hk, _)| hk.eq_ignore_ascii_case(k))
            .map(|(_, v)| v.as_str())
            .ok_or_else(|| AppError::AuthenticationFailed)
    };
    let vid = get_h("x-gap-vault-id")?;
    let did = get_h("x-gap-device-id")?;
    let ts: i64 = get_h("x-gap-timestamp")?
        .parse()
        .map_err(|_| AppError::AuthenticationFailed)?;
    if (now_secs - ts).abs() > 300 {
        return Err(AppError::AuthenticationFailed);
    }
    let nonce = get_h("x-gap-nonce")?;
    let claimed_sha = get_h("x-gap-body-sha256")?;
    let mut sha = Sha256::new();
    sha.update(body);
    let actual_sha = security::bytes_to_hex(&sha.finalize());
    if !claimed_sha.eq_ignore_ascii_case(&actual_sha) {
        return Err(AppError::Integrity("Request body SHA-256 mismatch".into()));
    }
    let sig_raw = B64URL
        .decode(get_h("x-gap-signature")?)
        .map_err(|_| AppError::AuthenticationFailed)?;
    let msg = canonical_worker_pop_message(vid, did, method, path, ts, nonce, &actual_sha);
    verify_p256_signature_strict(pubkey_sec1, &msg, &sig_raw)
}

#[derive(Debug, Clone)]
pub struct DeltaBundlePayload {
    pub up_to_date: bool,
    pub truncated: bool,
    pub head_bytes: Vec<u8>,
    pub etag: String,
    pub commits_raw: Vec<Vec<u8>>,
    pub packs_raw: HashMap<String, Vec<u8>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerPingStatus {
    pub ok: bool,
    pub service: String,
    pub version: u32,
    pub bootstrap_protected: bool,
    pub vault_allowlist_active: bool,
    pub latency_ms: u64,
}

pub trait SyncTransport: Send + Sync {
    /// Write-once immutable object PUT (`If-None-Match: *`). Idempotent if identical bytes already exist.
    fn put_immutable(
        &self,
        key: &str,
        body: &[u8],
        signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<()>;

    /// Stream an immutable `.gblob` file from disk without buffering large files entirely in RAM.
    fn put_immutable_file(
        &self,
        key: &str,
        path: &Path,
        signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<()> {
        let raw = fs::read(path)?;
        self.put_immutable(key, &raw, signer)
    }

    /// Full or partial HTTP Range read (`Some((start, end_inclusive))`). Returns `Ok(None)` if 404.
    fn get_range(
        &self,
        key: &str,
        range: Option<(u64, u64)>,
        signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<Option<Vec<u8>>>;

    /// Read current `(head_bytes, etag)`. Returns `Ok(None)` before Genesis.
    fn get_head(&self, signer: Option<&WorkerAuthSigner>) -> AppResult<Option<(Vec<u8>, String)>>;

    /// Atomic Compare-And-Swap on `head` (`If-None-Match: *` when `expected_etag.is_none()`, else `If-Match`).
    fn cas_head(
        &self,
        expected_etag: Option<&str>,
        new_head: &[u8],
        signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<CasOutcome>;

    /// Optional 1-RTT delta bundle fetch (`GET /v1/vault/:vid/bundle?sinceHash=...`).
    /// Returns `Ok(None)` on pure 3-primitive transports so callers fall back seamlessly!
    fn fetch_delta_bundle(
        &self,
        _since_hash: &str,
        _signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<Option<DeltaBundlePayload>> {
        Ok(None)
    }

    /// Optional Zero-PSK Pairing Rendezvous: active admin registers a short-lived 128-bit invite slot.
    fn register_pairing_invite_slot(
        &self,
        _invite_id: &str,
        _expires_at_epoch: i64,
        _signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<bool> {
        Ok(false)
    }

    /// Optional Zero-PSK Pairing Rendezvous: joining device uploads public-key `PairingJoinRequest`.
    fn submit_pairing_join_request(
        &self,
        _invite_id: &str,
        _request: &PairingJoinRequest,
        _signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<bool> {
        Ok(false)
    }

    /// Optional Zero-PSK Pairing Rendezvous: active admin polls for a submitted `PairingJoinRequest`.
    fn poll_pairing_join_request(
        &self,
        _invite_id: &str,
        _signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<Option<PairingJoinRequest>> {
        Ok(None)
    }
}

/// Deterministic in-memory R2 simulator with exact ETag CAS, Range slicing, pairing relay, and fault injection hooks.
#[derive(Default)]
pub struct InMemoryR2Transport {
    objects: Mutex<HashMap<String, Vec<u8>>>,
    head: Mutex<Option<(Vec<u8>, String)>>,
    pairing_invites: Mutex<HashMap<String, i64>>,
    pairing_joins: Mutex<HashMap<String, Vec<u8>>>,
    etag_seq: AtomicU64,
    /// Simulates a concurrent writer winning `head` CAS once (`412 Precondition Failed`).
    pub fail_next_cas_once: AtomicBool,
    /// Simulates a lost HTTP 200 response AFTER R2 committed the new `head`!
    pub drop_next_cas_ack_once: AtomicBool,
    /// Optional per-device split-view head override to test client equivocation/rollback detection!
    pub malicious_head_for_device: Mutex<HashMap<String, (Vec<u8>, String)>>,
}

impl InMemoryR2Transport {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn raw_object(&self, key: &str) -> Option<Vec<u8>> {
        self.objects.lock().ok()?.get(key).cloned()
    }

    pub fn overwrite_raw_object_for_tamper_test(&self, key: &str, bytes: Vec<u8>) {
        if let Ok(mut g) = self.objects.lock() {
            g.insert(key.to_string(), bytes);
        }
    }

    pub fn object_keys(&self) -> Vec<String> {
        self.objects
            .lock()
            .map(|g| g.keys().cloned().collect())
            .unwrap_or_default()
    }
}

impl SyncTransport for InMemoryR2Transport {
    fn put_immutable(
        &self,
        key: &str,
        body: &[u8],
        _signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<()> {
        let mut g = self
            .objects
            .lock()
            .map_err(|_| AppError::Io("Mock R2 lock poisoned".into()))?;
        if let Some(existing) = g.get(key) {
            if existing.as_slice() == body {
                return Ok(());
            }
            return Err(AppError::Conflict(format!(
                "Immutable R2 key '{key}' already exists with different payload"
            )));
        }
        g.insert(key.to_string(), body.to_vec());
        Ok(())
    }

    fn get_range(
        &self,
        key: &str,
        range: Option<(u64, u64)>,
        _signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<Option<Vec<u8>>> {
        let g = self
            .objects
            .lock()
            .map_err(|_| AppError::Io("Mock R2 lock poisoned".into()))?;
        let Some(bytes) = g.get(key) else {
            return Ok(None);
        };
        if let Some((start, end_incl)) = range {
            if start > end_incl || start >= bytes.len() as u64 {
                return Err(AppError::Validation("Invalid byte range".into()));
            }
            let end = ((end_incl + 1) as usize).min(bytes.len());
            return Ok(Some(bytes[start as usize..end].to_vec()));
        }
        Ok(Some(bytes.clone()))
    }

    fn get_head(&self, signer: Option<&WorkerAuthSigner>) -> AppResult<Option<(Vec<u8>, String)>> {
        if let Some(s) = signer
            && let Ok(mg) = self.malicious_head_for_device.lock()
            && let Some(override_head) = mg.get(&s.device_id)
        {
            return Ok(Some(override_head.clone()));
        }
        let g = self
            .head
            .lock()
            .map_err(|_| AppError::Io("Mock R2 head lock poisoned".into()))?;
        Ok(g.clone())
    }

    fn cas_head(
        &self,
        expected_etag: Option<&str>,
        new_head: &[u8],
        _signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<CasOutcome> {
        let mut g = self
            .head
            .lock()
            .map_err(|_| AppError::Io("Mock R2 head lock poisoned".into()))?;
        if self.fail_next_cas_once.swap(false, Ordering::SeqCst) {
            return Ok(CasOutcome::PreconditionFailed {
                current_head: g.as_ref().map(|x| x.0.clone()),
                current_etag: g.as_ref().map(|x| x.1.clone()),
            });
        }
        let matches = match (&*g, expected_etag) {
            (None, None) => true,
            (Some((_, cur_etag)), Some(exp)) => cur_etag == exp,
            _ => false,
        };
        if !matches {
            return Ok(CasOutcome::PreconditionFailed {
                current_head: g.as_ref().map(|x| x.0.clone()),
                current_etag: g.as_ref().map(|x| x.1.clone()),
            });
        }
        let seq = self.etag_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let next_etag = format!("\"etag-v3-{seq}\"");
        *g = Some((new_head.to_vec(), next_etag.clone()));
        if self.drop_next_cas_ack_once.swap(false, Ordering::SeqCst) {
            return Err(AppError::Network(
                "Simulated network drop after server committed CAS head".into(),
            ));
        }
        Ok(CasOutcome::Updated { etag: next_etag })
    }

    fn fetch_delta_bundle(
        &self,
        since_hash: &str,
        signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<Option<DeltaBundlePayload>> {
        let Some((head_bytes, etag)) = self.get_head(signer)? else {
            return Ok(None);
        };
        let Ok(head) = serde_json::from_slice::<SignedHead>(&head_bytes) else {
            return Ok(None);
        };
        if !since_hash.is_empty() && head.head_commit_hash_hex.eq_ignore_ascii_case(since_hash) {
            return Ok(Some(DeltaBundlePayload {
                up_to_date: true,
                truncated: false,
                head_bytes,
                etag,
                commits_raw: Vec::new(),
                packs_raw: HashMap::new(),
            }));
        }
        let stop = if since_hash.is_empty() {
            "0".repeat(64)
        } else {
            since_hash.to_ascii_lowercase()
        };
        let mut commits_rev = Vec::new();
        let mut packs_raw = HashMap::new();
        let mut cursor = head.head_commit_hash_hex.clone();
        let g = self
            .objects
            .lock()
            .map_err(|_| AppError::Io("Mock R2 lock poisoned".into()))?;
        for _ in 0..512 {
            if cursor.eq_ignore_ascii_case(&stop) || cursor == "0".repeat(64) {
                break;
            }
            let Some(raw_c) = g.get(&format!("commits/{cursor}")).cloned() else {
                return Ok(None);
            };
            let Ok(parsed_c) = serde_json::from_slice::<CommitRecord>(&raw_c) else {
                return Ok(None);
            };
            if signer.is_none_or(|s| s.device_id != parsed_c.writer_id) {
                for pref in &parsed_c.packs {
                    if let Some(p_bytes) = g.get(&format!("packs/{}", pref.pack_id)) {
                        packs_raw.insert(pref.pack_id.clone(), p_bytes.clone());
                    }
                }
            }
            cursor = parsed_c.prev_commit_hash_hex;
            commits_rev.push(raw_c);
        }
        if !cursor.eq_ignore_ascii_case(&stop) {
            return Ok(None);
        }
        commits_rev.reverse();
        Ok(Some(DeltaBundlePayload {
            up_to_date: false,
            truncated: false,
            head_bytes,
            etag,
            commits_raw: commits_rev,
            packs_raw,
        }))
    }

    fn register_pairing_invite_slot(
        &self,
        invite_id: &str,
        expires_at_epoch: i64,
        _signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<bool> {
        let mut g = self
            .pairing_invites
            .lock()
            .map_err(|_| AppError::Io("Mock R2 invite lock poisoned".into()))?;
        g.insert(invite_id.to_string(), expires_at_epoch);
        Ok(true)
    }

    fn submit_pairing_join_request(
        &self,
        invite_id: &str,
        request: &PairingJoinRequest,
        _signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<bool> {
        let now = chrono::Utc::now().timestamp();
        let valid = self
            .pairing_invites
            .lock()
            .ok()
            .and_then(|g| g.get(invite_id).copied())
            .is_some_and(|exp| exp >= now);
        if !valid {
            return Err(AppError::Validation("ペアリング招待が無効または期限切れです。".into()));
        }
        let mut jg = self
            .pairing_joins
            .lock()
            .map_err(|_| AppError::Io("Mock R2 join lock poisoned".into()))?;
        if jg.contains_key(invite_id) {
            return Err(AppError::Conflict("この招待コードには既に参加要求が送信されています。".into()));
        }
        jg.insert(invite_id.to_string(), serde_json::to_vec(request)?);
        Ok(true)
    }

    fn poll_pairing_join_request(
        &self,
        invite_id: &str,
        _signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<Option<PairingJoinRequest>> {
        let jg = self
            .pairing_joins
            .lock()
            .map_err(|_| AppError::Io("Mock R2 join lock poisoned".into()))?;
        let Some(raw) = jg.get(invite_id) else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_slice(raw)?))
    }
}

struct SharedHttpRuntime {
    rt: tokio::runtime::Runtime,
    client: reqwest::Client,
}

static SHARED_SYNC_HTTP: LazyLock<Result<SharedHttpRuntime, String>> = LazyLock::new(|| {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("gap-r2-sync-http")
        .build()
        .map_err(|e| format!("Failed to initialize shared sync HTTP runtime: {e}"))?;
    let builder = crate::configure_platform_tls(
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .tcp_keepalive(Duration::from_secs(30))
            .pool_idle_timeout(Duration::from_secs(90))
            .redirect(reqwest::redirect::Policy::none()),
    )?;
    let client = builder
        .build()
        .map_err(|e| format!("HTTP client build failed: {e}"))?;
    Ok(SharedHttpRuntime { rt, client })
});

fn shared_http() -> AppResult<&'static SharedHttpRuntime> {
    SHARED_SYNC_HTTP
        .as_ref()
        .map_err(|msg| AppError::Network(msg.clone()))
}

pub(crate) fn execute_external_http<T, F, Fut>(f: F) -> AppResult<T>
where
    F: FnOnce(reqwest::Client) -> Fut,
    Fut: std::future::Future<Output = AppResult<T>>,
{
    let pool = shared_http()?;
    pool.rt.block_on(f(pool.client.clone()))
}

fn validate_worker_base_url(endpoint_url: &str) -> AppResult<String> {
    let trimmed = endpoint_url.trim().trim_end_matches('/').to_string();
    let parsed = url::Url::parse(&trimmed)
        .map_err(|e| AppError::Validation(format!("不正な Worker URL です: {e}")))?;
    let is_local = matches!(parsed.host_str(), Some("127.0.0.1") | Some("localhost"));
    if parsed.scheme() != "https" && !is_local {
        return Err(AppError::Validation(
            "Cloudflare Worker URL は HTTPS (https://...) である必要があります。".into(),
        ));
    }
    Ok(trimmed)
}

fn is_retryable_status(code: u16) -> bool {
    matches!(code, 408 | 429 | 500 | 502 | 503 | 504 | 520 | 522 | 524)
}

/// Probe `/v1/ping` on a Cloudflare Worker endpoint to verify reachability & check edge auth flags.
pub fn ping_worker_endpoint(endpoint_url: &str) -> AppResult<WorkerPingStatus> {
    let base_url = validate_worker_base_url(endpoint_url)?;
    let pool = shared_http()?;
    pool.rt.block_on(async {
        let t0 = std::time::Instant::now();
        let resp = pool
            .client
            .get(format!("{base_url}/v1/ping"))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|e| AppError::Network(format!("Worker への接続に失敗しました: {e}")))?;
        crate::cf_analytics::record_transport_usage(0, 0, 1);
        let latency_ms = t0.elapsed().as_millis() as u64;
        if !resp.status().is_success() {
            return Err(AppError::Network(format!(
                "Worker ping が HTTP {} を返しました",
                resp.status()
            )));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| AppError::Network(format!("Worker ping 応答の読み取り失敗: {e}")))?;
        let raw: Value = serde_json::from_slice(&bytes)
            .map_err(|_| AppError::Network("Worker の応答形式が不正です（URLを確認してください）".into()))?;
        Ok(WorkerPingStatus {
            ok: raw.get("ok").and_then(Value::as_bool).unwrap_or(false),
            service: raw
                .get("service")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
            version: raw.get("version").and_then(Value::as_u64).unwrap_or(0) as u32,
            bootstrap_protected: raw
                .get("bootstrapProtected")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            vault_allowlist_active: raw
                .get("vaultAllowlistActive")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            latency_ms,
        })
    })
}

/// Production HTTP client speaking the Stateless Cloudflare Worker R2 Sync Gate protocol
/// (`ECDSA P-256` PoP auth + HTTP/2 connection pooling + retry with fresh nonces + 1-RTT Bundle + Streaming Multipart).
pub struct WorkerHttpTransport {
    base_url: String,
    bootstrap_token: Option<Zeroizing<String>>,
}

impl WorkerHttpTransport {
    pub fn new(endpoint_url: &str) -> AppResult<Self> {
        Self::with_bootstrap_token(endpoint_url, None)
    }

    pub fn with_bootstrap_token(
        endpoint_url: &str,
        bootstrap_token: Option<&str>,
    ) -> AppResult<Self> {
        let base_url = validate_worker_base_url(endpoint_url)?;
        let _ = shared_http()?;
        let tok = bootstrap_token
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| Zeroizing::new(s.to_string()));
        Ok(Self {
            base_url,
            bootstrap_token: tok,
        })
    }

    async fn send_signed_with_retry(
        &self,
        signer: &WorkerAuthSigner,
        method: reqwest::Method,
        path: &str,
        body: &[u8],
        extra_headers: &[(&str, &str)],
    ) -> AppResult<reqwest::Response> {
        let pool = shared_http()?;
        let url = format!("{}{}", self.base_url, path);
        let method_str = method.as_str();
        let mut last_err: Option<AppError> = None;

        for attempt in 0..3u32 {
            if attempt > 0 {
                let jitter_ms = (OsRng.next_u32() % 120) as u64;
                let backoff_ms = (250u64 << (attempt - 1)) + jitter_ms;
                tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
            }
            // Fresh timestamp + fresh 128-bit nonce on EVERY retry attempt so anti-replay cache never rejects!
            let pop_hdrs = signer.build_headers(method_str, path, body)?;
            let mut req = pool.client.request(method.clone(), &url);
            if !body.is_empty() || matches!(method, reqwest::Method::PUT | reqwest::Method::POST) {
                req = req.body(body.to_vec());
            }
            for (k, v) in pop_hdrs {
                req = req.header(k, v);
            }
            if let Some(ref btok) = self.bootstrap_token {
                req = req.header("X-Gap-Bootstrap-Token", btok.as_str());
            }
            for (ek, ev) in extra_headers {
                req = req.header(*ek, *ev);
            }

            match req.send().await {
                Ok(resp) => {
                    if is_retryable_status(resp.status().as_u16()) && attempt < 2 {
                        last_err = Some(AppError::Network(format!(
                            "{method_str} {path} transient HTTP {}",
                            resp.status()
                        )));
                        continue;
                    }
                    return Ok(resp);
                }
                Err(e) => {
                    last_err = Some(AppError::Network(format!("{method_str} {path} failed: {e}")));
                    if attempt == 2 {
                        break;
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| AppError::Network("HTTP request failed".into())))
    }
}

impl SyncTransport for WorkerHttpTransport {
    fn put_immutable(
        &self,
        key: &str,
        body: &[u8],
        signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<()> {
        let s = signer.ok_or_else(|| AppError::Crypto("Missing Worker PoP signer".into()))?;
        let pool = shared_http()?;
        if body.len() > MULTIPART_PART_BYTES {
            return pool.rt.block_on(async {
                let init_path = format!("/v1/vault/{}/multipart/{}", s.sync_vault_id_hex, key);
                let resp = self
                    .send_signed_with_retry(s, reqwest::Method::POST, &init_path, b"", &[])
                    .await?;
                crate::cf_analytics::record_transport_usage(1, 2, 1);
                if resp.status().as_u16() == 409 {
                    return Ok(());
                }
                if !resp.status().is_success() {
                    return Err(AppError::Network(format!(
                        "Multipart init HTTP {}",
                        resp.status()
                    )));
                }
                let init_bytes = resp
                    .bytes()
                    .await
                    .map_err(|e| AppError::Network(format!("Multipart init body: {e}")))?;
                let init_json: Value = serde_json::from_slice(&init_bytes)?;
                let upload_id = init_json
                    .get("uploadId")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| AppError::Network("Missing uploadId".into()))?;

                let mut parts = Vec::new();
                for (idx, chunk) in body.chunks(MULTIPART_PART_BYTES).enumerate() {
                    let part_num = idx + 1;
                    let part_path = format!(
                        "/v1/vault/{}/multipart/{}/part/{}?uploadId={}",
                        s.sync_vault_id_hex, key, part_num, upload_id
                    );
                    let presp = self
                        .send_signed_with_retry(s, reqwest::Method::PUT, &part_path, chunk, &[])
                        .await?;
                    crate::cf_analytics::record_transport_usage(1, 1, 1);
                    if !presp.status().is_success() {
                        return Err(AppError::Network(format!(
                            "Multipart part HTTP {}",
                            presp.status()
                        )));
                    }
                    let pbytes = presp
                        .bytes()
                        .await
                        .map_err(|e| AppError::Network(format!("Multipart part body: {e}")))?;
                    let pjson: Value = serde_json::from_slice(&pbytes)?;
                    parts.push(json!({
                        "partNumber": part_num,
                        "etag": pjson.get("etag").and_then(|v| v.as_str()).unwrap_or("")
                    }));
                }

                let comp_body = serde_json::to_vec(&json!({
                    "uploadId": upload_id,
                    "parts": parts
                }))?;
                let comp_path = format!(
                    "/v1/vault/{}/multipart/{}/complete",
                    s.sync_vault_id_hex, key
                );
                let cresp = self
                    .send_signed_with_retry(
                        s,
                        reqwest::Method::POST,
                        &comp_path,
                        &comp_body,
                        &[("Content-Type", "application/json")],
                    )
                    .await?;
                crate::cf_analytics::record_transport_usage(1, 2, 1);
                if !cresp.status().is_success() && cresp.status().as_u16() != 409 {
                    return Err(AppError::Network(format!(
                        "Multipart complete HTTP {}",
                        cresp.status()
                    )));
                }
                Ok(())
            });
        }

        pool.rt.block_on(async {
            let path = format!("/v1/vault/{}/obj/{}", s.sync_vault_id_hex, key);
            let resp = self
                .send_signed_with_retry(
                    s,
                    reqwest::Method::PUT,
                    &path,
                    body,
                    &[("If-None-Match", "*")],
                )
                .await?;
            crate::cf_analytics::record_transport_usage(1, 1, 1);
            if resp.status().is_success() || resp.status().as_u16() == 409 {
                Ok(())
            } else {
                let code = resp.status();
                let detail = resp.text().await.unwrap_or_default();
                Err(AppError::Network(format!(
                    "PUT {key} returned HTTP {code} {detail}"
                )))
            }
        })
    }

    fn put_immutable_file(
        &self,
        key: &str,
        path: &Path,
        signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<()> {
        let meta = fs::metadata(path)?;
        let len = meta.len();
        if len <= MULTIPART_PART_BYTES as u64 {
            let raw = fs::read(path)?;
            return self.put_immutable(key, &raw, signer);
        }

        // Stream 16 MiB parts directly from disk so RAM stays bounded even for huge attachments!
        let s = signer.ok_or_else(|| AppError::Crypto("Missing Worker PoP signer".into()))?;
        let pool = shared_http()?;
        let mut file = fs::File::open(path)?;

        pool.rt.block_on(async {
            let init_path = format!("/v1/vault/{}/multipart/{}", s.sync_vault_id_hex, key);
            let resp = self
                .send_signed_with_retry(s, reqwest::Method::POST, &init_path, b"", &[])
                .await?;
            crate::cf_analytics::record_transport_usage(1, 2, 1);
            if resp.status().as_u16() == 409 {
                return Ok(());
            }
            if !resp.status().is_success() {
                return Err(AppError::Network(format!(
                    "Multipart init HTTP {}",
                    resp.status()
                )));
            }
            let init_bytes = resp
                .bytes()
                .await
                .map_err(|e| AppError::Network(format!("Multipart init body: {e}")))?;
            let init_json: Value = serde_json::from_slice(&init_bytes)?;
            let upload_id = init_json
                .get("uploadId")
                .and_then(|v| v.as_str())
                .ok_or_else(|| AppError::Network("Missing uploadId".into()))?;

            let mut parts = Vec::new();
            let mut buf = vec![0u8; MULTIPART_PART_BYTES];
            let mut part_num = 1usize;
            loop {
                let mut filled = 0usize;
                while filled < MULTIPART_PART_BYTES {
                    let n = file.read(&mut buf[filled..])?;
                    if n == 0 {
                        break;
                    }
                    filled += n;
                }
                if filled == 0 {
                    break;
                }
                let chunk = &buf[..filled];
                let part_path = format!(
                    "/v1/vault/{}/multipart/{}/part/{}?uploadId={}",
                    s.sync_vault_id_hex, key, part_num, upload_id
                );
                let presp = self
                    .send_signed_with_retry(s, reqwest::Method::PUT, &part_path, chunk, &[])
                    .await?;
                crate::cf_analytics::record_transport_usage(1, 1, 1);
                if !presp.status().is_success() {
                    return Err(AppError::Network(format!(
                        "Multipart part HTTP {}",
                        presp.status()
                    )));
                }
                let pbytes = presp
                    .bytes()
                    .await
                    .map_err(|e| AppError::Network(format!("Multipart part body: {e}")))?;
                let pjson: Value = serde_json::from_slice(&pbytes)?;
                parts.push(json!({
                    "partNumber": part_num,
                    "etag": pjson.get("etag").and_then(|v| v.as_str()).unwrap_or("")
                }));
                part_num += 1;
            }

            let comp_body = serde_json::to_vec(&json!({
                "uploadId": upload_id,
                "parts": parts
            }))?;
            let comp_path = format!(
                "/v1/vault/{}/multipart/{}/complete",
                s.sync_vault_id_hex, key
            );
            let cresp = self
                .send_signed_with_retry(
                    s,
                    reqwest::Method::POST,
                    &comp_path,
                    &comp_body,
                    &[("Content-Type", "application/json")],
                )
                .await?;
            crate::cf_analytics::record_transport_usage(1, 2, 1);
            if !cresp.status().is_success() && cresp.status().as_u16() != 409 {
                return Err(AppError::Network(format!(
                    "Multipart complete HTTP {}",
                    cresp.status()
                )));
            }
            Ok(())
        })
    }

    fn get_range(
        &self,
        key: &str,
        range: Option<(u64, u64)>,
        signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<Option<Vec<u8>>> {
        let s = signer.ok_or_else(|| AppError::Crypto("Missing Worker PoP signer".into()))?;
        let pool = shared_http()?;
        pool.rt.block_on(async {
            let path = format!("/v1/vault/{}/obj/{}", s.sync_vault_id_hex, key);
            let range_val = range.map(|(start, end_incl)| format!("bytes={start}-{end_incl}"));
            let mut extra = Vec::new();
            if let Some(ref rv) = range_val {
                extra.push(("Range", rv.as_str()));
            }
            let resp = self
                .send_signed_with_retry(s, reqwest::Method::GET, &path, b"", &extra)
                .await?;
            crate::cf_analytics::record_transport_usage(0, if range.is_some() { 3 } else { 2 }, 1);
            if resp.status().as_u16() == 404 {
                return Ok(None);
            }
            if !resp.status().is_success() {
                return Err(AppError::Network(format!(
                    "GET {key} returned HTTP {}",
                    resp.status()
                )));
            }
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| AppError::Network(format!("GET {key} body read failed: {e}")))?;
            Ok(Some(bytes.to_vec()))
        })
    }

    fn get_head(&self, signer: Option<&WorkerAuthSigner>) -> AppResult<Option<(Vec<u8>, String)>> {
        let s = signer.ok_or_else(|| AppError::Crypto("Missing Worker PoP signer".into()))?;
        let pool = shared_http()?;
        pool.rt.block_on(async {
            let path = format!("/v1/vault/{}/head", s.sync_vault_id_hex);
            // Request uncompressed JSON so edge proxies (e.g. Cloudflare) preserve strong R2 ETags
            // instead of rewriting `"..."` into weak `W/"..."`.
            let resp = self
                .send_signed_with_retry(
                    s,
                    reqwest::Method::GET,
                    &path,
                    b"",
                    &[("Accept-Encoding", "identity")],
                )
                .await?;
            crate::cf_analytics::record_transport_usage(0, 1, 1);
            if resp.status().as_u16() == 404 {
                return Ok(None);
            }
            if !resp.status().is_success() {
                return Err(AppError::Network(format!(
                    "GET head returned HTTP {}",
                    resp.status()
                )));
            }
            let mut etag = extract_head_etag(resp.headers()).unwrap_or_default();
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| AppError::Network(format!("GET head body failed: {e}")))?;

            // Fallback if an intermediary stripped the HTTP ETag header completely: read the
            // unmodified R2 `etag` from `/bundle?sinceHash=<headCommitHash>` JSON body.
            if etag.is_empty()
                && let Ok(parsed) = serde_json::from_slice::<SignedHead>(&bytes)
                && !parsed.head_commit_hash_hex.is_empty()
            {
                let bpath = format!(
                    "/v1/vault/{}/bundle?sinceHash={}",
                    s.sync_vault_id_hex,
                    parsed.head_commit_hash_hex.to_ascii_lowercase()
                );
                if let Ok(bresp) = self
                    .send_signed_with_retry(
                        s,
                        reqwest::Method::GET,
                        &bpath,
                        b"",
                        &[("Accept-Encoding", "identity")],
                    )
                    .await
                    && bresp.status().is_success()
                    && let Ok(bbytes) = bresp.bytes().await
                    && let Ok(bval) = serde_json::from_slice::<Value>(&bbytes)
                    && let Some(raw_etag) = bval.get("etag").and_then(Value::as_str)
                {
                    etag = normalize_strong_etag(raw_etag);
                }
            }

            Ok(Some((bytes.to_vec(), etag)))
        })
    }

    fn cas_head(
        &self,
        expected_etag: Option<&str>,
        new_head: &[u8],
        signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<CasOutcome> {
        let s = signer.ok_or_else(|| AppError::Crypto("Missing Worker PoP signer".into()))?;
        let pool = shared_http()?;
        pool.rt.block_on(async {
            let path = format!("/v1/vault/{}/head", s.sync_vault_id_hex);
            let normalized_expected = expected_etag.map(normalize_strong_etag);
            let cond_hdr = if let Some(ref etag) = normalized_expected {
                ("If-Match", etag.as_str())
            } else {
                ("If-None-Match", "*")
            };
            let resp = self
                .send_signed_with_retry(
                    s,
                    reqwest::Method::PUT,
                    &path,
                    new_head,
                    &[
                        ("Content-Type", "application/json"),
                        ("Accept-Encoding", "identity"),
                        cond_hdr,
                    ],
                )
                .await?;
            crate::cf_analytics::record_transport_usage(1, 1, 1);
            if resp.status().as_u16() == 412 {
                let cur_etag = extract_head_etag(resp.headers());
                let cur_bytes = resp
                    .bytes()
                    .await
                    .ok()
                    .map(|b| b.to_vec())
                    .filter(|v| !v.is_empty());
                return Ok(CasOutcome::PreconditionFailed {
                    current_head: cur_bytes,
                    current_etag: cur_etag,
                });
            }
            if !resp.status().is_success() {
                let status = resp.status();
                let detail = resp.text().await.unwrap_or_default();
                return Err(AppError::Network(format!(
                    "CAS head returned HTTP {status} {detail}"
                )));
            }
            let header_etag = extract_head_etag(resp.headers());
            let body_bytes = resp.bytes().await.ok();
            let etag = header_etag
                .or_else(|| {
                    body_bytes
                        .as_deref()
                        .and_then(|b| serde_json::from_slice::<Value>(b).ok())
                        .and_then(|v| v.get("etag").and_then(Value::as_str).map(normalize_strong_etag))
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or_default();
            Ok(CasOutcome::Updated { etag })
        })
    }

    fn fetch_delta_bundle(
        &self,
        since_hash: &str,
        signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<Option<DeltaBundlePayload>> {
        let s = signer.ok_or_else(|| AppError::Crypto("Missing Worker PoP signer".into()))?;
        let pool = shared_http()?;
        pool.rt.block_on(async {
            let path = if since_hash.is_empty() {
                format!("/v1/vault/{}/bundle", s.sync_vault_id_hex)
            } else {
                format!(
                    "/v1/vault/{}/bundle?sinceHash={}",
                    s.sync_vault_id_hex,
                    since_hash.to_ascii_lowercase()
                )
            };
            let resp = match self
                .send_signed_with_retry(s, reqwest::Method::GET, &path, b"", &[])
                .await
            {
                Ok(r) => r,
                Err(_) => return Ok(None),
            };
            if resp.status().as_u16() == 404 {
                // Either vault not initialized yet OR older Worker without `/bundle` route -> fallback cleanly
                return Ok(None);
            }
            if !resp.status().is_success() {
                return Err(AppError::Network(format!(
                    "GET bundle returned HTTP {}",
                    resp.status()
                )));
            }
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| AppError::Network(format!("GET bundle body failed: {e}")))?;
            let val: Value = serde_json::from_slice(&bytes)?;
            let truncated = val.get("truncated").and_then(Value::as_bool).unwrap_or(false);
            if truncated {
                return Ok(None);
            }
            let up_to_date = val.get("upToDate").and_then(Value::as_bool).unwrap_or(false);
            let head_b64 = val
                .get("headB64")
                .and_then(Value::as_str)
                .ok_or_else(|| AppError::Integrity("Missing headB64 in bundle".into()))?;
            let head_bytes = B64URL
                .decode(head_b64)
                .map_err(|_| AppError::Integrity("Malformed headB64 in bundle".into()))?;
            let etag = normalize_strong_etag(
                val.get("etag").and_then(Value::as_str).unwrap_or(""),
            );

            let mut commits_raw = Vec::new();
            if let Some(arr) = val.get("commitsB64").and_then(Value::as_array) {
                commits_raw.reserve(arr.len());
                for item in arr {
                    let b64 = item
                        .as_str()
                        .ok_or_else(|| AppError::Integrity("Invalid commit entry in bundle".into()))?;
                    commits_raw.push(
                        B64URL
                            .decode(b64)
                            .map_err(|_| AppError::Integrity("Malformed commit base64 in bundle".into()))?,
                    );
                }
            }
            let mut packs_raw = HashMap::new();
            if let Some(obj) = val.get("packsB64").and_then(Value::as_object) {
                for (pid, pv) in obj {
                    if let Some(b64) = pv.as_str()
                        && let Ok(decoded) = B64URL.decode(b64)
                    {
                        packs_raw.insert(pid.clone(), decoded);
                    }
                }
            }

            crate::cf_analytics::record_transport_usage(
                0,
                1 + (commits_raw.len() as u64) + (packs_raw.len() as u64),
                1,
            );
            Ok(Some(DeltaBundlePayload {
                up_to_date,
                truncated: false,
                head_bytes,
                etag,
                commits_raw,
                packs_raw,
            }))
        })
    }

    fn register_pairing_invite_slot(
        &self,
        invite_id: &str,
        expires_at_epoch: i64,
        signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<bool> {
        let s = signer.ok_or_else(|| AppError::Crypto("Missing Worker PoP signer".into()))?;
        let pool = shared_http()?;
        pool.rt.block_on(async {
            let path = format!(
                "/v1/vault/{}/pairing/invite/{}",
                s.sync_vault_id_hex, invite_id
            );
            let body = serde_json::to_vec(&json!({ "expiresAtEpoch": expires_at_epoch }))?;
            let resp = self
                .send_signed_with_retry(
                    s,
                    reqwest::Method::PUT,
                    &path,
                    &body,
                    &[("Content-Type", "application/json")],
                )
                .await?;
            crate::cf_analytics::record_transport_usage(1, 1, 1);
            Ok(resp.status().is_success())
        })
    }

    fn submit_pairing_join_request(
        &self,
        invite_id: &str,
        request: &PairingJoinRequest,
        signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<bool> {
        let s = signer.ok_or_else(|| AppError::Crypto("Missing Worker PoP signer".into()))?;
        let pool = shared_http()?;
        pool.rt.block_on(async {
            let path = format!(
                "/v1/vault/{}/pairing/join/{}",
                s.sync_vault_id_hex, invite_id
            );
            let body = serde_json::to_vec(request)?;
            let resp = self
                .send_signed_with_retry(
                    s,
                    reqwest::Method::PUT,
                    &path,
                    &body,
                    &[("Content-Type", "application/json")],
                )
                .await?;
            crate::cf_analytics::record_transport_usage(1, 2, 1);
            let status = resp.status();
            if status.is_success() || status.as_u16() == 409 {
                Ok(true)
            } else {
                let code = status.as_u16();
                let detail = resp.text().await.unwrap_or_default();
                if code == 404 || code == 410 {
                    Err(AppError::Validation(
                        "招待QRコードが無効または有効期限切れです。Windows側でQRコードを再発行してください。".into(),
                    ))
                } else if code == 401 {
                    Err(AppError::Network(format!(
                        "認証エラー (HTTP 401): 端末の時刻設定を確認してください ({detail})"
                    )))
                } else {
                    Err(AppError::Network(format!(
                        "参加リクエスト送信が HTTP {code} で拒否されました ({detail})"
                    )))
                }
            }
        })
    }

    fn poll_pairing_join_request(
        &self,
        invite_id: &str,
        signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<Option<PairingJoinRequest>> {
        let s = signer.ok_or_else(|| AppError::Crypto("Missing Worker PoP signer".into()))?;
        let pool = shared_http()?;
        pool.rt.block_on(async {
            let path = format!(
                "/v1/vault/{}/pairing/join/{}",
                s.sync_vault_id_hex, invite_id
            );
            let resp = self
                .send_signed_with_retry(s, reqwest::Method::GET, &path, b"", &[])
                .await?;
            crate::cf_analytics::record_transport_usage(0, 2, 1);
            if resp.status().as_u16() == 404 {
                return Ok(None);
            }
            if !resp.status().is_success() {
                return Err(AppError::Network(format!(
                    "GET pairing join returned HTTP {}",
                    resp.status()
                )));
            }
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| AppError::Network(format!("GET pairing join body failed: {e}")))?;
            Ok(Some(serde_json::from_slice(&bytes)?))
        })
    }
}

// ---------- Wire Protocol Models (Signed Commits, Epoch Manifests, Packs, Receipts) ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberPublicRecord {
    pub device_id: String,
    pub display_name: String,
    pub platform: String,
    pub writer_ord: u32,
    pub sign_pubkey_b64: String,
    pub admin_pubkey_b64: String,
    pub kem_pubkey_b64: String,
    pub status: String, // "active" | "revoked"
    pub added_at_seq: u64,
    pub revoked_at_seq: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyEpochManifest {
    pub key_epoch: u64,
    pub bundles: Vec<SealedEpochKeyBundle>,
    /// Sealed initial Vault Subkeys (`logical_vault_id`, `normal_att_root` under Normal epoch 1;
    /// `conf_dek`, `conf_att_root` under Confidential epoch 1) so newly paired or Shamir-recovered
    /// devices adopt exact attachment domain keys without exposing anything outside E2EE!
    pub sealed_normal_subkeys_b64: Option<String>,
    pub sealed_conf_subkeys_b64: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackEnvelopeRef {
    pub pack_id: String,
    pub protection: u8,
    pub key_epoch: u64,
    pub op_count: usize,
    pub merkle_root_hex: String,
    pub byte_len: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_op_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_op_seq: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSyncReceipt {
    pub device_id: String,
    pub normal_applied_seq: u64,
    pub conf_applied_seq: u64,
    pub head_hash_hex: String,
    pub updated_at: String,
    pub signature_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitRecord {
    pub sync_vault_id_hex: String,
    pub seq: u64,
    pub prev_commit_hash_hex: String,
    pub writer_id: String,
    pub commit_kind: String, // "genesis" | "data" | "member_add" | "member_revoke" | "recovery"
    pub key_epoch: u64,
    pub recovery_epoch: u64,
    pub members: Option<Vec<MemberPublicRecord>>,
    pub epoch_manifests: Vec<KeyEpochManifest>,
    pub packs: Vec<PackEnvelopeRef>,
    pub receipt: Option<DeviceSyncReceipt>,
    pub created_at: String,
    pub signature_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignedHead {
    pub sync_vault_id_hex: String,
    pub root_trust_pubkey_b64: String,
    pub head_seq: u64,
    pub head_commit_hash_hex: String,
    pub key_epoch: u64,
    pub recovery_epoch: u64,
    pub min_checkpoint_seq: u64,
    pub active_members: Vec<MemberPublicRecord>,
    pub updated_at: String,
    pub signer_device_id: String,
    pub signature_b64: String,
}

impl SignedHead {
    fn matches_verified_parent(&self, (seq, hash): &(u64, String)) -> bool {
        self.head_seq == *seq && self.head_commit_hash_hex == *hash
    }
}

// ---------- Pairing & Recovery Models ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingInviteToken {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite_id: Option<String>,
    pub sync_vault_id_hex: String,
    pub root_trust_pubkey_b64: String,
    pub worker_endpoint: String,
    pub pairing_psk_b64: String,
    pub expires_at_epoch: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingInviteBundle {
    pub invite: PairingInviteToken,
    pub compact_code: String,
    pub relay_registered: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingJoinRequest {
    pub sync_vault_id_hex: String,
    pub device_id: String,
    pub display_name: String,
    pub platform: String,
    pub sign_pubkey_b64: String,
    pub admin_pubkey_b64: String,
    pub kem_pubkey_b64: String,
    pub psk_mac_hex: String,
    pub signature_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingJoinPrepared {
    pub request: PairingJoinRequest,
    pub sas_code: String,
    pub relay_submitted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_error: Option<String>,
    pub worker_endpoint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingJoinCandidate {
    pub request: PairingJoinRequest,
    pub sas_code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatusSummary {
    pub initialized: bool,
    pub sync_vault_id_hex: Option<String>,
    pub local_device_id: String,
    pub current_key_epoch: u64,
    pub recovery_epoch: u64,
    pub last_verified_head_seq: u64,
    pub pending_outbox_ops: i64,
    pub pending_confidential_inbox_packs: i64,
    pub remote_only_blob_count: i64,
    pub quarantined_reason: Option<String>,
    pub worker_endpoint: String,
    pub members: Vec<MemberPublicRecord>,
    #[serde(default)]
    pub has_pending_invite: bool,
    #[serde(default)]
    pub has_pending_join: bool,
    #[serde(default)]
    pub pending_join_sas: Option<String>,
    #[serde(default)]
    pub quota_paused_reason: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncCycleReport {
    pub pulled_commits: usize,
    pub applied_normal_ops: usize,
    pub applied_confidential_ops: usize,
    pub deferred_confidential_packs: usize,
    pub pushed_commit_seq: Option<u64>,
    pub rescued_objects: usize,
    pub conflict_backups_created: usize,
    pub head_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_paused_reason: Option<String>,
}

impl SyncCycleReport {
    fn include_pull(&mut self, pulled: Self) {
        self.pulled_commits += pulled.pulled_commits;
        self.applied_normal_ops += pulled.applied_normal_ops;
        self.applied_confidential_ops += pulled.applied_confidential_ops;
        self.deferred_confidential_packs += pulled.deferred_confidential_packs;
        self.rescued_objects += pulled.rescued_objects;
        self.conflict_backups_created += pulled.conflict_backups_created;
        self.head_seq = self.head_seq.max(pulled.head_seq);
        if self.quota_paused_reason.is_none() {
            self.quota_paused_reason = pulled.quota_paused_reason;
        }
    }
}

// ---------- Granular E2EE Sync Operations (Inside PADME-Padded Packs) ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SyncOp {
    UpsertSpace {
        id: String,
        name: String,
        icon: String,
        color: String,
        description: String,
        hlc: String,
        created_at: String,
        updated_at: String,
    },
    DeleteSpace {
        space_id: String,
        deleted_hlc: String,
    },
    UpsertObjectType {
        id: String,
        space_id: String,
        slug: String,
        name: String,
        plural_name: String,
        description: String,
        icon: String,
        color: String,
        layout: String,
        is_builtin: bool,
        sort_order: i64,
        properties_schema: Vec<PropertyDefinition>,
        schema_hlcs_json: String,
        ui_config_json: String,
        default_template_id: Option<String>,
        hlc: String,
        created_at: String,
        updated_at: String,
    },
    DeleteObjectType {
        type_id: String,
        deleted_hlc: String,
    },
    UpsertTag {
        id: String,
        space_id: String,
        name: String,
        color: String,
        description: String,
        pinned: bool,
        hlc: String,
        created_at: String,
    },
    DeleteTag {
        tag_id: String,
        deleted_hlc: String,
    },
    UpsertCollection {
        id: String,
        space_id: String,
        type_id: Option<String>,
        name: String,
        description: String,
        icon: String,
        color: String,
        hlc: String,
        created_at: String,
        updated_at: String,
    },
    DeleteCollection {
        collection_id: String,
        deleted_hlc: String,
    },
    UpsertSavedQuery {
        id: String,
        space_id: String,
        name: String,
        description: String,
        icon: String,
        view_mode: String,
        filter_json: String,
        hlc: String,
        created_at: String,
        updated_at: String,
    },
    DeleteSavedQuery {
        query_id: String,
        deleted_hlc: String,
    },
    UpsertTemplate {
        id: String,
        space_id: String,
        type_id: String,
        name: String,
        description: String,
        icon: String,
        default_title: String,
        subtitle: String,
        cover_color: Option<String>,
        cover_media_id: Option<String>,
        wide_mode: bool,
        properties_json: String,
        tag_ids_json: String,
        collection_ids_json: String,
        blocks_json: String,
        sort_order: i64,
        hlc: String,
        created_at: String,
        updated_at: String,
    },
    DeleteTemplate {
        template_id: String,
        deleted_hlc: String,
    },
    UpsertBlob {
        blob_id: String,
        space_id: String,
        protection: u8,
        byte_len: u64,
        disk_len: u64,
        suite_id: u8,
        raw_blob_dek_b64: String,
        content_hmac_b64: String,
        hlc: String,
        created_at: String,
    },
    UpsertFileAsset {
        id: String,
        space_id: String,
        protection: u8,
        blob_id: String,
        plain_display_name: String,
        original_ext: String,
        mime_hint: String,
        preview_kind: String,
        origin_zone: u8,
        hlc: String,
        created_at: String,
        updated_at: String,
    },
    UpsertObject {
        id: String,
        space_id: String,
        type_id: String,
        plain_title: String,
        plain_subtitle: String,
        icon: Option<String>,
        cover_color: Option<String>,
        cover_media_id: Option<String>,
        wide_mode: bool,
        daily_date: Option<String>,
        canonical_url: Option<String>,
        plain_properties_json: String,
        prop_hlcs_json: String,
        pinned: bool,
        is_confidential: bool,
        declassify_epoch: i64,
        deleted_at: Option<String>,
        tag_ids: Vec<String>,
        collection_ids: Vec<String>,
        hlc: String,
        created_day: String,
        created_at: String,
        updated_at: String,
    },
    UpsertBlock {
        id: String,
        object_id: String,
        space_id: String,
        parent_block_id: Option<String>,
        sort_key: String,
        block_type: String,
        plain_content: String,
        plain_props_json: String,
        placement_hlc: String,
        content_hlc: String,
        is_confidential: bool,
        created_at: String,
        updated_at: String,
    },
    DeleteBlock {
        block_id: String,
        object_id: String,
        deleted_hlc: String,
    },
    /// Emitted in the `Normal (protection = 0)` channel when an object is promoted to Confidential,
    /// scrubbing stale plaintext & FTS5 entries on peers even if their `ConfidentialSession` is locked!
    MaskAsConfidential {
        object_id: String,
        space_id: String,
        promote_hlc: String,
        declassify_epoch: i64,
    },
    /// Physical purge carrying `observed_frontier_hlc` for Causal-Frontier Purge + Editing-Peer Rescue.
    PurgeObject {
        object_id: String,
        space_id: Option<String>,
        observed_frontier_hlc: String,
        deleted_hlc: String,
    },
    /// Self-contained resurrection emitted automatically when a peer detects unseen offline edits
    /// newer than an incoming `PurgeObject.observed_frontier_hlc`!
    RescueRestoreObject {
        object_op: Box<SyncOp>,
        block_ops: Vec<SyncOp>,
        rescued_hlc: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommittedOp {
    pub writer_id: String,
    pub op_seq: u64,
    pub edit_id: String,
    pub op_hlc: String,
    pub observed_hlc: String,
    pub op_secret_nonce_b64: String,
    pub op: SyncOp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PackPlaintext {
    pub sync_vault_id_hex: String,
    pub commit_seq: u64,
    pub writer_id: String,
    pub protection: u8,
    pub key_epoch: u64,
    pub ops: Vec<CommittedOp>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SealedNormalSubkeys {
    logical_vault_id_hex: String,
    normal_att_root_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SealedConfSubkeys {
    conf_dek_b64: String,
    conf_att_root_b64: String,
}

// ---------- Canonical Hashing & Signing Helpers ----------

fn commit_unsigned_digest(commit: &CommitRecord) -> AppResult<[u8; 32]> {
    let mut unsigned = commit.clone();
    unsigned.signature_b64.clear();
    let bytes = serde_json::to_vec(&unsigned)?;
    let mut h = blake3::Hasher::new();
    h.update(b"gapacities.v3.commit_hash:");
    h.update(&bytes);
    Ok(*h.finalize().as_bytes())
}

fn sign_commit_record(commit: &mut CommitRecord, kp: &P256KeyPair) -> AppResult<[u8; 32]> {
    let hash = commit_unsigned_digest(commit)?;
    let mut msg = Vec::with_capacity(64);
    msg.extend_from_slice(b"gapacities.v3.commit_sig:");
    msg.extend_from_slice(&hash);
    let sig = kp.sign(&msg)?;
    commit.signature_b64 = B64URL.encode(sig);
    Ok(hash)
}

fn verify_commit_record_sig(commit: &CommitRecord, pubkey_sec1: &[u8]) -> AppResult<[u8; 32]> {
    let hash = commit_unsigned_digest(commit)?;
    let mut msg = Vec::with_capacity(64);
    msg.extend_from_slice(b"gapacities.v3.commit_sig:");
    msg.extend_from_slice(&hash);
    let sig = B64URL
        .decode(&commit.signature_b64)
        .map_err(|_| AppError::Integrity("Malformed commit signature base64".into()))?;
    verify_p256_signature_strict(pubkey_sec1, &msg, &sig)?;
    Ok(hash)
}

fn head_unsigned_bytes(head: &SignedHead) -> AppResult<Vec<u8>> {
    let mut unsigned = head.clone();
    unsigned.signature_b64.clear();
    let mut out = b"gapacities.v3.head_sig:".to_vec();
    out.extend_from_slice(&serde_json::to_vec(&unsigned)?);
    Ok(out)
}

fn sign_head_record(head: &mut SignedHead, kp: &P256KeyPair) -> AppResult<()> {
    let msg = head_unsigned_bytes(head)?;
    let sig = kp.sign(&msg)?;
    head.signature_b64 = B64URL.encode(sig);
    Ok(())
}

pub fn verify_signed_head(head: &SignedHead, pubkey_sec1: &[u8]) -> AppResult<()> {
    let root_pk = B64URL
        .decode(&head.root_trust_pubkey_b64)
        .map_err(|_| AppError::Integrity("Malformed root trust pubkey".into()))?;
    let expected_vid = security::bytes_to_hex(&derive_self_certifying_vault_id(&root_pk));
    if !expected_vid.eq_ignore_ascii_case(&head.sync_vault_id_hex) {
        return Err(AppError::Integrity(
            "Self-certifying sync_vault_id does not match root_trust_pubkey".into(),
        ));
    }
    let msg = head_unsigned_bytes(head)?;
    let sig = B64URL
        .decode(&head.signature_b64)
        .map_err(|_| AppError::Integrity("Malformed SignedHead signature".into()))?;
    verify_p256_signature_strict(pubkey_sec1, &msg, &sig)
}

fn sign_receipt(receipt: &mut DeviceSyncReceipt, sync_vault_id_hex: &str, kp: &P256KeyPair) -> AppResult<()> {
    let msg = format!(
        "gapacities.v3.receipt:{}:{}:{}:{}:{}",
        sync_vault_id_hex,
        receipt.device_id,
        receipt.normal_applied_seq,
        receipt.conf_applied_seq,
        receipt.head_hash_hex
    );
    let sig = kp.sign(msg.as_bytes())?;
    receipt.signature_b64 = B64URL.encode(sig);
    Ok(())
}

fn verify_receipt(
    receipt: &DeviceSyncReceipt,
    sync_vault_id_hex: &str,
    pubkey_sec1: &[u8],
) -> AppResult<()> {
    let msg = format!(
        "gapacities.v3.receipt:{}:{}:{}:{}:{}",
        sync_vault_id_hex,
        receipt.device_id,
        receipt.normal_applied_seq,
        receipt.conf_applied_seq,
        receipt.head_hash_hex
    );
    let sig = B64URL
        .decode(&receipt.signature_b64)
        .map_err(|_| AppError::Integrity("Malformed receipt signature".into()))?;
    verify_p256_signature_strict(pubkey_sec1, msg.as_bytes(), &sig)
}

fn pack_aead_key_and_aad(
    epoch_kek: &LockedKey,
    sync_vault_id_hex: &str,
    commit_seq: u64,
    key_epoch: u64,
    protection: u8,
    writer_id: &str,
    pack_id: &str,
    merkle_root_hex: &str,
) -> (Zeroizing<[u8; 32]>, Vec<u8>) {
    let mut kdf = blake3::Hasher::new_derive_key("gapacities.v3.pack_aead_key");
    kdf.update(epoch_kek.as_bytes());
    kdf.update(pack_id.as_bytes());
    kdf.update(&key_epoch.to_be_bytes());
    kdf.update(&[protection]);
    let subkey = Zeroizing::new(*kdf.finalize().as_bytes());

    let aad = format!(
        "gapacities.v3.pack_aad:{sync_vault_id_hex}:{commit_seq}:{key_epoch}:{protection}:{writer_id}:{pack_id}:{merkle_root_hex}"
    )
    .into_bytes();
    (subkey, aad)
}

fn encrypt_pack_padme(
    epoch_kek: &LockedKey,
    pack: &PackPlaintext,
    pack_id: &str,
) -> AppResult<(Vec<u8>, String)> {
    let mut commitments = Vec::with_capacity(pack.ops.len());
    for cop in &pack.ops {
        let nonce_vec = B64URL
            .decode(&cop.op_secret_nonce_b64)
            .map_err(|_| AppError::Crypto("Invalid op_secret_nonce".into()))?;
        let mut nonce = [0u8; 32];
        nonce.copy_from_slice(&nonce_vec);
        let op_bytes = serde_json::to_vec(&cop.op)?;
        commitments.push(compute_op_commitment(&nonce, &op_bytes));
    }
    let merkle_root_hex = security::bytes_to_hex(&compute_merkle_root(&commitments));
    let (subkey, aad) = pack_aead_key_and_aad(
        epoch_kek,
        &pack.sync_vault_id_hex,
        pack.commit_seq,
        pack.key_epoch,
        pack.protection,
        &pack.writer_id,
        pack_id,
        &merkle_root_hex,
    );

    let json_bytes = Zeroizing::new(serde_json::to_vec(pack)?);
    let mut padded = padme_pad(&json_bytes)?;
    let cipher = XChaCha20Poly1305::new_from_slice(&*subkey)
        .map_err(|_| AppError::Crypto("Invalid pack AEAD subkey".into()))?;
    let mut nonce = [0u8; 24];
    OsRng.fill_bytes(&mut nonce);
    let tag = cipher
        .encrypt_in_place_detached(XNonce::from_slice(&nonce), &aad, &mut padded)
        .map_err(|_| AppError::Crypto("Pack AEAD encryption failed".into()))?;

    let mut out = Vec::with_capacity(24 + padded.len() + 16);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&padded);
    out.extend_from_slice(&tag);
    Ok((out, merkle_root_hex))
}

#[allow(clippy::too_many_arguments)]
fn decrypt_and_verify_pack_padme(
    epoch_kek: &LockedKey,
    sync_vault_id_hex: &str,
    commit_seq: u64,
    key_epoch: u64,
    protection: u8,
    writer_id: &str,
    pack_id: &str,
    expected_merkle_root_hex: &str,
    ciphertext: &[u8],
) -> AppResult<PackPlaintext> {
    if ciphertext.len() < 24 + 4096 + 16 {
        return Err(AppError::Integrity(
            "Pack ciphertext is shorter than PADME 4 KiB minimum frame".into(),
        ));
    }
    let (subkey, aad) = pack_aead_key_and_aad(
        epoch_kek,
        sync_vault_id_hex,
        commit_seq,
        key_epoch,
        protection,
        writer_id,
        pack_id,
        expected_merkle_root_hex,
    );
    let cipher = XChaCha20Poly1305::new_from_slice(&*subkey)
        .map_err(|_| AppError::Crypto("Invalid pack AEAD subkey".into()))?;
    let mut nonce = [0u8; 24];
    nonce.copy_from_slice(&ciphertext[..24]);
    let ct_end = ciphertext.len() - 16;
    let mut tag = [0u8; 16];
    tag.copy_from_slice(&ciphertext[ct_end..]);
    let mut buf = Zeroizing::new(ciphertext[24..ct_end].to_vec());
    cipher
        .decrypt_in_place_detached(
            XNonce::from_slice(&nonce),
            &aad,
            &mut buf,
            ChaChaTag::from_slice(&tag),
        )
        .map_err(|_| AppError::Integrity("Pack XChaCha20-Poly1305 authentication failed".into()))?;

    let unpadded = padme_unpad(&buf)?;
    let pack: PackPlaintext = serde_json::from_slice(&unpadded)
        .map_err(|e| AppError::Integrity(format!("Corrupted pack JSON: {e}")))?;
    if pack.sync_vault_id_hex != sync_vault_id_hex
        || pack.commit_seq != commit_seq
        || pack.protection != protection
        || pack.key_epoch != key_epoch
        || pack.writer_id != writer_id
    {
        return Err(AppError::Integrity("Pack inner header mismatch".into()));
    }

    let mut commitments = Vec::with_capacity(pack.ops.len());
    for cop in &pack.ops {
        let nonce_vec = B64URL
            .decode(&cop.op_secret_nonce_b64)
            .map_err(|_| AppError::Integrity("Malformed op_secret_nonce".into()))?;
        if nonce_vec.len() != 32 {
            return Err(AppError::Integrity("Invalid op_secret_nonce length".into()));
        }
        let mut op_nonce = [0u8; 32];
        op_nonce.copy_from_slice(&nonce_vec);
        let op_bytes = serde_json::to_vec(&cop.op)?;
        commitments.push(compute_op_commitment(&op_nonce, &op_bytes));
    }
    let actual_root = security::bytes_to_hex(&compute_merkle_root(&commitments));
    if !actual_root.eq_ignore_ascii_case(expected_merkle_root_hex) {
        return Err(AppError::Integrity(
            "Pack Merkle op-commitment root mismatch".into(),
        ));
    }
    Ok(pack)
}

fn commit_r2_key(commit_hash_hex: &str) -> String {
    format!("commits/{commit_hash_hex}")
}

fn pack_r2_key(pack_id: &str) -> String {
    format!("packs/{pack_id}")
}

fn blob_r2_key(blob_id: &str) -> String {
    format!("blobs/{blob_id}")
}

// ---------- Local Secret Wrapping Helpers (Under Device VMK) ----------

fn wrap_local_secret(vmk: &LockedKey, label: &str, key: &LockedKey) -> AppResult<String> {
    security::encrypt_bytes_to_token(vmk.as_bytes(), key.as_bytes(), label.as_bytes())
}

fn unwrap_local_secret(vmk: &LockedKey, label: &str, wrapped: &str) -> AppResult<LockedKey> {
    let raw = security::decrypt_token_to_bytes(vmk.as_bytes(), wrapped, label.as_bytes())?;
    LockedKey::from_slice(&raw)
}

fn store_local_epoch_kek(
    conn: &Connection,
    vmk: &LockedKey,
    sync_vault_id_hex: &str,
    key_epoch: u64,
    protection: u8,
    kek: &LockedKey,
) -> AppResult<()> {
    let aad = format!("gapacities.v3.local_epoch_kek:{sync_vault_id_hex}:{key_epoch}:{protection}");
    let wrapped = wrap_local_secret(vmk, &aad, kek)?;
    conn.execute(
        "INSERT OR REPLACE INTO sync_epoch_keys (key_epoch, protection, wrapped_kek_local, created_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![key_epoch as i64, i64::from(protection), wrapped, now_iso()],
    )?;
    Ok(())
}

fn load_local_epoch_kek(
    conn: &Connection,
    vmk: &LockedKey,
    sync_vault_id_hex: &str,
    key_epoch: u64,
    protection: u8,
) -> AppResult<LockedKey> {
    let wrapped: String = conn
        .prepare_cached(
            "SELECT wrapped_kek_local FROM sync_epoch_keys WHERE key_epoch = ?1 AND protection = ?2",
        )?
        .query_row(params![key_epoch as i64, i64::from(protection)], |r| r.get(0))
        .map_err(|_| {
            AppError::Crypto(format!(
                "Missing epoch key for epoch={key_epoch} protection={protection}"
            ))
        })?;
    let aad = format!("gapacities.v3.local_epoch_kek:{sync_vault_id_hex}:{key_epoch}:{protection}");
    unwrap_local_secret(vmk, &aad, &wrapped)
}

fn seal_json_with_epoch_kek<T: Serialize>(
    epoch_kek: &LockedKey,
    aad: &[u8],
    val: &T,
) -> AppResult<String> {
    let plain = Zeroizing::new(serde_json::to_vec(val)?);
    security::encrypt_bytes_to_token(epoch_kek.as_bytes(), &plain, aad)
}

fn open_json_with_epoch_kek<T: for<'de> Deserialize<'de>>(
    epoch_kek: &LockedKey,
    aad: &[u8],
    token: &str,
) -> AppResult<T> {
    let raw = security::decrypt_token_to_bytes(epoch_kek.as_bytes(), token, aad)?;
    serde_json::from_slice(&raw)
        .map_err(|e| AppError::Integrity(format!("Corrupted sealed subkeys JSON: {e}")))
}

struct LocalDeviceKeys {
    sync_vault_id: [u8; 32],
    sync_vault_id_hex: String,
    root_trust_pubkey_b64: String,
    device_id: String,
    sign_kp: P256KeyPair,
    admin_kp: P256KeyPair,
    kem_kp: XWingKeyPair,
}

fn load_local_device_keys(conn: &Connection, vmk: &LockedKey) -> AppResult<LocalDeviceKeys> {
    let (vid_hex, root_b64, dev_id, w_sign, w_admin, w_kem): (
        String,
        String,
        String,
        String,
        String,
        String,
    ) = conn
        .prepare_cached(
            "SELECT sync_vault_id_hex, root_trust_pubkey_b64, local_device_id,
                    wrapped_device_sign_sk, wrapped_device_admin_sk, wrapped_device_kem_seed
             FROM sync_vault_state WHERE id = 1",
        )?
        .query_row([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .map_err(|_| AppError::Validation("同期がまだ初期化されていません。".into()))?;

    let root_bytes = B64URL
        .decode(&root_b64)
        .map_err(|_| AppError::Integrity("Corrupted root_trust_pubkey_b64".into()))?;
    let sync_vault_id = derive_self_certifying_vault_id(&root_bytes);
    if security::bytes_to_hex(&sync_vault_id) != vid_hex {
        return Err(AppError::Integrity("Self-certifying sync_vault_id mismatch".into()));
    }
    let sign_sk = unwrap_local_secret(
        vmk,
        &format!("gapacities.v3.dev_sign:{vid_hex}:{dev_id}"),
        &w_sign,
    )?;
    let admin_sk = unwrap_local_secret(
        vmk,
        &format!("gapacities.v3.dev_admin:{vid_hex}:{dev_id}"),
        &w_admin,
    )?;
    let kem_seed = unwrap_local_secret(
        vmk,
        &format!("gapacities.v3.dev_kem:{vid_hex}:{dev_id}"),
        &w_kem,
    )?;

    Ok(LocalDeviceKeys {
        sync_vault_id,
        sync_vault_id_hex: vid_hex,
        root_trust_pubkey_b64: root_b64,
        device_id: dev_id,
        sign_kp: P256KeyPair::from_secret_bytes(sign_sk)?,
        admin_kp: P256KeyPair::from_secret_bytes(admin_sk)?,
        kem_kp: XWingKeyPair::from_seed(kem_seed),
    })
}

fn derive_owner_recovery_keys(recovery_seed: &LockedKey) -> (P256KeyPair, XWingKeyPair, [u8; 32]) {
    let admin_kp = P256KeyPair::from_deterministic_seed(
        "gapacities.v3.owner_recovery_p256",
        recovery_seed.as_bytes(),
    );
    let kem_seed = LockedKey::new(blake3::derive_key(
        "gapacities.v3.owner_recovery_xwing",
        recovery_seed.as_bytes(),
    ));
    let kem_kp = XWingKeyPair::from_seed(kem_seed);
    let sync_vault_id = derive_self_certifying_vault_id(&admin_kp.public_key_sec1);
    (admin_kp, kem_kp, sync_vault_id)
}

// ---------- Genesis, Pairing, Revocation & 2-of-3 Shamir Recovery ----------

/// Initialize R2 E2EE Sync Genesis on an existing vault, returning the 2-of-3 Shamir Recovery Kit shares
/// and publishing `Commit(seq=1)` + `SignedHead(seq=1)` to `transport`.
pub fn init_vault_sync_genesis(
    rt: &mut VaultRuntime,
    transport: &dyn SyncTransport,
    display_name: &str,
    platform: &str,
    worker_endpoint: &str,
) -> AppResult<[Zeroizing<String>; 3]> {
    rt.crypto.require_unlocked()?;
    require_no_join_replay(&rt.db()?.conn)?;
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let subkeys = rt.current_subkeys()?;
    let device_id = rt.envelope.device_id.clone();

    let recovery_seed = LockedKey::random();
    let (recovery_admin_kp, recovery_kem_kp, sync_vault_id) =
        derive_owner_recovery_keys(&recovery_seed);
    let sync_vault_id_hex = security::bytes_to_hex(&sync_vault_id);
    let shares = split_recovery_seed_2_of_3(&recovery_seed, &sync_vault_id, 1);

    let sign_kp = P256KeyPair::random();
    let admin_kp = P256KeyPair::random();
    let kem_kp = XWingKeyPair::random();

    let normal_kek_1 = LockedKey::random();
    let conf_kek_1 = LockedKey::random();

    let bundles = vec![
        seal_epoch_kek_xwing(
            &sync_vault_id,
            &device_id,
            &kem_kp.public_key,
            1,
            0,
            None,
            &normal_kek_1,
        )?,
        seal_epoch_kek_xwing(
            &sync_vault_id,
            &device_id,
            &kem_kp.public_key,
            1,
            1,
            None,
            &conf_kek_1,
        )?,
        seal_epoch_kek_xwing(
            &sync_vault_id,
            OWNER_RECOVERY_RECIPIENT_ID,
            &recovery_kem_kp.public_key,
            1,
            0,
            None,
            &normal_kek_1,
        )?,
        seal_epoch_kek_xwing(
            &sync_vault_id,
            OWNER_RECOVERY_RECIPIENT_ID,
            &recovery_kem_kp.public_key,
            1,
            1,
            None,
            &conf_kek_1,
        )?,
    ];

    let sealed_norm_sub = seal_json_with_epoch_kek(
        &normal_kek_1,
        format!("gapacities.v3.norm_subkeys:{sync_vault_id_hex}").as_bytes(),
        &SealedNormalSubkeys {
            logical_vault_id_hex: security::bytes_to_hex(&subkeys.logical_vault_id),
            normal_att_root_b64: B64URL.encode(subkeys.normal_att_root.as_bytes()),
        },
    )?;
    let sealed_conf_sub = seal_json_with_epoch_kek(
        &conf_kek_1,
        format!("gapacities.v3.conf_subkeys:{sync_vault_id_hex}").as_bytes(),
        &SealedConfSubkeys {
            conf_dek_b64: B64URL.encode(subkeys.conf_dek.as_bytes()),
            conf_att_root_b64: B64URL.encode(subkeys.conf_att_root.as_bytes()),
        },
    )?;

    let member = MemberPublicRecord {
        device_id: device_id.clone(),
        display_name: display_name.trim().to_string(),
        platform: platform.trim().to_string(),
        writer_ord: 1,
        sign_pubkey_b64: sign_kp.public_key_b64(),
        admin_pubkey_b64: admin_kp.public_key_b64(),
        kem_pubkey_b64: kem_kp.public_key_b64(),
        status: "active".into(),
        added_at_seq: 1,
        revoked_at_seq: None,
    };

    let now = now_iso();
    let mut genesis_commit = CommitRecord {
        sync_vault_id_hex: sync_vault_id_hex.clone(),
        seq: 1,
        prev_commit_hash_hex: "0".repeat(64),
        writer_id: device_id.clone(),
        commit_kind: "genesis".into(),
        key_epoch: 1,
        recovery_epoch: 1,
        members: Some(vec![member.clone()]),
        epoch_manifests: vec![KeyEpochManifest {
            key_epoch: 1,
            bundles,
            sealed_normal_subkeys_b64: Some(sealed_norm_sub),
            sealed_conf_subkeys_b64: Some(sealed_conf_sub),
        }],
        packs: Vec::new(),
        receipt: None,
        created_at: now.clone(),
        signature_b64: String::new(),
    };
    let commit_hash = sign_commit_record(&mut genesis_commit, &recovery_admin_kp)?;
    let commit_hash_hex = security::bytes_to_hex(&commit_hash);

    let mut head = SignedHead {
        sync_vault_id_hex: sync_vault_id_hex.clone(),
        root_trust_pubkey_b64: recovery_admin_kp.public_key_b64(),
        head_seq: 1,
        head_commit_hash_hex: commit_hash_hex.clone(),
        key_epoch: 1,
        recovery_epoch: 1,
        min_checkpoint_seq: 1,
        active_members: vec![member.clone()],
        updated_at: now.clone(),
        signer_device_id: device_id.clone(),
        signature_b64: String::new(),
    };
    sign_head_record(&mut head, &admin_kp)?;

    let signer = WorkerAuthSigner {
        sync_vault_id_hex: sync_vault_id_hex.clone(),
        device_id: device_id.clone(),
        sign_kp: sign_kp.clone(),
    };
    transport.put_immutable(
        &commit_r2_key(&commit_hash_hex),
        &serde_json::to_vec(&genesis_commit)?,
        Some(&signer),
    )?;
    match transport.cas_head(None, &serde_json::to_vec(&head)?, Some(&signer))? {
        CasOutcome::Updated { .. } => {}
        CasOutcome::PreconditionFailed { .. } => {
            return Err(AppError::Conflict(
                "リモートボールトは既に初期化されています。".into(),
            ));
        }
    }

    let w_sign = wrap_local_secret(
        &vmk,
        &format!("gapacities.v3.dev_sign:{sync_vault_id_hex}:{device_id}"),
        sign_kp.secret_bytes(),
    )?;
    let w_admin = wrap_local_secret(
        &vmk,
        &format!("gapacities.v3.dev_admin:{sync_vault_id_hex}:{device_id}"),
        admin_kp.secret_bytes(),
    )?;
    let w_kem = wrap_local_secret(
        &vmk,
        &format!("gapacities.v3.dev_kem:{sync_vault_id_hex}:{device_id}"),
        kem_kp.seed(),
    )?;

    {
        let db = rt.db_mut()?;
        let tx = db.conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO sync_vault_state (
                id, sync_vault_id_hex, root_trust_pubkey_b64, local_device_id, writer_ord,
                next_op_seq, current_key_epoch, recovery_epoch, recovery_kem_pubkey_b64,
                recovery_admin_pubkey_b64, wrapped_device_sign_sk, wrapped_device_admin_sk,
                wrapped_device_kem_seed, last_verified_head_seq, last_verified_head_hash,
                min_checkpoint_seq, quarantined_reason, worker_endpoint, updated_at
            ) VALUES (1, ?1, ?2, ?3, 1, 1, 1, 1, ?4, ?5, ?6, ?7, ?8, 1, ?9, 1, NULL, ?10, ?11)",
            params![
                &sync_vault_id_hex,
                recovery_admin_kp.public_key_b64(),
                &device_id,
                recovery_kem_kp.public_key_b64(),
                recovery_admin_kp.public_key_b64(),
                w_sign,
                w_admin,
                w_kem,
                &commit_hash_hex,
                worker_endpoint.trim(),
                &now,
            ],
        )?;
        upsert_member_row(&tx, &member, &now)?;
        store_local_epoch_kek(&tx, &vmk, &sync_vault_id_hex, 1, 0, &normal_kek_1)?;
        store_local_epoch_kek(&tx, &vmk, &sync_vault_id_hex, 1, 1, &conf_kek_1)?;
        clear_pending_join(&tx)?;
        // Seed initial full vault snapshot into sync_change_log so existing pre-genesis spaces/objects push on first sync!
        enqueue_all_existing_entities_for_initial_sync(&tx)?;
        tx.commit()?;
    }

    Ok(shares)
}

fn enqueue_all_existing_entities_for_initial_sync(conn: &Connection) -> AppResult<()> {
    conn.execute(
        "DELETE FROM app_settings WHERE key IN (?1, ?2, ?3, ?4)",
        params![
            KV_LAST_HARVESTED_SEQ,
            KV_SYNCED_NORMAL_OBJECTS,
            KV_UPLOADED_BLOBS,
            KV_OBJECT_BLOCK_WATERMARKS
        ],
    )?;
    for (etype, sql) in [
        ("space", "SELECT id, id, COALESCE(NULLIF(hlc, ''), '000000000000-0000-0000000000000000') FROM spaces"),
        ("object_type", "SELECT id, space_id, COALESCE(NULLIF(hlc, ''), '000000000000-0000-0000000000000000') FROM object_types"),
        ("tag", "SELECT id, space_id, COALESCE(NULLIF(hlc, ''), '000000000000-0000-0000000000000000') FROM tags"),
        ("collection", "SELECT id, space_id, COALESCE(NULLIF(hlc, ''), '000000000000-0000-0000000000000000') FROM collections"),
        ("saved_query", "SELECT id, space_id, COALESCE(NULLIF(hlc, ''), '000000000000-0000-0000000000000000') FROM saved_queries"),
        ("object_template", "SELECT id, space_id, COALESCE(NULLIF(hlc, ''), '000000000000-0000-0000000000000000') FROM object_templates"),
        ("blob", "SELECT blob_id, space_id, COALESCE(NULLIF(hlc, ''), '000000000000-0000-0000000000000000') FROM blobs WHERE state = 'ready'"),
        ("file_asset", "SELECT id, space_id, COALESCE(NULLIF(hlc, ''), '000000000000-0000-0000000000000000') FROM file_assets"),
        ("object", "SELECT id, space_id, COALESCE(NULLIF(hlc, ''), '000000000000-0000-0000000000000000') FROM objects"),
    ] {
        let mut stmt = conn.prepare(sql)?;
        let rows: Vec<(String, String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        for (eid, sid, hlc) in rows {
            crate::sync_primitives::record_sync_change_conn(
                conn,
                etype,
                &eid,
                Some(&sid),
                crate::sync_primitives::ChangeOp::Upsert,
                &hlc,
            )?;
        }
    }
    Ok(())
}

fn upsert_member_row(conn: &Connection, m: &MemberPublicRecord, now: &str) -> AppResult<()> {
    conn.execute(
        "INSERT OR REPLACE INTO sync_members (
            device_id, display_name, platform, writer_ord, sign_pubkey_b64,
            admin_pubkey_b64, kem_pubkey_b64, status, added_at_seq, revoked_at_seq, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            &m.device_id,
            &m.display_name,
            &m.platform,
            m.writer_ord as i64,
            &m.sign_pubkey_b64,
            &m.admin_pubkey_b64,
            &m.kem_pubkey_b64,
            &m.status,
            m.added_at_seq as i64,
            m.revoked_at_seq.map(|v| v as i64),
            now,
        ],
    )?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct StoredPendingInvite {
    invite_id: String,
    pairing_psk_b64: String,
    expires_at_epoch: i64,
}

#[derive(Serialize, Deserialize)]
struct StoredPendingJoin {
    pairing_psk_b64: String,
    worker_endpoint: String,
    sas_code: String,
}

/// Initialize R2 E2EE Sync Genesis with an optional Worker `BOOTSTRAP_TOKEN` (stored encrypted under VMK).
pub fn init_vault_sync_genesis_with_token(
    rt: &mut VaultRuntime,
    display_name: &str,
    platform: &str,
    worker_endpoint: &str,
    bootstrap_token: Option<&str>,
) -> AppResult<[Zeroizing<String>; 3]> {
    let transport = WorkerHttpTransport::with_bootstrap_token(worker_endpoint, bootstrap_token)?;
    let shares = init_vault_sync_genesis(rt, &transport, display_name, platform, worker_endpoint)?;
    save_worker_bootstrap_token(rt, bootstrap_token)?;
    Ok(shares)
}

pub fn encode_compact_invite_code(invite: &PairingInviteToken) -> AppResult<String> {
    // Ultra-compact binary format `GAPB3-<base64url>` (~270 chars vs ~500 chars JSON -> crisp, fast-scanning QR!)
    // Layout: [1B ver=3][1B has_inv_id][16B inv_id?][32B vault_id][65B root_pk][32B psk][8B exp_be][utf8 endpoint]
    if let Ok(vid_vec) = (0..invite.sync_vault_id_hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&invite.sync_vault_id_hex[i..i + 2], 16))
        .collect::<Result<Vec<u8>, _>>()
        && vid_vec.len() == 32
        && let Ok(root_pk) = B64URL.decode(&invite.root_trust_pubkey_b64)
        && root_pk.len() == 65
        && let Ok(psk) = B64URL.decode(&invite.pairing_psk_b64)
        && psk.len() == 32
    {
        let inv_bytes_opt = invite.invite_id.as_ref().and_then(|id| {
            if id.len() != 32 {
                return None;
            }
            (0..32)
                .step_by(2)
                .map(|i| u8::from_str_radix(&id[i..i + 2], 16).ok())
                .collect::<Option<Vec<u8>>>()
        });
        let ep_bytes = invite.worker_endpoint.trim().as_bytes();
        let mut buf = Vec::with_capacity(155 + ep_bytes.len());
        buf.push(3u8);
        if let Some(inv_b) = inv_bytes_opt {
            buf.push(1u8);
            buf.extend_from_slice(&inv_b);
        } else {
            buf.push(0u8);
        }
        buf.extend_from_slice(&vid_vec);
        buf.extend_from_slice(&root_pk);
        buf.extend_from_slice(&psk);
        buf.extend_from_slice(&invite.expires_at_epoch.to_be_bytes());
        buf.extend_from_slice(ep_bytes);
        return Ok(format!("GAPB3-{}", B64URL.encode(&buf)));
    }

    let raw = serde_json::to_vec(invite)?;
    Ok(format!("GAP3-{}", B64URL.encode(raw)))
}

pub fn decode_compact_invite_code(raw: &str) -> AppResult<PairingInviteToken> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .strip_prefix("GAPB3-")
        .or_else(|| trimmed.strip_prefix("gapb3-"))
    {
        let compact: String = rest.chars().filter(|c| !c.is_whitespace()).collect();
        let buf = B64URL
            .decode(&compact)
            .map_err(|_| AppError::Validation("招待コード (GAPB3-...) の形式が不正です。".into()))?;
        if buf.len() < 2 + 32 + 65 + 32 + 8 || buf[0] != 3 {
            return Err(AppError::Validation("招待コードのバージョンまたは長さが不正です。".into()));
        }
        let mut idx = 2usize;
        let invite_id = if buf[1] == 1 {
            if buf.len() < 2 + 16 + 32 + 65 + 32 + 8 {
                return Err(AppError::Validation("招待コードが破損しています。".into()));
            }
            let id_hex = security::bytes_to_hex(&buf[idx..idx + 16]);
            idx += 16;
            Some(id_hex)
        } else {
            None
        };
        let sync_vault_id_hex = security::bytes_to_hex(&buf[idx..idx + 32]);
        idx += 32;
        let root_trust_pubkey_b64 = B64URL.encode(&buf[idx..idx + 65]);
        idx += 65;
        let pairing_psk_b64 = B64URL.encode(&buf[idx..idx + 32]);
        idx += 32;
        let mut exp_arr = [0u8; 8];
        exp_arr.copy_from_slice(&buf[idx..idx + 8]);
        let expires_at_epoch = i64::from_be_bytes(exp_arr);
        idx += 8;
        let worker_endpoint = String::from_utf8(buf[idx..].to_vec())
            .map_err(|_| AppError::Validation("招待コード内のURLが破損しています。".into()))?;
        return Ok(PairingInviteToken {
            version: 3,
            invite_id,
            sync_vault_id_hex,
            root_trust_pubkey_b64,
            worker_endpoint,
            pairing_psk_b64,
            expires_at_epoch,
        });
    }
    if let Some(rest) = trimmed
        .strip_prefix("GAP3-")
        .or_else(|| trimmed.strip_prefix("gap3-"))
    {
        let compact: String = rest.chars().filter(|c| !c.is_whitespace()).collect();
        let bytes = B64URL
            .decode(&compact)
            .map_err(|_| AppError::Validation("招待コード (GAP3-...) の形式が不正です。".into()))?;
        serde_json::from_slice(&bytes)
            .map_err(|_| AppError::Validation("招待コードの内容が破損しています。".into()))
    } else {
        serde_json::from_str(trimmed)
            .map_err(|_| AppError::Validation("招待コード (GAPB3-...) または招待JSONを入力してください。".into()))
    }
}

pub fn compute_pairing_sas_code(pairing_psk: &[u8; 32], req: &PairingJoinRequest) -> String {
    let transcript = pairing_transcript_bytes(
        &req.sync_vault_id_hex,
        &req.device_id,
        &req.display_name,
        &req.platform,
        &req.sign_pubkey_b64,
        &req.admin_pubkey_b64,
        &req.kem_pubkey_b64,
    );
    let mut kdf = blake3::Hasher::new_keyed(pairing_psk);
    kdf.update(b"gapacities.v3.pairing_sas:");
    kdf.update(&transcript);
    let digest = kdf.finalize();
    let b = digest.as_bytes();
    let num = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) % 1_000_000;
    format!("{:03}-{:03}", num / 1000, num % 1000)
}

pub fn save_worker_bootstrap_token(rt: &mut VaultRuntime, token: Option<&str>) -> AppResult<()> {
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let db = rt.db_mut()?;
    let cleaned = token.map(str::trim).filter(|s| !s.is_empty());
    if let Some(tok) = cleaned {
        let enc = security::encrypt_bytes_to_token(
            vmk.as_bytes(),
            tok.as_bytes(),
            b"gapacities.v3.bootstrap_token",
        )?;
        write_kv_str(&db.conn, KV_BOOTSTRAP_TOKEN, &enc)?;
    } else {
        db.conn.execute(
            "DELETE FROM app_settings WHERE key = ?1",
            params![KV_BOOTSTRAP_TOKEN],
        )?;
    }
    Ok(())
}

pub fn load_worker_bootstrap_token(rt: &mut VaultRuntime) -> AppResult<Option<Zeroizing<String>>> {
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let db = rt.db()?;
    let Some(enc): Option<String> = db
        .conn
        .prepare_cached("SELECT value_json FROM app_settings WHERE key = ?1")?
        .query_row(params![KV_BOOTSTRAP_TOKEN], |r| r.get(0))
        .optional()?
    else {
        return Ok(None);
    };
    let bytes = security::decrypt_token_to_bytes(
        vmk.as_bytes(),
        &enc,
        b"gapacities.v3.bootstrap_token",
    )?;
    let s = String::from_utf8(bytes.to_vec())
        .map_err(|_| AppError::Integrity("Corrupted stored bootstrap token".into()))?;
    Ok(Some(Zeroizing::new(s)))
}

/// Generate a QR-scannable Pairing Invite containing `(invite_id, sync_vault_id, root_trust_pubkey, endpoint, 256-bit pairing_psk)`.
pub fn create_pairing_invite(rt: &mut VaultRuntime) -> AppResult<(PairingInviteToken, LockedKey)> {
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let (vid_hex, root_b64, endpoint): (String, String, String) = {
        let db = rt.db()?;
        let _ = load_local_device_keys(&db.conn, &vmk)?;
        db.conn
            .prepare_cached(
                "SELECT sync_vault_id_hex, root_trust_pubkey_b64, worker_endpoint
                 FROM sync_vault_state WHERE id = 1",
            )?
            .query_row([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
    };
    let (_, invite_id) = generate_hex_id_128();
    let psk = LockedKey::random();
    let psk_b64 = B64URL.encode(psk.as_bytes());
    let expires_at_epoch = chrono::Utc::now().timestamp() + 600; // 10-minute pairing window

    let stored = StoredPendingInvite {
        invite_id: invite_id.clone(),
        pairing_psk_b64: psk_b64.clone(),
        expires_at_epoch,
    };
    let stored_bytes = Zeroizing::new(serde_json::to_vec(&stored)?);
    let wrapped = security::encrypt_bytes_to_token(
        vmk.as_bytes(),
        &stored_bytes,
        b"gapacities.v3.pending_invite",
    )?;
    {
        let db = rt.db_mut()?;
        write_kv_str(&db.conn, KV_PENDING_INVITE, &wrapped)?;
    }

    let token = PairingInviteToken {
        version: 3,
        invite_id: Some(invite_id),
        sync_vault_id_hex: vid_hex,
        root_trust_pubkey_b64: root_b64,
        worker_endpoint: endpoint,
        pairing_psk_b64: psk_b64,
        expires_at_epoch,
    };
    Ok((token, psk))
}

/// Create a pairing invite AND register its ephemeral 128-bit rendezvous slot on the Worker (without sending `pairing_psk`!).
pub fn create_and_publish_pairing_invite(
    rt: &mut VaultRuntime,
    transport: Option<&dyn SyncTransport>,
) -> AppResult<PairingInviteBundle> {
    let (invite, _psk) = create_pairing_invite(rt)?;
    let compact_code = encode_compact_invite_code(&invite)?;
    let mut relay_registered = false;
    if let (Some(tr), Some(inv_id)) = (transport, invite.invite_id.as_deref()) {
        let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
        let lk = load_local_device_keys(&rt.db()?.conn, &vmk)?;
        let signer = WorkerAuthSigner {
            sync_vault_id_hex: lk.sync_vault_id_hex,
            device_id: lk.device_id,
            sign_kp: lk.sign_kp,
        };
        relay_registered = tr
            .register_pairing_invite_slot(inv_id, invite.expires_at_epoch, Some(&signer))
            .unwrap_or(false);
    }
    Ok(PairingInviteBundle {
        invite,
        compact_code,
        relay_registered,
    })
}

/// Poll the Worker rendezvous slot for an incoming `PairingJoinRequest`, verifying its `psk_mac` + `ECDSA P-256`
/// signature against our locally stored VMK-wrapped `pairing_psk` before surfacing it to the admin UI!
pub fn poll_pending_pairing_join(
    rt: &mut VaultRuntime,
    transport: &dyn SyncTransport,
) -> AppResult<Option<PendingJoinCandidate>> {
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let (lk, stored_inv) = {
        let db = rt.db()?;
        let lk = load_local_device_keys(&db.conn, &vmk)?;
        let Some(enc): Option<String> = db
            .conn
            .prepare_cached("SELECT value_json FROM app_settings WHERE key = ?1")?
            .query_row(params![KV_PENDING_INVITE], |r| r.get(0))
            .optional()?
        else {
            return Ok(None);
        };
        let raw = security::decrypt_token_to_bytes(
            vmk.as_bytes(),
            &enc,
            b"gapacities.v3.pending_invite",
        )?;
        let st: StoredPendingInvite = serde_json::from_slice(&raw)?;
        (lk, st)
    };
    if chrono::Utc::now().timestamp() > stored_inv.expires_at_epoch {
        return Ok(None);
    }
    let signer = WorkerAuthSigner {
        sync_vault_id_hex: lk.sync_vault_id_hex.clone(),
        device_id: lk.device_id,
        sign_kp: lk.sign_kp,
    };
    let Some(req) = transport.poll_pairing_join_request(&stored_inv.invite_id, Some(&signer))? else {
        return Ok(None);
    };

    // Cryptographically authenticate `psk_mac` + `P-256` signature BEFORE showing in UI!
    let psk_raw = Zeroizing::new(
        B64URL
            .decode(&stored_inv.pairing_psk_b64)
            .map_err(|_| AppError::Integrity("Corrupted stored pairing PSK".into()))?,
    );
    let psk = LockedKey::from_slice(&psk_raw)?;
    let transcript = pairing_transcript_bytes(
        &lk.sync_vault_id_hex,
        &req.device_id,
        &req.display_name,
        &req.platform,
        &req.sign_pubkey_b64,
        &req.admin_pubkey_b64,
        &req.kem_pubkey_b64,
    );
    let expected_mac =
        security::bytes_to_hex(blake3::keyed_hash(psk.as_bytes(), &transcript).as_bytes());
    if !expected_mac.eq_ignore_ascii_case(&req.psk_mac_hex) {
        return Ok(None);
    }
    let join_sign_pk = B64URL
        .decode(&req.sign_pubkey_b64)
        .map_err(|_| AppError::Validation("Malformed join sign_pubkey".into()))?;
    let join_sig = B64URL
        .decode(&req.signature_b64)
        .map_err(|_| AppError::Validation("Malformed join signature".into()))?;
    if verify_p256_signature_strict(&join_sign_pk, &transcript, &join_sig).is_err() {
        return Ok(None);
    }

    let sas_code = compute_pairing_sas_code(psk.as_bytes(), &req);
    Ok(Some(PendingJoinCandidate {
        request: req,
        sas_code,
    }))
}

/// Approve a `PairingJoinRequest` using either an explicit `pairing_psk_b64` or the VMK-wrapped pending invite PSK.
pub fn approve_pending_pairing_join(
    rt: &mut VaultRuntime,
    transport: &dyn SyncTransport,
    req: &PairingJoinRequest,
    explicit_psk_b64: Option<&str>,
) -> AppResult<u64> {
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let resolved_psk_b64 = if let Some(s) = explicit_psk_b64.map(str::trim).filter(|s| !s.is_empty()) {
        Zeroizing::new(s.to_string())
    } else {
        let enc: String = rt
            .db()?
            .conn
            .prepare_cached("SELECT value_json FROM app_settings WHERE key = ?1")?
            .query_row(params![KV_PENDING_INVITE], |r| r.get(0))
            .map_err(|_| AppError::Validation("有効な招待セッションが見つかりません。もう一度招待を発行してください。".into()))?;
        let raw = security::decrypt_token_to_bytes(
            vmk.as_bytes(),
            &enc,
            b"gapacities.v3.pending_invite",
        )?;
        let st: StoredPendingInvite = serde_json::from_slice(&raw)?;
        Zeroizing::new(st.pairing_psk_b64)
    };
    let psk_raw = Zeroizing::new(
        B64URL
            .decode(resolved_psk_b64.trim())
            .map_err(|_| AppError::Validation("不正なペアリングPSKです。".into()))?,
    );
    let psk = LockedKey::from_slice(&psk_raw)?;
    let seq = approve_pairing_join(rt, transport, req, &psk)?;
    let _ = rt.db_mut()?.conn.execute(
        "DELETE FROM app_settings WHERE key = ?1",
        params![KV_PENDING_INVITE],
    );
    Ok(seq)
}

fn pairing_transcript_bytes(
    sync_vault_id_hex: &str,
    device_id: &str,
    display_name: &str,
    platform: &str,
    sign_pk_b64: &str,
    admin_pk_b64: &str,
    kem_pk_b64: &str,
) -> Vec<u8> {
    format!(
        "gapacities.v3.pair_join:{sync_vault_id_hex}:{device_id}:{display_name}:{platform}:{sign_pk_b64}:{admin_pk_b64}:{kem_pk_b64}"
    )
    .into_bytes()
}

/// Prepare a joining device (e.g. Android scanning Windows QR code), persisting its pending device keys
/// locally and returning the authenticated `PairingJoinRequest` + `pairing_psk`.
pub fn prepare_joining_device(
    rt: &mut VaultRuntime,
    invite: &PairingInviteToken,
    display_name: &str,
    platform: &str,
) -> AppResult<(PairingJoinRequest, LockedKey)> {
    if chrono::Utc::now().timestamp() > invite.expires_at_epoch {
        return Err(AppError::Validation("ペアリングQRコードの有効期限が切れています。".into()));
    }
    let root_bytes = B64URL
        .decode(&invite.root_trust_pubkey_b64)
        .map_err(|_| AppError::Validation("不正なルート公開鍵です。".into()))?;
    let derived_vid = security::bytes_to_hex(&derive_self_certifying_vault_id(&root_bytes));
    if !derived_vid.eq_ignore_ascii_case(&invite.sync_vault_id_hex) {
        return Err(AppError::Integrity(
            "Self-certifying vault ID verification failed on pairing invite".into(),
        ));
    }
    let psk_raw = Zeroizing::new(
        B64URL
            .decode(&invite.pairing_psk_b64)
            .map_err(|_| AppError::Validation("不正なペアリングPSKです。".into()))?,
    );
    let psk = LockedKey::from_slice(&psk_raw)?;

    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let device_id = rt.envelope.device_id.clone();
    let sign_kp = P256KeyPair::random();
    let admin_kp = P256KeyPair::random();
    let kem_kp = XWingKeyPair::random();

    let transcript = pairing_transcript_bytes(
        &derived_vid,
        &device_id,
        display_name.trim(),
        platform.trim(),
        &sign_kp.public_key_b64(),
        &admin_kp.public_key_b64(),
        &kem_kp.public_key_b64(),
    );
    let mac = blake3::keyed_hash(psk.as_bytes(), &transcript);
    let sig = sign_kp.sign(&transcript)?;

    let w_sign = wrap_local_secret(
        &vmk,
        &format!("gapacities.v3.dev_sign:{derived_vid}:{device_id}"),
        sign_kp.secret_bytes(),
    )?;
    let w_admin = wrap_local_secret(
        &vmk,
        &format!("gapacities.v3.dev_admin:{derived_vid}:{device_id}"),
        admin_kp.secret_bytes(),
    )?;
    let w_kem = wrap_local_secret(
        &vmk,
        &format!("gapacities.v3.dev_kem:{derived_vid}:{device_id}"),
        kem_kp.seed(),
    )?;

    let now = now_iso();
    {
        let db = rt.db_mut()?;
        require_no_join_replay(&db.conn)?;
        db.conn.execute(
            "INSERT OR REPLACE INTO sync_vault_state (
                id, sync_vault_id_hex, root_trust_pubkey_b64, local_device_id, writer_ord,
                next_op_seq, current_key_epoch, recovery_epoch, recovery_kem_pubkey_b64,
                recovery_admin_pubkey_b64, wrapped_device_sign_sk, wrapped_device_admin_sk,
                wrapped_device_kem_seed, last_verified_head_seq, last_verified_head_hash,
                min_checkpoint_seq, quarantined_reason, worker_endpoint, updated_at
            ) VALUES (1, ?1, ?2, ?3, 0, 1, 0, 1, '', ?2, ?4, ?5, ?6, 0, '', 0, NULL, ?7, ?8)",
            params![
                &derived_vid,
                &invite.root_trust_pubkey_b64,
                &device_id,
                w_sign,
                w_admin,
                w_kem,
                invite.worker_endpoint.trim(),
                &now,
            ],
        )?;
    }

    Ok((
        PairingJoinRequest {
            sync_vault_id_hex: derived_vid,
            device_id,
            display_name: display_name.trim().to_string(),
            platform: platform.trim().to_string(),
            sign_pubkey_b64: sign_kp.public_key_b64(),
            admin_pubkey_b64: admin_kp.public_key_b64(),
            kem_pubkey_b64: kem_kp.public_key_b64(),
            psk_mac_hex: security::bytes_to_hex(mac.as_bytes()),
            signature_b64: B64URL.encode(sig),
        },
        psk,
    ))
}

/// Prepare a joining device from either a `GAP3-...` compact invite code or JSON, persist VMK-wrapped join
/// session locally, compute the 6-digit SAS verification code, and automatically submit the public-key
/// `PairingJoinRequest` to the Worker rendezvous slot!
pub fn prepare_and_submit_joining_device(
    rt: &mut VaultRuntime,
    transport_override: Option<&dyn SyncTransport>,
    invite_or_code: &str,
    display_name: &str,
    platform: &str,
) -> AppResult<PairingJoinPrepared> {
    let invite = decode_compact_invite_code(invite_or_code)?;
    let (req, psk) = prepare_joining_device(rt, &invite, display_name, platform)?;
    let sas_code = compute_pairing_sas_code(psk.as_bytes(), &req);

    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let stored = StoredPendingJoin {
        pairing_psk_b64: B64URL.encode(psk.as_bytes()),
        worker_endpoint: invite.worker_endpoint.trim().to_string(),
        sas_code: sas_code.clone(),
    };
    let stored_bytes = Zeroizing::new(serde_json::to_vec(&stored)?);
    let wrapped = security::encrypt_bytes_to_token(
        vmk.as_bytes(),
        &stored_bytes,
        b"gapacities.v3.pending_join",
    )?;
    {
        let db = rt.db_mut()?;
        write_kv_str(&db.conn, KV_PENDING_JOIN, &wrapped)?;
    }

    let mut relay_submitted = false;
    let mut relay_error: Option<String> = None;
    if let Some(ref inv_id) = invite.invite_id {
        let lk = load_local_device_keys(&rt.db()?.conn, &vmk)?;
        let signer = WorkerAuthSigner {
            sync_vault_id_hex: lk.sync_vault_id_hex,
            device_id: lk.device_id,
            sign_kp: lk.sign_kp,
        };
        let submit_res = if let Some(tr) = transport_override {
            tr.submit_pairing_join_request(inv_id, &req, Some(&signer))
        } else {
            WorkerHttpTransport::new(&invite.worker_endpoint)
                .and_then(|http_tr| http_tr.submit_pairing_join_request(inv_id, &req, Some(&signer)))
        };
        match submit_res {
            Ok(true) => {
                relay_submitted = true;
            }
            Ok(false) => {
                relay_error = Some("サーバーへの参加リクエスト送信が完了しませんでした。".into());
            }
            Err(err) => {
                relay_error = Some(err.to_string());
            }
        }
    } else {
        relay_error = Some("オフライン招待コードのため自動送信はスキップされました。".into());
    }

    Ok(PairingJoinPrepared {
        request: req,
        sas_code,
        relay_submitted,
        relay_error,
        worker_endpoint: invite.worker_endpoint.trim().to_string(),
    })
}

/// Cancel an unapproved pending join session on a device that has not completed initial sync yet.
/// Strictly refuses to alter `sync_vault_state` if the device is already initialized.
pub fn cancel_pending_pairing_join(rt: &mut VaultRuntime) -> AppResult<()> {
    let db = rt.db_mut()?;
    let tx = db.conn.transaction()?;
    require_no_join_replay(&tx)?;
    clear_pending_join(&tx)?;
    tx.execute(
        "DELETE FROM sync_vault_state WHERE id = 1 AND writer_ord = 0 AND last_verified_head_seq = 0",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

/// Approve a `PairingJoinRequest` on an active admin device: verifies `psk_mac` + `ECDSA P-256` PoP,
/// seals all epoch KEKs (`1..=current_key_epoch`) via `X-Wing + pairing_psk` to the joining device,
/// and publishes `member_add` commit + updated `SignedHead` via CAS (with bounded retry on contention)!
pub fn approve_pairing_join(
    rt: &mut VaultRuntime,
    transport: &dyn SyncTransport,
    req: &PairingJoinRequest,
    pairing_psk: &LockedKey,
) -> AppResult<u64> {
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let subkeys = rt.current_subkeys()?;
    let local_keys_check = load_local_device_keys(&rt.db()?.conn, &vmk)?;
    if !req
        .sync_vault_id_hex
        .eq_ignore_ascii_case(&local_keys_check.sync_vault_id_hex)
    {
        return Err(AppError::Validation("Vault ID mismatch in join request".into()));
    }

    let transcript = pairing_transcript_bytes(
        &local_keys_check.sync_vault_id_hex,
        &req.device_id,
        &req.display_name,
        &req.platform,
        &req.sign_pubkey_b64,
        &req.admin_pubkey_b64,
        &req.kem_pubkey_b64,
    );
    let expected_mac = security::bytes_to_hex(
        blake3::keyed_hash(pairing_psk.as_bytes(), &transcript).as_bytes(),
    );
    if !expected_mac.eq_ignore_ascii_case(&req.psk_mac_hex) {
        return Err(AppError::AuthenticationFailed);
    }
    let join_sign_pk = B64URL
        .decode(&req.sign_pubkey_b64)
        .map_err(|_| AppError::Validation("Malformed join sign_pubkey".into()))?;
    let join_sig = B64URL
        .decode(&req.signature_b64)
        .map_err(|_| AppError::Validation("Malformed join signature".into()))?;
    verify_p256_signature_strict(&join_sign_pk, &transcript, &join_sig)?;

    let join_kem_pk = B64URL
        .decode(&req.kem_pubkey_b64)
        .map_err(|_| AppError::Validation("Malformed join X-Wing pubkey".into()))?;

    for attempt in 0..4u32 {
        // First pull latest remote commits so our local member list & head_seq are up-to-date!
        let _ = pull_and_apply_remote(rt, transport, BlobSyncPolicy::LazyOverBytes(u64::MAX), None)?;

        let (local_keys, cur_epoch, rec_epoch, min_ckpt, local_head, mut all_members, epoch_keks) = {
            let db = rt.db()?;
            let local_keys = load_local_device_keys(&db.conn, &vmk)?;
            let (cur_epoch, rec_epoch, min_ckpt): (u64, u64, u64) = db
                .conn
                .prepare_cached(
                    "SELECT current_key_epoch, recovery_epoch, min_checkpoint_seq
                     FROM sync_vault_state WHERE id = 1",
                )?
                .query_row([], |r| {
                    Ok((
                        r.get::<_, i64>(0)? as u64,
                        r.get::<_, i64>(1)? as u64,
                        r.get::<_, i64>(2)? as u64,
                    ))
                })?;
            let all_members = load_all_members(&db.conn)?;
            let mut keks = Vec::with_capacity(cur_epoch as usize);
            for ep in 1..=cur_epoch {
                let norm_kek =
                    load_local_epoch_kek(&db.conn, &vmk, &local_keys.sync_vault_id_hex, ep, 0)?;
                let conf_kek =
                    load_local_epoch_kek(&db.conn, &vmk, &local_keys.sync_vault_id_hex, ep, 1)?;
                keks.push((ep, norm_kek, conf_kek));
            }
            (
                local_keys,
                cur_epoch,
                rec_epoch,
                min_ckpt,
                read_verified_head(&db.conn)?,
                all_members,
                keks,
            )
        };

        let signer = WorkerAuthSigner {
            sync_vault_id_hex: local_keys.sync_vault_id_hex.clone(),
            device_id: local_keys.device_id.clone(),
            sign_kp: local_keys.sign_kp.clone(),
        };
        let (head_bytes, head_etag) = transport
            .get_head(Some(&signer))?
            .ok_or_else(|| AppError::Integrity("Missing remote head".into()))?;
        let prev_head: SignedHead = serde_json::from_slice(&head_bytes)?;

        // Pull and verify any parent that changed between the pull and this head read.
        if !prev_head.matches_verified_parent(&local_head) {
            continue;
        }

        // Idempotent success if this exact joining device & keypair is already active on remote head!
        if prev_head.active_members.iter().any(|m| {
            m.device_id == req.device_id
                && m.status == "active"
                && m.sign_pubkey_b64 == req.sign_pubkey_b64
                && m.kem_pubkey_b64 == req.kem_pubkey_b64
        }) {
            return Ok(prev_head.head_seq);
        }

        let next_ord = all_members.iter().map(|m| m.writer_ord).max().unwrap_or(0) + 1;
        let next_seq = prev_head.head_seq + 1;
        let new_member = MemberPublicRecord {
            device_id: req.device_id.clone(),
            display_name: req.display_name.clone(),
            platform: req.platform.clone(),
            writer_ord: next_ord,
            sign_pubkey_b64: req.sign_pubkey_b64.clone(),
            admin_pubkey_b64: req.admin_pubkey_b64.clone(),
            kem_pubkey_b64: req.kem_pubkey_b64.clone(),
            status: "active".into(),
            added_at_seq: next_seq,
            revoked_at_seq: None,
        };
        all_members.retain(|m| m.device_id != new_member.device_id);
        all_members.push(new_member.clone());

        let mut manifests = Vec::with_capacity(epoch_keks.len());
        for (ep, norm_kek, conf_kek) in &epoch_keks {
            let b_norm = seal_epoch_kek_xwing(
                &local_keys.sync_vault_id,
                &req.device_id,
                &join_kem_pk,
                *ep,
                0,
                Some(pairing_psk.as_bytes()),
                norm_kek,
            )?;
            let b_conf = seal_epoch_kek_xwing(
                &local_keys.sync_vault_id,
                &req.device_id,
                &join_kem_pk,
                *ep,
                1,
                Some(pairing_psk.as_bytes()),
                conf_kek,
            )?;
            let (s_norm, s_conf) = if *ep == 1 {
                (
                    Some(seal_json_with_epoch_kek(
                        norm_kek,
                        format!("gapacities.v3.norm_subkeys:{}", local_keys.sync_vault_id_hex)
                            .as_bytes(),
                        &SealedNormalSubkeys {
                            logical_vault_id_hex: security::bytes_to_hex(&subkeys.logical_vault_id),
                            normal_att_root_b64: B64URL.encode(subkeys.normal_att_root.as_bytes()),
                        },
                    )?),
                    Some(seal_json_with_epoch_kek(
                        conf_kek,
                        format!("gapacities.v3.conf_subkeys:{}", local_keys.sync_vault_id_hex)
                            .as_bytes(),
                        &SealedConfSubkeys {
                            conf_dek_b64: B64URL.encode(subkeys.conf_dek.as_bytes()),
                            conf_att_root_b64: B64URL.encode(subkeys.conf_att_root.as_bytes()),
                        },
                    )?),
                )
            } else {
                (None, None)
            };
            manifests.push(KeyEpochManifest {
                key_epoch: *ep,
                bundles: vec![b_norm, b_conf],
                sealed_normal_subkeys_b64: s_norm,
                sealed_conf_subkeys_b64: s_conf,
            });
        }

        let now = now_iso();
        let mut commit = CommitRecord {
            sync_vault_id_hex: local_keys.sync_vault_id_hex.clone(),
            seq: next_seq,
            prev_commit_hash_hex: prev_head.head_commit_hash_hex.clone(),
            writer_id: local_keys.device_id.clone(),
            commit_kind: "member_add".into(),
            key_epoch: cur_epoch,
            recovery_epoch: rec_epoch,
            members: Some(all_members.clone()),
            epoch_manifests: manifests,
            packs: Vec::new(),
            receipt: None,
            created_at: now.clone(),
            signature_b64: String::new(),
        };
        let commit_hash = sign_commit_record(&mut commit, &local_keys.admin_kp)?;
        let commit_hash_hex = security::bytes_to_hex(&commit_hash);

        let active_members: Vec<MemberPublicRecord> = all_members
            .iter()
            .filter(|m| m.status == "active")
            .cloned()
            .collect();
        let mut new_head = SignedHead {
            sync_vault_id_hex: local_keys.sync_vault_id_hex.clone(),
            root_trust_pubkey_b64: local_keys.root_trust_pubkey_b64.clone(),
            head_seq: next_seq,
            head_commit_hash_hex: commit_hash_hex.clone(),
            key_epoch: cur_epoch,
            recovery_epoch: rec_epoch,
            min_checkpoint_seq: min_ckpt,
            active_members,
            updated_at: now.clone(),
            signer_device_id: local_keys.device_id.clone(),
            signature_b64: String::new(),
        };
        sign_head_record(&mut new_head, &local_keys.admin_kp)?;

        transport.put_immutable(
            &commit_r2_key(&commit_hash_hex),
            &serde_json::to_vec(&commit)?,
            Some(&signer),
        )?;

        let committed_ok = match transport.cas_head(
            Some(&head_etag),
            &serde_json::to_vec(&new_head)?,
            Some(&signer),
        ) {
            Ok(CasOutcome::Updated { .. }) => true,
            Ok(CasOutcome::PreconditionFailed {
                current_head,
                current_etag,
            }) => {
                if attempt < 3 {
                    continue;
                }
                let same_remote_head = current_head
                    .as_deref()
                    .and_then(|b| serde_json::from_slice::<SignedHead>(b).ok())
                    .is_some_and(|h| {
                        h.head_seq == prev_head.head_seq
                            && h.head_commit_hash_hex == prev_head.head_commit_hash_hex
                    });
                if same_remote_head {
                    return Err(AppError::Conflict(format!(
                        "head の ETag 検証に失敗しました (headSeq={}, sent={}, remote={})。Worker の設定または通信経路を確認して再度お試しください。",
                        prev_head.head_seq,
                        if head_etag.is_empty() { "<empty>" } else { &head_etag },
                        current_etag.as_deref().unwrap_or("<none>"),
                    )));
                }
                return Err(AppError::Conflict(
                    "別端末が同時に head を更新しました。もう一度承認を実行してください。".into(),
                ));
            }
            Err(AppError::Network(msg)) => {
                if let Ok(Some((chk_bytes, _))) = transport.get_head(Some(&signer))
                    && let Ok(chk_head) = serde_json::from_slice::<SignedHead>(&chk_bytes)
                    && chk_head.head_seq == next_seq
                    && chk_head.head_commit_hash_hex == commit_hash_hex
                {
                    true
                } else {
                    return Err(AppError::Network(msg));
                }
            }
            Err(e) => return Err(e),
        };

        if committed_ok {
            let db = rt.db_mut()?;
            let tx = db.conn.transaction()?;
            upsert_member_row(&tx, &new_member, &now)?;
            tx.execute(
                "UPDATE sync_vault_state SET last_verified_head_seq = ?1, last_verified_head_hash = ?2, updated_at = ?3 WHERE id = 1",
                params![next_seq as i64, &commit_hash_hex, &now],
            )?;
            tx.commit()?;
            return Ok(next_seq);
        }
    }

    Err(AppError::Conflict(
        "別端末が同時に head を更新しました。もう一度承認を実行してください。".into(),
    ))
}

/// Complete joining on the new device: verifies that the admin device has already authorized this
/// device on `head` BEFORE wiping local placeholder tables, then pulls the full verified commit chain
/// using `pairing_psk` to unseal epoch KEKs + vault subkeys and converges SQLite state!
pub fn complete_joining_device(
    rt: &mut VaultRuntime,
    transport: &dyn SyncTransport,
    pairing_psk: &LockedKey,
    blob_policy: BlobSyncPolicy,
) -> AppResult<SyncCycleReport> {
    // Confirm that this exact pairing identity was approved before clearing the seeded data.
    let approved_head_seq = {
        let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
        let lk = load_local_device_keys(&rt.db()?.conn, &vmk)?;
        let kem_pubkey_b64 = lk.kem_kp.public_key_b64();
        let signer = WorkerAuthSigner {
            sync_vault_id_hex: lk.sync_vault_id_hex,
            device_id: lk.device_id.clone(),
            sign_kp: lk.sign_kp,
        };
        let sign_pubkey_b64 = signer.sign_kp.public_key_b64();
        let (head_bytes, _) = transport
            .get_head(Some(&signer))
            .map_err(|_| {
                AppError::Validation(
                    "管理端末での承認待ちです。既存端末で 6桁の照合コードを確認して「承認」を実行してください。".into(),
                )
            })?
            .ok_or_else(|| AppError::NotFound("リモート Vault の head が見つかりません。".into()))?;
        let head: SignedHead = serde_json::from_slice(&head_bytes)?;
        if !head
            .active_members
            .iter()
            .any(|m| {
                m.device_id == lk.device_id
                    && m.status == "active"
                    && m.sign_pubkey_b64 == sign_pubkey_b64
                    && m.kem_pubkey_b64 == kem_pubkey_b64
            })
        {
            return Err(AppError::Validation(
                "管理端末での承認がまだ反映されていません。承認後に再試行してください。".into(),
            ));
        }
        head.head_seq
    };

    // Clear the placeholder data once. Keep the pairing PSK until every verified commit is applied.
    {
        let db = rt.db_mut()?;
        let (last_seq, _) = read_verified_head(&db.conn)?;
        if last_seq == 0 && !join_replay_started(&db.conn)? {
            let tx = db.conn.transaction()?;
            tx.execute_batch(
                "DELETE FROM objects;
                 DELETE FROM object_templates;
                 DELETE FROM saved_queries;
                 DELETE FROM collections;
                 DELETE FROM tags;
                 DELETE FROM object_types;
                 DELETE FROM file_assets;
                 DELETE FROM blobs;
                 DELETE FROM spaces;
                 DELETE FROM sync_change_log;
                 DELETE FROM sync_outbox;",
            )?;
            tx.execute(
                "DELETE FROM app_settings WHERE key IN (?1, ?2, ?3, ?4)",
                params![
                    KV_LAST_HARVESTED_SEQ,
                    KV_SYNCED_NORMAL_OBJECTS,
                    KV_UPLOADED_BLOBS,
                    KV_OBJECT_BLOCK_WATERMARKS
                ],
            )?;
            write_kv_str(&tx, KV_JOIN_REPLAY_STARTED, "1")?;
            tx.commit()?;
        }
    }
    let report = pull_and_apply_remote(rt, transport, blob_policy, Some(pairing_psk.as_bytes()))?;
    if report.head_seq < approved_head_seq {
        return Err(AppError::Network(
            "The approved vault head could not be downloaded".into(),
        ));
    }
    clear_pending_join(&rt.db()?.conn)?;
    Ok(report)
}

fn join_replay_started(conn: &Connection) -> AppResult<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM app_settings WHERE key = ?1)",
        params![KV_JOIN_REPLAY_STARTED],
        |row| row.get(0),
    )?)
}

fn require_no_join_replay(conn: &Connection) -> AppResult<()> {
    if join_replay_started(conn)? {
        return Err(AppError::Validation(
            "初回同期を再試行して、保留中のペアリングを完了してください。".into(),
        ));
    }
    Ok(())
}

fn clear_pending_join(conn: &Connection) -> AppResult<()> {
    conn.execute(
        "DELETE FROM app_settings WHERE key IN (?1, ?2)",
        params![KV_PENDING_JOIN, KV_JOIN_REPLAY_STARTED],
    )?;
    Ok(())
}

/// Complete pending join using VMK-stored `(pairing_psk, worker_endpoint)` when explicit parameters are omitted.
pub fn complete_pending_joining_device(
    rt: &mut VaultRuntime,
    transport_override: Option<&dyn SyncTransport>,
    explicit_psk_b64: Option<&str>,
    explicit_endpoint: Option<&str>,
    blob_policy: BlobSyncPolicy,
) -> AppResult<SyncCycleReport> {
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let (psk_b64, endpoint) = if let (Some(p), Some(ep)) = (
        explicit_psk_b64.map(str::trim).filter(|s| !s.is_empty()),
        explicit_endpoint.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Zeroizing::new(p.to_string()), ep.to_string())
    } else {
        let enc: String = rt
            .db()?
            .conn
            .prepare_cached("SELECT value_json FROM app_settings WHERE key = ?1")?
            .query_row(params![KV_PENDING_JOIN], |r| r.get(0))
            .map_err(|_| {
                AppError::Validation(
                    "保留中の参加セッションが見つかりません。先に招待コードから参加要求を作成してください。".into(),
                )
            })?;
        let raw = security::decrypt_token_to_bytes(
            vmk.as_bytes(),
            &enc,
            b"gapacities.v3.pending_join",
        )?;
        let st: StoredPendingJoin = serde_json::from_slice(&raw)?;
        (Zeroizing::new(st.pairing_psk_b64), st.worker_endpoint)
    };
    let psk_raw = Zeroizing::new(
        B64URL
            .decode(psk_b64.trim())
            .map_err(|_| AppError::Validation("不正なペアリングPSKです。".into()))?,
    );
    let psk = LockedKey::from_slice(&psk_raw)?;
    if let Some(tr) = transport_override {
        complete_joining_device(rt, tr, &psk, blob_policy)
    } else {
        let http_tr = WorkerHttpTransport::new(&endpoint)?;
        complete_joining_device(rt, &http_tr, &psk, blob_policy)
    }
}

/// Revoke a lost/compromised device AND rotate `key_epoch -> key_epoch + 1`, sealing fresh
/// `Normal` & `Confidential` epoch KEKs via `X-Wing` ONLY to remaining active members + `owner_recovery`!
pub fn revoke_member_and_rotate_epoch(
    rt: &mut VaultRuntime,
    transport: &dyn SyncTransport,
    target_device_id: &str,
) -> AppResult<u64> {
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;

    for attempt in 0..4u32 {
        let _ = pull_and_apply_remote(rt, transport, BlobSyncPolicy::LazyOverBytes(u64::MAX), None)?;

        let (local_keys, cur_epoch, rec_epoch, rec_kem_b64, min_ckpt, local_head, mut all_members) = {
            let db = rt.db()?;
            let local_keys = load_local_device_keys(&db.conn, &vmk)?;
            if target_device_id == local_keys.device_id {
                return Err(AppError::Validation("自端末自身を失効させることはできません。".into()));
            }
            let (cur_epoch, rec_epoch, rec_kem_b64, min_ckpt): (u64, u64, String, u64) = db
                .conn
                .prepare_cached(
                    "SELECT current_key_epoch, recovery_epoch, recovery_kem_pubkey_b64, min_checkpoint_seq
                     FROM sync_vault_state WHERE id = 1",
                )?
                .query_row([], |r| {
                    Ok((
                        r.get::<_, i64>(0)? as u64,
                        r.get::<_, i64>(1)? as u64,
                        r.get(2)?,
                        r.get::<_, i64>(3)? as u64,
                    ))
                })?;
            let all_members = load_all_members(&db.conn)?;
            (
                local_keys,
                cur_epoch,
                rec_epoch,
                rec_kem_b64,
                min_ckpt,
                read_verified_head(&db.conn)?,
                all_members,
            )
        };

        let signer = WorkerAuthSigner {
            sync_vault_id_hex: local_keys.sync_vault_id_hex.clone(),
            device_id: local_keys.device_id.clone(),
            sign_kp: local_keys.sign_kp.clone(),
        };
        let (head_bytes, head_etag) = transport
            .get_head(Some(&signer))?
            .ok_or_else(|| AppError::Integrity("Missing remote head".into()))?;
        let prev_head: SignedHead = serde_json::from_slice(&head_bytes)?;

        if !prev_head.matches_verified_parent(&local_head) {
            continue;
        }

        let next_seq = prev_head.head_seq + 1;
        let next_epoch = cur_epoch + 1;

        let mut found = false;
        for m in &mut all_members {
            if m.device_id == target_device_id {
                m.status = "revoked".into();
                m.revoked_at_seq = Some(next_seq);
                found = true;
            }
        }
        if !found {
            return Err(AppError::NotFound("target member".into()));
        }

        let new_norm_kek = LockedKey::random();
        let new_conf_kek = LockedKey::random();
        let mut bundles = Vec::new();
        for m in all_members.iter().filter(|m| m.status == "active") {
            let kem_pk = B64URL
                .decode(&m.kem_pubkey_b64)
                .map_err(|_| AppError::Integrity("Corrupted member X-Wing pubkey".into()))?;
            bundles.push(seal_epoch_kek_xwing(
                &local_keys.sync_vault_id,
                &m.device_id,
                &kem_pk,
                next_epoch,
                0,
                None,
                &new_norm_kek,
            )?);
            bundles.push(seal_epoch_kek_xwing(
                &local_keys.sync_vault_id,
                &m.device_id,
                &kem_pk,
                next_epoch,
                1,
                None,
                &new_conf_kek,
            )?);
        }
        if !rec_kem_b64.is_empty() {
            let rec_kem_pk = B64URL
                .decode(&rec_kem_b64)
                .map_err(|_| AppError::Integrity("Corrupted recovery X-Wing pubkey".into()))?;
            bundles.push(seal_epoch_kek_xwing(
                &local_keys.sync_vault_id,
                OWNER_RECOVERY_RECIPIENT_ID,
                &rec_kem_pk,
                next_epoch,
                0,
                None,
                &new_norm_kek,
            )?);
            bundles.push(seal_epoch_kek_xwing(
                &local_keys.sync_vault_id,
                OWNER_RECOVERY_RECIPIENT_ID,
                &rec_kem_pk,
                next_epoch,
                1,
                None,
                &new_conf_kek,
            )?);
        }

        let now = now_iso();
        let mut commit = CommitRecord {
            sync_vault_id_hex: local_keys.sync_vault_id_hex.clone(),
            seq: next_seq,
            prev_commit_hash_hex: prev_head.head_commit_hash_hex.clone(),
            writer_id: local_keys.device_id.clone(),
            commit_kind: "member_revoke".into(),
            key_epoch: next_epoch,
            recovery_epoch: rec_epoch,
            members: Some(all_members.clone()),
            epoch_manifests: vec![KeyEpochManifest {
                key_epoch: next_epoch,
                bundles,
                sealed_normal_subkeys_b64: None,
                sealed_conf_subkeys_b64: None,
            }],
            packs: Vec::new(),
            receipt: None,
            created_at: now.clone(),
            signature_b64: String::new(),
        };
        let commit_hash = sign_commit_record(&mut commit, &local_keys.admin_kp)?;
        let commit_hash_hex = security::bytes_to_hex(&commit_hash);

        let active_members: Vec<MemberPublicRecord> = all_members
            .iter()
            .filter(|m| m.status == "active")
            .cloned()
            .collect();
        let mut new_head = SignedHead {
            sync_vault_id_hex: local_keys.sync_vault_id_hex.clone(),
            root_trust_pubkey_b64: local_keys.root_trust_pubkey_b64.clone(),
            head_seq: next_seq,
            head_commit_hash_hex: commit_hash_hex.clone(),
            key_epoch: next_epoch,
            recovery_epoch: rec_epoch,
            min_checkpoint_seq: min_ckpt,
            active_members,
            updated_at: now.clone(),
            signer_device_id: local_keys.device_id.clone(),
            signature_b64: String::new(),
        };
        sign_head_record(&mut new_head, &local_keys.admin_kp)?;

        transport.put_immutable(
            &commit_r2_key(&commit_hash_hex),
            &serde_json::to_vec(&commit)?,
            Some(&signer),
        )?;
        let committed_ok = match transport.cas_head(
            Some(&head_etag),
            &serde_json::to_vec(&new_head)?,
            Some(&signer),
        ) {
            Ok(CasOutcome::Updated { .. }) => true,
            Ok(CasOutcome::PreconditionFailed { .. }) => {
                if attempt < 3 {
                    continue;
                }
                return Err(AppError::Conflict("Head CAS conflict during member revocation".into()));
            }
            Err(AppError::Network(msg)) => {
                if let Ok(Some((chk_bytes, _))) = transport.get_head(Some(&signer))
                    && let Ok(chk_head) = serde_json::from_slice::<SignedHead>(&chk_bytes)
                    && chk_head.head_seq == next_seq
                    && chk_head.head_commit_hash_hex == commit_hash_hex
                {
                    true
                } else {
                    return Err(AppError::Network(msg));
                }
            }
            Err(e) => return Err(e),
        };

        if committed_ok {
            let db = rt.db_mut()?;
            let tx = db.conn.transaction()?;
            for m in &all_members {
                upsert_member_row(&tx, m, &now)?;
            }
            store_local_epoch_kek(
                &tx,
                &vmk,
                &local_keys.sync_vault_id_hex,
                next_epoch,
                0,
                &new_norm_kek,
            )?;
            store_local_epoch_kek(
                &tx,
                &vmk,
                &local_keys.sync_vault_id_hex,
                next_epoch,
                1,
                &new_conf_kek,
            )?;
            tx.execute(
                "UPDATE sync_vault_state SET current_key_epoch = ?1, last_verified_head_seq = ?2, last_verified_head_hash = ?3, updated_at = ?4 WHERE id = 1",
                params![next_epoch as i64, next_seq as i64, &commit_hash_hex, &now],
            )?;
            tx.commit()?;
            return Ok(next_epoch);
        }
    }

    Err(AppError::Conflict("Head CAS conflict during member revocation".into()))
}

/// Disaster Recovery when ALL devices are lost: reconstructs the Owner Recovery Keys from any 2 of 3
/// Shamir shares, unseals every historical `"owner_recovery"` `X-Wing` bundle from R2, authorizes this
/// replacement device (`recovery_epoch + 1`, `key_epoch + 1`), and restores 100% of Normal + Confidential data!
pub fn recover_vault_from_shamir_shares(
    rt: &mut VaultRuntime,
    transport: &dyn SyncTransport,
    share_a_mnemonic: &str,
    share_b_mnemonic: &str,
    expected_sync_vault_id_hex: &str,
    display_name: &str,
    platform: &str,
    worker_endpoint: &str,
    blob_policy: BlobSyncPolicy,
) -> AppResult<SyncCycleReport> {
    rt.crypto.require_unlocked()?;
    if expected_sync_vault_id_hex.len() != 64 {
        return Err(AppError::Validation("sync_vault_id must be 32 bytes (64 hex)".into()));
    }
    let vid_vec = (0..64)
        .step_by(2)
        .map(|i| u8::from_str_radix(&expected_sync_vault_id_hex[i..i + 2], 16))
        .collect::<Result<Vec<u8>, _>>()
        .map_err(|_| AppError::Validation("Invalid sync_vault_id hex".into()))?;
    let mut expected_vid = [0u8; 32];
    expected_vid.copy_from_slice(&vid_vec);

    let recovery_seed = combine_recovery_shards_2_of_3(share_a_mnemonic, share_b_mnemonic, &expected_vid, 1)?;
    let (recovery_admin_kp, recovery_kem_kp, derived_vid) =
        derive_owner_recovery_keys(&recovery_seed);
    let sync_vault_id_hex = security::bytes_to_hex(&derived_vid);
    if !sync_vault_id_hex.eq_ignore_ascii_case(expected_sync_vault_id_hex) {
        return Err(AppError::AuthenticationFailed);
    }

    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let device_id = rt.envelope.device_id.clone();
    let sign_kp = P256KeyPair::random();
    let admin_kp = P256KeyPair::random();
    let kem_kp = XWingKeyPair::random();

    // Sign requests initially with `recovery_admin_kp` (accepted by Worker `/recovery` & bootstrap auth)
    let recovery_signer = WorkerAuthSigner {
        sync_vault_id_hex: sync_vault_id_hex.clone(),
        device_id: OWNER_RECOVERY_RECIPIENT_ID.to_string(),
        sign_kp: recovery_admin_kp.clone(),
    };

    let (head_bytes, head_etag) = transport
        .get_head(Some(&recovery_signer))?
        .ok_or_else(|| AppError::NotFound("remote vault head".into()))?;
    let remote_head: SignedHead = serde_json::from_slice(&head_bytes)?;

    // Walk commits 1..=remote_head.head_seq to unseal all `"owner_recovery"` epoch KEKs!
    let mut unsealed_epochs: BTreeMap<(u64, u8), LockedKey> = BTreeMap::new();
    let mut norm_sub_opt: Option<SealedNormalSubkeys> = None;
    let mut conf_sub_opt: Option<SealedConfSubkeys> = None;
    let mut last_members: Vec<MemberPublicRecord> = Vec::new();

    let mut rec_chain_rev: Vec<CommitRecord> = Vec::with_capacity(remote_head.head_seq as usize);
    let mut rec_cursor = remote_head.head_commit_hash_hex.clone();
    for _ in 0..remote_head.head_seq {
        let raw_c = transport
            .get_range(&commit_r2_key(&rec_cursor), None, Some(&recovery_signer))?
            .ok_or_else(|| AppError::Integrity(format!("Missing commit {rec_cursor} on R2")))?;
        let c: CommitRecord = serde_json::from_slice(&raw_c)?;
        let actual_h = security::bytes_to_hex(&commit_unsigned_digest(&c)?);
        if actual_h != rec_cursor {
            return Err(AppError::Integrity("Commit hash mismatch during recovery".into()));
        }
        rec_cursor = c.prev_commit_hash_hex.clone();
        rec_chain_rev.push(c);
    }
    if rec_cursor != "0".repeat(64) {
        return Err(AppError::Integrity("Recovery chain did not reach genesis".into()));
    }
    rec_chain_rev.reverse();

    for c in rec_chain_rev {
        if let Some(ref mlist) = c.members {
            last_members = mlist.clone();
        }
        for man in &c.epoch_manifests {
            for b in &man.bundles {
                if b.recipient_id == OWNER_RECOVERY_RECIPIENT_ID {
                    let kek = open_epoch_kek_xwing(
                        &derived_vid,
                        recovery_kem_kp.seed(),
                        None,
                        b,
                    )?;
                    unsealed_epochs.insert((b.key_epoch, b.protection), kek);
                }
            }
            if man.key_epoch == 1 {
                if let (Some(s_norm), Some(nk)) = (
                    man.sealed_normal_subkeys_b64.as_deref(),
                    unsealed_epochs.get(&(1, 0)),
                ) {
                    norm_sub_opt = Some(open_json_with_epoch_kek(
                        nk,
                        format!("gapacities.v3.norm_subkeys:{sync_vault_id_hex}").as_bytes(),
                        s_norm,
                    )?);
                }
                if let (Some(s_conf), Some(ck)) = (
                    man.sealed_conf_subkeys_b64.as_deref(),
                    unsealed_epochs.get(&(1, 1)),
                ) {
                    conf_sub_opt = Some(open_json_with_epoch_kek(
                        ck,
                        format!("gapacities.v3.conf_subkeys:{sync_vault_id_hex}").as_bytes(),
                        s_conf,
                    )?);
                }
            }
        }
    }

    // Adopt vault subkeys locally before replaying history
    if let (Some(ns), Some(cs)) = (norm_sub_opt, conf_sub_opt) {
        adopt_synced_subkeys(rt, &ns, &cs)?;
    }

    // Clear fresh local placeholder rows
    {
        let db = rt.db_mut()?;
        let tx = db.conn.transaction()?;
        tx.execute_batch(
            "DELETE FROM objects;
             DELETE FROM object_templates;
             DELETE FROM saved_queries;
             DELETE FROM collections;
             DELETE FROM tags;
             DELETE FROM object_types;
             DELETE FROM file_assets;
             DELETE FROM blobs;
             DELETE FROM spaces;
             DELETE FROM sync_change_log;
             DELETE FROM sync_outbox;
             DELETE FROM app_settings WHERE key IN ('sync.last_harvested_seq', 'sync.synced_normal_objects', 'sync.uploaded_blobs', 'sync.object_block_watermarks');",
        )?;
        clear_pending_join(&tx)?;
        let w_sign = wrap_local_secret(
            &vmk,
            &format!("gapacities.v3.dev_sign:{sync_vault_id_hex}:{device_id}"),
            sign_kp.secret_bytes(),
        )?;
        let w_admin = wrap_local_secret(
            &vmk,
            &format!("gapacities.v3.dev_admin:{sync_vault_id_hex}:{device_id}"),
            admin_kp.secret_bytes(),
        )?;
        let w_kem = wrap_local_secret(
            &vmk,
            &format!("gapacities.v3.dev_kem:{sync_vault_id_hex}:{device_id}"),
            kem_kp.seed(),
        )?;
        let now = now_iso();
        tx.execute(
            "INSERT OR REPLACE INTO sync_vault_state (
                id, sync_vault_id_hex, root_trust_pubkey_b64, local_device_id, writer_ord,
                next_op_seq, current_key_epoch, recovery_epoch, recovery_kem_pubkey_b64,
                recovery_admin_pubkey_b64, wrapped_device_sign_sk, wrapped_device_admin_sk,
                wrapped_device_kem_seed, last_verified_head_seq, last_verified_head_hash,
                min_checkpoint_seq, quarantined_reason, worker_endpoint, updated_at
            ) VALUES (1, ?1, ?2, ?3, 0, 1, ?4, ?5, ?6, ?2, ?7, ?8, ?9, 0, '', 0, NULL, ?10, ?11)",
            params![
                &sync_vault_id_hex,
                recovery_admin_kp.public_key_b64(),
                &device_id,
                remote_head.key_epoch as i64,
                remote_head.recovery_epoch as i64,
                recovery_kem_kp.public_key_b64(),
                w_sign,
                w_admin,
                w_kem,
                worker_endpoint.trim(),
                &now,
            ],
        )?;
        for ((ep, prot), kek) in &unsealed_epochs {
            store_local_epoch_kek(&tx, &vmk, &sync_vault_id_hex, *ep, *prot, kek)?;
        }
        tx.commit()?;
    }

    // Publish a recovery commit (`recovery_epoch + 1`, `key_epoch + 1`) revoking all lost devices
    // and authorizing this replacement device!
    let next_seq = remote_head.head_seq + 1;
    let next_epoch = remote_head.key_epoch + 1;
    let next_rec_epoch = remote_head.recovery_epoch + 1;
    let next_ord = last_members.iter().map(|m| m.writer_ord).max().unwrap_or(0) + 1;
    for m in &mut last_members {
        if m.status == "active" {
            m.status = "revoked".into();
            m.revoked_at_seq = Some(next_seq);
        }
    }
    let recovered_member = MemberPublicRecord {
        device_id: device_id.clone(),
        display_name: display_name.trim().to_string(),
        platform: platform.trim().to_string(),
        writer_ord: next_ord,
        sign_pubkey_b64: sign_kp.public_key_b64(),
        admin_pubkey_b64: admin_kp.public_key_b64(),
        kem_pubkey_b64: kem_kp.public_key_b64(),
        status: "active".into(),
        added_at_seq: next_seq,
        revoked_at_seq: None,
    };
    last_members.push(recovered_member.clone());

    let new_norm_kek = LockedKey::random();
    let new_conf_kek = LockedKey::random();
    let bundles = vec![
        seal_epoch_kek_xwing(
            &derived_vid,
            &device_id,
            &kem_kp.public_key,
            next_epoch,
            0,
            None,
            &new_norm_kek,
        )?,
        seal_epoch_kek_xwing(
            &derived_vid,
            &device_id,
            &kem_kp.public_key,
            next_epoch,
            1,
            None,
            &new_conf_kek,
        )?,
        seal_epoch_kek_xwing(
            &derived_vid,
            OWNER_RECOVERY_RECIPIENT_ID,
            &recovery_kem_kp.public_key,
            next_epoch,
            0,
            None,
            &new_norm_kek,
        )?,
        seal_epoch_kek_xwing(
            &derived_vid,
            OWNER_RECOVERY_RECIPIENT_ID,
            &recovery_kem_kp.public_key,
            next_epoch,
            1,
            None,
            &new_conf_kek,
        )?,
    ];

    let now = now_iso();
    let mut rec_commit = CommitRecord {
        sync_vault_id_hex: sync_vault_id_hex.clone(),
        seq: next_seq,
        prev_commit_hash_hex: remote_head.head_commit_hash_hex.clone(),
        writer_id: OWNER_RECOVERY_RECIPIENT_ID.into(),
        commit_kind: "recovery".into(),
        key_epoch: next_epoch,
        recovery_epoch: next_rec_epoch,
        members: Some(last_members.clone()),
        epoch_manifests: vec![KeyEpochManifest {
            key_epoch: next_epoch,
            bundles,
            sealed_normal_subkeys_b64: None,
            sealed_conf_subkeys_b64: None,
        }],
        packs: Vec::new(),
        receipt: None,
        created_at: now.clone(),
        signature_b64: String::new(),
    };
    let rec_hash = sign_commit_record(&mut rec_commit, &recovery_admin_kp)?;
    let rec_hash_hex = security::bytes_to_hex(&rec_hash);

    let mut rec_head = SignedHead {
        sync_vault_id_hex: sync_vault_id_hex.clone(),
        root_trust_pubkey_b64: recovery_admin_kp.public_key_b64(),
        head_seq: next_seq,
        head_commit_hash_hex: rec_hash_hex.clone(),
        key_epoch: next_epoch,
        recovery_epoch: next_rec_epoch,
        min_checkpoint_seq: remote_head.min_checkpoint_seq,
        active_members: vec![recovered_member],
        updated_at: now,
        signer_device_id: OWNER_RECOVERY_RECIPIENT_ID.into(),
        signature_b64: String::new(),
    };
    sign_head_record(&mut rec_head, &recovery_admin_kp)?;

    transport.put_immutable(
        &commit_r2_key(&rec_hash_hex),
        &serde_json::to_vec(&rec_commit)?,
        Some(&recovery_signer),
    )?;
    match transport.cas_head(
        Some(&head_etag),
        &serde_json::to_vec(&rec_head)?,
        Some(&recovery_signer),
    )? {
        CasOutcome::Updated { .. } => {}
        CasOutcome::PreconditionFailed { .. } => {
            return Err(AppError::Conflict("CAS conflict during Shamir recovery".into()));
        }
    }

    pull_and_apply_remote(rt, transport, blob_policy, None)
}

fn adopt_synced_subkeys(
    rt: &mut VaultRuntime,
    ns: &SealedNormalSubkeys,
    cs: &SealedConfSubkeys,
) -> AppResult<()> {
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let vid = parse_hex_id_128(&ns.logical_vault_id_hex)?;
    let norm_raw = Zeroizing::new(
        B64URL
            .decode(&ns.normal_att_root_b64)
            .map_err(|_| AppError::Integrity("Corrupted normal_att_root".into()))?,
    );
    let conf_dek_raw = Zeroizing::new(
        B64URL
            .decode(&cs.conf_dek_b64)
            .map_err(|_| AppError::Integrity("Corrupted conf_dek".into()))?,
    );
    let conf_att_raw = Zeroizing::new(
        B64URL
            .decode(&cs.conf_att_root_b64)
            .map_err(|_| AppError::Integrity("Corrupted conf_att_root".into()))?,
    );
    let sub = GenerationSubkeys {
        logical_vault_id: vid,
        conf_dek: LockedKey::from_slice(&conf_dek_raw)?,
        normal_att_root: LockedKey::from_slice(&norm_raw)?,
        conf_att_root: LockedKey::from_slice(&conf_att_raw)?,
    };
    let was_conf_locked = rt.crypto.is_confidential_locked();
    let next_env = rt.envelope.with_imported_subkeys(&vmk, &sub)?;
    next_env.save(&rt.vault_dir)?;
    rt.envelope = next_env;

    if was_conf_locked {
        rt.crypto.set_unlocked_normal_only(
            vmk,
            sub.normal_att_root.clone(),
            sub.logical_vault_id,
            rt.envelope.device_id.clone(),
        );
        if let Some(db) = rt.db.as_mut() {
            db.logical_vault_id = sub.logical_vault_id;
            db.normal_att_root = sub.normal_att_root;
            db.conf_att_root = None;
        }
    } else {
        rt.crypto
            .set_unlocked_full(crate::vault_crypto::UnwrappedVaultKeys {
                vmk,
                conf_dek: sub.conf_dek,
                normal_att_root: sub.normal_att_root.clone(),
                conf_att_root: sub.conf_att_root.clone(),
                logical_vault_id: sub.logical_vault_id,
                device_id: rt.envelope.device_id.clone(),
            });
        if let Some(db) = rt.db.as_mut() {
            db.logical_vault_id = sub.logical_vault_id;
            db.normal_att_root = sub.normal_att_root;
            db.conf_att_root = Some(sub.conf_att_root);
        }
    }
    Ok(())
}

fn load_all_members(conn: &Connection) -> AppResult<Vec<MemberPublicRecord>> {
    let mut stmt = conn.prepare_cached(
        "SELECT device_id, display_name, platform, writer_ord, sign_pubkey_b64,
                admin_pubkey_b64, kem_pubkey_b64, status, added_at_seq, revoked_at_seq
         FROM sync_members ORDER BY writer_ord ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(MemberPublicRecord {
            device_id: r.get(0)?,
            display_name: r.get(1)?,
            platform: r.get(2)?,
            writer_ord: r.get::<_, i64>(3)? as u32,
            sign_pubkey_b64: r.get(4)?,
            admin_pubkey_b64: r.get(5)?,
            kem_pubkey_b64: r.get(6)?,
            status: r.get(7)?,
            added_at_seq: r.get::<_, i64>(8)? as u64,
            revoked_at_seq: r.get::<_, Option<i64>>(9)?.map(|v| v as u64),
        })
    })?;
    rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
}

// ---------- Full Sync Cycle (`sync_now` = Harvest -> Pull -> Merge -> Push) ----------

pub fn sync_now(
    rt: &mut VaultRuntime,
    transport: &dyn SyncTransport,
    blob_policy: BlobSyncPolicy,
) -> AppResult<SyncCycleReport> {
    rt.crypto.require_unlocked()?;
    ensure_not_quarantined(rt)?;
    require_no_join_replay(&rt.db()?.conn)?;

    // 1. Harvest local `sync_change_log` mutations into `sync_outbox` BEFORE pulling so concurrent
    //    local edits are visible to conflict detection & Causal-Frontier Editing-Peer Rescue!
    harvest_local_changes_to_outbox(rt)?;

    // 2. Pull & apply remote commits (handling anti-rollback, epoch keys, conflict backups, and rescue!)
    let mut report = pull_and_apply_remote(rt, transport, blob_policy, None)?;

    // 3. Drain any newly unsealed/unlocked pending Confidential inbox packs if ConfidentialSession is unlocked
    if !rt.crypto.is_confidential_locked() {
        report.applied_confidential_ops += drain_pending_confidential_inbox(rt, transport, blob_policy)?;
    }

    // 4. Push local `sync_outbox` (including any `RescueRestoreObject` ops generated during step 2!)
    //    with automatic 412 CAS retry!
    let (pushed_seq, extra_pulled) = push_pending_outbox(rt, transport, blob_policy)?;
    report.include_pull(extra_pulled);
    report.pushed_commit_seq = pushed_seq;
    report.head_seq = report.head_seq.max(pushed_seq.unwrap_or(0));
    if let Ok(db) = rt.db() {
        let _ = crate::cf_analytics::flush_ledger_after_sync(&db.conn);
    }

    Ok(report)
}

fn ensure_not_quarantined(rt: &mut VaultRuntime) -> AppResult<()> {
    let db = rt.db()?;
    let q: Option<String> = db
        .conn
        .prepare_cached("SELECT quarantined_reason FROM sync_vault_state WHERE id = 1")?
        .query_row([], |r| r.get(0))
        .optional()?
        .flatten();
    if let Some(reason) = q {
        return Err(AppError::Integrity(format!(
            "同期セキュリティ検疫により停止中: {reason}"
        )));
    }
    Ok(())
}

fn read_verified_head(conn: &Connection) -> AppResult<(u64, String)> {
    Ok(conn
        .prepare_cached("SELECT last_verified_head_seq, last_verified_head_hash FROM sync_vault_state WHERE id = 1")?
        .query_row([], |row| Ok((row.get::<_, i64>(0)? as u64, row.get(1)?)))?)
}

fn quarantine_sync_vault(conn: &Connection, reason: &str) -> AppResult<()> {
    conn.execute(
        "UPDATE sync_vault_state SET quarantined_reason = ?1, updated_at = ?2 WHERE id = 1",
        params![reason, now_iso()],
    )?;
    Ok(())
}

// ---------- Outbox Harvester ----------

fn read_kv_i64(conn: &Connection, key: &str) -> AppResult<i64> {
    Ok(conn
        .prepare_cached("SELECT value_json FROM app_settings WHERE key = ?1")?
        .query_row(params![key], |r| r.get::<_, String>(0))
        .optional()?
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0))
}

fn write_kv_str(conn: &Connection, key: &str, val: &str) -> AppResult<()> {
    conn.execute(
        "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?1, ?2, ?3)",
        params![key, val, now_iso()],
    )?;
    Ok(())
}

fn load_synced_normal_object_set(conn: &Connection) -> AppResult<HashSet<String>> {
    let raw: Option<String> = conn
        .prepare_cached("SELECT value_json FROM app_settings WHERE key = ?1")?
        .query_row(params![KV_SYNCED_NORMAL_OBJECTS], |r| r.get(0))
        .optional()?;
    Ok(raw
        .and_then(|s| serde_json::from_str::<HashSet<String>>(&s).ok())
        .unwrap_or_default())
}

fn save_synced_normal_object_set(conn: &Connection, set: &HashSet<String>) -> AppResult<()> {
    write_kv_str(conn, KV_SYNCED_NORMAL_OBJECTS, &serde_json::to_string(set)?)
}

fn load_uploaded_blob_set(conn: &Connection) -> AppResult<HashSet<String>> {
    let raw: Option<String> = conn
        .prepare_cached("SELECT value_json FROM app_settings WHERE key = ?1")?
        .query_row(params![KV_UPLOADED_BLOBS], |r| r.get(0))
        .optional()?;
    Ok(raw
        .and_then(|s| serde_json::from_str::<HashSet<String>>(&s).ok())
        .unwrap_or_default())
}

fn save_uploaded_blob_set(conn: &Connection, set: &HashSet<String>) -> AppResult<()> {
    write_kv_str(conn, KV_UPLOADED_BLOBS, &serde_json::to_string(set)?)
}

fn load_object_block_watermarks(conn: &Connection) -> AppResult<HashMap<String, String>> {
    let raw: Option<String> = conn
        .prepare_cached("SELECT value_json FROM app_settings WHERE key = ?1")?
        .query_row(params![KV_OBJECT_BLOCK_WATERMARKS], |r| r.get(0))
        .optional()?;
    Ok(raw
        .and_then(|s| serde_json::from_str::<HashMap<String, String>>(&s).ok())
        .unwrap_or_default())
}

fn save_object_block_watermarks(conn: &Connection, map: &HashMap<String, String>) -> AppResult<()> {
    write_kv_str(conn, KV_OBJECT_BLOCK_WATERMARKS, &serde_json::to_string(map)?)
}

pub fn harvest_local_changes_to_outbox(rt: &mut VaultRuntime) -> AppResult<usize> {
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let dek_opt = rt.crypto.dek().copied();
    let db = rt.db_mut()?;

    let Some((vid_hex, writer_id, mut next_op_seq)): Option<(String, String, u64)> = db
        .conn
        .prepare_cached(
            "SELECT sync_vault_id_hex, local_device_id, next_op_seq FROM sync_vault_state WHERE id = 1",
        )?
        .query_row([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get::<_, i64>(2)? as u64,
            ))
        })
        .optional()?
    else {
        return Ok(0);
    };

    let last_seq = read_kv_i64(&db.conn, KV_LAST_HARVESTED_SEQ)?;
    let changes: Vec<(i64, String, String, Option<String>, String, String)> = {
        let mut stmt = db.conn.prepare_cached(
            "SELECT seq, entity_type, entity_id, space_id, op, hlc
             FROM sync_change_log WHERE seq > ?1 ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map(params![last_seq], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    if changes.is_empty() {
        return Ok(0);
    }

    let observed_frontier = db.hlc.tick();
    let norm_domain_root = db.normal_att_root.clone();
    let conf_domain_root = db.conf_att_root.clone();
    let logical_vault_id = db.logical_vault_id;

    let mut synced_normal_objs = load_synced_normal_object_set(&db.conn)?;
    let uploaded_blobs = load_uploaded_blob_set(&db.conn)?;
    let mut block_watermarks = load_object_block_watermarks(&db.conn)?;
    let mut max_processed_seq = last_seq;
    let mut deferred_conf_changes: Vec<(String, String, Option<String>, String, String)> = Vec::new();
    let mut enqueued = 0usize;

    let tx = db.conn.transaction()?;
    for (seq, etype, eid, sid_opt, op_kind, op_hlc) in changes {
        max_processed_seq = max_processed_seq.max(seq);

        match (etype.as_str(), op_kind.as_str()) {
            ("space", "upsert") => {
                if let Some((name, icon, color, desc, hlc, cat, uat)) = tx
                    .prepare_cached(
                        "SELECT name, icon, color, description, hlc, created_at, updated_at FROM spaces WHERE id = ?1",
                    )?
                    .query_row(params![&eid], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, String>(5)?,
                            r.get::<_, String>(6)?,
                        ))
                    })
                    .optional()?
                {
                    let eff_hlc = if hlc.is_empty() { op_hlc } else { hlc };
                    let op = SyncOp::UpsertSpace {
                        id: eid.clone(),
                        name,
                        icon,
                        color,
                        description: desc,
                        hlc: eff_hlc.clone(),
                        created_at: cat,
                        updated_at: uat,
                    };
                    enqueue_outbox_op(
                        &tx,
                        &vmk,
                        &vid_hex,
                        &writer_id,
                        &mut next_op_seq,
                        0,
                        "space",
                        &eid,
                        Some(&eid),
                        &eff_hlc,
                        &observed_frontier,
                        &[],
                        &op,
                    )?;
                    enqueued += 1;
                }
            }
            ("space", "delete") => {
                enqueue_outbox_op(
                    &tx,
                    &vmk,
                    &vid_hex,
                    &writer_id,
                    &mut next_op_seq,
                    0,
                    "space",
                    &eid,
                    Some(&eid),
                    &op_hlc,
                    &observed_frontier,
                    &[],
                    &SyncOp::DeleteSpace {
                        space_id: eid.clone(),
                        deleted_hlc: op_hlc.clone(),
                    },
                )?;
                record_local_tombstone(&tx, "space", &eid, Some(&eid), &observed_frontier, &op_hlc)?;
                enqueued += 1;
            }
            ("object_type", "upsert") => {
                if let Some(op) = build_object_type_upsert_op(&tx, &eid, &op_hlc)? {
                    enqueue_outbox_op(
                        &tx,
                        &vmk,
                        &vid_hex,
                        &writer_id,
                        &mut next_op_seq,
                        0,
                        "object_type",
                        &eid,
                        sid_opt.as_deref(),
                        &op_hlc,
                        &observed_frontier,
                        &[],
                        &op,
                    )?;
                    enqueued += 1;
                }
            }
            ("object_type", "delete") => {
                enqueue_outbox_op(
                    &tx,
                    &vmk,
                    &vid_hex,
                    &writer_id,
                    &mut next_op_seq,
                    0,
                    "object_type",
                    &eid,
                    sid_opt.as_deref(),
                    &op_hlc,
                    &observed_frontier,
                    &[],
                    &SyncOp::DeleteObjectType {
                        type_id: eid.clone(),
                        deleted_hlc: op_hlc.clone(),
                    },
                )?;
                record_local_tombstone(
                    &tx,
                    "object_type",
                    &eid,
                    sid_opt.as_deref(),
                    &observed_frontier,
                    &op_hlc,
                )?;
                enqueued += 1;
            }
            ("tag", "upsert") => {
                if let Some((sid, name, color, desc, pinned, hlc, cat)) = tx
                    .prepare_cached(
                        "SELECT space_id, name, color, description, pinned, hlc, created_at FROM tags WHERE id = ?1",
                    )?
                    .query_row(params![&eid], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, i64>(4)? != 0,
                            r.get::<_, String>(5)?,
                            r.get::<_, String>(6)?,
                        ))
                    })
                    .optional()?
                {
                    let eff_hlc = if hlc.is_empty() { op_hlc } else { hlc };
                    enqueue_outbox_op(
                        &tx,
                        &vmk,
                        &vid_hex,
                        &writer_id,
                        &mut next_op_seq,
                        0,
                        "tag",
                        &eid,
                        Some(&sid),
                        &eff_hlc,
                        &observed_frontier,
                        &[],
                        &SyncOp::UpsertTag {
                            id: eid.clone(),
                            space_id: sid.clone(),
                            name,
                            color,
                            description: desc,
                            pinned,
                            hlc: eff_hlc.clone(),
                            created_at: cat,
                        },
                    )?;
                    enqueued += 1;
                }
            }
            ("tag", "delete") => {
                enqueue_outbox_op(
                    &tx,
                    &vmk,
                    &vid_hex,
                    &writer_id,
                    &mut next_op_seq,
                    0,
                    "tag",
                    &eid,
                    sid_opt.as_deref(),
                    &op_hlc,
                    &observed_frontier,
                    &[],
                    &SyncOp::DeleteTag {
                        tag_id: eid.clone(),
                        deleted_hlc: op_hlc.clone(),
                    },
                )?;
                record_local_tombstone(&tx, "tag", &eid, sid_opt.as_deref(), &observed_frontier, &op_hlc)?;
                enqueued += 1;
            }
            ("collection", "upsert") => {
                if let Some((sid, tid, name, desc, icon, color, hlc, cat, uat)) = tx
                    .prepare_cached(
                        "SELECT space_id, type_id, name, description, icon, color, hlc, created_at, updated_at FROM collections WHERE id = ?1",
                    )?
                    .query_row(params![&eid], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, Option<String>>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, String>(5)?,
                            r.get::<_, String>(6)?,
                            r.get::<_, String>(7)?,
                            r.get::<_, String>(8)?,
                        ))
                    })
                    .optional()?
                {
                    let eff_hlc = if hlc.is_empty() { op_hlc } else { hlc };
                    enqueue_outbox_op(
                        &tx,
                        &vmk,
                        &vid_hex,
                        &writer_id,
                        &mut next_op_seq,
                        0,
                        "collection",
                        &eid,
                        Some(&sid),
                        &eff_hlc,
                        &observed_frontier,
                        &[],
                        &SyncOp::UpsertCollection {
                            id: eid.clone(),
                            space_id: sid.clone(),
                            type_id: tid,
                            name,
                            description: desc,
                            icon,
                            color,
                            hlc: eff_hlc.clone(),
                            created_at: cat,
                            updated_at: uat,
                        },
                    )?;
                    enqueued += 1;
                }
            }
            ("collection", "delete") => {
                enqueue_outbox_op(
                    &tx,
                    &vmk,
                    &vid_hex,
                    &writer_id,
                    &mut next_op_seq,
                    0,
                    "collection",
                    &eid,
                    sid_opt.as_deref(),
                    &op_hlc,
                    &observed_frontier,
                    &[],
                    &SyncOp::DeleteCollection {
                        collection_id: eid.clone(),
                        deleted_hlc: op_hlc.clone(),
                    },
                )?;
                enqueued += 1;
            }
            ("saved_query", "upsert") => {
                if let Some((sid, name, desc, icon, vmode, fjson, hlc, cat, uat)) = tx
                    .prepare_cached(
                        "SELECT space_id, name, description, icon, view_mode, filter_json, hlc, created_at, updated_at FROM saved_queries WHERE id = ?1",
                    )?
                    .query_row(params![&eid], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, String>(5)?,
                            r.get::<_, String>(6)?,
                            r.get::<_, String>(7)?,
                            r.get::<_, String>(8)?,
                        ))
                    })
                    .optional()?
                {
                    let eff_hlc = if hlc.is_empty() { op_hlc } else { hlc };
                    enqueue_outbox_op(
                        &tx,
                        &vmk,
                        &vid_hex,
                        &writer_id,
                        &mut next_op_seq,
                        0,
                        "saved_query",
                        &eid,
                        Some(&sid),
                        &eff_hlc,
                        &observed_frontier,
                        &[],
                        &SyncOp::UpsertSavedQuery {
                            id: eid.clone(),
                            space_id: sid.clone(),
                            name,
                            description: desc,
                            icon,
                            view_mode: vmode,
                            filter_json: fjson,
                            hlc: eff_hlc.clone(),
                            created_at: cat,
                            updated_at: uat,
                        },
                    )?;
                    enqueued += 1;
                }
            }
            ("saved_query", "delete") => {
                enqueue_outbox_op(
                    &tx,
                    &vmk,
                    &vid_hex,
                    &writer_id,
                    &mut next_op_seq,
                    0,
                    "saved_query",
                    &eid,
                    sid_opt.as_deref(),
                    &op_hlc,
                    &observed_frontier,
                    &[],
                    &SyncOp::DeleteSavedQuery {
                        query_id: eid.clone(),
                        deleted_hlc: op_hlc.clone(),
                    },
                )?;
                enqueued += 1;
            }
            ("object_template", "upsert") => {
                if let Some(op) = build_template_upsert_op(&tx, &eid, &op_hlc)? {
                    enqueue_outbox_op(
                        &tx,
                        &vmk,
                        &vid_hex,
                        &writer_id,
                        &mut next_op_seq,
                        0,
                        "object_template",
                        &eid,
                        sid_opt.as_deref(),
                        &op_hlc,
                        &observed_frontier,
                        &[],
                        &op,
                    )?;
                    enqueued += 1;
                }
            }
            ("object_template", "delete") => {
                enqueue_outbox_op(
                    &tx,
                    &vmk,
                    &vid_hex,
                    &writer_id,
                    &mut next_op_seq,
                    0,
                    "object_template",
                    &eid,
                    sid_opt.as_deref(),
                    &op_hlc,
                    &observed_frontier,
                    &[],
                    &SyncOp::DeleteTemplate {
                        template_id: eid.clone(),
                        deleted_hlc: op_hlc.clone(),
                    },
                )?;
                enqueued += 1;
            }
            ("blob", "upsert") => {
                if let Some((sid, prot, byte_len, disk_len, suite_id, wdek, key_ver, hmac_vec, hlc, cat)) = tx
                    .prepare_cached(
                        "SELECT space_id, protection, byte_len, disk_len, suite_id, wrapped_dek, key_ver, content_hmac, hlc, created_at
                         FROM blobs WHERE blob_id = ?1 AND state = 'ready' AND local_state = 'ready'",
                    )?
                    .query_row(params![&eid], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, i64>(1)? as u8,
                            r.get::<_, i64>(2)? as u64,
                            r.get::<_, i64>(3)? as u64,
                            r.get::<_, i64>(4)? as u8,
                            r.get::<_, String>(5)?,
                            r.get::<_, i64>(6)? as u32,
                            r.get::<_, Vec<u8>>(7)?,
                            r.get::<_, String>(8)?,
                            r.get::<_, String>(9)?,
                        ))
                    })
                    .optional()?
                {
                    let root = if prot == 1 {
                        let Some(ref cr) = conf_domain_root else {
                            deferred_conf_changes.push((etype, eid, sid_opt, op_kind, op_hlc));
                            continue;
                        };
                        cr
                    } else {
                        &norm_domain_root
                    };
                    let dom = DomainAttachmentKeys::derive(root, &logical_vault_id, &sid, prot);
                    let raw_dek = dom.unwrap_dek(&eid, key_ver, &wdek)?;
                    let eff_hlc = if hlc.is_empty() { op_hlc } else { hlc };
                    enqueue_outbox_op(
                        &tx,
                        &vmk,
                        &vid_hex,
                        &writer_id,
                        &mut next_op_seq,
                        prot,
                        "blob",
                        &eid,
                        Some(&sid),
                        &eff_hlc,
                        &observed_frontier,
                        std::slice::from_ref(&eid),
                        &SyncOp::UpsertBlob {
                            blob_id: eid.clone(),
                            space_id: sid.clone(),
                            protection: prot,
                            byte_len,
                            disk_len,
                            suite_id,
                            raw_blob_dek_b64: B64URL.encode(raw_dek.as_bytes()),
                            content_hmac_b64: B64URL.encode(&hmac_vec),
                            hlc: eff_hlc.clone(),
                            created_at: cat,
                        },
                    )?;
                    enqueued += 1;
                }
            }
            ("file_asset", "upsert") => {
                if let Some((sid, prot, bid, dname, ext, mhint, pkind, zone, hlc, cat, uat)) = tx
                    .prepare_cached(
                        "SELECT space_id, protection, blob_id, display_name, original_ext, mime_hint, preview_kind, origin_zone, hlc, created_at, updated_at
                         FROM file_assets WHERE id = ?1",
                    )?
                    .query_row(params![&eid], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, i64>(1)? as u8,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, String>(5)?,
                            r.get::<_, String>(6)?,
                            r.get::<_, i64>(7)? as u8,
                            r.get::<_, String>(8)?,
                            r.get::<_, String>(9)?,
                            r.get::<_, String>(10)?,
                        ))
                    })
                    .optional()?
                {
                    let plain_name = if prot == 1 {
                        let Some(ref cr) = conf_domain_root else {
                            deferred_conf_changes.push((etype, eid, sid_opt, op_kind, op_hlc));
                            continue;
                        };
                        let dom = DomainAttachmentKeys::derive(cr, &logical_vault_id, &sid, 1);
                        dom.decrypt_meta_str(&eid, "display_name", &dname)?
                    } else {
                        dname
                    };
                    let eff_hlc = if hlc.is_empty() { op_hlc } else { hlc };
                    enqueue_outbox_op(
                        &tx,
                        &vmk,
                        &vid_hex,
                        &writer_id,
                        &mut next_op_seq,
                        prot,
                        "file_asset",
                        &eid,
                        Some(&sid),
                        &eff_hlc,
                        &observed_frontier,
                        std::slice::from_ref(&bid),
                        &SyncOp::UpsertFileAsset {
                            id: eid.clone(),
                            space_id: sid.clone(),
                            protection: prot,
                            blob_id: bid.clone(),
                            plain_display_name: plain_name,
                            original_ext: ext,
                            mime_hint: mhint,
                            preview_kind: pkind,
                            origin_zone: zone,
                            hlc: eff_hlc.clone(),
                            created_at: cat,
                            updated_at: uat,
                        },
                    )?;
                    enqueued += 1;
                }
            }
            ("object", "upsert") => {
                let is_conf_opt: Option<(String, bool, i64)> = tx
                    .prepare_cached(
                        "SELECT space_id, is_confidential, declassify_epoch FROM objects WHERE id = ?1",
                    )?
                    .query_row(params![&eid], |r| {
                        Ok((r.get(0)?, r.get::<_, i64>(1)? != 0, r.get(2)?))
                    })
                    .optional()?;
                let Some((sid, is_conf, decl_ep)) = is_conf_opt else {
                    continue;
                };
                if is_conf && dek_opt.is_none() {
                    deferred_conf_changes.push((etype, eid, sid_opt, op_kind, op_hlc));
                    continue;
                }
                let mut just_promoted_conf = false;
                if is_conf && synced_normal_objs.remove(&eid) {
                    just_promoted_conf = true;
                    block_watermarks.remove(&eid);
                    // Promoted from Normal -> Confidential! Scrub stale Normal copy on all peers!
                    enqueue_outbox_op(
                        &tx,
                        &vmk,
                        &vid_hex,
                        &writer_id,
                        &mut next_op_seq,
                        0,
                        "object",
                        &eid,
                        Some(&sid),
                        &op_hlc,
                        &observed_frontier,
                        &[],
                        &SyncOp::MaskAsConfidential {
                            object_id: eid.clone(),
                            space_id: sid.clone(),
                            promote_hlc: op_hlc.clone(),
                            declassify_epoch: decl_ep,
                        },
                    )?;
                    enqueued += 1;
                } else if !is_conf {
                    synced_normal_objs.insert(eid.clone());
                }

                let (obj_op, blk_ops, blob_deps) =
                    build_full_object_and_block_ops(&tx, &eid, dek_opt.as_ref(), &op_hlc)?;
                let prot = u8::from(is_conf);
                let unpushed_blob_deps: Vec<String> = if just_promoted_conf {
                    blob_deps.clone()
                } else {
                    blob_deps
                        .iter()
                        .filter(|b| !uploaded_blobs.contains(*b))
                        .cloned()
                        .collect()
                };
                // Only emit dependent blob/file_asset ops for blobs not yet confirmed on R2 (or newly promoted)!
                for (b_op_kind, b_id, b_op, b_deps) in build_dependent_asset_ops(
                    &tx,
                    &sid,
                    prot,
                    &unpushed_blob_deps,
                    &norm_domain_root,
                    conf_domain_root.as_ref(),
                    &logical_vault_id,
                    &op_hlc,
                )? {
                    enqueue_outbox_op(
                        &tx,
                        &vmk,
                        &vid_hex,
                        &writer_id,
                        &mut next_op_seq,
                        prot,
                        b_op_kind,
                        &b_id,
                        Some(&sid),
                        &op_hlc,
                        &observed_frontier,
                        &b_deps,
                        &b_op,
                    )?;
                    enqueued += 1;
                }

                enqueue_outbox_op(
                    &tx,
                    &vmk,
                    &vid_hex,
                    &writer_id,
                    &mut next_op_seq,
                    prot,
                    "object",
                    &eid,
                    Some(&sid),
                    &op_hlc,
                    &observed_frontier,
                    &unpushed_blob_deps,
                    &obj_op,
                )?;
                enqueued += 1;

                // Delta Block Harvesting: only emit blocks modified after `prev_watermark_hlc`!
                let prev_wm = if just_promoted_conf {
                    None
                } else {
                    block_watermarks.get(&eid).cloned()
                };
                let mut max_blk_hlc = prev_wm.clone().unwrap_or_default();
                for (bid, bop) in blk_ops {
                    let blk_eff_hlc = match &bop {
                        SyncOp::UpsertBlock {
                            placement_hlc,
                            content_hlc,
                            ..
                        } => {
                            if compare_hlc(placement_hlc, content_hlc).is_ge() {
                                placement_hlc.clone()
                            } else {
                                content_hlc.clone()
                            }
                        }
                        _ => op_hlc.clone(),
                    };
                    if compare_hlc(&blk_eff_hlc, &max_blk_hlc).is_gt() {
                        max_blk_hlc = blk_eff_hlc.clone();
                    }
                    let should_emit = prev_wm
                        .as_deref()
                        .is_none_or(|wm| wm.is_empty() || compare_hlc(&blk_eff_hlc, wm).is_gt());
                    if should_emit {
                        enqueue_outbox_op(
                            &tx,
                            &vmk,
                            &vid_hex,
                            &writer_id,
                            &mut next_op_seq,
                            prot,
                            "block",
                            &bid,
                            Some(&sid),
                            &op_hlc,
                            &observed_frontier,
                            &[],
                            &bop,
                        )?;
                        enqueued += 1;
                    }
                }
                if !max_blk_hlc.is_empty() {
                    block_watermarks.insert(eid.clone(), max_blk_hlc);
                }
            }
            ("object", "delete") => {
                synced_normal_objs.remove(&eid);
                block_watermarks.remove(&eid);
                tx.execute(
                    "DELETE FROM sync_outbox WHERE published_commit_seq IS NULL AND entity_type = 'object' AND entity_id = ?1 AND op_kind = 'upsert_object'",
                    params![&eid],
                )?;
                // Emit PurgeObject in Normal (and Confidential if unlocked/applicable; Normal PurgeObject
                // cleans up any Normal or Confidential object ID across peers!)
                enqueue_outbox_op(
                    &tx,
                    &vmk,
                    &vid_hex,
                    &writer_id,
                    &mut next_op_seq,
                    0,
                    "object",
                    &eid,
                    sid_opt.as_deref(),
                    &op_hlc,
                    &observed_frontier,
                    &[],
                    &SyncOp::PurgeObject {
                        object_id: eid.clone(),
                        space_id: sid_opt.clone(),
                        observed_frontier_hlc: observed_frontier.clone(),
                        deleted_hlc: op_hlc.clone(),
                    },
                )?;
                record_local_tombstone(
                    &tx,
                    "object",
                    &eid,
                    sid_opt.as_deref(),
                    &observed_frontier,
                    &op_hlc,
                )?;
                enqueued += 1;
            }
            ("block", "delete") => {
                tx.execute(
                    "DELETE FROM sync_outbox WHERE published_commit_seq IS NULL AND entity_type = 'block' AND entity_id = ?1 AND op_kind = 'upsert_block'",
                    params![&eid],
                )?;
                // Handled either alongside object update or standalone block delete
                enqueue_outbox_op(
                    &tx,
                    &vmk,
                    &vid_hex,
                    &writer_id,
                    &mut next_op_seq,
                    0,
                    "block",
                    &eid,
                    sid_opt.as_deref(),
                    &op_hlc,
                    &observed_frontier,
                    &[],
                    &SyncOp::DeleteBlock {
                        block_id: eid.clone(),
                        object_id: String::new(),
                        deleted_hlc: op_hlc.clone(),
                    },
                )?;
                enqueued += 1;
            }
            _ => {}
        }
    }

    write_kv_str(&tx, KV_LAST_HARVESTED_SEQ, &max_processed_seq.to_string())?;
    save_synced_normal_object_set(&tx, &synced_normal_objs)?;
    save_object_block_watermarks(&tx, &block_watermarks)?;
    // Re-insert any confidential changes that could not be harvested while ConfidentialSession was locked
    for (et, eid, sid, ok, hlc) in deferred_conf_changes {
        let op = if ok == "delete" {
            crate::sync_primitives::ChangeOp::Delete
        } else {
            crate::sync_primitives::ChangeOp::Upsert
        };
        crate::sync_primitives::record_sync_change_conn(&tx, &et, &eid, sid.as_deref(), op, &hlc)?;
    }
    tx.execute(
        "UPDATE sync_vault_state SET next_op_seq = ?1, updated_at = ?2 WHERE id = 1",
        params![next_op_seq as i64, now_iso()],
    )?;
    tx.commit()?;
    Ok(enqueued)
}

#[allow(clippy::too_many_arguments)]
fn enqueue_outbox_op(
    conn: &Connection,
    vmk: &LockedKey,
    sync_vault_id_hex: &str,
    writer_id: &str,
    next_op_seq: &mut u64,
    protection: u8,
    entity_type: &str,
    entity_id: &str,
    space_id: Option<&str>,
    op_hlc: &str,
    observed_hlc: &str,
    blob_deps: &[String],
    op: &SyncOp,
) -> AppResult<()> {
    let kind_name = op_kind_name(op);
    if kind_name.starts_with("upsert_") {
        // Coalesce any unpublished older upsert for the exact same `(entity_type, entity_id, protection)`!
        conn.execute(
            "DELETE FROM sync_outbox
             WHERE published_commit_seq IS NULL
               AND entity_type = ?1
               AND entity_id = ?2
               AND protection = ?3
               AND op_kind = ?4",
            params![entity_type, entity_id, i64::from(protection), kind_name],
        )?;
    }

    let op_seq = *next_op_seq;
    *next_op_seq += 1;
    let edit_id = new_id();
    let mut op_secret_nonce = [0u8; 32];
    OsRng.fill_bytes(&mut op_secret_nonce);
    let op_bytes = serde_json::to_vec(op)?;
    let commitment = compute_op_commitment(&op_secret_nonce, &op_bytes);
    let aad = format!("gapacities.v3.outbox:{sync_vault_id_hex}:{writer_id}:{op_seq}:{protection}");
    let payload_enc = security::encrypt_bytes_to_token(vmk.as_bytes(), &op_bytes, aad.as_bytes())?;

    conn.execute(
        "INSERT INTO sync_outbox (
            writer_id, op_seq, edit_id, protection, entity_type, entity_id, space_id,
            op_kind, op_hlc, observed_hlc, op_secret_nonce_b64, op_commitment_hex,
            payload_enc, blob_deps_json, published_commit_seq, created_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, NULL, ?15)",
        params![
            writer_id,
            op_seq as i64,
            &edit_id,
            i64::from(protection),
            entity_type,
            entity_id,
            space_id,
            kind_name,
            op_hlc,
            observed_hlc,
            B64URL.encode(op_secret_nonce),
            security::bytes_to_hex(&commitment),
            payload_enc,
            serde_json::to_string(blob_deps)?,
            now_iso(),
        ],
    )?;
    Ok(())
}

fn op_kind_name(op: &SyncOp) -> &'static str {
    match op {
        SyncOp::UpsertSpace { .. } => "upsert_space",
        SyncOp::DeleteSpace { .. } => "delete_space",
        SyncOp::UpsertObjectType { .. } => "upsert_object_type",
        SyncOp::DeleteObjectType { .. } => "delete_object_type",
        SyncOp::UpsertTag { .. } => "upsert_tag",
        SyncOp::DeleteTag { .. } => "delete_tag",
        SyncOp::UpsertCollection { .. } => "upsert_collection",
        SyncOp::DeleteCollection { .. } => "delete_collection",
        SyncOp::UpsertSavedQuery { .. } => "upsert_saved_query",
        SyncOp::DeleteSavedQuery { .. } => "delete_saved_query",
        SyncOp::UpsertTemplate { .. } => "upsert_template",
        SyncOp::DeleteTemplate { .. } => "delete_template",
        SyncOp::UpsertBlob { .. } => "upsert_blob",
        SyncOp::UpsertFileAsset { .. } => "upsert_file_asset",
        SyncOp::UpsertObject { .. } => "upsert_object",
        SyncOp::UpsertBlock { .. } => "upsert_block",
        SyncOp::DeleteBlock { .. } => "delete_block",
        SyncOp::MaskAsConfidential { .. } => "mask_confidential",
        SyncOp::PurgeObject { .. } => "purge_object",
        SyncOp::RescueRestoreObject { .. } => "rescue_restore_object",
    }
}

fn record_local_tombstone(
    conn: &Connection,
    entity_type: &str,
    entity_id: &str,
    space_id: Option<&str>,
    observed_frontier_hlc: &str,
    deleted_hlc: &str,
) -> AppResult<()> {
    conn.execute(
        "INSERT OR REPLACE INTO sync_tombstones (
            entity_type, entity_id, space_id, observed_frontier_hlc, deleted_hlc, op_id, created_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            entity_type,
            entity_id,
            space_id,
            observed_frontier_hlc,
            deleted_hlc,
            new_id(),
            now_iso(),
        ],
    )?;
    Ok(())
}

fn build_object_type_upsert_op(
    conn: &Connection,
    type_id: &str,
    fallback_hlc: &str,
) -> AppResult<Option<SyncOp>> {
    conn.prepare_cached(
        "SELECT space_id, slug, name, plural_name, description, icon, color, layout,
                is_builtin, sort_order, properties_schema, schema_hlcs_json, ui_config_json,
                default_template_id, hlc, created_at, updated_at
         FROM object_types WHERE id = ?1",
    )?
    .query_row(params![type_id], |r| {
        let pschema_str: String = r.get(10)?;
        let pschema: Vec<PropertyDefinition> = serde_json::from_str(&pschema_str).unwrap_or_default();
        let hlc: String = r.get(14)?;
        Ok(SyncOp::UpsertObjectType {
            id: type_id.to_string(),
            space_id: r.get(0)?,
            slug: r.get(1)?,
            name: r.get(2)?,
            plural_name: r.get(3)?,
            description: r.get(4)?,
            icon: r.get(5)?,
            color: r.get(6)?,
            layout: r.get(7)?,
            is_builtin: r.get::<_, i64>(8)? != 0,
            sort_order: r.get(9)?,
            properties_schema: pschema,
            schema_hlcs_json: r.get(11)?,
            ui_config_json: r.get(12)?,
            default_template_id: r.get(13)?,
            hlc: if hlc.is_empty() {
                fallback_hlc.to_string()
            } else {
                hlc
            },
            created_at: r.get(15)?,
            updated_at: r.get(16)?,
        })
    })
    .optional()
    .map_err(AppError::from)
}

fn build_template_upsert_op(
    conn: &Connection,
    tpl_id: &str,
    fallback_hlc: &str,
) -> AppResult<Option<SyncOp>> {
    conn.prepare_cached(
        "SELECT space_id, type_id, name, description, icon, default_title, subtitle,
                cover_color, cover_media_id, wide_mode, properties_json, tag_ids_json,
                collection_ids_json, blocks_json, sort_order, hlc, created_at, updated_at
         FROM object_templates WHERE id = ?1",
    )?
    .query_row(params![tpl_id], |r| {
        let hlc: String = r.get(15)?;
        Ok(SyncOp::UpsertTemplate {
            id: tpl_id.to_string(),
            space_id: r.get(0)?,
            type_id: r.get(1)?,
            name: r.get(2)?,
            description: r.get(3)?,
            icon: r.get(4)?,
            default_title: r.get(5)?,
            subtitle: r.get(6)?,
            cover_color: r.get(7)?,
            cover_media_id: r.get(8)?,
            wide_mode: r.get::<_, i64>(9)? != 0,
            properties_json: r.get(10)?,
            tag_ids_json: r.get(11)?,
            collection_ids_json: r.get(12)?,
            blocks_json: r.get(13)?,
            sort_order: r.get(14)?,
            hlc: if hlc.is_empty() {
                fallback_hlc.to_string()
            } else {
                hlc
            },
            created_at: r.get(16)?,
            updated_at: r.get(17)?,
        })
    })
    .optional()
    .map_err(AppError::from)
}

fn decrypt_if_conf(
    is_conf: bool,
    dek: Option<&[u8; 32]>,
    obj_id: &str,
    field: &str,
    raw: &str,
) -> AppResult<String> {
    if is_conf && security::is_encrypted_token(raw) {
        let k = dek.ok_or(AppError::VaultLocked)?;
        crate::db::decrypt_field_if_encrypted(Some(k), obj_id, field, raw)
    } else {
        Ok(raw.to_string())
    }
}

fn build_full_object_and_block_ops(
    conn: &Connection,
    object_id: &str,
    dek: Option<&[u8; 32]>,
    fallback_hlc: &str,
) -> AppResult<(SyncOp, Vec<(String, SyncOp)>, Vec<String>)> {
    let (
        sid,
        tid,
        raw_title,
        raw_sub,
        icon,
        cover_color,
        cover_media,
        wide,
        ddate,
        curl,
        raw_props,
        prop_hlcs,
        pinned,
        is_conf,
        decl_ep,
        del_at,
        hlc,
        cday,
        cat,
        uat,
    ) = conn
        .prepare_cached(
            "SELECT space_id, type_id, title, subtitle, icon, cover_color, cover_media_id,
                    wide_mode, daily_date, canonical_url, properties_json, prop_hlcs_json,
                    pinned, is_confidential, declassify_epoch, deleted_at, hlc, created_day,
                    created_at, updated_at
             FROM objects WHERE id = ?1",
        )?
        .query_row(params![object_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, i64>(7)? != 0,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, String>(10)?,
                r.get::<_, String>(11)?,
                r.get::<_, i64>(12)? != 0,
                r.get::<_, i64>(13)? != 0,
                r.get::<_, i64>(14)?,
                r.get::<_, Option<String>>(15)?,
                r.get::<_, String>(16)?,
                r.get::<_, String>(17)?,
                r.get::<_, String>(18)?,
                r.get::<_, String>(19)?,
            ))
        })?;

    let plain_title = decrypt_if_conf(is_conf, dek, object_id, "title", &raw_title)?;
    let plain_sub = decrypt_if_conf(is_conf, dek, object_id, "subtitle", &raw_sub)?;
    let plain_props = decrypt_if_conf(is_conf, dek, object_id, "properties", &raw_props)?;

    let tag_ids: Vec<String> = {
        let mut s = conn
            .prepare_cached("SELECT tag_id FROM object_tags WHERE object_id = ?1 ORDER BY tag_id ASC")?;
        let rows = s.query_map(params![object_id], |r| r.get(0))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    let collection_ids: Vec<String> = {
        let mut s = conn.prepare_cached(
            "SELECT collection_id FROM collection_objects WHERE object_id = ?1 ORDER BY collection_id ASC",
        )?;
        let rows = s.query_map(params![object_id], |r| r.get(0))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    let blob_deps: Vec<String> = {
        let mut s = conn.prepare_cached(
            "SELECT DISTINCT a.blob_id
             FROM object_asset_refs r
             JOIN file_assets a ON a.id = r.asset_id
             JOIN blobs b ON b.blob_id = a.blob_id
             WHERE r.object_id = ?1 AND b.local_state = 'ready'",
        )?;
        let rows = s.query_map(params![object_id], |r| r.get(0))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    let eff_obj_hlc = if hlc.is_empty() {
        fallback_hlc.to_string()
    } else {
        hlc
    };

    let obj_op = SyncOp::UpsertObject {
        id: object_id.to_string(),
        space_id: sid.clone(),
        type_id: tid,
        plain_title,
        plain_subtitle: plain_sub,
        icon,
        cover_color,
        cover_media_id: cover_media,
        wide_mode: wide,
        daily_date: ddate,
        canonical_url: curl,
        plain_properties_json: plain_props,
        prop_hlcs_json: prop_hlcs,
        pinned,
        is_confidential: is_conf,
        declassify_epoch: decl_ep,
        deleted_at: del_at,
        tag_ids,
        collection_ids,
        hlc: eff_obj_hlc.clone(),
        created_day: cday,
        created_at: cat,
        updated_at: uat,
    };

    let mut bstmt = conn.prepare_cached(
        "SELECT id, sort_key, block_type, content, props_json,
                placement_hlc, content_hlc, hlc, created_at, updated_at
         FROM blocks WHERE object_id = ?1 ORDER BY sort_key ASC, id ASC",
    )?;
    let brows: Vec<(
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
    )> = bstmt
        .query_map(params![object_id], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let mut blk_ops = Vec::with_capacity(brows.len());
    for (bid, skey, btype, raw_c, raw_p, phlc, chlc, bhlc, bcat, buat) in brows {
        let plain_c = decrypt_if_conf(is_conf, dek, object_id, "block_content", &raw_c)?;
        let plain_p = decrypt_if_conf(is_conf, dek, object_id, "block_props", &raw_p)?;
        let eff_base = if bhlc.is_empty() { &eff_obj_hlc } else { &bhlc };
        let eff_phlc = if phlc.is_empty() {
            eff_base.to_string()
        } else {
            phlc
        };
        let eff_chlc = if chlc.is_empty() {
            eff_base.to_string()
        } else {
            chlc
        };
        blk_ops.push((
            bid.clone(),
            SyncOp::UpsertBlock {
                id: bid,
                object_id: object_id.to_string(),
                space_id: sid.clone(),
                parent_block_id: None,
                sort_key: skey,
                block_type: btype,
                plain_content: plain_c,
                plain_props_json: plain_p,
                placement_hlc: eff_phlc,
                content_hlc: eff_chlc,
                is_confidential: is_conf,
                created_at: bcat,
                updated_at: buat,
            },
        ));
    }

    Ok((obj_op, blk_ops, blob_deps))
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn build_dependent_asset_ops(
    conn: &Connection,
    space_id: &str,
    protection: u8,
    blob_ids: &[String],
    norm_root: &LockedKey,
    conf_root: Option<&LockedKey>,
    logical_vault_id: &[u8; 16],
    fallback_hlc: &str,
) -> AppResult<Vec<(&'static str, String, SyncOp, Vec<String>)>> {
    let mut out = Vec::new();
    if blob_ids.is_empty() {
        return Ok(out);
    }
    let root = if protection == 1 {
        let Some(cr) = conf_root else {
            return Ok(out);
        };
        cr
    } else {
        norm_root
    };
    let dom = DomainAttachmentKeys::derive(root, logical_vault_id, space_id, protection);

    for bid in blob_ids {
        if let Some((blen, dlen, sid_u8, wdek, kver, hmac_vec, hlc, cat)) = conn
            .prepare_cached(
                "SELECT byte_len, disk_len, suite_id, wrapped_dek, key_ver, content_hmac, hlc, created_at
                 FROM blobs WHERE blob_id = ?1 AND protection = ?2 AND local_state = 'ready'",
            )?
            .query_row(params![bid, i64::from(protection)], |r| {
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get::<_, i64>(1)? as u64,
                    r.get::<_, i64>(2)? as u8,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)? as u32,
                    r.get::<_, Vec<u8>>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                ))
            })
            .optional()?
        {
            let raw_dek = dom.unwrap_dek(bid, kver, &wdek)?;
            out.push((
                "blob",
                bid.clone(),
                SyncOp::UpsertBlob {
                    blob_id: bid.clone(),
                    space_id: space_id.to_string(),
                    protection,
                    byte_len: blen,
                    disk_len: dlen,
                    suite_id: sid_u8,
                    raw_blob_dek_b64: B64URL.encode(raw_dek.as_bytes()),
                    content_hmac_b64: B64URL.encode(&hmac_vec),
                    hlc: if hlc.is_empty() {
                        fallback_hlc.to_string()
                    } else {
                        hlc
                    },
                    created_at: cat,
                },
                vec![bid.clone()],
            ));

            let mut astmt = conn.prepare_cached(
                "SELECT id, display_name, original_ext, mime_hint, preview_kind, origin_zone, hlc, created_at, updated_at
                 FROM file_assets WHERE blob_id = ?1 AND protection = ?2",
            )?;
            let arows: Vec<(String, String, String, String, String, u8, String, String, String)> =
                astmt
                    .query_map(params![bid, i64::from(protection)], |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get::<_, i64>(5)? as u8,
                            r.get(6)?,
                            r.get(7)?,
                            r.get(8)?,
                        ))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
            for (aid, dname, ext, mhint, pkind, zone, ahlc, acat, auat) in arows {
                let plain_name = if protection == 1 {
                    dom.decrypt_meta_str(&aid, "display_name", &dname)?
                } else {
                    dname
                };
                out.push((
                    "file_asset",
                    aid.clone(),
                    SyncOp::UpsertFileAsset {
                        id: aid,
                        space_id: space_id.to_string(),
                        protection,
                        blob_id: bid.clone(),
                        plain_display_name: plain_name,
                        original_ext: ext,
                        mime_hint: mhint,
                        preview_kind: pkind,
                        origin_zone: zone,
                        hlc: if ahlc.is_empty() {
                            fallback_hlc.to_string()
                        } else {
                            ahlc
                        },
                        created_at: acat,
                        updated_at: auat,
                    },
                    vec![bid.clone()],
                ));
            }
        }
    }
    Ok(out)
}

// ---------- Push Engine (Blob-Before-Commit + PADME Packs + 412 CAS Retry) ----------

fn push_pending_outbox(
    rt: &mut VaultRuntime,
    transport: &dyn SyncTransport,
    blob_policy: BlobSyncPolicy,
) -> AppResult<(Option<u64>, SyncCycleReport)> {
    let mut cumulative_pull = SyncCycleReport::default();
    let mut last_pushed_seq: Option<u64> = None;

    // Drain all pending outbox operations in <= 512-op batches so large initial vaults push completely in 1 call!
    loop {
        let mut batch_committed = false;

        for _attempt in 0..8 {
            let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
            let vault_dir = rt.vault_dir.clone();

            let (local_keys, cur_epoch, rec_epoch, min_ckpt, local_head, mut uploaded_blobs, pending_rows) = {
                let db = rt.db()?;
                let lk = load_local_device_keys(&db.conn, &vmk)?;
                let (ep, rep, mckpt): (u64, u64, u64) = db
                    .conn
                    .prepare_cached(
                        "SELECT current_key_epoch, recovery_epoch, min_checkpoint_seq FROM sync_vault_state WHERE id = 1",
                    )?
                    .query_row([], |r| {
                        Ok((
                            r.get::<_, i64>(0)? as u64,
                            r.get::<_, i64>(1)? as u64,
                            r.get::<_, i64>(2)? as u64,
                        ))
                    })?;
                let uploaded = load_uploaded_blob_set(&db.conn)?;

                let mut stmt = db.conn.prepare_cached(
                    "SELECT writer_id, op_seq, edit_id, protection, op_hlc, observed_hlc,
                            op_secret_nonce_b64, payload_enc, blob_deps_json
                     FROM sync_outbox
                     WHERE published_commit_seq IS NULL
                     ORDER BY op_seq ASC
                     LIMIT 512",
                )?;
                let rows: Vec<(String, u64, String, u8, String, String, String, String, String)> = stmt
                    .query_map([], |r| {
                        Ok((
                            r.get(0)?,
                            r.get::<_, i64>(1)? as u64,
                            r.get(2)?,
                            r.get::<_, i64>(3)? as u8,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                            r.get(8)?,
                        ))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                (lk, ep, rep, mckpt, read_verified_head(&db.conn)?, uploaded, rows)
            };

            if pending_rows.is_empty() {
                return Ok((last_pushed_seq, cumulative_pull));
            }

            // Enforce 90% R2 Free Tier Upload Hard Brake before pushing new blobs/packs
            {
                let mut est_blob_bytes = 0u64;
                let mut est_class_a = 3u64; // pack(s) + commit + head CAS
                let mut seen_pending_blobs = HashSet::new();
                for (_, _, _, _, _, _, _, _, deps_json) in &pending_rows {
                    let deps: Vec<String> = serde_json::from_str(deps_json).unwrap_or_default();
                    for bid in deps {
                        if !uploaded_blobs.contains(&bid) && seen_pending_blobs.insert(bid.clone())
                            && let Ok(gpath) = blob_store::gblob_path(&vault_dir, &bid)
                            && let Ok(meta) = fs::metadata(&gpath)
                        {
                            let len = meta.len();
                            est_blob_bytes = est_blob_bytes.saturating_add(len);
                            let parts = len.div_ceil(MULTIPART_PART_BYTES as u64).max(1);
                            est_class_a = est_class_a
                                .saturating_add(parts + if len > MULTIPART_PART_BYTES as u64 { 2 } else { 0 });
                        }
                    }
                }
                let est_pack_bytes = ((pending_rows.len() as u64).saturating_mul(512)).max(4096) + 2048;
                let db = rt.db()?;
                if let Some(brake_reason) = crate::cf_analytics::evaluate_upload_hard_brake(
                    &db.conn,
                    est_blob_bytes.saturating_add(est_pack_bytes),
                    est_class_a,
                )? {
                    let _ = crate::cf_analytics::set_last_hard_brake_reason(&db.conn, Some(&brake_reason));
                    cumulative_pull.quota_paused_reason = Some(brake_reason);
                    return Ok((last_pushed_seq, cumulative_pull));
                } else {
                    let _ = crate::cf_analytics::set_last_hard_brake_reason(&db.conn, None);
                }
            }

            let signer = WorkerAuthSigner {
                sync_vault_id_hex: local_keys.sync_vault_id_hex.clone(),
                device_id: local_keys.device_id.clone(),
                sign_kp: local_keys.sign_kp.clone(),
            };

            // 1. Blob-Before-Commit: stream-upload only `.gblob` files not yet confirmed on R2!
            let mut newly_uploaded = false;
            for (_, _, _, _, _, _, _, _, deps_json) in &pending_rows {
                let deps: Vec<String> = serde_json::from_str(deps_json).unwrap_or_default();
                for bid in deps {
                    if !uploaded_blobs.contains(&bid) {
                        let gpath = blob_store::gblob_path(&vault_dir, &bid)?;
                        if gpath.is_file() {
                            transport.put_immutable_file(&blob_r2_key(&bid), &gpath, Some(&signer))?;
                            uploaded_blobs.insert(bid);
                            newly_uploaded = true;
                        }
                    }
                }
            }
            if newly_uploaded {
                let db = rt.db_mut()?;
                save_uploaded_blob_set(&db.conn, &uploaded_blobs)?;
            }

            let (head_bytes, head_etag) = transport
                .get_head(Some(&signer))?
                .ok_or_else(|| AppError::Integrity("Missing remote head before push".into()))?;
            let prev_head: SignedHead = serde_json::from_slice(&head_bytes)?;

            // A successful CAS on an unseen parent would skip applying that parent's changes.
            if !prev_head.matches_verified_parent(&local_head) {
                cumulative_pull.include_pull(pull_and_apply_remote(rt, transport, blob_policy, None)?);
                continue;
            }

            // Check that local device is still an active member (reject pushing if revoked!)
            if !prev_head
                .active_members
                .iter()
                .any(|m| m.device_id == local_keys.device_id && m.status == "active")
            {
                return Err(AppError::AuthenticationFailed);
            }

            let next_seq = prev_head.head_seq + 1;

            let (norm_kek, conf_kek_opt) = {
                let db = rt.db()?;
                let nk = load_local_epoch_kek(&db.conn, &vmk, &local_keys.sync_vault_id_hex, cur_epoch, 0)?;
                let ck = load_local_epoch_kek(&db.conn, &vmk, &local_keys.sync_vault_id_hex, cur_epoch, 1).ok();
                (nk, ck)
            };

            let mut norm_ops = Vec::new();
            let mut conf_ops = Vec::new();
            let mut included_op_seqs = Vec::new();

            for (wid, op_seq, edit_id, prot, op_hlc, obs_hlc, nonce_b64, payload_enc, _) in pending_rows {
                if prot == 1 && conf_kek_opt.is_none() {
                    continue;
                }
                let aad = format!(
                    "gapacities.v3.outbox:{}:{wid}:{op_seq}:{prot}",
                    local_keys.sync_vault_id_hex
                );
                let op_bytes = security::decrypt_token_to_bytes(vmk.as_bytes(), &payload_enc, aad.as_bytes())?;
                let op: SyncOp = serde_json::from_slice(&op_bytes)?;
                let cop = CommittedOp {
                    writer_id: wid,
                    op_seq,
                    edit_id,
                    op_hlc,
                    observed_hlc: obs_hlc,
                    op_secret_nonce_b64: nonce_b64,
                    op,
                };
                included_op_seqs.push(op_seq);
                if prot == 1 {
                    conf_ops.push(cop);
                } else {
                    norm_ops.push(cop);
                }
            }

            if included_op_seqs.is_empty() {
                return Ok((last_pushed_seq, cumulative_pull));
            }

            let mut pack_refs = Vec::new();
            if !norm_ops.is_empty() {
                let min_s = norm_ops.iter().map(|o| o.op_seq).min();
                let max_s = norm_ops.iter().map(|o| o.op_seq).max();
                let (_, pack_id) = generate_hex_id_128();
                let pt = PackPlaintext {
                    sync_vault_id_hex: local_keys.sync_vault_id_hex.clone(),
                    commit_seq: next_seq,
                    writer_id: local_keys.device_id.clone(),
                    protection: 0,
                    key_epoch: cur_epoch,
                    ops: norm_ops,
                };
                let op_count = pt.ops.len();
                let (ct, mroot) = encrypt_pack_padme(&norm_kek, &pt, &pack_id)?;
                transport.put_immutable(&pack_r2_key(&pack_id), &ct, Some(&signer))?;
                pack_refs.push(PackEnvelopeRef {
                    pack_id,
                    protection: 0,
                    key_epoch: cur_epoch,
                    op_count,
                    merkle_root_hex: mroot,
                    byte_len: ct.len() as u64,
                    min_op_seq: min_s,
                    max_op_seq: max_s,
                });
            }
            if !conf_ops.is_empty()
                && let Some(ref conf_kek) = conf_kek_opt
            {
                let min_s = conf_ops.iter().map(|o| o.op_seq).min();
                let max_s = conf_ops.iter().map(|o| o.op_seq).max();
                let (_, pack_id) = generate_hex_id_128();
                let pt = PackPlaintext {
                    sync_vault_id_hex: local_keys.sync_vault_id_hex.clone(),
                    commit_seq: next_seq,
                    writer_id: local_keys.device_id.clone(),
                    protection: 1,
                    key_epoch: cur_epoch,
                    ops: conf_ops,
                };
                let op_count = pt.ops.len();
                let (ct, mroot) = encrypt_pack_padme(conf_kek, &pt, &pack_id)?;
                transport.put_immutable(&pack_r2_key(&pack_id), &ct, Some(&signer))?;
                pack_refs.push(PackEnvelopeRef {
                    pack_id,
                    protection: 1,
                    key_epoch: cur_epoch,
                    op_count,
                    merkle_root_hex: mroot,
                    byte_len: ct.len() as u64,
                    min_op_seq: min_s,
                    max_op_seq: max_s,
                });
            }

            let now = now_iso();
            let mut receipt = DeviceSyncReceipt {
                device_id: local_keys.device_id.clone(),
                normal_applied_seq: next_seq,
                conf_applied_seq: if rt.crypto.is_confidential_locked() {
                    0
                } else {
                    next_seq
                },
                head_hash_hex: String::new(),
                updated_at: now.clone(),
                signature_b64: String::new(),
            };

            let mut commit = CommitRecord {
                sync_vault_id_hex: local_keys.sync_vault_id_hex.clone(),
                seq: next_seq,
                prev_commit_hash_hex: prev_head.head_commit_hash_hex.clone(),
                writer_id: local_keys.device_id.clone(),
                commit_kind: "data".into(),
                key_epoch: cur_epoch,
                recovery_epoch: rec_epoch,
                members: None,
                epoch_manifests: Vec::new(),
                packs: pack_refs,
                receipt: None,
                created_at: now.clone(),
                signature_b64: String::new(),
            };
            let commit_hash = sign_commit_record(&mut commit, &local_keys.sign_kp)?;
            let commit_hash_hex = security::bytes_to_hex(&commit_hash);
            receipt.head_hash_hex = commit_hash_hex.clone();
            sign_receipt(&mut receipt, &local_keys.sync_vault_id_hex, &local_keys.sign_kp)?;

            let mut new_head = SignedHead {
                sync_vault_id_hex: local_keys.sync_vault_id_hex.clone(),
                root_trust_pubkey_b64: local_keys.root_trust_pubkey_b64.clone(),
                head_seq: next_seq,
                head_commit_hash_hex: commit_hash_hex.clone(),
                key_epoch: cur_epoch,
                recovery_epoch: rec_epoch,
                min_checkpoint_seq: min_ckpt,
                active_members: prev_head.active_members.clone(),
                updated_at: now.clone(),
                signer_device_id: local_keys.device_id.clone(),
                signature_b64: String::new(),
            };
            sign_head_record(&mut new_head, &local_keys.sign_kp)?;

            let raw_commit_bytes = serde_json::to_vec(&commit)?;
            let raw_head_bytes = serde_json::to_vec(&new_head)?;
            let pushed_pack_lens: Vec<u64> = commit.packs.iter().map(|p| p.byte_len).collect();

            match transport.put_immutable(
                &commit_r2_key(&commit_hash_hex),
                &raw_commit_bytes,
                Some(&signer),
            ) {
                Ok(()) => {}
                Err(AppError::Conflict(_)) => {
                    cumulative_pull.include_pull(pull_and_apply_remote(rt, transport, blob_policy, None)?);
                    continue;
                }
                Err(e) => return Err(e),
            }

            match transport.cas_head(
                Some(&head_etag),
                &raw_head_bytes,
                Some(&signer),
            ) {
                Ok(CasOutcome::Updated { .. }) => {
                    let db = rt.db_mut()?;
                    let tx = db.conn.transaction()?;
                    for op_seq in included_op_seqs {
                        tx.execute(
                            "UPDATE sync_outbox SET published_commit_seq = ?1 WHERE writer_id = ?2 AND op_seq = ?3",
                            params![next_seq as i64, &local_keys.device_id, op_seq as i64],
                        )?;
                    }
                    tx.execute(
                        "UPDATE sync_vault_state SET last_verified_head_seq = ?1, last_verified_head_hash = ?2, updated_at = ?3 WHERE id = 1",
                        params![next_seq as i64, &commit_hash_hex, &now],
                    )?;
                    tx.execute(
                        "INSERT OR REPLACE INTO sync_receipts (device_id, normal_applied_seq, conf_applied_seq, head_hash, signature_b64, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            &receipt.device_id,
                            receipt.normal_applied_seq as i64,
                            receipt.conf_applied_seq as i64,
                            &receipt.head_hash_hex,
                            &receipt.signature_b64,
                            &now,
                        ],
                    )?;
                    tx.commit()?;
                    let _ = crate::cf_analytics::record_observed_commit_and_packs(
                        &db.conn,
                        next_seq,
                        raw_commit_bytes.len() as u64,
                        &pushed_pack_lens,
                    );
                    let _ = crate::cf_analytics::record_observed_head_bytes(
                        &db.conn,
                        raw_head_bytes.len() as u64,
                    );
                    last_pushed_seq = Some(next_seq);
                    batch_committed = true;
                    break;
                }
                Ok(CasOutcome::PreconditionFailed { .. }) => {
                    cumulative_pull.include_pull(pull_and_apply_remote(rt, transport, blob_policy, None)?);
                    continue;
                }
                Err(AppError::Network(msg)) => {
                    // Handle dropped HTTP 200 ACK after server actually committed our CAS!
                    if let Ok(Some((chk_bytes, _))) = transport.get_head(Some(&signer))
                        && let Ok(chk_head) = serde_json::from_slice::<SignedHead>(&chk_bytes)
                        && chk_head.head_seq == next_seq
                        && chk_head.head_commit_hash_hex == commit_hash_hex
                    {
                        let db = rt.db_mut()?;
                        let tx = db.conn.transaction()?;
                        for op_seq in included_op_seqs {
                            tx.execute(
                                "UPDATE sync_outbox SET published_commit_seq = ?1 WHERE writer_id = ?2 AND op_seq = ?3",
                                params![next_seq as i64, &local_keys.device_id, op_seq as i64],
                            )?;
                        }
                        tx.execute(
                            "UPDATE sync_vault_state SET last_verified_head_seq = ?1, last_verified_head_hash = ?2, updated_at = ?3 WHERE id = 1",
                            params![next_seq as i64, &commit_hash_hex, &now],
                        )?;
                        tx.commit()?;
                        last_pushed_seq = Some(next_seq);
                        batch_committed = true;
                        break;
                    }
                    return Err(AppError::Network(msg));
                }
                Err(e) => return Err(e),
            }
        }

        if !batch_committed {
            return Err(AppError::Conflict(
                "CAS retries exhausted due to sustained concurrent contention".into(),
            ));
        }
    }
}

// ---------- Pull, Verify & Deterministic Merge Engine ----------

pub fn pull_and_apply_remote(
    rt: &mut VaultRuntime,
    transport: &dyn SyncTransport,
    blob_policy: BlobSyncPolicy,
    pairing_psk: Option<&[u8; 32]>,
) -> AppResult<SyncCycleReport> {
    let mut report = SyncCycleReport::default();
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;

    let (local_keys, mut last_seq, last_hash, mut cur_rec_epoch) = {
        let db = rt.db()?;
        let lk = load_local_device_keys(&db.conn, &vmk)?;
        let (lseq, lhash, rep): (u64, String, u64) = db
            .conn
            .prepare_cached(
                "SELECT last_verified_head_seq, last_verified_head_hash, recovery_epoch FROM sync_vault_state WHERE id = 1",
            )?
            .query_row([], |r| {
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get(1)?,
                    r.get::<_, i64>(2)? as u64,
                ))
            })?;
        (lk, lseq, lhash, rep)
    };

    let signer = WorkerAuthSigner {
        sync_vault_id_hex: local_keys.sync_vault_id_hex.clone(),
        device_id: local_keys.device_id.clone(),
        sign_kp: local_keys.sign_kp.clone(),
    };

    // Fast path: 1-RTT delta bundle fetch (`head` + content-addressed `commits` + inline `packs`)!
    let mut inline_packs: HashMap<String, Vec<u8>> = HashMap::new();
    let (remote_head, fetched_commits) =
        if let Some(bundle) = transport.fetch_delta_bundle(&last_hash, Some(&signer))? {
            let rhead: SignedHead = serde_json::from_slice(&bundle.head_bytes)
                .map_err(|e| AppError::Integrity(format!("Malformed SignedHead JSON: {e}")))?;
            if rhead.head_seq < last_seq {
                let db = rt.db_mut()?;
                quarantine_sync_vault(
                    &db.conn,
                    &format!(
                        "ROLLBACK_DETECTED: remote head seq {} < local verified seq {}",
                        rhead.head_seq, last_seq
                    ),
                )?;
                return Err(AppError::Integrity(
                    "Remote rollback detected — sync quarantined".into(),
                ));
            }
            if rhead.head_seq == last_seq {
                if !last_hash.is_empty() && rhead.head_commit_hash_hex != last_hash {
                    let db = rt.db_mut()?;
                    quarantine_sync_vault(
                        &db.conn,
                        "SPLIT_VIEW_DETECTED: different head_commit_hash at identical head_seq",
                    )?;
                    return Err(AppError::Integrity(
                        "Split-view equivocation detected at current head_seq".into(),
                    ));
                }
                report.head_seq = last_seq;
                return Ok(report);
            }
            let expected_anchor = if last_seq == 0 {
                "0".repeat(64)
            } else {
                last_hash.clone()
            };
            let delta_count = (rhead.head_seq - last_seq) as usize;
            if bundle.commits_raw.len() != delta_count {
                // Fallback to per-commit verified walk if bundle omitted commits
                inline_packs = bundle.packs_raw;
                let mut rev = Vec::with_capacity(delta_count);
                let mut cursor_hash = rhead.head_commit_hash_hex.clone();
                for _ in 0..delta_count {
                    let raw_commit = transport
                        .get_range(&commit_r2_key(&cursor_hash), None, Some(&signer))?
                        .ok_or_else(|| {
                            AppError::Integrity(format!("Missing commit {cursor_hash} in chain"))
                        })?;
                    let commit: CommitRecord = serde_json::from_slice(&raw_commit)
                        .map_err(|e| AppError::Integrity(format!("Corrupted commit {cursor_hash}: {e}")))?;
                    let actual_hash = security::bytes_to_hex(&commit_unsigned_digest(&commit)?);
                    if actual_hash != cursor_hash {
                        let db = rt.db_mut()?;
                        quarantine_sync_vault(&db.conn, "COMMIT_HASH_MISMATCH: content tampered")?;
                        return Err(AppError::Integrity("Commit content hash mismatch".into()));
                    }
                    cursor_hash = commit.prev_commit_hash_hex.clone();
                    rev.push(commit);
                }
                if cursor_hash != expected_anchor {
                    let db = rt.db_mut()?;
                    quarantine_sync_vault(
                        &db.conn,
                        "SPLIT_VIEW_DETECTED: remote chain did not connect to local verified anchor",
                    )?;
                    return Err(AppError::Integrity(
                        "Historical commit chain forked (Split-View attack)".into(),
                    ));
                }
                rev.reverse();
                (rhead, rev)
            } else {
                inline_packs = bundle.packs_raw;
                let mut fwd = Vec::with_capacity(delta_count);
                let mut expected_prev = expected_anchor;
                for raw_c in bundle.commits_raw {
                    let commit: CommitRecord = serde_json::from_slice(&raw_c)
                        .map_err(|e| AppError::Integrity(format!("Corrupted bundled commit: {e}")))?;
                    if commit.prev_commit_hash_hex != expected_prev {
                        let db = rt.db_mut()?;
                        quarantine_sync_vault(
                            &db.conn,
                            "SPLIT_VIEW_DETECTED: bundled commit chain did not connect to local verified anchor",
                        )?;
                        return Err(AppError::Integrity(
                            "Bundled commit chain forked (Split-View attack)".into(),
                        ));
                    }
                    let actual_hash = security::bytes_to_hex(&commit_unsigned_digest(&commit)?);
                    expected_prev = actual_hash;
                    fwd.push(commit);
                }
                if expected_prev != rhead.head_commit_hash_hex {
                    let db = rt.db_mut()?;
                    quarantine_sync_vault(&db.conn, "COMMIT_HASH_MISMATCH: bundled tip != head")?;
                    return Err(AppError::Integrity(
                        "Bundled commit tip hash mismatch".into(),
                    ));
                }
                (rhead, fwd)
            }
        } else {
            let Some((head_bytes, _)) = transport.get_head(Some(&signer))? else {
                return Ok(report);
            };
            let rhead: SignedHead = serde_json::from_slice(&head_bytes)
                .map_err(|e| AppError::Integrity(format!("Malformed SignedHead JSON: {e}")))?;

            if rhead.head_seq < last_seq {
                let db = rt.db_mut()?;
                quarantine_sync_vault(
                    &db.conn,
                    &format!(
                        "ROLLBACK_DETECTED: remote head seq {} < local verified seq {}",
                        rhead.head_seq, last_seq
                    ),
                )?;
                return Err(AppError::Integrity(
                    "Remote rollback detected — sync quarantined".into(),
                ));
            }
            if rhead.head_seq == last_seq {
                if !last_hash.is_empty() && rhead.head_commit_hash_hex != last_hash {
                    let db = rt.db_mut()?;
                    quarantine_sync_vault(
                        &db.conn,
                        "SPLIT_VIEW_DETECTED: different head_commit_hash at identical head_seq",
                    )?;
                    return Err(AppError::Integrity(
                        "Split-view equivocation detected at current head_seq".into(),
                    ));
                }
                report.head_seq = last_seq;
                return Ok(report);
            }

            let delta_count = (rhead.head_seq - last_seq) as usize;
            let mut fetched_rev: Vec<CommitRecord> = Vec::with_capacity(delta_count);
            let mut cursor_hash = rhead.head_commit_hash_hex.clone();
            for _ in 0..delta_count {
                let raw_commit = transport
                    .get_range(&commit_r2_key(&cursor_hash), None, Some(&signer))?
                    .ok_or_else(|| AppError::Integrity(format!("Missing commit {cursor_hash} in chain")))?;
                let commit: CommitRecord = serde_json::from_slice(&raw_commit)
                    .map_err(|e| AppError::Integrity(format!("Corrupted commit {cursor_hash}: {e}")))?;
                let actual_hash = security::bytes_to_hex(&commit_unsigned_digest(&commit)?);
                if actual_hash != cursor_hash {
                    let db = rt.db_mut()?;
                    quarantine_sync_vault(&db.conn, "COMMIT_HASH_MISMATCH: content tampered")?;
                    return Err(AppError::Integrity("Commit content hash mismatch".into()));
                }
                cursor_hash = commit.prev_commit_hash_hex.clone();
                fetched_rev.push(commit);
            }
            let expected_anchor = if last_seq == 0 {
                "0".repeat(64)
            } else {
                last_hash.clone()
            };
            if cursor_hash != expected_anchor {
                let db = rt.db_mut()?;
                quarantine_sync_vault(
                    &db.conn,
                    "SPLIT_VIEW_DETECTED: remote chain did not connect to local verified anchor",
                )?;
                return Err(AppError::Integrity(
                    "Historical commit chain forked (Split-View attack)".into(),
                ));
            }
            fetched_rev.reverse();
            (rhead, fetched_rev)
        };

    let delta_count = fetched_commits.len();
    let mut known_members: HashMap<String, MemberPublicRecord> = {
        let db = rt.db()?;
        load_all_members(&db.conn)?
            .into_iter()
            .map(|m| (m.device_id.clone(), m))
            .collect()
    };

    // Pass 1: Verify monotonic seq, ECDSA P-256 role signatures, and `SignedHead` upfront, AND unseal
    // all `KeyEpochManifest`s addressed to `local_device_id` BEFORE applying any packs!
    let mut verified_commits: Vec<(CommitRecord, String)> = Vec::with_capacity(delta_count);
    let mut scan_prev_hash = last_hash.clone();
    let local_kem_pubkey_b64 = local_keys.kem_kp.public_key_b64();

    for (idx, commit) in fetched_commits.into_iter().enumerate() {
        let seq = last_seq + 1 + idx as u64;

        let expected_prev = if seq == 1 {
            "0".repeat(64)
        } else {
            scan_prev_hash.clone()
        };
        if commit.seq != seq || commit.prev_commit_hash_hex != expected_prev {
            let db = rt.db_mut()?;
            quarantine_sync_vault(&db.conn, "HASH_CHAIN_BROKEN: prev_commit_hash mismatch")?;
            return Err(AppError::Integrity("Commit hash chain broken".into()));
        }

        let commit_hash = match commit.commit_kind.as_str() {
            "genesis" | "recovery" => {
                if commit.commit_kind == "recovery" && commit.recovery_epoch <= cur_rec_epoch {
                    return Err(AppError::Integrity(
                        "Rejected replayed or non-monotonic recovery_epoch".into(),
                    ));
                }
                let root_pk = B64URL
                    .decode(&local_keys.root_trust_pubkey_b64)
                    .map_err(|_| AppError::Integrity("Malformed root trust pubkey".into()))?;
                verify_commit_record_sig(&commit, &root_pk)?
            }
            "member_add" | "member_revoke" => {
                let m = known_members
                    .get(&commit.writer_id)
                    .filter(|m| m.status == "active")
                    .ok_or_else(|| {
                        AppError::Integrity("Admin commit signed by unknown or revoked member".into())
                    })?;
                let admin_pk = B64URL
                    .decode(&m.admin_pubkey_b64)
                    .map_err(|_| AppError::Integrity("Malformed admin pubkey".into()))?;
                verify_commit_record_sig(&commit, &admin_pk)?
            }
            "data" => {
                let m = known_members
                    .get(&commit.writer_id)
                    .filter(|m| m.status == "active")
                    .ok_or_else(|| {
                        AppError::Integrity("Data commit signed by unknown or revoked member".into())
                    })?;
                let sign_pk = B64URL
                    .decode(&m.sign_pubkey_b64)
                    .map_err(|_| AppError::Integrity("Malformed sign pubkey".into()))?;
                verify_commit_record_sig(&commit, &sign_pk)?
            }
            other => {
                return Err(AppError::Integrity(format!(
                    "Unsupported commit_kind: {other}"
                )));
            }
        };
        let commit_hash_hex = security::bytes_to_hex(&commit_hash);

        if let Some(ref updated_members) = commit.members {
            known_members.clear();
            for m in updated_members {
                known_members.insert(m.device_id.clone(), m.clone());
            }
        }
        cur_rec_epoch = cur_rec_epoch.max(commit.recovery_epoch);

        let mut adopted_norm_sub: Option<SealedNormalSubkeys> = None;
        let mut adopted_conf_sub: Option<SealedConfSubkeys> = None;
        // Re-pairing retains the device ID and generates a new key pair. Only open bundles
        // for the local key as recorded in the verified membership at this commit.
        if known_members
            .get(&local_keys.device_id)
            .is_some_and(|member| member.kem_pubkey_b64 == local_kem_pubkey_b64)
        {
            let db = rt.db_mut()?;
            for man in &commit.epoch_manifests {
                let mut ep_norm: Option<LockedKey> = None;
                let mut ep_conf: Option<LockedKey> = None;
                for b in &man.bundles {
                    if b.recipient_id == local_keys.device_id {
                        let kek = open_epoch_kek_xwing(
                            &local_keys.sync_vault_id,
                            local_keys.kem_kp.seed(),
                            pairing_psk,
                            b,
                        )
                        .or_else(|_| {
                            open_epoch_kek_xwing(
                                &local_keys.sync_vault_id,
                                local_keys.kem_kp.seed(),
                                None,
                                b,
                            )
                        })?;
                        store_local_epoch_kek(
                            &db.conn,
                            &vmk,
                            &local_keys.sync_vault_id_hex,
                            b.key_epoch,
                            b.protection,
                            &kek,
                        )?;
                        if b.protection == 0 {
                            ep_norm = Some(kek);
                        } else {
                            ep_conf = Some(kek);
                        }
                    }
                }
                if man.key_epoch == 1 {
                    if let (Some(sn), Some(nk)) = (man.sealed_normal_subkeys_b64.as_deref(), ep_norm.as_ref()) {
                        adopted_norm_sub = Some(open_json_with_epoch_kek(
                            nk,
                            format!("gapacities.v3.norm_subkeys:{}", local_keys.sync_vault_id_hex).as_bytes(),
                            sn,
                        )?);
                    }
                    if let (Some(sc), Some(ck)) = (man.sealed_conf_subkeys_b64.as_deref(), ep_conf.as_ref()) {
                        adopted_conf_sub = Some(open_json_with_epoch_kek(
                            ck,
                            format!("gapacities.v3.conf_subkeys:{}", local_keys.sync_vault_id_hex).as_bytes(),
                            sc,
                        )?);
                    }
                }
            }
        }
        if let (Some(ns), Some(cs)) = (adopted_norm_sub, adopted_conf_sub) {
            adopt_synced_subkeys(rt, &ns, &cs)?;
        }

        scan_prev_hash = commit_hash_hex.clone();
        verified_commits.push((commit, commit_hash_hex));
    }

    // Verify `SignedHead` signature & hash against tip of verified chain BEFORE applying any pack!
    let head_signer_pk = if remote_head.signer_device_id == OWNER_RECOVERY_RECIPIENT_ID {
        B64URL
            .decode(&local_keys.root_trust_pubkey_b64)
            .map_err(|_| AppError::Integrity("Invalid root trust pubkey".into()))?
    } else {
        let m = known_members
            .get(&remote_head.signer_device_id)
            .ok_or_else(|| AppError::Integrity("SignedHead signer is not a known member".into()))?;
        let sign_pk = B64URL
            .decode(&m.sign_pubkey_b64)
            .map_err(|_| AppError::Integrity("Invalid member sign pubkey".into()))?;
        if verify_signed_head(&remote_head, &sign_pk).is_ok() {
            sign_pk
        } else {
            B64URL
                .decode(&m.admin_pubkey_b64)
                .map_err(|_| AppError::Integrity("Invalid member admin pubkey".into()))?
        }
    };
    verify_signed_head(&remote_head, &head_signer_pk)?;

    if remote_head.head_commit_hash_hex != scan_prev_hash {
        let db = rt.db_mut()?;
        quarantine_sync_vault(&db.conn, "SPLIT_VIEW_DETECTED: SignedHead hash != verified commit hash")?;
        return Err(AppError::Integrity(
            "SignedHead hash does not match verified commit chain".into(),
        ));
    }

    // Pass 2: Pre-verify & stage packs/blobs outside the SQLite commit savepoint, then apply each
    // commit inside a crash-atomic SQLite SAVEPOINT!
    for (commit, commit_hash_hex) in verified_commits {
        let seq = commit.seq;

        enum StagedPack {
            DeferredConfidential {
                pack_id: String,
                key_epoch: u64,
                merkle_root_hex: String,
                raw_pack: Vec<u8>,
            },
            Verified {
                protection: u8,
                pack: PackPlaintext,
            },
        }

        let mut staged_packs: Vec<StagedPack> = Vec::new();

        if commit.writer_id != local_keys.device_id {
            for pref in &commit.packs {
                let raw_pack = if let Some(cached) = inline_packs.remove(&pref.pack_id) {
                    cached
                } else {
                    transport
                        .get_range(&pack_r2_key(&pref.pack_id), None, Some(&signer))?
                        .ok_or_else(|| {
                            AppError::Integrity(format!("Missing pack {}", pref.pack_id))
                        })?
                };

                if pref.protection == 1 && rt.crypto.is_confidential_locked() {
                    staged_packs.push(StagedPack::DeferredConfidential {
                        pack_id: pref.pack_id.clone(),
                        key_epoch: pref.key_epoch,
                        merkle_root_hex: pref.merkle_root_hex.clone(),
                        raw_pack,
                    });
                    continue;
                }

                let epoch_kek = {
                    let db = rt.db()?;
                    load_local_epoch_kek(
                        &db.conn,
                        &vmk,
                        &local_keys.sync_vault_id_hex,
                        pref.key_epoch,
                        pref.protection,
                    )?
                };
                let pack = decrypt_and_verify_pack_padme(
                    &epoch_kek,
                    &local_keys.sync_vault_id_hex,
                    seq,
                    pref.key_epoch,
                    pref.protection,
                    &commit.writer_id,
                    &pref.pack_id,
                    &pref.merkle_root_hex,
                    &raw_pack,
                )?;

                // Pre-stage any eager `.gblob` files BEFORE opening the SQLite savepoint!
                let vault_dir = rt.vault_dir.clone();
                for cop in &pack.ops {
                    if let SyncOp::UpsertBlob {
                        blob_id,
                        space_id,
                        protection,
                        byte_len,
                        disk_len,
                        raw_blob_dek_b64,
                        content_hmac_b64,
                        ..
                    } = &cop.op
                    {
                        let eager = match blob_policy {
                            BlobSyncPolicy::EagerAll => true,
                            BlobSyncPolicy::LazyOverBytes(limit) => *byte_len <= limit,
                        };
                        if eager && !blob_store::gblob_path(&vault_dir, blob_id)?.is_file() {
                            let dek_raw = Zeroizing::new(
                                B64URL
                                    .decode(raw_blob_dek_b64)
                                    .map_err(|_| AppError::Integrity("Malformed raw_blob_dek_b64".into()))?,
                            );
                            let blob_dek = LockedKey::from_slice(&dek_raw)?;
                            let hmac_vec = B64URL
                                .decode(content_hmac_b64)
                                .map_err(|_| AppError::Integrity("Malformed content_hmac_b64".into()))?;
                            if hmac_vec.len() != 32 {
                                return Err(AppError::Integrity("Invalid content_hmac length".into()));
                            }
                            let mut expected_hmac = [0u8; 32];
                            expected_hmac.copy_from_slice(&hmac_vec);
                            let dom = rt.db()?.domain_keys(space_id, *protection == 1)?;
                            let raw_gblob = fetch_remote_blob_windowed(
                                transport,
                                &signer,
                                blob_id,
                                *disk_len,
                            )?;
                            blob_store::verify_and_publish_remote_gblob_bytes(
                                &vault_dir,
                                &dom,
                                blob_id,
                                &blob_dek,
                                *byte_len,
                                Some(&expected_hmac),
                                &raw_gblob,
                            )?;
                        }
                    }
                }

                staged_packs.push(StagedPack::Verified {
                    protection: pref.protection,
                    pack,
                });
            }
        }

        // Apply all packs + reconcile indexes + advance `last_verified_head_seq` inside ONE atomic SAVEPOINT!
        rt.db_mut()?
            .conn
            .execute_batch("SAVEPOINT sync_commit_apply;")?;
        let commit_apply_res: AppResult<()> = (|| {
            if commit.writer_id == local_keys.device_id {
                // Idempotent recovery: if process previously crashed/locked right after CAS succeeded,
                // mark our own committed op_seq ranges as published so they are never pushed twice!
                let db = rt.db_mut()?;
                for pref in &commit.packs {
                    if let (Some(lo), Some(hi)) = (pref.min_op_seq, pref.max_op_seq) {
                        db.conn.execute(
                            "UPDATE sync_outbox SET published_commit_seq = ?1
                             WHERE writer_id = ?2 AND op_seq BETWEEN ?3 AND ?4 AND published_commit_seq IS NULL",
                            params![seq as i64, &local_keys.device_id, lo as i64, hi as i64],
                        )?;
                    }
                }
            } else {
                for sp in staged_packs {
                    match sp {
                        StagedPack::DeferredConfidential {
                            pack_id,
                            key_epoch,
                            merkle_root_hex,
                            raw_pack,
                        } => {
                            let db = rt.db_mut()?;
                            db.conn.execute(
                                "INSERT OR IGNORE INTO sync_inbox (
                                    commit_seq, protection, pack_id, writer_id, key_epoch,
                                    merkle_root_hex, ciphertext, state, error_detail, received_at
                                ) VALUES (?1, 1, ?2, ?3, ?4, ?5, ?6, 'pending', NULL, ?7)",
                                params![
                                    seq as i64,
                                    &pack_id,
                                    &commit.writer_id,
                                    key_epoch as i64,
                                    &merkle_root_hex,
                                    &raw_pack,
                                    now_iso(),
                                ],
                            )?;
                            report.deferred_confidential_packs += 1;
                        }
                        StagedPack::Verified { protection, pack } => {
                            let stats =
                                apply_verified_pack(rt, transport, &signer, &pack, blob_policy)?;
                            if protection == 1 {
                                report.applied_confidential_ops += stats.applied_ops;
                            } else {
                                report.applied_normal_ops += stats.applied_ops;
                            }
                            report.rescued_objects += stats.rescued_objects;
                            report.conflict_backups_created += stats.conflict_backups_created;
                        }
                    }
                }
            }

            let db = rt.db_mut()?;
            if let Some(ref members) = commit.members {
                let now = now_iso();
                for member in members {
                    upsert_member_row(&db.conn, member, &now)?;
                    if member.device_id == local_keys.device_id
                        && member.kem_pubkey_b64 == local_kem_pubkey_b64
                    {
                        db.conn.execute(
                            "UPDATE sync_vault_state SET writer_ord = ?1 WHERE id = 1",
                            params![member.writer_ord as i64],
                        )?;
                    }
                }
            }
            db.conn.execute(
                "UPDATE sync_vault_state
                 SET current_key_epoch = MAX(current_key_epoch, ?1),
                     recovery_epoch = MAX(recovery_epoch, ?2),
                     last_verified_head_seq = ?3,
                     last_verified_head_hash = ?4,
                     updated_at = ?5
                 WHERE id = 1",
                params![
                    commit.key_epoch as i64,
                    commit.recovery_epoch as i64,
                    seq as i64,
                    &commit_hash_hex,
                    now_iso(),
                ],
            )?;
            let commit_est_len = serde_json::to_vec(&commit)
                .map(|v| v.len() as u64)
                .unwrap_or(1536);
            let pack_lens: Vec<u64> = commit.packs.iter().map(|p| p.byte_len).collect();
            let _ = crate::cf_analytics::record_observed_commit_and_packs(
                &db.conn,
                seq,
                commit_est_len,
                &pack_lens,
            );
            Ok(())
        })();

        match commit_apply_res {
            Ok(()) => {
                rt.db_mut()?
                    .conn
                    .execute_batch("RELEASE SAVEPOINT sync_commit_apply;")?;
                last_seq = seq;
                report.pulled_commits += 1;
            }
            Err(e) => {
                if let Ok(db) = rt.db_mut() {
                    let _ = db.conn.execute_batch(
                        "ROLLBACK TO SAVEPOINT sync_commit_apply; RELEASE SAVEPOINT sync_commit_apply;",
                    );
                }
                return Err(e);
            }
        }
    }

    report.head_seq = last_seq;
    Ok(report)
}

fn fetch_remote_blob_windowed(
    transport: &dyn SyncTransport,
    signer: &WorkerAuthSigner,
    blob_id: &str,
    disk_len: u64,
) -> AppResult<Vec<u8>> {
    if disk_len == 0 || disk_len <= MULTIPART_PART_BYTES as u64 {
        return transport
            .get_range(&blob_r2_key(blob_id), None, Some(signer))?
            .ok_or_else(|| AppError::Integrity(format!("Missing remote blob {blob_id}")));
    }
    let mut assembled = Vec::with_capacity(disk_len as usize);
    let mut offset = 0u64;
    while offset < disk_len {
        let end_incl = (offset + MULTIPART_PART_BYTES as u64 - 1).min(disk_len - 1);
        let part = transport
            .get_range(&blob_r2_key(blob_id), Some((offset, end_incl)), Some(signer))?
            .ok_or_else(|| AppError::Integrity(format!("Missing remote blob {blob_id}")))?;
        if part.is_empty() {
            return Err(AppError::Network("Empty Range response during blob download".into()));
        }
        offset += part.len() as u64;
        assembled.extend_from_slice(&part);
    }
    Ok(assembled)
}

/// Drain deferred Confidential packs queued in `sync_inbox` while `ConfidentialSession` was locked!
pub fn drain_pending_confidential_inbox(
    rt: &mut VaultRuntime,
    transport: &dyn SyncTransport,
    blob_policy: BlobSyncPolicy,
) -> AppResult<usize> {
    if rt.crypto.is_confidential_locked() {
        return Err(AppError::VaultLocked);
    }
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let (local_keys, rows) = {
        let db = rt.db()?;
        let lk = load_local_device_keys(&db.conn, &vmk)?;
        let mut stmt = db.conn.prepare_cached(
            "SELECT commit_seq, pack_id, writer_id, key_epoch, merkle_root_hex, ciphertext
             FROM sync_inbox
             WHERE state = 'pending' AND protection = 1
             ORDER BY commit_seq ASC",
        )?;
        let r: Vec<(u64, String, String, u64, String, Vec<u8>)> = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)? as u64,
                    row.get(1)?,
                    row.get(2)?,
                    row.get::<_, i64>(3)? as u64,
                    row.get(4)?,
                    row.get(5)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        (lk, r)
    };
    if rows.is_empty() {
        return Ok(0);
    }
    let signer = WorkerAuthSigner {
        sync_vault_id_hex: local_keys.sync_vault_id_hex.clone(),
        device_id: local_keys.device_id.clone(),
        sign_kp: local_keys.sign_kp.clone(),
    };

    let mut applied_total = 0usize;
    for (cseq, pid, wid, kep, mroot, ct) in rows {
        let epoch_kek = {
            let db = rt.db()?;
            load_local_epoch_kek(&db.conn, &vmk, &local_keys.sync_vault_id_hex, kep, 1)?
        };
        let pack = decrypt_and_verify_pack_padme(
            &epoch_kek,
            &local_keys.sync_vault_id_hex,
            cseq,
            kep,
            1,
            &wid,
            &pid,
            &mroot,
            &ct,
        )?;
        let stats = apply_verified_pack(rt, transport, &signer, &pack, blob_policy)?;
        applied_total += stats.applied_ops;
        let db = rt.db_mut()?;
        db.conn.execute(
            "UPDATE sync_inbox SET state = 'applied', ciphertext = X'' WHERE commit_seq = ?1 AND protection = 1 AND pack_id = ?2",
            params![cseq as i64, &pid],
        )?;
    }
    Ok(applied_total)
}

#[derive(Default)]
struct PackApplyStats {
    applied_ops: usize,
    rescued_objects: usize,
    conflict_backups_created: usize,
}

fn apply_verified_pack(
    rt: &mut VaultRuntime,
    transport: &dyn SyncTransport,
    signer: &WorkerAuthSigner,
    pack: &PackPlaintext,
    blob_policy: BlobSyncPolicy,
) -> AppResult<PackApplyStats> {
    let mut stats = PackApplyStats::default();
    let mut touched_objects: HashSet<String> = HashSet::new();

    for cop in &pack.ops {
        let _ = rt.hlc.receive(&cop.op_hlc)?;
        apply_single_op(
            rt,
            transport,
            signer,
            cop,
            blob_policy,
            &mut stats,
            &mut touched_objects,
        )?;
        stats.applied_ops += 1;
    }

    if !touched_objects.is_empty() {
        let dek = rt.crypto.dek().copied();
        let db = rt.db_mut()?;
        let sp = db.conn.savepoint()?;
        for oid in touched_objects {
            reconcile_object_derived_indexes(&sp, &oid, dek.as_ref())?;
        }
        sp.commit()?;
    }

    Ok(stats)
}

fn apply_single_op(
    rt: &mut VaultRuntime,
    transport: &dyn SyncTransport,
    signer: &WorkerAuthSigner,
    cop: &CommittedOp,
    blob_policy: BlobSyncPolicy,
    stats: &mut PackApplyStats,
    touched_objects: &mut HashSet<String>,
) -> AppResult<()> {
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let dek_opt = rt.crypto.dek().copied();
    let vault_dir = rt.vault_dir.clone();

    match &cop.op {
        SyncOp::UpsertSpace {
            id,
            name,
            icon,
            color,
            description,
            hlc,
            created_at,
            updated_at,
        } => {
            let db = rt.db_mut()?;
            if is_tombstoned_newer(&db.conn, "space", id, hlc)? {
                return Ok(());
            }
            let cur_hlc: Option<String> = db
                .conn
                .prepare_cached("SELECT hlc FROM spaces WHERE id = ?1")?
                .query_row(params![id], |r| r.get(0))
                .optional()?;
            if cur_hlc
                .as_deref()
                .is_none_or(|ch| compare_hlc(hlc, ch).is_ge())
            {
                db.conn.execute(
                    "INSERT INTO spaces (id, name, icon, color, description, hlc, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                     ON CONFLICT(id) DO UPDATE SET
                        name = excluded.name,
                        icon = excluded.icon,
                        color = excluded.color,
                        description = excluded.description,
                        hlc = excluded.hlc,
                        updated_at = excluded.updated_at",
                    params![id, name, icon, color, description, hlc, created_at, updated_at],
                )?;
            }
        }
        SyncOp::DeleteSpace {
            space_id,
            deleted_hlc,
        } => {
            let db = rt.db_mut()?;
            db.conn
                .execute("DELETE FROM spaces WHERE id = ?1", params![space_id])?;
            record_local_tombstone(&db.conn, "space", space_id, Some(space_id), deleted_hlc, deleted_hlc)?;
        }
        SyncOp::UpsertObjectType {
            id,
            space_id,
            slug,
            name,
            plural_name,
            description,
            icon,
            color,
            layout,
            is_builtin,
            sort_order,
            properties_schema,
            schema_hlcs_json,
            ui_config_json,
            default_template_id,
            hlc,
            created_at,
            updated_at,
        } => {
            let db = rt.db_mut()?;
            if is_tombstoned_newer(&db.conn, "object_type", id, hlc)? {
                return Ok(());
            }
            // Check `(space_id, slug)` collision or existing `id`
            let existing: Option<(String, String, String, String)> = db
                .conn
                .prepare_cached(
                    "SELECT id, properties_schema, schema_hlcs_json, hlc
                     FROM object_types WHERE id = ?1 OR (space_id = ?2 AND slug = ?3) LIMIT 1",
                )?
                .query_row(params![id, space_id, slug], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .optional()?;

            if let Some((ex_id, ex_schema_str, ex_hlcs_str, ex_hlc)) = existing {
                let cur_schema_val: Value =
                    serde_json::from_str(&ex_schema_str).unwrap_or_else(|_| json!([]));
                let inc_schema_val: Value = serde_json::to_value(properties_schema)?;
                let cur_hlcs: BTreeMap<String, String> =
                    serde_json::from_str(&ex_hlcs_str).unwrap_or_default();
                let inc_hlcs: BTreeMap<String, String> =
                    serde_json::from_str(schema_hlcs_json).unwrap_or_default();
                let (merged_schema_val, merged_hlcs) = merge_object_type_schema_lww(
                    &cur_schema_val,
                    &cur_hlcs,
                    &ex_hlc,
                    &inc_schema_val,
                    &inc_hlcs,
                    hlc,
                );
                let merged_schema_str = serde_json::to_string(&merged_schema_val)?;
                let merged_hlcs_str = serde_json::to_string(&merged_hlcs)?;

                if compare_hlc(hlc, &ex_hlc).is_ge() {
                    db.conn.execute(
                        "UPDATE object_types SET name = ?1, plural_name = ?2, description = ?3,
                                icon = ?4, color = ?5, layout = ?6, sort_order = ?7,
                                properties_schema = ?8, schema_hlcs_json = ?9, ui_config_json = ?10,
                                hlc = ?11, updated_at = ?12
                         WHERE id = ?13",
                        params![
                            name,
                            plural_name,
                            description,
                            icon,
                            color,
                            layout,
                            sort_order,
                            merged_schema_str,
                            merged_hlcs_str,
                            ui_config_json,
                            hlc,
                            updated_at,
                            &ex_id,
                        ],
                    )?;
                } else {
                    db.conn.execute(
                        "UPDATE object_types SET properties_schema = ?1, schema_hlcs_json = ?2 WHERE id = ?3",
                        params![merged_schema_str, merged_hlcs_str, &ex_id],
                    )?;
                }
            } else {
                let tpl_ok = default_template_id.as_deref().filter(|tid| {
                    db.conn
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM object_templates WHERE id = ?1)",
                            params![tid],
                            |r| Ok(r.get::<_, i64>(0)? != 0),
                        )
                        .unwrap_or(false)
                });
                db.conn.execute(
                    "INSERT INTO object_types (
                        id, space_id, slug, name, plural_name, description, icon, color, layout,
                        is_builtin, sort_order, properties_schema, schema_hlcs_json, ui_config_json,
                        default_template_id, hlc, created_at, updated_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
                    params![
                        id,
                        space_id,
                        slug,
                        name,
                        plural_name,
                        description,
                        icon,
                        color,
                        layout,
                        i64::from(*is_builtin),
                        sort_order,
                        serde_json::to_string(properties_schema)?,
                        schema_hlcs_json,
                        ui_config_json,
                        tpl_ok,
                        hlc,
                        created_at,
                        updated_at,
                    ],
                )?;
            }
        }
        SyncOp::DeleteObjectType {
            type_id,
            deleted_hlc,
        } => {
            let db = rt.db_mut()?;
            let _ = db
                .conn
                .execute("DELETE FROM object_types WHERE id = ?1", params![type_id]);
            record_local_tombstone(&db.conn, "object_type", type_id, None, deleted_hlc, deleted_hlc)?;
        }
        SyncOp::UpsertTag {
            id,
            space_id,
            name,
            color,
            description,
            pinned,
            hlc,
            created_at,
        } => {
            let db = rt.db_mut()?;
            if is_tombstoned_newer(&db.conn, "tag", id, hlc)? {
                return Ok(());
            }
            let existing: Option<(String, String)> = db
                .conn
                .prepare_cached(
                    "SELECT id, hlc FROM tags WHERE id = ?1 OR (space_id = ?2 AND LOWER(name) = LOWER(?3)) LIMIT 1",
                )?
                .query_row(params![id, space_id, name], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            if let Some((ex_id, ex_hlc)) = existing {
                if compare_hlc(hlc, &ex_hlc).is_ge() {
                    db.conn.execute(
                        "UPDATE tags SET name = ?1, color = ?2, description = ?3, pinned = ?4, hlc = ?5 WHERE id = ?6",
                        params![name, color, description, i64::from(*pinned), hlc, &ex_id],
                    )?;
                }
            } else {
                db.conn.execute(
                    "INSERT INTO tags (id, space_id, name, color, description, pinned, hlc, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![id, space_id, name, color, description, i64::from(*pinned), hlc, created_at],
                )?;
            }
        }
        SyncOp::DeleteTag {
            tag_id,
            deleted_hlc,
        } => {
            let db = rt.db_mut()?;
            db.conn
                .execute("DELETE FROM tags WHERE id = ?1", params![tag_id])?;
            record_local_tombstone(&db.conn, "tag", tag_id, None, deleted_hlc, deleted_hlc)?;
        }
        SyncOp::UpsertCollection {
            id,
            space_id,
            type_id,
            name,
            description,
            icon,
            color,
            hlc,
            created_at,
            updated_at,
        } => {
            let db = rt.db_mut()?;
            let cur_hlc: Option<String> = db
                .conn
                .prepare_cached("SELECT hlc FROM collections WHERE id = ?1")?
                .query_row(params![id], |r| r.get(0))
                .optional()?;
            if cur_hlc
                .as_deref()
                .is_none_or(|ch| compare_hlc(hlc, ch).is_ge())
            {
                db.conn.execute(
                    "INSERT INTO collections (id, space_id, type_id, name, description, icon, color, hlc, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                     ON CONFLICT(id) DO UPDATE SET
                        type_id = excluded.type_id, name = excluded.name, description = excluded.description,
                        icon = excluded.icon, color = excluded.color, hlc = excluded.hlc, updated_at = excluded.updated_at",
                    params![id, space_id, type_id, name, description, icon, color, hlc, created_at, updated_at],
                )?;
            }
        }
        SyncOp::DeleteCollection { collection_id, .. } => {
            let db = rt.db_mut()?;
            db.conn
                .execute("DELETE FROM collections WHERE id = ?1", params![collection_id])?;
        }
        SyncOp::UpsertSavedQuery {
            id,
            space_id,
            name,
            description,
            icon,
            view_mode,
            filter_json,
            hlc,
            created_at,
            updated_at,
        } => {
            let db = rt.db_mut()?;
            let cur_hlc: Option<String> = db
                .conn
                .prepare_cached("SELECT hlc FROM saved_queries WHERE id = ?1")?
                .query_row(params![id], |r| r.get(0))
                .optional()?;
            if cur_hlc
                .as_deref()
                .is_none_or(|ch| compare_hlc(hlc, ch).is_ge())
            {
                db.conn.execute(
                    "INSERT INTO saved_queries (id, space_id, name, description, icon, view_mode, filter_json, hlc, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                     ON CONFLICT(id) DO UPDATE SET
                        name = excluded.name, description = excluded.description, icon = excluded.icon,
                        view_mode = excluded.view_mode, filter_json = excluded.filter_json,
                        hlc = excluded.hlc, updated_at = excluded.updated_at",
                    params![id, space_id, name, description, icon, view_mode, filter_json, hlc, created_at, updated_at],
                )?;
            }
        }
        SyncOp::DeleteSavedQuery { query_id, .. } => {
            let db = rt.db_mut()?;
            db.conn
                .execute("DELETE FROM saved_queries WHERE id = ?1", params![query_id])?;
        }
        SyncOp::UpsertTemplate {
            id,
            space_id,
            type_id,
            name,
            description,
            icon,
            default_title,
            subtitle,
            cover_color,
            cover_media_id,
            wide_mode,
            properties_json,
            tag_ids_json,
            collection_ids_json,
            blocks_json,
            sort_order,
            hlc,
            created_at,
            updated_at,
        } => {
            let db = rt.db_mut()?;
            let cur_hlc: Option<String> = db
                .conn
                .prepare_cached("SELECT hlc FROM object_templates WHERE id = ?1")?
                .query_row(params![id], |r| r.get(0))
                .optional()?;
            if cur_hlc
                .as_deref()
                .is_none_or(|ch| compare_hlc(hlc, ch).is_ge())
            {
                db.conn.execute(
                    "INSERT INTO object_templates (
                        id, space_id, type_id, name, description, icon, default_title, subtitle,
                        cover_color, cover_media_id, wide_mode, properties_json, tag_ids_json,
                        collection_ids_json, blocks_json, sort_order, hlc, created_at, updated_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
                    ON CONFLICT(id) DO UPDATE SET
                        name = excluded.name, description = excluded.description, icon = excluded.icon,
                        default_title = excluded.default_title, subtitle = excluded.subtitle,
                        cover_color = excluded.cover_color, cover_media_id = excluded.cover_media_id,
                        wide_mode = excluded.wide_mode, properties_json = excluded.properties_json,
                        tag_ids_json = excluded.tag_ids_json, collection_ids_json = excluded.collection_ids_json,
                        blocks_json = excluded.blocks_json, sort_order = excluded.sort_order,
                        hlc = excluded.hlc, updated_at = excluded.updated_at",
                    params![
                        id,
                        space_id,
                        type_id,
                        name,
                        description,
                        icon,
                        default_title,
                        subtitle,
                        cover_color,
                        cover_media_id,
                        i64::from(*wide_mode),
                        properties_json,
                        tag_ids_json,
                        collection_ids_json,
                        blocks_json,
                        sort_order,
                        hlc,
                        created_at,
                        updated_at
                    ],
                )?;
            }
        }
        SyncOp::DeleteTemplate { template_id, .. } => {
            let db = rt.db_mut()?;
            db.conn
                .execute("DELETE FROM object_templates WHERE id = ?1", params![template_id])?;
        }
        SyncOp::UpsertBlob {
            blob_id,
            space_id,
            protection,
            byte_len,
            disk_len,
            suite_id,
            raw_blob_dek_b64,
            content_hmac_b64,
            hlc,
            created_at,
        } => {
            let dek_raw = Zeroizing::new(
                B64URL
                    .decode(raw_blob_dek_b64)
                    .map_err(|_| AppError::Integrity("Malformed raw_blob_dek_b64".into()))?,
            );
            let blob_dek = LockedKey::from_slice(&dek_raw)?;
            let hmac_vec = B64URL
                .decode(content_hmac_b64)
                .map_err(|_| AppError::Integrity("Malformed content_hmac_b64".into()))?;
            if hmac_vec.len() != 32 {
                return Err(AppError::Integrity("Invalid content_hmac length".into()));
            }
            let mut expected_hmac = [0u8; 32];
            expected_hmac.copy_from_slice(&hmac_vec);

            let eager = match blob_policy {
                BlobSyncPolicy::EagerAll => true,
                BlobSyncPolicy::LazyOverBytes(limit) => *byte_len <= limit,
            };

            let dom = {
                let db = rt.db()?;
                db.domain_keys(space_id, *protection == 1)?
            };
            let local_state = if eager {
                if !blob_store::gblob_path(&vault_dir, blob_id)?.is_file() {
                    let raw_gblob = fetch_remote_blob_windowed(
                        transport,
                        signer,
                        blob_id,
                        *disk_len,
                    )?;
                    blob_store::verify_and_publish_remote_gblob_bytes(
                        &vault_dir,
                        &dom,
                        blob_id,
                        &blob_dek,
                        *byte_len,
                        Some(&expected_hmac),
                        &raw_gblob,
                    )?;
                }
                "ready"
            } else {
                "remote_only"
            };
            let wrapped_dek = dom.wrap_dek(blob_id, 1, &blob_dek)?;

            let db = rt.db_mut()?;
            // Remote blob already exists on R2 — record it so local edits never re-upload it!
            let mut uploaded = load_uploaded_blob_set(&db.conn)?;
            if uploaded.insert(blob_id.clone()) {
                save_uploaded_blob_set(&db.conn, &uploaded)?;
            }
            db.conn.execute(
                "INSERT INTO blobs (
                    blob_id, space_id, protection, content_hmac, byte_len, disk_len,
                    suite_id, wrapped_dek, key_ver, state, local_state, hlc, created_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, 'ready', ?9, ?10, ?11)
                ON CONFLICT(blob_id) DO UPDATE SET
                    local_state = CASE WHEN blobs.local_state = 'ready' THEN 'ready' ELSE excluded.local_state END,
                    wrapped_dek = excluded.wrapped_dek,
                    hlc = excluded.hlc",
                params![
                    blob_id,
                    space_id,
                    i64::from(*protection),
                    expected_hmac.as_slice(),
                    *byte_len as i64,
                    *disk_len as i64,
                    i64::from(*suite_id),
                    wrapped_dek,
                    local_state,
                    hlc,
                    created_at,
                ],
            )?;
        }
        SyncOp::UpsertFileAsset {
            id,
            space_id,
            protection,
            blob_id,
            plain_display_name,
            original_ext,
            mime_hint,
            preview_kind,
            origin_zone,
            hlc,
            created_at,
            updated_at,
        } => {
            let (stored_name, norm_name) = if *protection == 1 {
                let dom = rt.db()?.domain_keys(space_id, true)?;
                (
                    dom.encrypt_meta_str(id, "display_name", plain_display_name)?,
                    None,
                )
            } else {
                (
                    plain_display_name.clone(),
                    Some(plain_display_name.to_lowercase()),
                )
            };
            let db = rt.db_mut()?;
            db.conn.execute(
                "INSERT INTO file_assets (
                    id, space_id, protection, blob_id, display_name, normalized_name,
                    original_ext, mime_hint, preview_kind, origin_zone, hlc, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                ON CONFLICT(id) DO UPDATE SET
                    display_name = excluded.display_name,
                    normalized_name = excluded.normalized_name,
                    hlc = excluded.hlc,
                    updated_at = excluded.updated_at",
                params![
                    id,
                    space_id,
                    i64::from(*protection),
                    blob_id,
                    stored_name,
                    norm_name,
                    original_ext,
                    mime_hint,
                    preview_kind,
                    i64::from(*origin_zone),
                    hlc,
                    created_at,
                    updated_at,
                ],
            )?;
        }
        SyncOp::UpsertObject {
            id,
            space_id,
            type_id,
            plain_title,
            plain_subtitle,
            icon,
            cover_color,
            cover_media_id,
            wide_mode,
            daily_date,
            canonical_url,
            plain_properties_json,
            prop_hlcs_json,
            pinned,
            is_confidential,
            declassify_epoch,
            deleted_at,
            tag_ids,
            collection_ids,
            hlc,
            created_day,
            created_at,
            updated_at,
        } => {
            let db = rt.db_mut()?;
            if is_tombstoned_newer(&db.conn, "object", id, hlc)? {
                return Ok(());
            }
            upsert_remote_object_row(
                &db.conn,
                dek_opt.as_ref(),
                id,
                space_id,
                type_id,
                plain_title,
                plain_subtitle,
                icon.as_deref(),
                cover_color.as_deref(),
                cover_media_id.as_deref(),
                *wide_mode,
                daily_date.as_deref(),
                canonical_url.as_deref(),
                plain_properties_json,
                prop_hlcs_json,
                *pinned,
                *is_confidential,
                *declassify_epoch,
                deleted_at.as_deref(),
                tag_ids,
                collection_ids,
                hlc,
                created_day,
                created_at,
                updated_at,
            )?;
            touched_objects.insert(id.clone());
        }
        SyncOp::UpsertBlock {
            id,
            object_id,
            space_id: _,
            parent_block_id: _,
            sort_key,
            block_type,
            plain_content,
            plain_props_json,
            placement_hlc,
            content_hlc,
            is_confidential,
            created_at,
            updated_at,
        } => {
            let db = rt.db_mut()?;
            let obj_exists: Option<bool> = db
                .conn
                .prepare_cached("SELECT is_confidential FROM objects WHERE id = ?1")?
                .query_row(params![object_id], |r| Ok(r.get::<_, i64>(0)? != 0))
                .optional()?;
            let Some(eff_conf) = obj_exists else {
                return Ok(());
            };
            let use_conf = eff_conf || *is_confidential;

            let stored_content = if use_conf {
                let k = dek_opt.as_ref().ok_or(AppError::VaultLocked)?;
                crate::db::encrypt_field_if_conf(true, Some(k), object_id, "block_content", plain_content)?
            } else {
                plain_content.clone()
            };
            let stored_props = if use_conf {
                let k = dek_opt.as_ref().ok_or(AppError::VaultLocked)?;
                crate::db::encrypt_field_if_conf(true, Some(k), object_id, "block_props", plain_props_json)?
            } else {
                plain_props_json.clone()
            };

            let existing_blk: Option<(String, String, String, String, String, String)> = db
                .conn
                .prepare_cached(
                    "SELECT sort_key, block_type, content, props_json, placement_hlc, content_hlc
                     FROM blocks WHERE id = ?1",
                )?
                .query_row(params![id], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                })
                .optional()?;

            if let Some((cur_skey, cur_btype, cur_c, cur_p, cur_phlc, cur_chlc)) = existing_blk {
                // Detect true concurrent same-block content conflict (neither peer observed the other's content_hlc)
                let cur_plain_c =
                    decrypt_if_conf(eff_conf, dek_opt.as_ref(), object_id, "block_content", &cur_c)
                        .unwrap_or_default();
                let cur_plain_p =
                    decrypt_if_conf(eff_conf, dek_opt.as_ref(), object_id, "block_props", &cur_p)
                        .unwrap_or_default();

                let content_differs = cur_plain_c != *plain_content || cur_plain_p != *plain_props_json;
                let remote_unaware_of_local = !cur_chlc.is_empty()
                    && !cop.observed_hlc.is_empty()
                    && compare_hlc(&cur_chlc, &cop.observed_hlc).is_gt();
                let local_has_unpushed = has_unpushed_local_edit(&db.conn, object_id, id)?;

                if content_differs && (local_has_unpushed || remote_unaware_of_local) && cur_chlc != *content_hlc {
                    // Save a conflict backup revision BEFORE overwriting so neither block edit is ever lost!
                    save_conflict_backup_revision(
                        &db.conn,
                        object_id,
                        id,
                        &cur_btype,
                        &cur_plain_c,
                        &cur_plain_p,
                        plain_content,
                        plain_props_json,
                        compare_hlc(content_hlc, &cur_chlc).is_ge(),
                        use_conf,
                        dek_opt.as_ref(),
                    )?;
                    stats.conflict_backups_created += 1;
                }

                let (win_skey, win_phlc) = if compare_hlc(placement_hlc, &cur_phlc).is_ge() {
                    (sort_key.clone(), placement_hlc.clone())
                } else {
                    (cur_skey, cur_phlc)
                };
                let (win_btype, win_c, win_p, win_chlc) =
                    if compare_hlc(content_hlc, &cur_chlc).is_ge() {
                        (
                            block_type.clone(),
                            stored_content,
                            stored_props,
                            content_hlc.clone(),
                        )
                    } else {
                        (cur_btype, cur_c, cur_p, cur_chlc)
                    };
                let max_hlc = if compare_hlc(&win_phlc, &win_chlc).is_ge() {
                    win_phlc.clone()
                } else {
                    win_chlc.clone()
                };
                db.conn.execute(
                    "UPDATE blocks SET sort_key = ?1, block_type = ?2,
                            content = ?3, props_json = ?4, placement_hlc = ?5, content_hlc = ?6,
                            hlc = ?7, updated_at = ?8
                     WHERE id = ?9",
                    params![
                        win_skey,
                        win_btype,
                        win_c,
                        win_p,
                        win_phlc,
                        win_chlc,
                        max_hlc,
                        updated_at,
                        id,
                    ],
                )?;
            } else {
                let max_hlc = if compare_hlc(placement_hlc, content_hlc).is_ge() {
                    placement_hlc.clone()
                } else {
                    content_hlc.clone()
                };
                db.conn.execute(
                    "INSERT INTO blocks (
                        id, object_id, position, sort_key, block_type,
                        content, props_json, hlc, placement_hlc, content_hlc, created_at, updated_at
                    ) VALUES (?1, ?2, 0, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        id,
                        object_id,
                        sort_key,
                        block_type,
                        stored_content,
                        stored_props,
                        max_hlc,
                        placement_hlc,
                        content_hlc,
                        created_at,
                        updated_at,
                    ],
                )?;
            }
            touched_objects.insert(object_id.clone());
        }
        SyncOp::DeleteBlock {
            block_id,
            deleted_hlc,
            ..
        } => {
            let db = rt.db_mut()?;
            if let Some((oid, phlc, chlc)) = db
                .conn
                .prepare_cached("SELECT object_id, placement_hlc, content_hlc FROM blocks WHERE id = ?1")?
                .query_row(params![block_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
                .optional()?
            {
                let max_local = if compare_hlc(&phlc, &chlc).is_ge() { phlc } else { chlc };
                if compare_hlc(deleted_hlc, &max_local).is_ge() {
                    db.conn
                        .execute("DELETE FROM blocks WHERE id = ?1", params![block_id])?;
                    touched_objects.insert(oid);
                }
            }
        }
        SyncOp::MaskAsConfidential {
            object_id,
            space_id: _,
            promote_hlc,
            declassify_epoch,
        } => {
            let db = rt.db_mut()?;
            // If ConfidentialSession is currently locked (`dek_opt.is_none()`), immediately purge the
            // stale Normal copy + FTS5 entries so ZERO plaintext lingers while locked!
            // When ConfidentialSession unlocks, `drain_pending_confidential_inbox` will materialize the encrypted object!
            if dek_opt.is_none() {
                let cur: Option<(bool, i64)> = db
                    .conn
                    .prepare_cached("SELECT is_confidential, declassify_epoch FROM objects WHERE id = ?1")?
                    .query_row(params![object_id], |r| Ok((r.get::<_, i64>(0)? != 0, r.get(1)?)))
                    .optional()?;
                if let Some((is_conf, cur_decl)) = cur
                    && !is_conf
                    && *declassify_epoch >= cur_decl
                {
                    delete_fts_for_object(&db.conn, object_id)?;
                    db.conn
                        .execute("DELETE FROM objects WHERE id = ?1", params![object_id])?;
                }
            } else {
                let _ = promote_hlc;
            }
        }
        SyncOp::PurgeObject {
            object_id,
            space_id,
            observed_frontier_hlc,
            deleted_hlc,
        } => {
            let rescue_needed = {
                let db = rt.db()?;
                check_object_needs_editing_peer_rescue(&db.conn, object_id, observed_frontier_hlc)?
            };

            if rescue_needed {
                let rescued_hlc = rt.hlc.tick();
                let db = rt.db_mut()?;
                let (vid_hex, writer_id, mut next_op_seq): (String, String, u64) = db
                    .conn
                    .prepare_cached(
                        "SELECT sync_vault_id_hex, local_device_id, next_op_seq FROM sync_vault_state WHERE id = 1",
                    )?
                    .query_row([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as u64)))?;

                let is_conf: bool = db
                    .conn
                    .prepare_cached("SELECT is_confidential FROM objects WHERE id = ?1")?
                    .query_row(params![object_id], |r| Ok(r.get::<_, i64>(0)? != 0))?;
                if !is_conf || dek_opt.is_some() {
                    db.conn.execute(
                        "UPDATE objects SET hlc = ?1 WHERE id = ?2",
                        params![&rescued_hlc, object_id],
                    )?;
                    let (obj_op, blk_ops, blob_deps) =
                        build_full_object_and_block_ops(&db.conn, object_id, dek_opt.as_ref(), &rescued_hlc)?;
                    let rescue_op = SyncOp::RescueRestoreObject {
                        object_op: Box::new(obj_op),
                        block_ops: blk_ops.into_iter().map(|(_, b)| b).collect(),
                        rescued_hlc: rescued_hlc.clone(),
                    };
                    enqueue_outbox_op(
                        &db.conn,
                        &vmk,
                        &vid_hex,
                        &writer_id,
                        &mut next_op_seq,
                        u8::from(is_conf),
                        "object",
                        object_id,
                        space_id.as_deref(),
                        &rescued_hlc,
                        &rescued_hlc,
                        &blob_deps,
                        &rescue_op,
                    )?;
                    db.conn.execute(
                        "UPDATE sync_vault_state SET next_op_seq = ?1 WHERE id = 1",
                        params![next_op_seq as i64],
                    )?;
                    stats.rescued_objects += 1;
                }
            } else {
                let db = rt.db_mut()?;
                delete_fts_for_object(&db.conn, object_id)?;
                db.conn
                    .execute("DELETE FROM objects WHERE id = ?1", params![object_id])?;
                record_local_tombstone(
                    &db.conn,
                    "object",
                    object_id,
                    space_id.as_deref(),
                    observed_frontier_hlc,
                    deleted_hlc,
                )?;
                touched_objects.remove(object_id);
            }
        }
        SyncOp::RescueRestoreObject {
            object_op,
            block_ops,
            rescued_hlc,
        } => {
            // Clear any older tombstone so the rescued object + blocks resurrect cleanly!
            {
                let db = rt.db_mut()?;
                if let SyncOp::UpsertObject { id, .. } = object_op.as_ref() {
                    db.conn.execute(
                        "DELETE FROM sync_tombstones WHERE entity_type = 'object' AND entity_id = ?1 AND deleted_hlc <= ?2",
                        params![id, rescued_hlc],
                    )?;
                }
            }
            let inner_obj_cop = CommittedOp {
                writer_id: cop.writer_id.clone(),
                op_seq: cop.op_seq,
                edit_id: cop.edit_id.clone(),
                op_hlc: rescued_hlc.clone(),
                observed_hlc: cop.observed_hlc.clone(),
                op_secret_nonce_b64: cop.op_secret_nonce_b64.clone(),
                op: (**object_op).clone(),
            };
            apply_single_op(
                rt,
                transport,
                signer,
                &inner_obj_cop,
                blob_policy,
                stats,
                touched_objects,
            )?;
            for bop in block_ops {
                let inner_blk_cop = CommittedOp {
                    writer_id: cop.writer_id.clone(),
                    op_seq: cop.op_seq,
                    edit_id: cop.edit_id.clone(),
                    op_hlc: rescued_hlc.clone(),
                    observed_hlc: cop.observed_hlc.clone(),
                    op_secret_nonce_b64: cop.op_secret_nonce_b64.clone(),
                    op: bop.clone(),
                };
                apply_single_op(
                    rt,
                    transport,
                    signer,
                    &inner_blk_cop,
                    blob_policy,
                    stats,
                    touched_objects,
                )?;
            }
        }
    }
    Ok(())
}

fn is_tombstoned_newer(
    conn: &Connection,
    entity_type: &str,
    entity_id: &str,
    incoming_hlc: &str,
) -> AppResult<bool> {
    let del_hlc: Option<String> = conn
        .prepare_cached(
            "SELECT deleted_hlc FROM sync_tombstones WHERE entity_type = ?1 AND entity_id = ?2",
        )?
        .query_row(params![entity_type, entity_id], |r| r.get(0))
        .optional()?;
    Ok(del_hlc
        .as_deref()
        .is_some_and(|d| compare_hlc(d, incoming_hlc).is_ge()))
}

fn has_unpushed_local_edit(conn: &Connection, object_id: &str, block_id: &str) -> AppResult<bool> {
    conn.prepare_cached(
        "SELECT EXISTS(
            SELECT 1 FROM sync_outbox
            WHERE published_commit_seq IS NULL
              AND ((entity_type = 'object' AND entity_id = ?1)
                OR (entity_type = 'block' AND entity_id = ?2))
        )",
    )?
    .query_row(params![object_id, block_id], |r| Ok(r.get::<_, i64>(0)? != 0))
    .map_err(AppError::from)
}

fn check_object_needs_editing_peer_rescue(
    conn: &Connection,
    object_id: &str,
    observed_frontier_hlc: &str,
) -> AppResult<bool> {
    let Some(obj_hlc): Option<String> = conn
        .prepare_cached("SELECT hlc FROM objects WHERE id = ?1")?
        .query_row(params![object_id], |r| r.get(0))
        .optional()?
    else {
        return Ok(false);
    };

    let unpushed: bool = conn
        .prepare_cached(
            "SELECT EXISTS(
                SELECT 1 FROM sync_outbox
                WHERE published_commit_seq IS NULL
                  AND ((entity_type = 'object' AND entity_id = ?1)
                    OR (entity_type = 'block' AND entity_id IN (SELECT id FROM blocks WHERE object_id = ?1)))
            )",
        )?
        .query_row(params![object_id], |r| Ok(r.get::<_, i64>(0)? != 0))?;
    if unpushed {
        return Ok(true);
    }

    if !obj_hlc.is_empty() && compare_hlc(&obj_hlc, observed_frontier_hlc).is_gt() {
        return Ok(true);
    }
    let mut bstmt = conn.prepare_cached(
        "SELECT placement_hlc, content_hlc FROM blocks WHERE object_id = ?1",
    )?;
    let rows = bstmt.query_map(params![object_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    for r in rows {
        let (ph, ch) = r?;
        if (!ph.is_empty() && compare_hlc(&ph, observed_frontier_hlc).is_gt())
            || (!ch.is_empty() && compare_hlc(&ch, observed_frontier_hlc).is_gt())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[allow(clippy::too_many_arguments)]
fn save_conflict_backup_revision(
    conn: &Connection,
    object_id: &str,
    block_id: &str,
    block_type: &str,
    local_plain_content: &str,
    local_plain_props: &str,
    remote_plain_content: &str,
    remote_plain_props: &str,
    remote_won: bool,
    is_conf: bool,
    dek: Option<&[u8; 32]>,
) -> AppResult<()> {
    let (loser_c, loser_p) = if remote_won {
        (local_plain_content, local_plain_props)
    } else {
        (remote_plain_content, remote_plain_props)
    };
    let (raw_title, raw_sub, raw_props, rev): (String, String, String, i64) = conn
        .prepare_cached(
            "SELECT title, subtitle, properties_json, revision FROM objects WHERE id = ?1",
        )?
        .query_row(params![object_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;

    let backup_blocks_plain = serde_json::to_string(&vec![json!({
        "id": block_id,
        "blockType": block_type,
        "content": loser_c,
        "props": serde_json::from_str::<Value>(loser_p).unwrap_or_else(|_| json!({})),
    })])?;
    let stored_blocks_json = if is_conf {
        let k = dek.ok_or(AppError::VaultLocked)?;
        crate::db::encrypt_field_if_conf(true, Some(k), object_id, "rev_blocks", &backup_blocks_plain)?
    } else {
        backup_blocks_plain
    };
    let summary_plain = "同期コンフリクト自動保護スナップショット";
    let stored_summary = if is_conf {
        let k = dek.ok_or(AppError::VaultLocked)?;
        crate::db::encrypt_field_if_conf(true, Some(k), object_id, "rev_summary", summary_plain)?
    } else {
        summary_plain.to_string()
    };

    conn.execute(
        "INSERT INTO object_revisions (
            id, object_id, revision, title, subtitle, properties_json, blocks_json,
            block_count, is_confidential, is_conflict_backup, conflict_block_ids_json, summary, created_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8, 1, ?9, ?10, ?11)",
        params![
            new_id(),
            object_id,
            rev,
            raw_title,
            raw_sub,
            raw_props,
            stored_blocks_json,
            i64::from(is_conf),
            serde_json::to_string(&vec![block_id])?,
            stored_summary,
            now_iso(),
        ],
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn upsert_remote_object_row(
    conn: &Connection,
    dek: Option<&[u8; 32]>,
    id: &str,
    space_id: &str,
    type_id: &str,
    plain_title: &str,
    plain_subtitle: &str,
    icon: Option<&str>,
    cover_color: Option<&str>,
    cover_media_id: Option<&str>,
    wide_mode: bool,
    daily_date: Option<&str>,
    canonical_url: Option<&str>,
    plain_properties_json: &str,
    prop_hlcs_json: &str,
    pinned: bool,
    is_confidential: bool,
    declassify_epoch: i64,
    deleted_at: Option<&str>,
    tag_ids: &[String],
    collection_ids: &[String],
    hlc: &str,
    created_day: &str,
    created_at: &str,
    updated_at: &str,
) -> AppResult<()> {
    let existing: Option<(String, String, String, String, bool, i64)> = conn
        .prepare_cached(
            "SELECT properties_json, prop_hlcs_json, hlc, title, is_confidential, declassify_epoch
             FROM objects WHERE id = ?1",
        )?
        .query_row(params![id], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get::<_, i64>(4)? != 0,
                r.get(5)?,
            ))
        })
        .optional()?;

    let (eff_conf, eff_decl_ep) = if let Some((_, _, _, _, cur_conf, cur_decl)) = &existing {
        // Monotonic lattice: higher `declassify_epoch` wins; at equal epoch, `is_confidential = true` ALWAYS wins!
        if declassify_epoch > *cur_decl {
            (is_confidential, declassify_epoch)
        } else if declassify_epoch < *cur_decl {
            (*cur_conf, *cur_decl)
        } else {
            (*cur_conf || is_confidential, *cur_decl)
        }
    } else {
        (is_confidential, declassify_epoch)
    };

    let (merged_props_plain, merged_prop_hlcs_str) =
        if let Some((cur_raw_p, cur_phlcs_str, cur_hlc, _, cur_conf, _)) = &existing {
            let cur_plain_p =
                decrypt_if_conf(*cur_conf, dek, id, "properties", cur_raw_p).unwrap_or_else(|_| "{}".into());
            let cur_val: Value =
                serde_json::from_str::<Value>(&cur_plain_p).unwrap_or_else(|_| json!({}));
            let inc_val: Value =
                serde_json::from_str::<Value>(plain_properties_json).unwrap_or_else(|_| json!({}));
            let cur_phlcs: BTreeMap<String, String> =
                serde_json::from_str(cur_phlcs_str).unwrap_or_default();
            let inc_phlcs: BTreeMap<String, String> =
                serde_json::from_str(prop_hlcs_json).unwrap_or_default();
            let (m_val, m_hlcs) =
                merge_properties_field_lww(&cur_val, &cur_phlcs, cur_hlc, &inc_val, &inc_phlcs, hlc);
            (
                serde_json::to_string(&m_val)?,
                serde_json::to_string(&m_hlcs)?,
            )
        } else {
            (plain_properties_json.to_string(), prop_hlcs_json.to_string())
        };

    let stored_props = if eff_conf {
        let k = dek.ok_or(AppError::VaultLocked)?;
        crate::db::encrypt_field_if_conf(true, Some(k), id, "properties", &merged_props_plain)?
    } else {
        merged_props_plain
    };

    let valid_cover = cover_media_id.filter(|cid| {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM file_assets WHERE id = ?1)",
            params![cid],
            |r| Ok(r.get::<_, i64>(0)? != 0),
        )
        .unwrap_or(false)
    });

    if let Some((_, _, cur_hlc, _, cur_conf, _)) = existing {
        let incoming_wins_env = compare_hlc(hlc, &cur_hlc).is_ge();
        if incoming_wins_env {
            let stored_title = if eff_conf {
                let k = dek.ok_or(AppError::VaultLocked)?;
                crate::db::encrypt_field_if_conf(true, Some(k), id, "title", plain_title)?
            } else {
                plain_title.to_string()
            };
            let stored_sub = if eff_conf {
                let k = dek.ok_or(AppError::VaultLocked)?;
                crate::db::encrypt_field_if_conf(true, Some(k), id, "subtitle", plain_subtitle)?
            } else {
                plain_subtitle.to_string()
            };
            conn.execute(
                "UPDATE objects SET
                    type_id = ?1, title = ?2, subtitle = ?3, icon = ?4, cover_color = ?5,
                    cover_media_id = ?6, wide_mode = ?7, daily_date = ?8, canonical_url = ?9,
                    properties_json = ?10, prop_hlcs_json = ?11, pinned = ?12,
                    is_confidential = ?13, declassify_epoch = ?14, deleted_at = ?15,
                    excerpt = CASE WHEN ?13 = 1 THEN '' ELSE excerpt END,
                    revision = revision + 1, hlc = ?16, updated_at = ?17
                 WHERE id = ?18",
                params![
                    type_id,
                    stored_title,
                    stored_sub,
                    icon,
                    cover_color,
                    valid_cover,
                    i64::from(wide_mode),
                    daily_date,
                    canonical_url,
                    stored_props,
                    merged_prop_hlcs_str,
                    i64::from(pinned),
                    i64::from(eff_conf),
                    eff_decl_ep,
                    deleted_at,
                    hlc,
                    updated_at,
                    id,
                ],
            )?;
        } else {
            // Even when local envelope HLC is newer, still apply merged properties & confidential lattice!
            if eff_conf && !cur_conf {
                let k = dek.ok_or(AppError::VaultLocked)?;
                let (ct, cs): (String, String) = conn
                    .prepare_cached("SELECT title, subtitle FROM objects WHERE id = ?1")?
                    .query_row(params![id], |r| Ok((r.get(0)?, r.get(1)?)))?;
                let et = crate::db::encrypt_field_if_conf(true, Some(k), id, "title", &ct)?;
                let es = crate::db::encrypt_field_if_conf(true, Some(k), id, "subtitle", &cs)?;
                conn.execute(
                    "UPDATE objects SET title = ?1, subtitle = ?2, properties_json = ?3, prop_hlcs_json = ?4,
                            is_confidential = 1, declassify_epoch = ?5, excerpt = ''
                     WHERE id = ?6",
                    params![et, es, stored_props, merged_prop_hlcs_str, eff_decl_ep, id],
                )?;
            } else {
                conn.execute(
                    "UPDATE objects SET properties_json = ?1, prop_hlcs_json = ?2, declassify_epoch = ?3 WHERE id = ?4",
                    params![stored_props, merged_prop_hlcs_str, eff_decl_ep, id],
                )?;
            }
        }
    } else {
        let stored_title = if eff_conf {
            let k = dek.ok_or(AppError::VaultLocked)?;
            crate::db::encrypt_field_if_conf(true, Some(k), id, "title", plain_title)?
        } else {
            plain_title.to_string()
        };
        let stored_sub = if eff_conf {
            let k = dek.ok_or(AppError::VaultLocked)?;
            crate::db::encrypt_field_if_conf(true, Some(k), id, "subtitle", plain_subtitle)?
        } else {
            plain_subtitle.to_string()
        };
        conn.execute(
            "INSERT INTO objects (
                id, space_id, type_id, title, subtitle, icon, cover_color, cover_media_id,
                wide_mode, daily_date, canonical_url, properties_json, prop_hlcs_json,
                excerpt, pinned, is_confidential, declassify_epoch, deleted_at, word_count,
                revision, hlc, created_day, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, '', ?14, ?15, ?16, ?17, 0, 1, ?18, ?19, ?20, ?21)",
            params![
                id,
                space_id,
                type_id,
                stored_title,
                stored_sub,
                icon,
                cover_color,
                valid_cover,
                i64::from(wide_mode),
                daily_date,
                canonical_url,
                stored_props,
                merged_prop_hlcs_str,
                i64::from(pinned),
                i64::from(eff_conf),
                eff_decl_ep,
                deleted_at,
                hlc,
                created_day,
                created_at,
                updated_at,
            ],
        )?;
    }

    // Reconcile explicit tag_ids & collection_ids (union/replace for surviving tags/collections)
    conn.execute("DELETE FROM object_tags WHERE object_id = ?1", params![id])?;
    for tid in tag_ids {
        let tag_exists: bool = conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM tags WHERE id = ?1)")?
            .query_row(params![tid], |r| Ok(r.get::<_, i64>(0)? != 0))?;
        if tag_exists {
            conn.execute(
                "INSERT OR IGNORE INTO object_tags (object_id, tag_id, hlc) VALUES (?1, ?2, ?3)",
                params![id, tid, hlc],
            )?;
        }
    }
    conn.execute(
        "DELETE FROM collection_objects WHERE object_id = ?1",
        params![id],
    )?;
    for (pos, cid) in collection_ids.iter().enumerate() {
        let col_exists: bool = conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM collections WHERE id = ?1)")?
            .query_row(params![cid], |r| Ok(r.get::<_, i64>(0)? != 0))?;
        if col_exists {
            conn.execute(
                "INSERT OR IGNORE INTO collection_objects (collection_id, object_id, position, hlc)
                 VALUES (?1, ?2, ?3, ?4)",
                params![cid, id, pos as i64, hlc],
            )?;
        }
    }
    Ok(())
}

fn delete_fts_for_object(conn: &Connection, object_id: &str) -> AppResult<()> {
    if let Some(rowid) = conn
        .prepare_cached("SELECT rowid FROM objects WHERE id = ?1")?
        .query_row(params![object_id], |r| r.get::<_, i64>(0))
        .optional()?
    {
        for tbl in [
            "objects_fts_trigram",
            "objects_fts_unicode",
            "objects_fts_unigram",
        ] {
            conn.execute(&format!("DELETE FROM {tbl} WHERE rowid = ?1"), params![rowid])?;
        }
    }
    Ok(())
}

/// Recomputes deterministic block `position = 0..N` from `(sort_key ASC, id ASC)`, updates `excerpt`,
/// `word_count`, `links`, `object_asset_refs`, inline `#[[tagId|name]]` `object_tags`, and Triple-FTS5!
fn reconcile_object_derived_indexes(
    conn: &Connection,
    object_id: &str,
    dek: Option<&[u8; 32]>,
) -> AppResult<()> {
    let Some((rowid, space_id, raw_title, raw_sub, cover_media_id, is_conf, deleted_at)): Option<(
        i64,
        String,
        String,
        String,
        Option<String>,
        bool,
        Option<String>,
    )> = conn
        .prepare_cached(
            "SELECT rowid, space_id, title, subtitle, cover_media_id, is_confidential, deleted_at
             FROM objects WHERE id = ?1",
        )?
        .query_row(params![object_id], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get::<_, i64>(5)? != 0,
                r.get(6)?,
            ))
        })
        .optional()?
    else {
        return Ok(());
    };

    let blocks: Vec<(String, String, String, String)> = {
        let mut s = conn.prepare_cached(
            "SELECT id, block_type, content, props_json
             FROM blocks WHERE object_id = ?1 ORDER BY sort_key ASC, id ASC",
        )?;
        let rows = s.query_map(params![object_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    let mut plain_lines = Vec::new();
    let mut word_count: i64 = 0;
    conn.execute(
        "DELETE FROM object_links WHERE source_object_id = ?1",
        params![object_id],
    )?;
    conn.execute(
        "DELETE FROM object_asset_refs WHERE object_id = ?1",
        params![object_id],
    )?;
    if let Some(ref cid) = cover_media_id {
        let _ = conn.execute(
            "INSERT OR IGNORE INTO object_asset_refs (object_id, slot_key, asset_id, hlc)
             VALUES (?1, 'cover', ?2, '')",
            params![object_id, cid],
        );
    }

    for (idx, (bid, btype, raw_c, raw_p)) in blocks.iter().enumerate() {
        conn.execute(
            "UPDATE blocks SET position = ?1 WHERE id = ?2",
            params![idx as i64, bid],
        )?;
        let Ok(plain_c) = decrypt_if_conf(is_conf, dek, object_id, "block_content", raw_c) else {
            continue;
        };
        let Ok(plain_p) = decrypt_if_conf(is_conf, dek, object_id, "block_props", raw_p) else {
            continue;
        };
        word_count += plain_c.split_whitespace().count() as i64;
        if !plain_c.trim().is_empty() {
            plain_lines.push(plain_c.clone());
        }

        // Rebuild `@[[targetId|label]]` and `object_ref` links
        for target_id in extract_inline_mention_ids(&plain_c) {
            let exists: bool = conn
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM objects WHERE id = ?1)")?
                .query_row(params![&target_id], |r| Ok(r.get::<_, i64>(0)? != 0))?;
            if exists {
                let snip = if is_conf {
                    if let Some(k) = dek {
                        crate::db::encrypt_field_if_conf(true, Some(k), object_id, "link_snippet", &plain_c)?
                    } else {
                        String::new()
                    }
                } else {
                    plain_c.chars().take(160).collect()
                };
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO object_links (id, space_id, source_object_id, source_block_id, target_object_id, link_kind, context_snippet, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, 'mention', ?6, ?7)",
                    params![new_id(), &space_id, object_id, bid, &target_id, snip, now_iso()],
                );
            }
        }

        // Rebuild inline `#[[tagId|name]]` -> `object_tags`
        let parsed_props_val = serde_json::from_str::<Value>(&plain_p).unwrap_or_else(|_| json!({}));
        for tid in extract_inline_tag_ids(&plain_c, &parsed_props_val) {
            let exists: bool = conn
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM tags WHERE id = ?1)")?
                .query_row(params![&tid], |r| Ok(r.get::<_, i64>(0)? != 0))?;
            if exists {
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO object_tags (object_id, tag_id, hlc) VALUES (?1, ?2, '')",
                    params![object_id, tid],
                );
            }
        }

        if let Ok(p_val) = serde_json::from_str::<Value>(&plain_p) {
            if btype == "image"
                && let Some(mid) = p_val.get("mediaId").and_then(|v| v.as_str())
                && !mid.is_empty()
            {
                let valid_asset: bool = conn
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM file_assets WHERE id = ?1)")?
                    .query_row(params![mid], |r| Ok(r.get::<_, i64>(0)? != 0))?;
                if valid_asset {
                    let _ = conn.execute(
                        "INSERT OR IGNORE INTO object_asset_refs (object_id, slot_key, asset_id, hlc)
                         VALUES (?1, ?2, ?3, '')",
                        params![object_id, format!("block:{bid}"), mid],
                    );
                }
            } else if btype == "attachment"
                && let Some(aid) = p_val.get("assetId").and_then(|v| v.as_str())
                && !aid.is_empty()
            {
                let valid_asset: bool = conn
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM file_assets WHERE id = ?1)")?
                    .query_row(params![aid], |r| Ok(r.get::<_, i64>(0)? != 0))?;
                if valid_asset {
                    let _ = conn.execute(
                        "INSERT OR IGNORE INTO object_asset_refs (object_id, slot_key, asset_id, hlc)
                         VALUES (?1, ?2, ?3, '')",
                        params![object_id, format!("block:{bid}"), aid],
                    );
                }
            } else if btype == "object_ref"
                && let Some(rid) = p_val.get("refObjectId").and_then(|v| v.as_str())
                && !rid.is_empty()
            {
                let exists: bool = conn
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM objects WHERE id = ?1)")?
                    .query_row(params![rid], |r| Ok(r.get::<_, i64>(0)? != 0))?;
                if exists {
                    let _ = conn.execute(
                        "INSERT OR IGNORE INTO object_links (id, space_id, source_object_id, source_block_id, target_object_id, link_kind, context_snippet, created_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, 'embed', '', ?6)",
                        params![new_id(), &space_id, object_id, bid, rid, now_iso()],
                    );
                }
            }
        }
    }

    let full_body = plain_lines.join("\n");
    let excerpt: String = if is_conf {
        String::new()
    } else {
        full_body.chars().take(220).collect()
    };
    conn.execute(
        "UPDATE objects SET excerpt = ?1, word_count = ?2, revision = revision + 1 WHERE id = ?3",
        params![&excerpt, word_count, object_id],
    )?;

    for tbl in [
        "objects_fts_trigram",
        "objects_fts_unicode",
        "objects_fts_unigram",
    ] {
        conn.execute(&format!("DELETE FROM {tbl} WHERE rowid = ?1"), params![rowid])?;
    }
    // Strict invariant: NEVER index Confidential or Soft-Deleted objects into FTS5!
    if !is_conf && deleted_at.is_none() {
        for tbl in [
            "objects_fts_trigram",
            "objects_fts_unicode",
            "objects_fts_unigram",
        ] {
            conn.execute(
                &format!(
                    "INSERT INTO {tbl} (rowid, object_id, space_id, title, subtitle, body)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
                ),
                params![rowid, object_id, &space_id, &raw_title, &raw_sub, &full_body],
            )?;
        }
    }
    Ok(())
}

// ---------- Android On-Demand `GCBLOB02` Chunk Hydration (`remote_only -> ready`) ----------

/// Hydrate a `local_state = 'remote_only'` blob on demand (e.g. when tapped on Android), fetching
/// chunks via HTTP `Range` (`16 MiB` windows), authenticating every `1 MiB` `GCBLOB02` chunk's
/// Poly1305 tag + `(logical_vault_id, space_id, protection, chunk_index, is_final)` AAD + `content_hmac`,
/// atomically publishing `.gblob`, and transitioning `local_state = 'ready'`!
pub fn hydrate_remote_blob(
    rt: &mut VaultRuntime,
    transport: &dyn SyncTransport,
    blob_id: &str,
) -> AppResult<()> {
    let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
    let vault_dir = rt.vault_dir.clone();
    let (local_keys, space_id, prot, byte_len, disk_len, wdek, key_ver, hmac_vec, lstate) = {
        let db = rt.db()?;
        let lk = load_local_device_keys(&db.conn, &vmk)?;
        let row = db
            .conn
            .prepare_cached(
                "SELECT space_id, protection, byte_len, disk_len, wrapped_dek, key_ver, content_hmac, local_state
                 FROM blobs WHERE blob_id = ?1",
            )?
            .query_row(params![blob_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? as u8,
                    r.get::<_, i64>(2)? as u64,
                    r.get::<_, i64>(3)? as u64,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)? as u32,
                    r.get::<_, Vec<u8>>(6)?,
                    r.get::<_, String>(7)?,
                ))
            })?;
        (lk, row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7)
    };
    if lstate == "ready" && blob_store::gblob_path(&vault_dir, blob_id)?.is_file() {
        return Ok(());
    }
    let dom = rt.db()?.domain_keys(&space_id, prot == 1)?;
    let blob_dek = dom.unwrap_dek(blob_id, key_ver, &wdek)?;
    if hmac_vec.len() != 32 {
        return Err(AppError::Integrity("Corrupted blob content_hmac".into()));
    }
    let mut expected_hmac = [0u8; 32];
    expected_hmac.copy_from_slice(&hmac_vec);

    let signer = WorkerAuthSigner {
        sync_vault_id_hex: local_keys.sync_vault_id_hex,
        device_id: local_keys.device_id,
        sign_kp: local_keys.sign_kp,
    };

    // Fetch via bounded Range windows (`MULTIPART_PART_BYTES`) so mobile networks resume cleanly
    let mut assembled = Vec::with_capacity(disk_len as usize);
    let mut offset = 0u64;
    while offset < disk_len {
        let end_incl = (offset + MULTIPART_PART_BYTES as u64 - 1).min(disk_len - 1);
        let part = transport
            .get_range(&blob_r2_key(blob_id), Some((offset, end_incl)), Some(&signer))?
            .ok_or_else(|| AppError::NotFound(format!("remote blob {blob_id}")))?;
        if part.is_empty() {
            return Err(AppError::Network("Empty Range response during blob hydration".into()));
        }
        offset += part.len() as u64;
        assembled.extend_from_slice(&part);
    }

    blob_store::verify_and_publish_remote_gblob_bytes(
        &vault_dir,
        &dom,
        blob_id,
        &blob_dek,
        byte_len,
        Some(&expected_hmac),
        &assembled,
    )?;

    let db = rt.db_mut()?;
    db.conn.execute(
        "UPDATE blobs SET local_state = 'ready' WHERE blob_id = ?1",
        params![blob_id],
    )?;
    Ok(())
}

/// Non-blocking `hydrate_remote_blob` for `Mutex<Option<VaultRuntime>>`: releases the runtime mutex
/// across the entire multi-megabyte HTTP Range download and chunk AEAD verification!
pub fn hydrate_remote_blob_shared(
    shared_rt: &Mutex<Option<VaultRuntime>>,
    transport: &dyn SyncTransport,
    blob_id: &str,
) -> AppResult<()> {
    let (vault_dir, signer, dom, blob_dek, byte_len, disk_len, expected_hmac) = {
        let mut guard = shared_rt
            .lock()
            .map_err(|_| AppError::Database("Vault runtime mutex poisoned".into()))?;
        let rt = guard.as_mut().ok_or(AppError::VaultLocked)?;
        let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
        let vault_dir = rt.vault_dir.clone();
        let (local_keys, space_id, prot, byte_len, disk_len, wdek, key_ver, hmac_vec, lstate) = {
            let db = rt.db()?;
            let lk = load_local_device_keys(&db.conn, &vmk)?;
            let row = db
                .conn
                .prepare_cached(
                    "SELECT space_id, protection, byte_len, disk_len, wrapped_dek, key_ver, content_hmac, local_state
                     FROM blobs WHERE blob_id = ?1",
                )?
                .query_row(params![blob_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)? as u8,
                        r.get::<_, i64>(2)? as u64,
                        r.get::<_, i64>(3)? as u64,
                        r.get::<_, String>(4)?,
                        r.get::<_, i64>(5)? as u32,
                        r.get::<_, Vec<u8>>(6)?,
                        r.get::<_, String>(7)?,
                    ))
                })?;
            (lk, row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7)
        };
        if lstate == "ready" && blob_store::gblob_path(&vault_dir, blob_id)?.is_file() {
            return Ok(());
        }
        let dom = rt.db()?.domain_keys(&space_id, prot == 1)?;
        let blob_dek = dom.unwrap_dek(blob_id, key_ver, &wdek)?;
        if hmac_vec.len() != 32 {
            return Err(AppError::Integrity("Corrupted blob content_hmac".into()));
        }
        let mut expected_hmac = [0u8; 32];
        expected_hmac.copy_from_slice(&hmac_vec);
        let signer = WorkerAuthSigner {
            sync_vault_id_hex: local_keys.sync_vault_id_hex,
            device_id: local_keys.device_id,
            sign_kp: local_keys.sign_kp,
        };
        (
            vault_dir,
            signer,
            dom,
            blob_dek,
            byte_len,
            disk_len,
            expected_hmac,
        )
    };

    // Network I/O + 1 MiB chunk AEAD verification execute completely OUTSIDE `shared_rt` lock!
    let assembled = fetch_remote_blob_windowed(transport, &signer, blob_id, disk_len)?;
    blob_store::verify_and_publish_remote_gblob_bytes(
        &vault_dir,
        &dom,
        blob_id,
        &blob_dek,
        byte_len,
        Some(&expected_hmac),
        &assembled,
    )?;

    let mut guard = shared_rt
        .lock()
        .map_err(|_| AppError::Database("Vault runtime mutex poisoned".into()))?;
    let rt = guard.as_mut().ok_or(AppError::VaultLocked)?;
    rt.crypto.require_unlocked()?;
    rt.db_mut()?.conn.execute(
        "UPDATE blobs SET local_state = 'ready' WHERE blob_id = ?1",
        params![blob_id],
    )?;
    Ok(())
}

// ---------- Non-Blocking Shared Sync Orchestrator (Zero UI Lock Contention) ----------

struct PrefetchedOverlayTransport<'a> {
    inner: &'a dyn SyncTransport,
    bundle: Mutex<Option<DeltaBundlePayload>>,
    head: Option<(Vec<u8>, String)>,
    objects: HashMap<String, Vec<u8>>,
}

impl SyncTransport for PrefetchedOverlayTransport<'_> {
    fn put_immutable(
        &self,
        key: &str,
        body: &[u8],
        signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<()> {
        self.inner.put_immutable(key, body, signer)
    }

    fn put_immutable_file(
        &self,
        key: &str,
        path: &Path,
        signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<()> {
        self.inner.put_immutable_file(key, path, signer)
    }

    fn get_range(
        &self,
        key: &str,
        range: Option<(u64, u64)>,
        signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<Option<Vec<u8>>> {
        if let Some(bytes) = self.objects.get(key) {
            if let Some((start, end_incl)) = range {
                if start > end_incl || start >= bytes.len() as u64 {
                    return Err(AppError::Validation("Invalid byte range".into()));
                }
                let end = ((end_incl + 1) as usize).min(bytes.len());
                return Ok(Some(bytes[start as usize..end].to_vec()));
            }
            return Ok(Some(bytes.clone()));
        }
        self.inner.get_range(key, range, signer)
    }

    fn get_head(&self, signer: Option<&WorkerAuthSigner>) -> AppResult<Option<(Vec<u8>, String)>> {
        if let Some(ref h) = self.head {
            return Ok(Some(h.clone()));
        }
        self.inner.get_head(signer)
    }

    fn cas_head(
        &self,
        expected_etag: Option<&str>,
        new_head: &[u8],
        signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<CasOutcome> {
        self.inner.cas_head(expected_etag, new_head, signer)
    }

    fn fetch_delta_bundle(
        &self,
        _since_hash: &str,
        _signer: Option<&WorkerAuthSigner>,
    ) -> AppResult<Option<DeltaBundlePayload>> {
        Ok(self.bundle.lock().ok().and_then(|mut g| g.take()))
    }
}

fn pull_remote_shared_unlocked(
    shared_rt: &Mutex<Option<VaultRuntime>>,
    transport: &dyn SyncTransport,
    blob_policy: BlobSyncPolicy,
) -> AppResult<SyncCycleReport> {
    // Short Lock #1 (~1ms): Harvest local changes & read sync anchor + cached epoch KEKs
    let (vault_dir, signer, sync_vault_id_hex, last_seq, last_hash, is_conf_locked, epoch_keks) = {
        let mut guard = shared_rt
            .lock()
            .map_err(|_| AppError::Database("Vault runtime mutex poisoned".into()))?;
        let rt = guard.as_mut().ok_or(AppError::VaultLocked)?;
        rt.crypto.require_unlocked()?;
        ensure_not_quarantined(rt)?;
        require_no_join_replay(&rt.db()?.conn)?;
        harvest_local_changes_to_outbox(rt)?;

        let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
        let vault_dir = rt.vault_dir.clone();
        let is_conf_locked = rt.crypto.is_confidential_locked();
        let db = rt.db()?;
        let lk = load_local_device_keys(&db.conn, &vmk)?;
        let (lseq, lhash) = read_verified_head(&db.conn)?;

        let mut keks: HashMap<(u64, u8), LockedKey> = HashMap::new();
        {
            let mut ks = db
                .conn
                .prepare_cached("SELECT key_epoch, protection, wrapped_kek_local FROM sync_epoch_keys")?;
            let rows: Vec<(u64, u8, String)> = ks
                .query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)? as u64,
                        r.get::<_, i64>(1)? as u8,
                        r.get(2)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            for (ep, prot, w) in rows {
                let aad = format!(
                    "gapacities.v3.local_epoch_kek:{}:{ep}:{prot}",
                    lk.sync_vault_id_hex
                );
                if let Ok(k) = unwrap_local_secret(&vmk, &aad, &w) {
                    keks.insert((ep, prot), k);
                }
            }
        }
        let signer = WorkerAuthSigner {
            sync_vault_id_hex: lk.sync_vault_id_hex.clone(),
            device_id: lk.device_id,
            sign_kp: lk.sign_kp,
        };
        (
            vault_dir,
            signer,
            lk.sync_vault_id_hex,
            lseq,
            lhash,
            is_conf_locked,
            keks,
        )
    };

    // Network Pull Phase (ZERO `shared_rt` lock held — UI remains 100% responsive!)
    let mut prefetched_objects: HashMap<String, Vec<u8>> = HashMap::new();
    let prefetched_head: Option<(Vec<u8>, String)>;
    let mut prefetched_bundle: Option<DeltaBundlePayload> = None;
    let mut commits_for_blob_scan: Vec<CommitRecord> = Vec::new();

    if let Some(mut bundle) = transport.fetch_delta_bundle(&last_hash, Some(&signer))? {
        if let Ok(rhead) = serde_json::from_slice::<SignedHead>(&bundle.head_bytes) {
            if bundle.up_to_date
                && rhead.head_seq == last_seq
                && (last_hash.is_empty() || rhead.head_commit_hash_hex == last_hash)
            {
                // Still drain confidential inbox if unlocked!
                let mut rep = SyncCycleReport {
                    head_seq: last_seq,
                    ..Default::default()
                };
                if !is_conf_locked {
                    let mut guard = shared_rt
                        .lock()
                        .map_err(|_| AppError::Database("Vault runtime mutex poisoned".into()))?;
                    if let Some(rt) = guard.as_mut()
                        && !rt.crypto.is_locked()
                        && !rt.crypto.is_confidential_locked()
                    {
                        rep.applied_confidential_ops +=
                            drain_pending_confidential_inbox(rt, transport, blob_policy)?;
                    }
                }
                return Ok(rep);
            }
        }
        // Ensure any packs omitted from the inline 6 MiB budget are also prefetched outside the lock!
        for raw_c in &bundle.commits_raw {
            if let Ok(c) = serde_json::from_slice::<CommitRecord>(raw_c) {
                if c.writer_id != signer.device_id {
                    for pref in &c.packs {
                        if !bundle.packs_raw.contains_key(&pref.pack_id) {
                            if let Some(p_bytes) =
                                transport.get_range(&pack_r2_key(&pref.pack_id), None, Some(&signer))?
                            {
                                bundle.packs_raw.insert(pref.pack_id.clone(), p_bytes);
                            }
                        }
                    }
                }
                commits_for_blob_scan.push(c);
            }
        }
        for (pid, pbytes) in &bundle.packs_raw {
            prefetched_objects.insert(pack_r2_key(pid), pbytes.clone());
        }
        prefetched_head = Some((bundle.head_bytes.clone(), bundle.etag.clone()));
        prefetched_bundle = Some(bundle);
    } else {
        let Some((head_bytes, etag)) = transport.get_head(Some(&signer))? else {
            return Ok(SyncCycleReport::default());
        };
        if let Ok(rhead) = serde_json::from_slice::<SignedHead>(&head_bytes) {
            if rhead.head_seq == last_seq
                && (last_hash.is_empty() || rhead.head_commit_hash_hex == last_hash)
            {
                let mut rep = SyncCycleReport {
                    head_seq: last_seq,
                    ..Default::default()
                };
                if !is_conf_locked {
                    let mut guard = shared_rt
                        .lock()
                        .map_err(|_| AppError::Database("Vault runtime mutex poisoned".into()))?;
                    if let Some(rt) = guard.as_mut()
                        && !rt.crypto.is_locked()
                        && !rt.crypto.is_confidential_locked()
                    {
                        rep.applied_confidential_ops +=
                            drain_pending_confidential_inbox(rt, transport, blob_policy)?;
                    }
                }
                return Ok(rep);
            }
            if rhead.head_seq > last_seq {
                let delta = (rhead.head_seq - last_seq) as usize;
                let mut cursor = rhead.head_commit_hash_hex.clone();
                for _ in 0..delta.min(512) {
                    let ckey = commit_r2_key(&cursor);
                    let Some(raw_c) = transport.get_range(&ckey, None, Some(&signer))? else {
                        break;
                    };
                    let Ok(c) = serde_json::from_slice::<CommitRecord>(&raw_c) else {
                        prefetched_objects.insert(ckey, raw_c);
                        break;
                    };
                    if c.writer_id != signer.device_id {
                        for pref in &c.packs {
                            let pkey = pack_r2_key(&pref.pack_id);
                            if !prefetched_objects.contains_key(&pkey)
                                && let Some(raw_p) = transport.get_range(&pkey, None, Some(&signer))?
                            {
                                prefetched_objects.insert(pkey, raw_p);
                            }
                        }
                    }
                    let prev = c.prev_commit_hash_hex.clone();
                    prefetched_objects.insert(ckey, raw_c);
                    commits_for_blob_scan.push(c);
                    cursor = prev;
                }
            }
        }
        prefetched_head = Some((head_bytes, etag));
    }

    // Pre-fetch eager `.gblob` bytes outside `shared_rt` lock whenever we already possess the epoch KEK!
    for c in &commits_for_blob_scan {
        if c.writer_id == signer.device_id {
            continue;
        }
        for pref in &c.packs {
            if pref.protection == 1 && is_conf_locked {
                continue;
            }
            let pkey = pack_r2_key(&pref.pack_id);
            let Some(raw_pack) = prefetched_objects.get(&pkey) else {
                continue;
            };
            let Some(kek) = epoch_keks.get(&(pref.key_epoch, pref.protection)) else {
                continue;
            };
            if let Ok(pack) = decrypt_and_verify_pack_padme(
                kek,
                &sync_vault_id_hex,
                c.seq,
                pref.key_epoch,
                pref.protection,
                &c.writer_id,
                &pref.pack_id,
                &pref.merkle_root_hex,
                raw_pack,
            ) {
                for cop in &pack.ops {
                    if let SyncOp::UpsertBlob {
                        blob_id,
                        byte_len,
                        disk_len,
                        ..
                    } = &cop.op
                    {
                        let eager = match blob_policy {
                            BlobSyncPolicy::EagerAll => true,
                            BlobSyncPolicy::LazyOverBytes(limit) => *byte_len <= limit,
                        };
                        let bkey = blob_r2_key(blob_id);
                        if eager
                            && !prefetched_objects.contains_key(&bkey)
                            && !blob_store::gblob_path(&vault_dir, blob_id)?.is_file()
                            && let Ok(raw_b) =
                                fetch_remote_blob_windowed(transport, &signer, blob_id, *disk_len)
                        {
                            prefetched_objects.insert(bkey, raw_b);
                        }
                    }
                }
            }
        }
    }

    let overlay = PrefetchedOverlayTransport {
        inner: transport,
        bundle: Mutex::new(prefetched_bundle),
        head: prefetched_head,
        objects: prefetched_objects,
    };

    // Short Lock #2 (~3ms): Harvest any concurrent UI edits & atomically apply prefetched commits!
    let mut guard = shared_rt
        .lock()
        .map_err(|_| AppError::Database("Vault runtime mutex poisoned".into()))?;
    let rt = guard.as_mut().ok_or(AppError::VaultLocked)?;
    rt.crypto.require_unlocked()?;
    ensure_not_quarantined(rt)?;
    harvest_local_changes_to_outbox(rt)?;
    let mut report = pull_and_apply_remote(rt, &overlay, blob_policy, None)?;
    if !rt.crypto.is_confidential_locked() {
        report.applied_confidential_ops +=
            drain_pending_confidential_inbox(rt, &overlay, blob_policy)?;
    }
    Ok(report)
}

/// Non-blocking end-to-end sync cycle (`Harvest -> Unlocked Pull -> Atomic Merge -> Unlocked Push`)
/// operating on `Mutex<Option<VaultRuntime>>` so neither Windows Tauri nor Android JNI ever holds
/// the database mutex while R2 HTTP transfers are in flight!
pub fn sync_now_shared(
    shared_rt: &Mutex<Option<VaultRuntime>>,
    transport: &dyn SyncTransport,
    blob_policy: BlobSyncPolicy,
) -> AppResult<SyncCycleReport> {
    let _flight = SYNC_FLIGHT_LOCK
        .lock()
        .map_err(|_| AppError::Io("Sync flight lock poisoned".into()))?;

    let mut report = pull_remote_shared_unlocked(shared_rt, transport, blob_policy)?;

    // Multi-batch non-blocking Push loop
    loop {
        let mut batch_committed = false;

        for _attempt in 0..8 {
            // Short Lock (~1-2ms): harvest & extract up to 512 pending outbox ops + KEKs
            let prep_opt = {
                let mut guard = shared_rt
                    .lock()
                    .map_err(|_| AppError::Database("Vault runtime mutex poisoned".into()))?;
                let rt = guard.as_mut().ok_or(AppError::VaultLocked)?;
                rt.crypto.require_unlocked()?;
                ensure_not_quarantined(rt)?;
                harvest_local_changes_to_outbox(rt)?;

                let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
                let vault_dir = rt.vault_dir.clone();
                let conf_locked = rt.crypto.is_confidential_locked();
                let db = rt.db()?;
                let local_keys = load_local_device_keys(&db.conn, &vmk)?;
                let (cur_epoch, rec_epoch, min_ckpt): (u64, u64, u64) = db
                    .conn
                    .prepare_cached(
                        "SELECT current_key_epoch, recovery_epoch, min_checkpoint_seq FROM sync_vault_state WHERE id = 1",
                    )?
                    .query_row([], |r| {
                        Ok((
                            r.get::<_, i64>(0)? as u64,
                            r.get::<_, i64>(1)? as u64,
                            r.get::<_, i64>(2)? as u64,
                        ))
                    })?;
                let uploaded = load_uploaded_blob_set(&db.conn)?;

                let mut stmt = db.conn.prepare_cached(
                    "SELECT writer_id, op_seq, edit_id, protection, op_hlc, observed_hlc,
                            op_secret_nonce_b64, payload_enc, blob_deps_json
                     FROM sync_outbox
                     WHERE published_commit_seq IS NULL
                     ORDER BY op_seq ASC
                     LIMIT 512",
                )?;
                let pending_rows: Vec<(String, u64, String, u8, String, String, String, String, String)> =
                    stmt.query_map([], |r| {
                        Ok((
                            r.get(0)?,
                            r.get::<_, i64>(1)? as u64,
                            r.get(2)?,
                            r.get::<_, i64>(3)? as u8,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                            r.get(8)?,
                        ))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;

                if pending_rows.is_empty() {
                    None
                } else {
                    let norm_kek = load_local_epoch_kek(
                        &db.conn,
                        &vmk,
                        &local_keys.sync_vault_id_hex,
                        cur_epoch,
                        0,
                    )?;
                    let conf_kek_opt = load_local_epoch_kek(
                        &db.conn,
                        &vmk,
                        &local_keys.sync_vault_id_hex,
                        cur_epoch,
                        1,
                    )
                    .ok();

                    let mut norm_ops = Vec::new();
                    let mut conf_ops = Vec::new();
                    let mut included_op_seqs = Vec::new();
                    let mut blobs_to_upload: Vec<String> = Vec::new();
                    let mut seen_b = HashSet::new();

                    for (wid, op_seq, edit_id, prot, op_hlc, obs_hlc, nonce_b64, payload_enc, deps_json) in
                        pending_rows
                    {
                        if prot == 1 && conf_kek_opt.is_none() {
                            continue;
                        }
                        let deps: Vec<String> = serde_json::from_str(&deps_json).unwrap_or_default();
                        for bid in deps {
                            if !uploaded.contains(&bid) && seen_b.insert(bid.clone()) {
                                blobs_to_upload.push(bid);
                            }
                        }
                        let aad = format!(
                            "gapacities.v3.outbox:{}:{wid}:{op_seq}:{prot}",
                            local_keys.sync_vault_id_hex
                        );
                        let op_bytes = security::decrypt_token_to_bytes(
                            vmk.as_bytes(),
                            &payload_enc,
                            aad.as_bytes(),
                        )?;
                        let op: SyncOp = serde_json::from_slice(&op_bytes)?;
                        let cop = CommittedOp {
                            writer_id: wid,
                            op_seq,
                            edit_id,
                            op_hlc,
                            observed_hlc: obs_hlc,
                            op_secret_nonce_b64: nonce_b64,
                            op,
                        };
                        included_op_seqs.push(op_seq);
                        if prot == 1 {
                            conf_ops.push(cop);
                        } else {
                            norm_ops.push(cop);
                        }
                    }

                    if included_op_seqs.is_empty() {
                        None
                    } else {
                        // Enforce 90% R2 Free Tier Upload Hard Brake before pushing
                        let mut est_blob_bytes = 0u64;
                        let mut est_class_a = 3u64;
                        for bid in &blobs_to_upload {
                            if let Ok(gpath) = blob_store::gblob_path(&vault_dir, bid)
                                && let Ok(meta) = fs::metadata(&gpath)
                            {
                                let len = meta.len();
                                est_blob_bytes = est_blob_bytes.saturating_add(len);
                                let parts = len.div_ceil(MULTIPART_PART_BYTES as u64).max(1);
                                est_class_a = est_class_a.saturating_add(
                                    parts + if len > MULTIPART_PART_BYTES as u64 { 2 } else { 0 },
                                );
                            }
                        }
                        let est_pack_bytes =
                            ((included_op_seqs.len() as u64).saturating_mul(512)).max(4096) + 2048;
                        if let Some(brake_reason) = crate::cf_analytics::evaluate_upload_hard_brake(
                            &db.conn,
                            est_blob_bytes.saturating_add(est_pack_bytes),
                            est_class_a,
                        )? {
                            let _ = crate::cf_analytics::set_last_hard_brake_reason(
                                &db.conn,
                                Some(&brake_reason),
                            );
                            report.quota_paused_reason = Some(brake_reason);
                            None
                        } else {
                            let _ = crate::cf_analytics::set_last_hard_brake_reason(&db.conn, None);
                            Some((
                                vault_dir,
                                local_keys,
                                cur_epoch,
                                rec_epoch,
                                min_ckpt,
                                read_verified_head(&db.conn)?,
                                conf_locked,
                                norm_kek,
                                conf_kek_opt,
                                norm_ops,
                                conf_ops,
                                included_op_seqs,
                                blobs_to_upload,
                            ))
                        }
                    }
                }
            };

            let Some((
                vault_dir,
                local_keys,
                cur_epoch,
                rec_epoch,
                min_ckpt,
                local_head,
                conf_locked,
                norm_kek,
                conf_kek_opt,
                norm_ops,
                conf_ops,
                included_op_seqs,
                blobs_to_upload,
            )) = prep_opt
            else {
                if let Ok(mut g) = shared_rt.lock()
                    && let Some(rt) = g.as_mut()
                    && !rt.crypto.is_locked()
                    && let Ok(db) = rt.db()
                {
                    let _ = crate::cf_analytics::flush_ledger_after_sync(&db.conn);
                }
                let _ = crate::cf_analytics::maybe_piggyback_refresh_shared(shared_rt);
                return Ok(report);
            };

            // Unlocked Network Push Phase (ZERO `shared_rt` lock held!)
            let signer = WorkerAuthSigner {
                sync_vault_id_hex: local_keys.sync_vault_id_hex.clone(),
                device_id: local_keys.device_id.clone(),
                sign_kp: local_keys.sign_kp.clone(),
            };

            let mut newly_uploaded_ids = Vec::new();
            for bid in &blobs_to_upload {
                let gpath = blob_store::gblob_path(&vault_dir, bid)?;
                if gpath.is_file() {
                    transport.put_immutable_file(&blob_r2_key(bid), &gpath, Some(&signer))?;
                    newly_uploaded_ids.push(bid.clone());
                }
            }
            if !newly_uploaded_ids.is_empty()
                && let Ok(mut g) = shared_rt.lock()
                && let Some(rt) = g.as_mut()
                && !rt.crypto.is_locked()
                && let Ok(db) = rt.db_mut()
            {
                let mut set = load_uploaded_blob_set(&db.conn)?;
                for bid in &newly_uploaded_ids {
                    set.insert(bid.clone());
                }
                let _ = save_uploaded_blob_set(&db.conn, &set);
            }

            let (head_bytes, head_etag) = transport
                .get_head(Some(&signer))?
                .ok_or_else(|| AppError::Integrity("Missing remote head before push".into()))?;
            let prev_head: SignedHead = serde_json::from_slice(&head_bytes)?;

            if !prev_head.matches_verified_parent(&local_head) {
                report.include_pull(pull_remote_shared_unlocked(shared_rt, transport, blob_policy)?);
                continue;
            }

            if !prev_head
                .active_members
                .iter()
                .any(|m| m.device_id == local_keys.device_id && m.status == "active")
            {
                return Err(AppError::AuthenticationFailed);
            }

            let next_seq = prev_head.head_seq + 1;
            let mut pack_refs = Vec::new();

            if !norm_ops.is_empty() {
                let min_s = norm_ops.iter().map(|o| o.op_seq).min();
                let max_s = norm_ops.iter().map(|o| o.op_seq).max();
                let (_, pack_id) = generate_hex_id_128();
                let pt = PackPlaintext {
                    sync_vault_id_hex: local_keys.sync_vault_id_hex.clone(),
                    commit_seq: next_seq,
                    writer_id: local_keys.device_id.clone(),
                    protection: 0,
                    key_epoch: cur_epoch,
                    ops: norm_ops,
                };
                let op_count = pt.ops.len();
                let (ct, mroot) = encrypt_pack_padme(&norm_kek, &pt, &pack_id)?;
                transport.put_immutable(&pack_r2_key(&pack_id), &ct, Some(&signer))?;
                pack_refs.push(PackEnvelopeRef {
                    pack_id,
                    protection: 0,
                    key_epoch: cur_epoch,
                    op_count,
                    merkle_root_hex: mroot,
                    byte_len: ct.len() as u64,
                    min_op_seq: min_s,
                    max_op_seq: max_s,
                });
            }
            if !conf_ops.is_empty()
                && let Some(ref conf_kek) = conf_kek_opt
            {
                let min_s = conf_ops.iter().map(|o| o.op_seq).min();
                let max_s = conf_ops.iter().map(|o| o.op_seq).max();
                let (_, pack_id) = generate_hex_id_128();
                let pt = PackPlaintext {
                    sync_vault_id_hex: local_keys.sync_vault_id_hex.clone(),
                    commit_seq: next_seq,
                    writer_id: local_keys.device_id.clone(),
                    protection: 1,
                    key_epoch: cur_epoch,
                    ops: conf_ops,
                };
                let op_count = pt.ops.len();
                let (ct, mroot) = encrypt_pack_padme(conf_kek, &pt, &pack_id)?;
                transport.put_immutable(&pack_r2_key(&pack_id), &ct, Some(&signer))?;
                pack_refs.push(PackEnvelopeRef {
                    pack_id,
                    protection: 1,
                    key_epoch: cur_epoch,
                    op_count,
                    merkle_root_hex: mroot,
                    byte_len: ct.len() as u64,
                    min_op_seq: min_s,
                    max_op_seq: max_s,
                });
            }

            let now = now_iso();
            let mut receipt = DeviceSyncReceipt {
                device_id: local_keys.device_id.clone(),
                normal_applied_seq: next_seq,
                conf_applied_seq: if conf_locked { 0 } else { next_seq },
                head_hash_hex: String::new(),
                updated_at: now.clone(),
                signature_b64: String::new(),
            };

            let mut commit = CommitRecord {
                sync_vault_id_hex: local_keys.sync_vault_id_hex.clone(),
                seq: next_seq,
                prev_commit_hash_hex: prev_head.head_commit_hash_hex.clone(),
                writer_id: local_keys.device_id.clone(),
                commit_kind: "data".into(),
                key_epoch: cur_epoch,
                recovery_epoch: rec_epoch,
                members: None,
                epoch_manifests: Vec::new(),
                packs: pack_refs,
                receipt: None,
                created_at: now.clone(),
                signature_b64: String::new(),
            };
            let commit_hash = sign_commit_record(&mut commit, &local_keys.sign_kp)?;
            let commit_hash_hex = security::bytes_to_hex(&commit_hash);
            receipt.head_hash_hex = commit_hash_hex.clone();
            sign_receipt(&mut receipt, &local_keys.sync_vault_id_hex, &local_keys.sign_kp)?;

            let mut new_head = SignedHead {
                sync_vault_id_hex: local_keys.sync_vault_id_hex.clone(),
                root_trust_pubkey_b64: local_keys.root_trust_pubkey_b64.clone(),
                head_seq: next_seq,
                head_commit_hash_hex: commit_hash_hex.clone(),
                key_epoch: cur_epoch,
                recovery_epoch: rec_epoch,
                min_checkpoint_seq: min_ckpt,
                active_members: prev_head.active_members.clone(),
                updated_at: now.clone(),
                signer_device_id: local_keys.device_id.clone(),
                signature_b64: String::new(),
            };
            sign_head_record(&mut new_head, &local_keys.sign_kp)?;

            let raw_commit_bytes = serde_json::to_vec(&commit)?;
            let raw_head_bytes = serde_json::to_vec(&new_head)?;
            let pushed_pack_lens: Vec<u64> = commit.packs.iter().map(|p| p.byte_len).collect();

            match transport.put_immutable(
                &commit_r2_key(&commit_hash_hex),
                &raw_commit_bytes,
                Some(&signer),
            ) {
                Ok(()) => {}
                Err(AppError::Conflict(_)) => {
                    report.include_pull(pull_remote_shared_unlocked(shared_rt, transport, blob_policy)?);
                    continue;
                }
                Err(e) => return Err(e),
            }

            let committed_ok = match transport.cas_head(
                Some(&head_etag),
                &raw_head_bytes,
                Some(&signer),
            ) {
                Ok(CasOutcome::Updated { .. }) => true,
                Ok(CasOutcome::PreconditionFailed { .. }) => {
                    report.include_pull(pull_remote_shared_unlocked(shared_rt, transport, blob_policy)?);
                    continue;
                }
                Err(AppError::Network(msg)) => {
                    if let Ok(Some((chk_bytes, _))) = transport.get_head(Some(&signer))
                        && let Ok(chk_head) = serde_json::from_slice::<SignedHead>(&chk_bytes)
                        && chk_head.head_seq == next_seq
                        && chk_head.head_commit_hash_hex == commit_hash_hex
                    {
                        true
                    } else {
                        return Err(AppError::Network(msg));
                    }
                }
                Err(e) => return Err(e),
            };

            if committed_ok {
                // Short Lock (~1ms): record `published_commit_seq` & `last_verified_head_seq`
                let mut guard = shared_rt
                    .lock()
                    .map_err(|_| AppError::Database("Vault runtime mutex poisoned".into()))?;
                let rt = guard.as_mut().ok_or(AppError::VaultLocked)?;
                rt.crypto.require_unlocked()?;
                let db = rt.db_mut()?;
                let tx = db.conn.transaction()?;
                for op_seq in included_op_seqs {
                    tx.execute(
                        "UPDATE sync_outbox SET published_commit_seq = ?1 WHERE writer_id = ?2 AND op_seq = ?3",
                        params![next_seq as i64, &local_keys.device_id, op_seq as i64],
                    )?;
                }
                tx.execute(
                    "UPDATE sync_vault_state SET last_verified_head_seq = ?1, last_verified_head_hash = ?2, updated_at = ?3 WHERE id = 1",
                    params![next_seq as i64, &commit_hash_hex, &now],
                )?;
                tx.execute(
                    "INSERT OR REPLACE INTO sync_receipts (device_id, normal_applied_seq, conf_applied_seq, head_hash, signature_b64, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        &receipt.device_id,
                        receipt.normal_applied_seq as i64,
                        receipt.conf_applied_seq as i64,
                        &receipt.head_hash_hex,
                        &receipt.signature_b64,
                        &now,
                    ],
                )?;
                tx.commit()?;
                let _ = crate::cf_analytics::record_observed_commit_and_packs(
                    &db.conn,
                    next_seq,
                    raw_commit_bytes.len() as u64,
                    &pushed_pack_lens,
                );
                let _ = crate::cf_analytics::record_observed_head_bytes(
                    &db.conn,
                    raw_head_bytes.len() as u64,
                );
                let _ = crate::cf_analytics::flush_ledger_after_sync(&db.conn);
                report.pushed_commit_seq = Some(next_seq);
                report.head_seq = next_seq;
                batch_committed = true;
                break;
            }
        }

        if !batch_committed {
            return Err(AppError::Conflict(
                "CAS retries exhausted due to sustained concurrent contention".into(),
            ));
        }
    }
}

// ---------- Status Query ----------

pub fn get_sync_status(rt: &mut VaultRuntime) -> AppResult<SyncStatusSummary> {
    let local_device_id = rt.envelope.device_id.clone();
    let vmk_opt = rt.crypto.vmk().cloned();
    let db = rt.db()?;

    let mut has_pending_join = false;
    let mut pending_join_sas = None;
    if let Some(ref vmk) = vmk_opt
        && let Some(enc) = db
            .conn
            .prepare_cached("SELECT value_json FROM app_settings WHERE key = ?1")?
            .query_row(params![KV_PENDING_JOIN], |r| r.get::<_, String>(0))
            .optional()?
        && let Ok(raw) = security::decrypt_token_to_bytes(
            vmk.as_bytes(),
            &enc,
            b"gapacities.v3.pending_join",
        )
        && let Ok(st) = serde_json::from_slice::<StoredPendingJoin>(&raw)
    {
        has_pending_join = true;
        pending_join_sas = Some(st.sas_code);
    }

    let state_opt = db
        .conn
        .prepare_cached(
            "SELECT sync_vault_id_hex, current_key_epoch, recovery_epoch,
                    last_verified_head_seq, quarantined_reason, worker_endpoint, writer_ord
             FROM sync_vault_state WHERE id = 1",
        )?
        .query_row([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)? as u64,
                r.get::<_, i64>(2)? as u64,
                r.get::<_, i64>(3)? as u64,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, i64>(6)?,
            ))
        })
        .optional()?;

    let Some((vid, kep, rep, hseq, quar, ep, writer_ord)) = state_opt else {
        return Ok(SyncStatusSummary {
            initialized: false,
            sync_vault_id_hex: None,
            local_device_id,
            current_key_epoch: 0,
            recovery_epoch: 0,
            last_verified_head_seq: 0,
            pending_outbox_ops: 0,
            pending_confidential_inbox_packs: 0,
            remote_only_blob_count: 0,
            quarantined_reason: None,
            worker_endpoint: String::new(),
            members: Vec::new(),
            has_pending_invite: false,
            has_pending_join,
            pending_join_sas,
            quota_paused_reason: None,
        });
    };

    // The first replay can update the writer order and advance the head before a later commit fails.
    if (writer_ord == 0 && hseq == 0) || join_replay_started(&db.conn)? {
        return Ok(SyncStatusSummary {
            initialized: false,
            sync_vault_id_hex: Some(vid),
            local_device_id,
            current_key_epoch: kep,
            recovery_epoch: rep,
            last_verified_head_seq: hseq,
            pending_outbox_ops: 0,
            pending_confidential_inbox_packs: 0,
            remote_only_blob_count: 0,
            quarantined_reason: quar,
            worker_endpoint: ep,
            members: Vec::new(),
            has_pending_invite: false,
            has_pending_join,
            pending_join_sas,
            quota_paused_reason: None,
        });
    }

    let unpushed_outbox: i64 = db.conn.query_row(
        "SELECT COUNT(*) FROM sync_outbox WHERE published_commit_seq IS NULL",
        [],
        |r| r.get(0),
    )?;
    let last_harvested = read_kv_i64(&db.conn, KV_LAST_HARVESTED_SEQ)?;
    let unharvested_changes: i64 = db.conn.query_row(
        "SELECT COUNT(*) FROM sync_change_log WHERE seq > ?1",
        params![last_harvested],
        |r| r.get(0),
    )?;
    let pending_outbox_ops = unpushed_outbox + unharvested_changes;

    let pending_confidential_inbox_packs: i64 = db.conn.query_row(
        "SELECT COUNT(*) FROM sync_inbox WHERE state = 'pending' AND protection = 1",
        [],
        |r| r.get(0),
    )?;
    let remote_only_blob_count: i64 = db.conn.query_row(
        "SELECT COUNT(*) FROM blobs WHERE local_state = 'remote_only'",
        [],
        |r| r.get(0),
    )?;
    let members = load_all_members(&db.conn)?;

    let mut has_pending_invite = false;
    if let Some(ref vmk) = vmk_opt
        && let Some(enc) = db
            .conn
            .prepare_cached("SELECT value_json FROM app_settings WHERE key = ?1")?
            .query_row(params![KV_PENDING_INVITE], |r| r.get::<_, String>(0))
            .optional()?
        && let Ok(raw) = security::decrypt_token_to_bytes(
            vmk.as_bytes(),
            &enc,
            b"gapacities.v3.pending_invite",
        )
        && let Ok(st) = serde_json::from_slice::<StoredPendingInvite>(&raw)
    {
        has_pending_invite = chrono::Utc::now().timestamp() <= st.expires_at_epoch;
    }

    let quota_paused_reason = crate::cf_analytics::get_last_hard_brake_reason(&db.conn)?;

    Ok(SyncStatusSummary {
        initialized: true,
        sync_vault_id_hex: Some(vid),
        local_device_id,
        current_key_epoch: kep,
        recovery_epoch: rep,
        last_verified_head_seq: hseq,
        pending_outbox_ops,
        pending_confidential_inbox_packs,
        remote_only_blob_count,
        quarantined_reason: quar,
        worker_endpoint: ep,
        members,
        has_pending_invite,
        has_pending_join,
        pending_join_sas,
        quota_paused_reason,
    })
}

pub fn verify_device_receipt_against_member(
    rt: &mut VaultRuntime,
    receipt: &DeviceSyncReceipt,
) -> AppResult<()> {
    let db = rt.db()?;
    let vid_hex: String = db
        .conn
        .query_row("SELECT sync_vault_id_hex FROM sync_vault_state WHERE id = 1", [], |r| r.get(0))?;
    let sign_pk_b64: String = db
        .conn
        .query_row(
            "SELECT sign_pubkey_b64 FROM sync_members WHERE device_id = ?1 AND status = 'active'",
            params![&receipt.device_id],
            |r| r.get(0),
        )?;
    let pk = B64URL
        .decode(&sign_pk_b64)
        .map_err(|_| AppError::Integrity("Malformed member sign pubkey".into()))?;
    verify_receipt(receipt, &vid_hex, &pk)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{BlockInput, CreateObjectInput, UpdateObjectMetaInput};
    use crate::win_fs::OriginZone;
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use std::io::Cursor;

    fn temp_vault_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gap_sync_v3_{label}_{}", new_id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn open_test_vault(label: &str) -> (std::path::PathBuf, VaultRuntime) {
        let dir = temp_vault_dir(label);
        #[cfg(target_os = "windows")]
        let rt = VaultRuntime::open(&dir).unwrap();
        #[cfg(not(target_os = "windows"))]
        let rt = {
            let hw = [0x42u8; 32];
            VaultRuntime::open_or_create_hardware(&dir, &hw, "mock_hw_blob".into(), true).unwrap()
        };
        (dir, rt)
    }

    fn make_png(r: u8, g: u8, b: u8) -> Vec<u8> {
        let img = RgbaImage::from_pixel(8, 8, Rgba([r, g, b, 255]));
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    fn blk(id: &str, btype: &str, content: &str, props: Value) -> BlockInput {
        BlockInput {
            id: Some(id.into()),
            sort_key: None,
            block_type: btype.into(),
            content: content.into(),
            props,
        }
    }

    #[test]
    fn rejoining_device_can_replay_history_after_its_pairing_keys_change() {
        let r2 = InMemoryR2Transport::new();
        let (_pc_dir, mut pc) = open_test_vault("repair_pc");
        let (_phone_dir, mut phone) = open_test_vault("repair_phone");
        init_vault_sync_genesis(
            &mut pc,
            r2.as_ref(),
            "PC",
            "windows",
            "https://sync.example.com",
        )
        .unwrap();
        sync_now(&mut pc, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();

        let (invite, secret) = create_pairing_invite(&mut pc).unwrap();
        let (first_request, _) =
            prepare_joining_device(&mut phone, &invite, "Phone", "android").unwrap();
        approve_pairing_join(&mut pc, r2.as_ref(), &first_request, &secret).unwrap();
        assert_eq!(
            revoke_member_and_rotate_epoch(&mut pc, r2.as_ref(), &first_request.device_id).unwrap(),
            2
        );

        let (invite, secret) = create_pairing_invite(&mut pc).unwrap();
        let (new_request, new_secret) =
            prepare_joining_device(&mut phone, &invite, "Phone", "android").unwrap();
        assert_eq!(new_request.device_id, first_request.device_id);
        assert_ne!(new_request.kem_pubkey_b64, first_request.kem_pubkey_b64);
        let approved_head =
            approve_pairing_join(&mut pc, r2.as_ref(), &new_request, &secret).unwrap();

        let report =
            complete_joining_device(&mut phone, r2.as_ref(), &new_secret, BlobSyncPolicy::EagerAll)
                .unwrap();
        assert_eq!(report.head_seq, approved_head);
        assert!(report.applied_normal_ops > 0);
        assert_eq!(get_sync_status(&mut phone).unwrap().current_key_epoch, 2);
    }

    #[test]
    fn multi_device_onboarding_block_move_vs_edit_and_same_block_conflict_backup() {
        let r2 = InMemoryR2Transport::new();
        let (_d_win, mut win_rt) = open_test_vault("win_dev");
        let (_d_and, mut and_rt) = open_test_vault("and_dev");

        let _shares = init_vault_sync_genesis(
            &mut win_rt,
            r2.as_ref(),
            "Windows Studio",
            "windows",
            "https://sync.example.com",
        )
        .unwrap();

        let (space_id, page_type_id) = {
            let dek = win_rt.crypto.dek().copied();
            let boot = win_rt.db().unwrap().get_bootstrap(None, dek.as_ref()).unwrap();
            let sid = boot.active_space.id.clone();
            let tid = boot
                .object_types
                .iter()
                .find(|t| t.slug == "page")
                .unwrap()
                .id
                .clone();
            (sid, tid)
        };

        let obj_id = {
            let dek = win_rt.crypto.dek().copied();
            let created = win_rt
                .db_mut()
                .unwrap()
                .create_object(
                    CreateObjectInput {
                        space_id: space_id.clone(),
                        type_id: page_type_id.clone(),
                        title: "Architecture Spec".into(),
                        subtitle: Some("v3".into()),
                        icon: None,
                        cover_color: None,
                        cover_media_id: None,
                        daily_date: None,
                        properties: Some(json!({ "status": "draft", "owner": "mog" })),
                        initial_blocks: Some(vec![
                            blk("blk_1", "paragraph", "Alpha original", json!({})),
                            blk("blk_2", "paragraph", "Beta original", json!({})),
                            blk("blk_3", "paragraph", "Gamma original", json!({})),
                        ]),
                        tag_ids: None,
                        collection_ids: None,
                    },
                    dek.as_ref(),
                )
                .unwrap();
            created.object.id
        };

        sync_now(&mut win_rt, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();

        // Verify PADME 4 KiB+ floor on R2 packs (zero small-note length leakage!)
        for k in r2.object_keys().into_iter().filter(|k| k.starts_with("packs/")) {
            let raw = r2.raw_object(&k).unwrap();
            assert!(
                raw.len() >= 24 + 4096 + 16,
                "Pack {k} violated PADME 4 KiB floor: {} bytes",
                raw.len()
            );
            assert!(
                !String::from_utf8_lossy(&raw).contains("Architecture Spec"),
                "Plaintext leaked in R2 pack!"
            );
        }

        // Pair Android via QR + 256-bit `pairing_psk`
        let (invite, psk_win) = create_pairing_invite(&mut win_rt).unwrap();
        let (join_req, psk_and) =
            prepare_joining_device(&mut and_rt, &invite, "Pixel 9 Pro", "android").unwrap();
        approve_pairing_join(&mut win_rt, r2.as_ref(), &join_req, &psk_win).unwrap();
        complete_joining_device(
            &mut and_rt,
            r2.as_ref(),
            &psk_and,
            BlobSyncPolicy::LazyOverBytes(64 * 1024),
        )
        .unwrap();

        // Offline concurrent edit:
        // - Windows drags `blk_3` to position #0 (`blk_3, blk_1, blk_2`) WITHOUT editing `blk_3` text,
        //   edits `blk_1` text ("Alpha from Windows"), and sets `status = "review"`.
        // - Android offline edits `blk_3` text ("Gamma edited offline on Android"), edits `blk_1`
        //   text ("Alpha from Android" -> same-block content conflict!), and sets `priority = "high"`.
        {
            let dek = win_rt.crypto.dek().copied();
            win_rt
                .db_mut()
                .unwrap()
                .update_object_meta(
                    UpdateObjectMetaInput {
                        id: obj_id.clone(),
                        expected_revision: None,
                        type_id: None,
                        title: None,
                        subtitle: None,
                        icon: None,
                        cover_color: None,
                        cover_media_id: None,
                        wide_mode: None,
                        properties: Some(json!({ "status": "review", "owner": "mog" })),
                        pinned: None,
                        tag_ids: None,
                        collection_ids: None,
                    },
                    dek.as_ref(),
                )
                .unwrap();
            win_rt
                .db_mut()
                .unwrap()
                .save_object_blocks(
                    &obj_id,
                    vec![
                        blk("blk_3", "paragraph", "Gamma original", json!({})),
                        blk("blk_1", "paragraph", "Alpha from Windows", json!({})),
                        blk("blk_2", "paragraph", "Beta original", json!({})),
                    ],
                    None,
                    dek.as_ref(),
                )
                .unwrap();
        }
        {
            let dek = and_rt.crypto.dek().copied();
            and_rt
                .db_mut()
                .unwrap()
                .update_object_meta(
                    UpdateObjectMetaInput {
                        id: obj_id.clone(),
                        expected_revision: None,
                        type_id: None,
                        title: None,
                        subtitle: None,
                        icon: None,
                        cover_color: None,
                        cover_media_id: None,
                        wide_mode: None,
                        properties: Some(json!({ "status": "draft", "priority": "high" })),
                        pinned: None,
                        tag_ids: None,
                        collection_ids: None,
                    },
                    dek.as_ref(),
                )
                .unwrap();
            and_rt
                .db_mut()
                .unwrap()
                .save_object_blocks(
                    &obj_id,
                    vec![
                        blk("blk_1", "paragraph", "Alpha from Android", json!({})),
                        blk("blk_2", "paragraph", "Beta original", json!({})),
                        blk("blk_3", "paragraph", "Gamma edited offline on Android", json!({})),
                    ],
                    None,
                    dek.as_ref(),
                )
                .unwrap();
        }

        // Inject 412 CAS contention fault + dropped HTTP 200 ACK fault!
        r2.fail_next_cas_once.store(true, Ordering::SeqCst);
        sync_now(&mut win_rt, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();

        r2.drop_next_cas_ack_once.store(true, Ordering::SeqCst);
        let and_rep = sync_now(
            &mut and_rt,
            r2.as_ref(),
            BlobSyncPolicy::LazyOverBytes(64 * 1024),
        )
        .unwrap();
        assert!(
            and_rep.conflict_backups_created >= 1,
            "Same-block concurrent edit on blk_1 must create an automatic conflict backup revision!"
        );

        sync_now(&mut win_rt, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();
        sync_now(
            &mut and_rt,
            r2.as_ref(),
            BlobSyncPolicy::LazyOverBytes(64 * 1024),
        )
        .unwrap();

        let win_doc = {
            let dek = win_rt.crypto.dek().copied();
            win_rt.db().unwrap().get_object_detail(&obj_id, dek.as_ref()).unwrap()
        };
        let and_doc = {
            let dek = and_rt.crypto.dek().copied();
            and_rt.db().unwrap().get_object_detail(&obj_id, dek.as_ref()).unwrap()
        };

        let win_ids: Vec<&str> = win_doc.blocks.iter().map(|b| b.id.as_str()).collect();
        let and_ids: Vec<&str> = and_doc.blocks.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(win_ids, vec!["blk_3", "blk_1", "blk_2"]);
        assert_eq!(and_ids, win_ids);
        assert_eq!(win_doc.blocks[0].content, "Gamma edited offline on Android");
        assert_eq!(and_doc.blocks[0].content, "Gamma edited offline on Android");
        assert_eq!(win_doc.blocks[1].content, and_doc.blocks[1].content);

        // Field-level property LWW merged `status = "review"` AND `priority = "high"`!
        assert_eq!(win_doc.object.properties["status"], "review");
        assert_eq!(win_doc.object.properties["priority"], "high");
        assert_eq!(win_doc.object.properties, and_doc.object.properties);
    }

    #[test]
    fn causal_frontier_purge_rescues_offline_peer_edit_and_resurrects_on_deleting_peer() {
        let r2 = InMemoryR2Transport::new();
        let (_d_a, mut rt_a) = open_test_vault("purge_a");
        let (_d_b, mut rt_b) = open_test_vault("purge_b");

        let _ = init_vault_sync_genesis(
            &mut rt_a,
            r2.as_ref(),
            "PC A",
            "windows",
            "https://sync.example.com",
        )
        .unwrap();

        let obj_id = {
            let dek = rt_a.crypto.dek().copied();
            let boot = rt_a.db().unwrap().get_bootstrap(None, dek.as_ref()).unwrap();
            let sid = boot.active_space.id.clone();
            let tid = boot
                .object_types
                .iter()
                .find(|t| t.slug == "page")
                .unwrap()
                .id
                .clone();
            rt_a.db_mut()
                .unwrap()
                .create_object(
                    CreateObjectInput {
                        space_id: sid,
                        type_id: tid,
                        title: "Shared Research".into(),
                        subtitle: None,
                        icon: None,
                        cover_color: None,
                        cover_media_id: None,
                        daily_date: None,
                        properties: None,
                        initial_blocks: Some(vec![blk("b_res", "paragraph", "Initial paragraph", json!({}))]),
                        tag_ids: None,
                        collection_ids: None,
                    },
                    dek.as_ref(),
                )
                .unwrap()
                .object
                .id
        };
        sync_now(&mut rt_a, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();

        let (inv, psk_a) = create_pairing_invite(&mut rt_a).unwrap();
        let (jreq, psk_b) = prepare_joining_device(&mut rt_b, &inv, "Phone B", "android").unwrap();
        approve_pairing_join(&mut rt_a, r2.as_ref(), &jreq, &psk_a).unwrap();
        complete_joining_device(&mut rt_b, r2.as_ref(), &psk_b, BlobSyncPolicy::EagerAll).unwrap();

        // Peer A physically PURGES the object (`DELETE FROM objects` + `secure_delete`) and pushes!
        {
            let dek = rt_a.crypto.dek().copied();
            rt_a.db_mut().unwrap().purge_object(&obj_id, dek.as_ref()).unwrap();
        }
        sync_now(&mut rt_a, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();

        // Meanwhile offline Peer B edits the object WITHOUT having seen Peer A's purge!
        {
            let dek = rt_b.crypto.dek().copied();
            rt_b.db_mut()
                .unwrap()
                .update_object_meta(
                    UpdateObjectMetaInput {
                        id: obj_id.clone(),
                        expected_revision: None,
                        type_id: None,
                        title: Some("Shared Research (Offline Addition)".into()),
                        subtitle: None,
                        icon: None,
                        cover_color: None,
                        cover_media_id: None,
                        wide_mode: None,
                        properties: None,
                        pinned: None,
                        tag_ids: None,
                        collection_ids: None,
                    },
                    dek.as_ref(),
                )
                .unwrap();
            rt_b.db_mut()
                .unwrap()
                .save_object_blocks(
                    &obj_id,
                    vec![blk(
                        "b_res",
                        "paragraph",
                        "Crucial offline discovery that MUST NOT vanish!",
                        json!({}),
                    )],
                    None,
                    dek.as_ref(),
                )
                .unwrap();
        }

        let rep_b = sync_now(&mut rt_b, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();
        assert_eq!(rep_b.rescued_objects, 1);

        sync_now(&mut rt_a, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();
        let dek_a = rt_a.crypto.dek().copied();
        let resurrected = rt_a
            .db()
            .unwrap()
            .get_object_detail(&obj_id, dek_a.as_ref())
            .unwrap();
        assert_eq!(resurrected.object.title, "Shared Research (Offline Addition)");
        assert_eq!(
            resurrected.blocks[0].content,
            "Crucial offline discovery that MUST NOT vanish!"
        );
    }

    #[test]
    fn confidential_isolation_lazy_blob_hydration_revocation_shamir_recovery_and_rollback_quarantine() {
        let r2 = InMemoryR2Transport::new();
        let (_d_win, mut win_rt) = open_test_vault("sec_win");
        let (_d_and, mut and_rt) = open_test_vault("sec_and");
        let (_d_rec, mut rec_rt) = open_test_vault("sec_rec");

        win_rt
            .enable_passphrase("StrongPassphrase!2026#Vault", 15, Some("passphrase"))
            .unwrap();
        rec_rt
            .enable_passphrase("StrongPassphrase!2026#Recovery", 15, Some("passphrase"))
            .unwrap();

        let shares = init_vault_sync_genesis(
            &mut win_rt,
            r2.as_ref(),
            "Windows Admin",
            "windows",
            "https://sync.example.com",
        )
        .unwrap();
        let vid_hex = get_sync_status(&mut win_rt)
            .unwrap()
            .sync_vault_id_hex
            .unwrap();

        let (space_id, page_type_id) = {
            let dek = win_rt.crypto.dek().copied();
            let boot = win_rt.db().unwrap().get_bootstrap(None, dek.as_ref()).unwrap();
            let sid = boot.active_space.id.clone();
            let tid = boot
                .object_types
                .iter()
                .find(|t| t.slug == "page")
                .unwrap()
                .id
                .clone();
            (sid, tid)
        };

        let (inv, psk_w) = create_pairing_invite(&mut win_rt).unwrap();
        let (jreq, psk_a) = prepare_joining_device(&mut and_rt, &inv, "Android", "android").unwrap();
        let and_dev_id = jreq.device_id.clone();
        approve_pairing_join(&mut win_rt, r2.as_ref(), &jreq, &psk_w).unwrap();
        complete_joining_device(
            &mut and_rt,
            r2.as_ref(),
            &psk_a,
            BlobSyncPolicy::LazyOverBytes(10),
        )
        .unwrap();

        let png = make_png(200, 100, 50);
        let asset_id = {
            let vdir = win_rt.vault_dir.clone();
            let dom = win_rt.db().unwrap().domain_keys(&space_id, false).unwrap();
            let (cls, staged) = crate::db::sniff_and_stage_reader(
                &vdir,
                &dom,
                "diagram.png",
                Cursor::new(&png),
                png.len() as u64,
                None,
            )
            .unwrap();
            let asset = win_rt
                .db_mut()
                .unwrap()
                .commit_staged_file_asset(
                    &space_id,
                    false,
                    "diagram.png",
                    OriginZone::LocalUntrusted,
                    &cls,
                    staged,
                )
                .unwrap();
            asset.id
        };

        let secret_obj_id = {
            let dek = win_rt.crypto.dek().copied();
            win_rt
                .db_mut()
                .unwrap()
                .create_object(
                    CreateObjectInput {
                        space_id: space_id.clone(),
                        type_id: page_type_id.clone(),
                        title: "Project X Roadmap".into(),
                        subtitle: None,
                        icon: None,
                        cover_color: None,
                        cover_media_id: None,
                        daily_date: None,
                        properties: None,
                        initial_blocks: Some(vec![blk(
                            "b_img",
                            "image",
                            "",
                            json!({ "mediaId": asset_id }),
                        )]),
                        tag_ids: None,
                        collection_ids: None,
                    },
                    dek.as_ref(),
                )
                .unwrap()
                .object
                .id
        };

        sync_now(&mut win_rt, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();
        sync_now(
            &mut and_rt,
            r2.as_ref(),
            BlobSyncPolicy::LazyOverBytes(10),
        )
        .unwrap();

        assert_eq!(get_sync_status(&mut and_rt).unwrap().remote_only_blob_count, 1);
        let blob_id_on_and: String = and_rt
            .db()
            .unwrap()
            .conn
            .query_row(
                "SELECT blob_id FROM file_assets WHERE id = ?1",
                params![&asset_id],
                |r| r.get(0),
            )
            .unwrap();
        hydrate_remote_blob(&mut and_rt, r2.as_ref(), &blob_id_on_and).unwrap();
        assert_eq!(get_sync_status(&mut and_rt).unwrap().remote_only_blob_count, 0);

        // Lock Android's ConfidentialSession, then promote `secret_obj_id` to Confidential on Windows!
        and_rt.lock_confidential_session().unwrap();
        {
            let dek = win_rt.crypto.dek().copied();
            win_rt
                .db_mut()
                .unwrap()
                .set_object_confidential(&secret_obj_id, true, dek.as_ref())
                .unwrap();
        }
        sync_now(&mut win_rt, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();

        let rep_locked = sync_now(
            &mut and_rt,
            r2.as_ref(),
            BlobSyncPolicy::LazyOverBytes(10),
        )
        .unwrap();
        assert_eq!(rep_locked.deferred_confidential_packs, 1);
        let lingering: i64 = and_rt
            .db()
            .unwrap()
            .conn
            .query_row(
                "SELECT COUNT(*) FROM objects WHERE id = ?1",
                params![&secret_obj_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            lingering, 0,
            "Stale Normal copy must be scrubbed while ConfidentialSession is locked!"
        );

        // Step-up unlock Android's ConfidentialSession -> pending Confidential inbox drains cleanly!
        and_rt.unlock_confidential_session().unwrap();
        drain_pending_confidential_inbox(&mut and_rt, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();
        let dek_and = and_rt.crypto.dek().copied();
        let conf_doc = and_rt
            .db()
            .unwrap()
            .get_object_detail(&secret_obj_id, dek_and.as_ref())
            .unwrap();
        assert!(conf_doc.object.is_confidential);
        assert_eq!(conf_doc.object.title, "Project X Roadmap");

        // Revoke Android -> rotates `key_epoch` to 2!
        let new_ep = revoke_member_and_rotate_epoch(&mut win_rt, r2.as_ref(), &and_dev_id).unwrap();
        assert_eq!(new_ep, 2);

        // Windows writes a post-revocation secret note in Epoch 2
        let post_rev_id = {
            let dek = win_rt.crypto.dek().copied();
            let created = win_rt
                .db_mut()
                .unwrap()
                .create_object(
                    CreateObjectInput {
                        space_id: space_id.clone(),
                        type_id: page_type_id,
                        title: "Epoch 2 Post-Revocation Secret".into(),
                        subtitle: None,
                        icon: None,
                        cover_color: None,
                        cover_media_id: None,
                        daily_date: None,
                        properties: None,
                        initial_blocks: None,
                        tag_ids: None,
                        collection_ids: None,
                    },
                    dek.as_ref(),
                )
                .unwrap();
            win_rt
                .db_mut()
                .unwrap()
                .set_object_confidential(&created.object.id, true, dek.as_ref())
                .unwrap();
            created.object.id
        };
        sync_now(&mut win_rt, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();

        // Revoked Android CANNOT decrypt Epoch 2 packs AND CANNOT push commits!
        assert!(sync_now(&mut and_rt, r2.as_ref(), BlobSyncPolicy::EagerAll).is_err());

        // ALL-DEVICE-LOSS DISASTER RECOVERY: Recover onto a brand-new 3rd device (`rec_rt`)
        // using ONLY Shares #1 and #3 from the 2-of-3 Shamir Recovery Kit!
        recover_vault_from_shamir_shares(
            &mut rec_rt,
            r2.as_ref(),
            &shares[0],
            &shares[2],
            &vid_hex,
            "Replacement Studio",
            "windows",
            "https://sync.example.com",
            BlobSyncPolicy::EagerAll,
        )
        .unwrap();

        let dek_rec = rec_rt.crypto.dek().copied();
        let recovered_secret = rec_rt
            .db()
            .unwrap()
            .get_object_detail(&post_rev_id, dek_rec.as_ref())
            .unwrap();
        assert_eq!(recovered_secret.object.title, "Epoch 2 Post-Revocation Secret");

        // Simulate a malicious R2 server serving a rolled-back `SignedHead` (`seq = 1`) to `rec_rt`:
        // `rec_rt` MUST immediately detect the rollback and enter quarantine!
        let fake_head = SignedHead {
            sync_vault_id_hex: vid_hex,
            root_trust_pubkey_b64: String::new(),
            head_seq: 1,
            head_commit_hash_hex: "00".repeat(32),
            key_epoch: 1,
            recovery_epoch: 1,
            min_checkpoint_seq: 1,
            active_members: Vec::new(),
            updated_at: now_iso(),
            signer_device_id: OWNER_RECOVERY_RECIPIENT_ID.into(),
            signature_b64: String::new(),
        };
        r2.malicious_head_for_device.lock().unwrap().insert(
            rec_rt.envelope.device_id.clone(),
            (serde_json::to_vec(&fake_head).unwrap(), r#""evil-etag""#.into()),
        );
        assert!(sync_now(&mut rec_rt, r2.as_ref(), BlobSyncPolicy::EagerAll).is_err());
        let st_quar = get_sync_status(&mut rec_rt).unwrap();
        assert!(
            st_quar
                .quarantined_reason
                .as_deref()
                .unwrap_or("")
                .contains("ROLLBACK_DETECTED")
        );
    }

    #[test]
    fn nonblocking_shared_sync_delta_blocks_multi_batch_and_zero_psk_pairing_relay() {
        let r2 = InMemoryR2Transport::new();
        let (_d_win, mut win_rt) = open_test_vault("win_fast");
        let (_d_and, mut and_rt) = open_test_vault("and_fast");

        init_vault_sync_genesis(
            &mut win_rt,
            r2.as_ref(),
            "Windows Studio",
            "windows",
            "https://sync.example.com",
        )
        .unwrap();

        // Zero-PSK Pairing Relay + 6-digit SAS verification + pre-approval space preservation
        let inv_bundle =
            create_and_publish_pairing_invite(&mut win_rt, Some(r2.as_ref())).unwrap();
        assert!(inv_bundle.relay_registered);
        assert!(inv_bundle.compact_code.starts_with("GAPB3-"));

        let prep = prepare_and_submit_joining_device(
            &mut and_rt,
            Some(r2.as_ref()),
            &inv_bundle.compact_code,
            "Pixel 9 Pro",
            "android",
        )
        .unwrap();
        assert!(prep.relay_submitted);
        let pre_st = get_sync_status(&mut and_rt).unwrap();
        assert!(!pre_st.initialized);
        assert!(pre_st.has_pending_join);
        assert_eq!(pre_st.pending_join_sas.as_deref(), Some(prep.sas_code.as_str()));

        // Calling complete BEFORE admin approval must fail cleanly WITHOUT wiping local spaces!
        assert!(
            complete_pending_joining_device(
                &mut and_rt,
                Some(r2.as_ref()),
                None,
                None,
                BlobSyncPolicy::EagerAll,
            )
            .is_err()
        );
        assert!(!and_rt.db().unwrap().list_spaces().unwrap().is_empty());

        // Windows polls pending join request via relay, verifies identical 6-digit SAS, and approves!
        let polled = poll_pending_pairing_join(&mut win_rt, r2.as_ref())
            .unwrap()
            .expect("Expected pending join candidate");
        assert_eq!(polled.sas_code, prep.sas_code);
        approve_pending_pairing_join(&mut win_rt, r2.as_ref(), &polled.request, None).unwrap();

        complete_pending_joining_device(
            &mut and_rt,
            Some(r2.as_ref()),
            None,
            None,
            BlobSyncPolicy::EagerAll,
        )
        .unwrap();
        assert!(get_sync_status(&mut and_rt).unwrap().initialized);

        // Create a 560-block note (> 512 single-batch limit!) and verify:
        // 1) `get_sync_status` immediately reports `pending_outbox_ops > 0` BEFORE harvest!
        // 2) `sync_now_shared` pushes all >512 ops in a single call!
        // 3) Editing 1 block out of 560 emits ONLY 2 ops (`UpsertObject` + 1 `UpsertBlock`), NOT 561!
        let (space_id, page_type_id) = {
            let dek = win_rt.crypto.dek().copied();
            let boot = win_rt.db().unwrap().get_bootstrap(None, dek.as_ref()).unwrap();
            let sid = boot.active_space.id.clone();
            let tid = boot
                .object_types
                .iter()
                .find(|t| t.slug == "page")
                .unwrap()
                .id
                .clone();
            (sid, tid)
        };

        let mut initial_blocks = Vec::with_capacity(560);
        for i in 0..560 {
            initial_blocks.push(blk(
                &format!("b_{i}"),
                "paragraph",
                &format!("Line #{i}"),
                json!({}),
            ));
        }
        let big_obj_id = {
            let dek = win_rt.crypto.dek().copied();
            win_rt
                .db_mut()
                .unwrap()
                .create_object(
                    CreateObjectInput {
                        space_id: space_id.clone(),
                        type_id: page_type_id,
                        title: "600 Block Spec".into(),
                        subtitle: None,
                        icon: None,
                        cover_color: None,
                        cover_media_id: None,
                        daily_date: None,
                        properties: None,
                        initial_blocks: Some(initial_blocks.clone()),
                        tag_ids: None,
                        collection_ids: None,
                    },
                    dek.as_ref(),
                )
                .unwrap()
                .object
                .id
        };

        assert!(get_sync_status(&mut win_rt).unwrap().pending_outbox_ops > 0);

        let shared_win = Mutex::new(Some(win_rt));
        let shared_and = Mutex::new(Some(and_rt));

        sync_now_shared(&shared_win, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();
        assert_eq!(
            get_sync_status(shared_win.lock().unwrap().as_mut().unwrap())
                .unwrap()
                .pending_outbox_ops,
            0
        );

        let pull_rep =
            sync_now_shared(&shared_and, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();
        assert!(pull_rep.pulled_commits >= 2); // >512 ops spanned multiple commits seamlessly!

        {
            let mut guard = shared_and.lock().unwrap();
            let rt = guard.as_mut().unwrap();
            let dek = rt.crypto.dek().copied();
            let det = rt.db().unwrap().get_object_detail(&big_obj_id, dek.as_ref()).unwrap();
            assert_eq!(det.blocks.len(), 560);
        }

        // Edit ONLY block #42 out of 560 on Windows -> delta harvest MUST emit only 2 ops!
        let mut edited_blocks = initial_blocks;
        edited_blocks[42].content = "Line #42 UPDATED DELTA ONLY".into();
        {
            let mut guard = shared_win.lock().unwrap();
            let rt = guard.as_mut().unwrap();
            let dek = rt.crypto.dek().copied();
            rt.db_mut()
                .unwrap()
                .save_object_blocks(&big_obj_id, edited_blocks, None, dek.as_ref())
                .unwrap();
        }

        let push_delta =
            sync_now_shared(&shared_win, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();
        assert!(push_delta.pushed_commit_seq.is_some());

        let apply_delta =
            sync_now_shared(&shared_and, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();
        assert_eq!(apply_delta.applied_normal_ops, 2); // 1 UpsertObject + 1 UpsertBlock!

        {
            let mut guard = shared_and.lock().unwrap();
            let rt = guard.as_mut().unwrap();
            let dek = rt.crypto.dek().copied();
            let det = rt.db().unwrap().get_object_detail(&big_obj_id, dek.as_ref()).unwrap();
            assert_eq!(det.blocks.len(), 560);
            assert_eq!(det.blocks[42].content, "Line #42 UPDATED DELTA ONLY");
        }
    }

    #[test]
    fn publishing_after_a_peer_commit_applies_the_peer_changes_first() {
        for shared in [false, true] {
            let r2 = InMemoryR2Transport::new();
            let (_win_dir, mut win) = open_test_vault("windows_peer_race");
            let (_android_dir, mut android) = open_test_vault("android_peer_race");
            init_vault_sync_genesis(
                &mut win,
                r2.as_ref(),
                "Windows",
                "windows",
                "https://sync.example.com",
            )
            .unwrap();
            sync_now(&mut win, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();

            let (invite, owner_psk) = create_pairing_invite(&mut win).unwrap();
            let (join, join_psk) =
                prepare_joining_device(&mut android, &invite, "Android", "android").unwrap();
            approve_pairing_join(&mut win, r2.as_ref(), &join, &owner_psk).unwrap();
            complete_joining_device(
                &mut android,
                r2.as_ref(),
                &join_psk,
                BlobSyncPolicy::EagerAll,
            )
            .unwrap();

            let windows_note = create_sync_test_page(&mut win, "Windows draft");
            let android_note = create_sync_test_page(&mut android, "Android draft");
            let mut first_head_read = true;
            let transport = PeerCommitBeforeHeadRead {
                remote: r2.as_ref(),
                before_head: Mutex::new(Box::new(|| {
                    if std::mem::take(&mut first_head_read) {
                        // A different device can publish while the local device is between pull and push.
                        sync_now(&mut android, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();
                    }
                })),
            };

            let report = if shared {
                let shared_vault = Mutex::new(Some(win));
                let report =
                    sync_now_shared(&shared_vault, &transport, BlobSyncPolicy::EagerAll).unwrap();
                win = shared_vault.into_inner().unwrap().unwrap();
                report
            } else {
                sync_now(&mut win, &transport, BlobSyncPolicy::EagerAll).unwrap()
            };
            assert_eq!(report.pulled_commits, 1);
            assert_eq!(report.pushed_commit_seq, Some(report.head_seq));
            assert_eq!(
                win.db()
                    .unwrap()
                    .get_object_detail(&android_note, None)
                    .unwrap()
                    .object
                    .title,
                "Android draft"
            );

            drop(transport);
            sync_now(&mut android, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();
            assert_eq!(
                android
                    .db()
                    .unwrap()
                    .get_object_detail(&windows_note, None)
                    .unwrap()
                    .object
                    .title,
                "Windows draft"
            );
        }
    }

    struct PeerCommitBeforeHeadRead<'a> {
        remote: &'a InMemoryR2Transport,
        before_head: Mutex<Box<dyn FnMut() + Send + 'a>>,
    }

    impl SyncTransport for PeerCommitBeforeHeadRead<'_> {
        fn put_immutable(
            &self,
            key: &str,
            body: &[u8],
            signer: Option<&WorkerAuthSigner>,
        ) -> AppResult<()> {
            self.remote.put_immutable(key, body, signer)
        }

        fn get_range(
            &self,
            key: &str,
            range: Option<(u64, u64)>,
            signer: Option<&WorkerAuthSigner>,
        ) -> AppResult<Option<Vec<u8>>> {
            self.remote.get_range(key, range, signer)
        }

        fn get_head(
            &self,
            signer: Option<&WorkerAuthSigner>,
        ) -> AppResult<Option<(Vec<u8>, String)>> {
            self.before_head.lock().unwrap()();
            self.remote.get_head(signer)
        }

        fn cas_head(
            &self,
            expected_etag: Option<&str>,
            new_head: &[u8],
            signer: Option<&WorkerAuthSigner>,
        ) -> AppResult<CasOutcome> {
            self.remote.cas_head(expected_etag, new_head, signer)
        }

        fn fetch_delta_bundle(
            &self,
            since_hash: &str,
            signer: Option<&WorkerAuthSigner>,
        ) -> AppResult<Option<DeltaBundlePayload>> {
            self.remote.fetch_delta_bundle(since_hash, signer)
        }
    }

    fn create_sync_test_page(rt: &mut VaultRuntime, title: &str) -> String {
        let boot = rt.db().unwrap().get_bootstrap(None, None).unwrap();
        let type_id = boot
            .object_types
            .into_iter()
            .find(|ty| ty.slug == "page")
            .unwrap()
            .id;
        rt.db_mut()
            .unwrap()
            .create_object(
                CreateObjectInput {
                    space_id: boot.active_space.id,
                    type_id,
                    title: title.into(),
                    subtitle: None,
                    icon: None,
                    cover_color: None,
                    cover_media_id: None,
                    daily_date: None,
                    properties: None,
                    initial_blocks: None,
                    tag_ids: None,
                    collection_ids: None,
                },
                None,
            )
            .unwrap()
            .object
            .id
    }

    #[test]
    fn interrupted_initial_pairing_resumes_from_applied_commits() {
        let r2 = InMemoryR2Transport::new();
        let (_win_dir, mut win) = open_test_vault("windows_pairing_retry");
        let (_peer_dir, mut peer) = open_test_vault("peer_pairing_retry");
        let (_android_dir, mut android) = open_test_vault("android_pairing_retry");
        init_vault_sync_genesis(
            &mut win,
            r2.as_ref(),
            "Windows",
            "windows",
            "https://sync.example.com",
        )
        .unwrap();

        let first_page = create_sync_test_page(&mut win, "First synced note");
        sync_now(&mut win, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();
        let (peer_invite, win_psk) = create_pairing_invite(&mut win).unwrap();
        let (peer_join, peer_psk) =
            prepare_joining_device(&mut peer, &peer_invite, "Peer", "android").unwrap();
        let peer_approved_seq =
            approve_pairing_join(&mut win, r2.as_ref(), &peer_join, &win_psk).unwrap();
        complete_joining_device(&mut peer, r2.as_ref(), &peer_psk, BlobSyncPolicy::EagerAll)
            .unwrap();
        let second_page = create_sync_test_page(&mut peer, "Second synced note");
        let second_commit = sync_now(&mut peer, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();
        let (head_bytes, _) = r2.get_head(None).unwrap().unwrap();
        let head: SignedHead = serde_json::from_slice(&head_bytes).unwrap();
        let commit: CommitRecord = serde_json::from_slice(
            &r2.raw_object(&commit_r2_key(&head.head_commit_hash_hex))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(commit.seq, second_commit.head_seq);
        let second_pack_key = pack_r2_key(&commit.packs[0].pack_id);
        revoke_member_and_rotate_epoch(&mut win, r2.as_ref(), &peer_join.device_id).unwrap();

        let invite = create_and_publish_pairing_invite(&mut win, Some(r2.as_ref())).unwrap();
        let prepared = prepare_and_submit_joining_device(
            &mut android,
            Some(r2.as_ref()),
            &invite.compact_code,
            "Android",
            "android",
        )
        .unwrap();
        approve_pending_pairing_join(&mut win, r2.as_ref(), &prepared.request, None).unwrap();

        // The first data commit applies, then the later pack becomes temporarily unavailable.
        let second_pack = r2.objects.lock().unwrap().remove(&second_pack_key).unwrap();
        assert!(
            complete_pending_joining_device(
                &mut android,
                Some(r2.as_ref()),
                None,
                None,
                BlobSyncPolicy::EagerAll,
            )
            .is_err()
        );
        let status = get_sync_status(&mut android).unwrap();
        assert!(!status.initialized);
        assert!(status.has_pending_join);
        assert_eq!(status.last_verified_head_seq, peer_approved_seq);
        assert!(
            android
                .db()
                .unwrap()
                .get_object_detail(&first_page, None)
                .is_ok()
        );
        assert!(
            android
                .db()
                .unwrap()
                .get_object_detail(&second_page, None)
                .is_err()
        );
        assert!(cancel_pending_pairing_join(&mut android).is_err());

        r2.overwrite_raw_object_for_tamper_test(&second_pack_key, second_pack);
        complete_pending_joining_device(
            &mut android,
            Some(r2.as_ref()),
            None,
            None,
            BlobSyncPolicy::EagerAll,
        )
        .unwrap();
        let status = get_sync_status(&mut android).unwrap();
        assert!(status.initialized);
        assert!(!status.has_pending_join);
        for id in [&first_page, &second_page] {
            assert!(android.db().unwrap().get_object_detail(id, None).is_ok());
        }
    }

    #[test]
    fn approval_stops_when_a_peer_changes_the_last_retry_parent() {
        let r2 = InMemoryR2Transport::new();
        let (_win_dir, mut win) = open_test_vault("windows_approval_race");
        let (_peer_dir, mut peer) = open_test_vault("peer_approval_race");
        let (_joining_dir, mut joining) = open_test_vault("joining_approval_race");
        init_vault_sync_genesis(
            &mut win,
            r2.as_ref(),
            "Windows",
            "windows",
            "https://sync.example.com",
        )
        .unwrap();
        sync_now(&mut win, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();

        let (invite, owner_psk) = create_pairing_invite(&mut win).unwrap();
        let (join, join_psk) =
            prepare_joining_device(&mut peer, &invite, "Peer", "android").unwrap();
        approve_pairing_join(&mut win, r2.as_ref(), &join, &owner_psk).unwrap();
        complete_joining_device(&mut peer, r2.as_ref(), &join_psk, BlobSyncPolicy::EagerAll)
            .unwrap();

        let (invite, owner_psk) = create_pairing_invite(&mut win).unwrap();
        let (join, _) =
            prepare_joining_device(&mut joining, &invite, "Joining", "android").unwrap();
        let peer_page = create_sync_test_page(&mut peer, "Edit during approval");
        let mut head_reads = 0;
        let transport = PeerCommitBeforeHeadRead {
            remote: r2.as_ref(),
            before_head: Mutex::new(Box::new(|| {
                head_reads += 1;
                if head_reads < 4 {
                    r2.fail_next_cas_once.store(true, Ordering::SeqCst);
                } else {
                    sync_now(&mut peer, r2.as_ref(), BlobSyncPolicy::EagerAll).unwrap();
                }
            })),
        };
        assert!(matches!(
            approve_pairing_join(&mut win, &transport, &join, &owner_psk),
            Err(AppError::Conflict(_))
        ));
        drop(transport);
        assert_eq!(head_reads, 4);

        approve_pairing_join(&mut win, r2.as_ref(), &join, &owner_psk).unwrap();
        assert!(
            win.db()
                .unwrap()
                .get_object_detail(&peer_page, None)
                .is_ok()
        );
    }

    #[test]
    fn normalize_strong_etag_strips_cloudflare_weak_prefix_and_quotes_consistently() {
        assert_eq!(
            normalize_strong_etag(r#"W/"d41d8cd98f00b204e9800998ecf8427e""#),
            r#""d41d8cd98f00b204e9800998ecf8427e""#
        );
        assert_eq!(normalize_strong_etag(r#"w/"abc123""#), r#""abc123""#);
        assert_eq!(normalize_strong_etag(r#"  W/"abc-1"  "#), r#""abc-1""#);
        assert_eq!(normalize_strong_etag(r#""abc123""#), r#""abc123""#);
        assert_eq!(normalize_strong_etag("abc123"), r#""abc123""#);
        assert_eq!(normalize_strong_etag("W/abc123"), r#""abc123""#);
        assert_eq!(normalize_strong_etag("*"), "*");
        assert_eq!(normalize_strong_etag(""), "");
        assert_eq!(normalize_strong_etag(r#""""#), "");
        assert_eq!(normalize_strong_etag(r#"W/"""#), "");

        let mut hdrs = reqwest::header::HeaderMap::new();
        hdrs.insert("etag", r#"W/"deadbeef""#.parse().unwrap());
        assert_eq!(extract_head_etag(&hdrs).as_deref(), Some(r#""deadbeef""#));

        hdrs.insert("x-gap-head-etag", r#""cafebabe""#.parse().unwrap());
        assert_eq!(extract_head_etag(&hdrs).as_deref(), Some(r#""cafebabe""#));
    }

    #[test]
    fn approve_pairing_join_retries_transient_cas_412_and_handles_dropped_ack_idempotently() {
        let r2 = InMemoryR2Transport::new();
        let (_d_win, mut win_rt) = open_test_vault("win_cas");
        let (_d_and, mut and_rt) = open_test_vault("and_cas");

        init_vault_sync_genesis(
            &mut win_rt,
            r2.as_ref(),
            "Windows Admin",
            "windows",
            "https://sync.example.com",
        )
        .unwrap();

        let (invite, psk_win) = create_pairing_invite(&mut win_rt).unwrap();
        let (join_req, psk_and) =
            prepare_joining_device(&mut and_rt, &invite, "Pixel 9", "android").unwrap();

        // Simulate a transient HTTP 412 CAS precondition failure on the first attempt ->
        // `approve_pairing_join` must automatically retry and succeed!
        r2.fail_next_cas_once.store(true, Ordering::SeqCst);
        let seq = approve_pairing_join(&mut win_rt, r2.as_ref(), &join_req, &psk_win).unwrap();
        assert_eq!(seq, 2);

        // Calling `approve_pairing_join` again for the same device/keypair is idempotent.
        let seq_again =
            approve_pairing_join(&mut win_rt, r2.as_ref(), &join_req, &psk_win).unwrap();
        assert_eq!(seq_again, 2);

        // Joining device completes pairing seamlessly.
        let rep = complete_joining_device(
            &mut and_rt,
            r2.as_ref(),
            &psk_and,
            BlobSyncPolicy::LazyOverBytes(64 * 1024),
        )
        .unwrap();
        assert_eq!(rep.head_seq, 2);

        // Also verify dropped HTTP 200 ACK recovery during approval of a third device.
        let (_d_tab, mut tab_rt) = open_test_vault("tab_cas");
        let (invite2, psk_win2) = create_pairing_invite(&mut win_rt).unwrap();
        let (join_req2, _psk_tab) =
            prepare_joining_device(&mut tab_rt, &invite2, "Tablet", "android").unwrap();
        r2.drop_next_cas_ack_once.store(true, Ordering::SeqCst);
        let seq3 = approve_pairing_join(&mut win_rt, r2.as_ref(), &join_req2, &psk_win2).unwrap();
        assert_eq!(seq3, 3);
    }
}
