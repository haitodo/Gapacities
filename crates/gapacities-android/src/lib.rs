//! Hardened Android JNI Bridge & Isolated-Process Image CDR Entrypoint (`libgapacities_android.so`).
//!
//! Security Guarantees:
//! - Panic-safe FFI boundary (`std::panic::catch_unwind` across every `extern "system"` JNI export —
//!   zero Rust unwinds ever cross into ART/Dalvik).
//! - Immediate zeroization (`Zeroizing<[u8; 32]>`) of StrongBox/TEE hardware secrets copied over JNI.
//! - Kernel anti-ptrace / anti-coredump hardening (`PR_SET_DUMPABLE = 0`) + 16 KB page alignment.
//! - Confused-Deputy proof SAF FD ingestion (`adopt_verified_external_fd` rejecting `st_uid == getuid()`).
//! - Dedicated `ImageCdrNative.nativeSanitizeImageBytes` entrypoint designed to execute inside an
//!   `android:isolatedProcess="true"` service with zero network, zero filesystem, and zero Keystore access.

use std::io::Cursor;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jboolean, jbyteArray, jint, jstring, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use serde::Serialize;
use serde_json::{json, Value};
use zeroize::{Zeroize, Zeroizing};

pub use gapacities_core;
use gapacities_core::blob_store;
use gapacities_core::db::sniff_and_stage_reader;
use gapacities_core::error::{AppError, AppResult};
use gapacities_core::image_sanitizer;
use gapacities_core::models::*;
use gapacities_core::runtime::VaultRuntime;
use gapacities_core::sync_engine::{
    self, BlobSyncPolicy, PairingInviteToken, PairingJoinRequest, SyncTransport,
    WorkerHttpTransport,
};
use gapacities_core::vault_crypto;
use gapacities_core::win_fs::OriginZone;

static ANDROID_RUNTIME: LazyLock<Mutex<Option<VaultRuntime>>> = LazyLock::new(|| Mutex::new(None));

/// Default mobile attachment threshold: eagerly fetch blobs `<= 256 KiB` (small icons/thumbnails),
/// keep larger files as `remote_only` until user taps to view/export (`hydrateRemoteBlob`).
const MOBILE_LAZY_BLOB_THRESHOLD_BYTES: u64 = 256 * 1024;

#[derive(Serialize)]
struct RpcOk<T: Serialize> {
    ok: bool,
    data: T,
}

#[derive(Serialize)]
struct RpcErr {
    ok: bool,
    code: &'static str,
    message: String,
}

fn encode_rpc_result<T: Serialize>(res: AppResult<T>) -> String {
    match res {
        Ok(data) => serde_json::to_string(&RpcOk { ok: true, data }).unwrap_or_else(|e| {
            serde_json::to_string(&RpcErr {
                ok: false,
                code: "SERIALIZATION_ERROR",
                message: e.to_string(),
            })
            .unwrap_or_default()
        }),
        Err(err) => serde_json::to_string(&RpcErr {
            ok: false,
            code: err.code(),
            message: err.to_string(),
        })
        .unwrap_or_default(),
    }
}

fn jstring_to_rust(env: &mut JNIEnv, s: &JString) -> AppResult<String> {
    env.get_string(s)
        .map(Into::into)
        .map_err(|e| AppError::Validation(format!("Invalid JNI UTF-8 string: {e}")))
}

fn jbytes_to_fixed_32(env: &JNIEnv, arr: &JByteArray) -> AppResult<Zeroizing<[u8; 32]>> {
    let mut vec = env
        .convert_byte_array(arr)
        .map_err(|e| AppError::Crypto(format!("Failed to read JNI byte array: {e}")))?;
    if vec.len() != 32 {
        vec.zeroize();
        return Err(AppError::Crypto(format!(
            "Expected 32-byte StrongBox hardware secret, got {} bytes",
            vec.len()
        )));
    }
    let mut fixed = Zeroizing::new([0u8; 32]);
    fixed.copy_from_slice(&vec);
    vec.zeroize();
    Ok(fixed)
}

fn rust_to_jstring<'local>(env: &mut JNIEnv<'local>, s: &str) -> jstring {
    match env.new_string(s) {
        Ok(js) => js.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

fn with_runtime<T, F>(f: F) -> AppResult<T>
where
    F: FnOnce(&mut VaultRuntime) -> AppResult<T>,
{
    let mut guard = ANDROID_RUNTIME
        .lock()
        .map_err(|_| AppError::Database("Android runtime mutex poisoned".into()))?;
    let rt = guard
        .as_mut()
        .ok_or_else(|| AppError::VaultLocked)?;
    f(rt)
}

// ============================================================================
// 1. Isolated-Process Image CDR Entrypoint (`io.gapacities.mobile.security.ImageCdrNative`)
// ============================================================================

/// Executes inside `<service android:name=".security.ImageCdrIsolatedService" android:isolatedProcess="true" />`.
/// Decodes untrusted PNG/JPEG/GIF/WebP in memory-safe Rust with strict pixel/dimension caps, strips 100%
/// of EXIF/GPS/XMP/ICC metadata & animations, and returns `[4B width][4B height][1B anim][1B mime][clean_png]`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_gapacities_mobile_security_ImageCdrNative_nativeSanitizeImageBytes<
    'local,
>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    raw_bytes: JByteArray<'local>,
    max_edge: jint,
) -> jbyteArray {
    let outcome = catch_unwind(AssertUnwindSafe(|| -> AppResult<Vec<u8>> {
        vault_crypto::harden_process_memory();
        let input = env
            .convert_byte_array(&raw_bytes)
            .map_err(|e| AppError::Validation(format!("Invalid JNI image buffer: {e}")))?;
        let edge = if max_edge <= 0 { 2048u32 } else { max_edge as u32 };
        let clean = image_sanitizer::sanitize_image_bytes_in_memory(&input, edge)?;
        Ok(clean.to_cache_payload())
    }));

    match outcome {
        Ok(Ok(framed)) => match env.byte_array_from_slice(&framed) {
            Ok(jarr) => jarr.into_raw(),
            Err(_) => std::ptr::null_mut(),
        },
        _ => std::ptr::null_mut(),
    }
}

// ============================================================================
// 2. Main Vault Lifecycle & Binary FD Entrypoints (`io.gapacities.mobile.bridge.GapacitiesNative`)
// ============================================================================

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_gapacities_mobile_bridge_GapacitiesNative_nativeInitProcessHardening<
    'local,
>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jboolean {
    let ok = catch_unwind(|| {
        vault_crypto::harden_process_memory();
        true
    })
    .unwrap_or(false);
    if ok { JNI_TRUE } else { JNI_FALSE }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_gapacities_mobile_bridge_GapacitiesNative_nativeOpenOrCreateHardwareVault<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    vault_dir: JString<'local>,
    hardware_secret: JByteArray<'local>,
    wrapped_hw_blob_b64: JString<'local>,
    unlock_confidential_initially: jboolean,
) -> jstring {
    let json_out = catch_unwind(AssertUnwindSafe(|| -> String {
        let res = (|| -> AppResult<SecurityStatus> {
            vault_crypto::harden_process_memory();
            let dir_str = jstring_to_rust(&mut env, &vault_dir)?;
            let wrapped_b64 = jstring_to_rust(&mut env, &wrapped_hw_blob_b64)?;
            let hw_secret = jbytes_to_fixed_32(&env, &hardware_secret)?;
            let unlock_conf = unlock_confidential_initially == JNI_TRUE;

            let mut rt = VaultRuntime::open_or_create_hardware(
                &PathBuf::from(dir_str),
                &hw_secret,
                wrapped_b64,
                unlock_conf,
            )?;
            let status = rt.security_status()?;
            let mut guard = ANDROID_RUNTIME
                .lock()
                .map_err(|_| AppError::Database("Android runtime mutex poisoned".into()))?;
            *guard = Some(rt);
            Ok(status)
        })();
        encode_rpc_result(res)
    }))
    .unwrap_or_else(|_| {
        encode_rpc_result::<SecurityStatus>(Err(AppError::Io("JNI panic caught".into())))
    });

    rust_to_jstring(&mut env, &json_out)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_gapacities_mobile_bridge_GapacitiesNative_nativeUnlockWithHardwareSecret<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    hardware_secret: JByteArray<'local>,
    unlock_confidential: jboolean,
) -> jstring {
    let json_out = catch_unwind(AssertUnwindSafe(|| -> String {
        let res = (|| -> AppResult<SecurityStatus> {
            let hw_secret = jbytes_to_fixed_32(&env, &hardware_secret)?;
            with_runtime(|rt| {
                rt.unlock_with_hardware_secret(&hw_secret, unlock_confidential == JNI_TRUE)
            })
        })();
        encode_rpc_result(res)
    }))
    .unwrap_or_else(|_| {
        encode_rpc_result::<SecurityStatus>(Err(AppError::Io("JNI panic caught".into())))
    });
    rust_to_jstring(&mut env, &json_out)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_gapacities_mobile_bridge_GapacitiesNative_nativeUnlockHardwareTwoFactor<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    passphrase: JString<'local>,
    hardware_secret: JByteArray<'local>,
) -> jstring {
    let json_out = catch_unwind(AssertUnwindSafe(|| -> String {
        let res = (|| -> AppResult<SecurityStatus> {
            let pass = Zeroizing::new(jstring_to_rust(&mut env, &passphrase)?);
            let hw_secret = jbytes_to_fixed_32(&env, &hardware_secret)?;
            with_runtime(|rt| rt.unlock_hardware_two_factor(&pass, &hw_secret))
        })();
        encode_rpc_result(res)
    }))
    .unwrap_or_else(|_| {
        encode_rpc_result::<SecurityStatus>(Err(AppError::Io("JNI panic caught".into())))
    });
    rust_to_jstring(&mut env, &json_out)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_gapacities_mobile_bridge_GapacitiesNative_nativeEnableHardwareTwoFactor<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    passphrase: JString<'local>,
    hardware_secret: JByteArray<'local>,
    wrapped_hw_blob_b64: JString<'local>,
    auto_lock_minutes: jint,
) -> jstring {
    let json_out = catch_unwind(AssertUnwindSafe(|| -> String {
        let res = (|| -> AppResult<SecurityStatus> {
            let pass = Zeroizing::new(jstring_to_rust(&mut env, &passphrase)?);
            let hw_secret = jbytes_to_fixed_32(&env, &hardware_secret)?;
            let wrapped_b64 = jstring_to_rust(&mut env, &wrapped_hw_blob_b64)?;
            let mins = auto_lock_minutes.max(1) as u32;
            with_runtime(|rt| {
                rt.enable_hardware_two_factor(&pass, &hw_secret, wrapped_b64, mins)
            })
        })();
        encode_rpc_result(res)
    }))
    .unwrap_or_else(|_| {
        encode_rpc_result::<SecurityStatus>(Err(AppError::Io("JNI panic caught".into())))
    });
    rust_to_jstring(&mut env, &json_out)
}

/// Adopt a detached SAF file descriptor (`ParcelFileDescriptor.detachFd()`), verifying `st_uid != getuid()`
/// and regular file type (`S_IFREG`) on Unix/Android before streaming into an encrypted `GCBLOB02` blob!
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_gapacities_mobile_bridge_GapacitiesNative_nativeIngestDetachedSafFd<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    space_id: JString<'local>,
    detached_fd: jint,
    display_name: JString<'local>,
    is_confidential: jboolean,
) -> jstring {
    let json_out = catch_unwind(AssertUnwindSafe(|| -> String {
        let res = (|| -> AppResult<FileAssetSummary> {
            let sid = jstring_to_rust(&mut env, &space_id)?;
            let dname = jstring_to_rust(&mut env, &display_name)?;
            let is_conf = is_confidential == JNI_TRUE;

            #[cfg(unix)]
            {
                let (file, meta) = gapacities_core::win_fs::adopt_verified_external_fd(
                    detached_fd,
                    &dname,
                    OriginZone::Internet,
                    true,
                )?;
                with_runtime(|rt| {
                    let vdir = rt.vault_dir.clone();
                    let dom = rt.db()?.domain_keys(&sid, is_conf)?;
                    let (cls, staged) = sniff_and_stage_reader(
                        &vdir,
                        &dom,
                        &meta.original_filename,
                        file,
                        meta.byte_len,
                        None,
                    )?;
                    rt.db_mut()?.commit_staged_file_asset(
                        &sid,
                        is_conf,
                        &meta.original_filename,
                        OriginZone::Internet,
                        &cls,
                        staged,
                    )
                })
            }
            #[cfg(not(unix))]
            {
                let _ = (sid, detached_fd, dname, is_conf);
                Err(AppError::Validation(
                    "SAF file descriptor ingestion is only supported on Android/Unix".into(),
                ))
            }
        })();
        encode_rpc_result(res)
    }))
    .unwrap_or_else(|_| {
        encode_rpc_result::<FileAssetSummary>(Err(AppError::Io("JNI panic caught".into())))
    });
    rust_to_jstring(&mut env, &json_out)
}

/// Store pre-sanitized image bytes (already scrubbed inside `ImageCdrIsolatedService`) directly into `GCBLOB02`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_gapacities_mobile_bridge_GapacitiesNative_nativeStoreSanitizedImageBytes<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    space_id: JString<'local>,
    display_name: JString<'local>,
    is_confidential: jboolean,
    sanitized_bytes: JByteArray<'local>,
) -> jstring {
    let json_out = catch_unwind(AssertUnwindSafe(|| -> String {
        let res = (|| -> AppResult<FileAssetSummary> {
            let sid = jstring_to_rust(&mut env, &space_id)?;
            let dname = jstring_to_rust(&mut env, &display_name)?;
            let is_conf = is_confidential == JNI_TRUE;
            let bytes = env
                .convert_byte_array(&sanitized_bytes)
                .map_err(|e| AppError::Validation(format!("Invalid JNI byte array: {e}")))?;

            with_runtime(|rt| {
                let vdir = rt.vault_dir.clone();
                let dom = rt.db()?.domain_keys(&sid, is_conf)?;
                let len = bytes.len() as u64;
                let (cls, staged) = sniff_and_stage_reader(
                    &vdir,
                    &dom,
                    &dname,
                    Cursor::new(bytes),
                    len,
                    None,
                )?;
                rt.db_mut()?.commit_staged_file_asset(
                    &sid,
                    is_conf,
                    &dname,
                    OriginZone::Internet,
                    &cls,
                    staged,
                )
            })
        })();
        encode_rpc_result(res)
    }))
    .unwrap_or_else(|_| {
        encode_rpc_result::<FileAssetSummary>(Err(AppError::Io("JNI panic caught".into())))
    });
    rust_to_jstring(&mut env, &json_out)
}

/// Read & authenticate raw decrypted bytes of a local `GCBLOB02` asset (`<= 32 MiB`) so Kotlin can pass
/// image bytes via sealed `SharedMemory` (`memfd`) into `ImageCdrIsolatedService` for rendering.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_gapacities_mobile_bridge_GapacitiesNative_nativeReadAuthorizedRawBlobBytes<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    space_id: JString<'local>,
    asset_id: JString<'local>,
) -> jbyteArray {
    let outcome = catch_unwind(AssertUnwindSafe(|| -> AppResult<Zeroizing<Vec<u8>>> {
        let sid = jstring_to_rust(&mut env, &space_id)?;
        let aid = jstring_to_rust(&mut env, &asset_id)?;
        with_runtime(|rt| {
            let vdir = rt.vault_dir.clone();
            let dek_unlocked = !rt.crypto.is_confidential_locked();
            let db = rt.db()?;
            let access = db.load_authorized_blob_by_asset_id(&aid, &sid, dek_unlocked, true)?;
            if access.byte_len > gapacities_core::security::MAX_MEDIA_BYTES as u64 {
                return Err(AppError::Validation(
                    "Blob exceeds 32 MiB in-memory read ceiling".into(),
                ));
            }
            let mut out = Zeroizing::new(Vec::with_capacity(access.byte_len as usize));
            blob_store::stream_decrypt_verified_blob(
                &vdir,
                &access.domain,
                &access.blob_id_hex,
                &access.dek,
                access.byte_len,
                &access.content_hmac,
                None,
                &mut *out,
            )?;
            Ok(out)
        })
    }));

    match outcome {
        Ok(Ok(plain)) => match env.byte_array_from_slice(&plain) {
            Ok(arr) => arr.into_raw(),
            Err(_) => std::ptr::null_mut(),
        },
        _ => std::ptr::null_mut(),
    }
}

// ============================================================================
// 3. Unified Typed JSON-RPC Dispatcher (`nativeInvokeRpc`)
// ============================================================================

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_gapacities_mobile_bridge_GapacitiesNative_nativeInvokeRpc<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    method: JString<'local>,
    params_json: JString<'local>,
) -> jstring {
    let json_out = catch_unwind(AssertUnwindSafe(|| -> String {
        let m = match jstring_to_rust(&mut env, &method) {
            Ok(s) => s,
            Err(e) => return encode_rpc_result::<Value>(Err(e)),
        };
        let p_str = match jstring_to_rust(&mut env, &params_json) {
            Ok(s) => s,
            Err(e) => return encode_rpc_result::<Value>(Err(e)),
        };
        let params: Value = if p_str.trim().is_empty() {
            json!({})
        } else {
            match serde_json::from_str(&p_str) {
                Ok(v) => v,
                Err(e) => return encode_rpc_result::<Value>(Err(AppError::from(e))),
            }
        };
        let res = match dispatch_nonblocking_android_rpc(&m, &params) {
            Some(r) => r,
            None => {
                // Serialize administrative head CAS RPCs behind `SYNC_FLIGHT_LOCK` BEFORE locking
                // `ANDROID_RUNTIME` (matching `sync_now_shared` lock order).
                let _flight_opt = if matches!(
                    m.as_str(),
                    "approvePairingJoin"
                        | "completePairingJoin"
                        | "revokeSyncMember"
                        | "recoverSyncFromShamir"
                ) {
                    match sync_engine::acquire_sync_flight_lock() {
                        Ok(g) => Some(g),
                        Err(e) => return encode_rpc_result::<Value>(Err(e)),
                    }
                } else {
                    None
                };
                with_runtime(|rt| dispatch_rpc_on_runtime(rt, &m, params))
            }
        };
        encode_rpc_result(res)
    }))
    .unwrap_or_else(|_| {
        encode_rpc_result::<Value>(Err(AppError::Io("JNI RPC panic caught".into())))
    });

    rust_to_jstring(&mut env, &json_out)
}

/// Executes network-bound R2 sync RPCs via `sync_now_shared` / `hydrate_remote_blob_shared`
/// so `ANDROID_RUNTIME` is NEVER held across cellular/Wi-Fi HTTP I/O!
fn dispatch_nonblocking_android_rpc(method: &str, params: &Value) -> Option<AppResult<Value>> {
    let req_str = |key: &str| -> AppResult<String> {
        params
            .get(key)
            .and_then(Value::as_str)
            .map(String::from)
            .ok_or_else(|| AppError::Validation(format!("Missing string param '{key}'")))
    };
    let opt_str = |key: &str| -> Option<String> {
        params
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };

    match method {
        "pingSyncWorker" => Some((|| {
            let endpoint = req_str("workerEndpoint")?;
            let ping = sync_engine::ping_worker_endpoint(&endpoint)?;
            Ok(serde_json::to_value(ping)?)
        })()),
        "syncNow" => Some((|| {
            let endpoint = with_runtime(|rt| Ok(sync_engine::get_sync_status(rt)?.worker_endpoint))?;
            let transport = WorkerHttpTransport::new(&endpoint)?;
            let rep = sync_engine::sync_now_shared(
                &ANDROID_RUNTIME,
                &transport,
                BlobSyncPolicy::LazyOverBytes(MOBILE_LAZY_BLOB_THRESHOLD_BYTES),
            )?;
            Ok(serde_json::to_value(rep)?)
        })()),
        "hydrateRemoteBlob" => Some((|| {
            let (blob_id, endpoint) = with_runtime(|rt| {
                let bid = if let Some(b) = opt_str("blobId") {
                    b
                } else {
                    let asset_id = req_str("assetId")?;
                    rt.db()?
                        .conn
                        .query_row(
                            "SELECT blob_id FROM file_assets WHERE id = ?1",
                            [&asset_id],
                            |r| r.get::<_, String>(0),
                        )
                        .map_err(|_| {
                            AppError::NotFound("指定された添付アセットが見つかりません。".into())
                        })?
                };
                let ep = sync_engine::get_sync_status(rt)?.worker_endpoint;
                Ok((bid, ep))
            })?;
            let transport = WorkerHttpTransport::new(&endpoint)?;
            sync_engine::hydrate_remote_blob_shared(&ANDROID_RUNTIME, &transport, &blob_id)?;
            Ok(json!({ "ready": true, "blobId": blob_id }))
        })()),
        "initSyncGenesis" => Some((|| {
            let dname = req_str("displayName")?;
            let endpoint = req_str("workerEndpoint")?;
            let bootstrap_token = opt_str("bootstrapToken");
            let shares = with_runtime(|rt| {
                sync_engine::init_vault_sync_genesis_with_token(
                    rt,
                    &dname,
                    "android",
                    &endpoint,
                    bootstrap_token.as_deref(),
                )
            })?;
            // Immediately push existing local spaces/types/notes without holding `ANDROID_RUNTIME` during HTTP!
            let transport =
                WorkerHttpTransport::with_bootstrap_token(&endpoint, bootstrap_token.as_deref())?;
            let _ = sync_engine::sync_now_shared(
                &ANDROID_RUNTIME,
                &transport,
                BlobSyncPolicy::LazyOverBytes(MOBILE_LAZY_BLOB_THRESHOLD_BYTES),
            );
            let list: Vec<String> = shares.into_iter().map(|z| (*z).clone()).collect();
            Ok(json!({ "shares": list }))
        })()),
        "getCloudflareUsageReport" => Some((|| {
            let force = params
                .get("force")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let rep = gapacities_core::cf_analytics::refresh_cloudflare_usage_report_shared(
                &ANDROID_RUNTIME,
                force,
            )?;
            Ok(serde_json::to_value(rep)?)
        })()),
        _ => None,
    }
}

pub fn dispatch_rpc_on_runtime(
    rt: &mut VaultRuntime,
    method: &str,
    params: Value,
) -> AppResult<Value> {
    let req_str = |key: &str| -> AppResult<String> {
        params
            .get(key)
            .and_then(Value::as_str)
            .map(String::from)
            .ok_or_else(|| AppError::Validation(format!("Missing string param '{key}'")))
    };
    let opt_str = |key: &str| -> Option<String> {
        params.get(key).and_then(Value::as_str).map(String::from)
    };

    match method {
        // ---------- Security & Session ----------
        "getSecurityStatus" => Ok(serde_json::to_value(rt.security_status()?)?),
        "lockVault" => {
            rt.lock();
            Ok(serde_json::to_value(rt.security_status()?)?)
        }
        "unlockConfidentialSession" => {
            Ok(serde_json::to_value(rt.unlock_confidential_session()?)?)
        }
        "lockConfidentialSession" => Ok(serde_json::to_value(rt.lock_confidential_session()?)?),
        "unlockPassphrase" => {
            let pass = Zeroizing::new(req_str("passphrase")?);
            Ok(serde_json::to_value(rt.unlock(&pass)?)?)
        }
        "generateRecoveryKey" => {
            let rk = rt.generate_recovery_key()?;
            Ok(json!({ "recoveryKey": &*rk }))
        }
        "recoverWithKey" => {
            let rk = Zeroizing::new(req_str("recoveryKey")?);
            let new_pass = opt_str("newPassphrase");
            let mode = opt_str("protectionMode");
            Ok(serde_json::to_value(rt.recover_with_key(
                &rk,
                new_pass.as_deref(),
                mode.as_deref(),
            )?)?)
        }

        // ---------- Workspace & Spaces ----------
        "bootWorkspace" => {
            let space_id = opt_str("spaceId");
            let security = rt.security_status()?;
            if security.is_locked || security.recovery_mode {
                return Ok(serde_json::to_value(WorkspaceBootPayload {
                    security,
                    bootstrap: None,
                    initial_object: None,
                    pending_initial_sync: false,
                })?);
            }
            let dek = rt.crypto.dek().copied();
            let db = rt.db()?;
            let bootstrap = db.get_bootstrap(space_id.as_deref(), dek.as_ref())?;
            let initial_object = bootstrap
                .pinned_objects
                .first()
                .and_then(|obj| db.get_object_detail(&obj.id, dek.as_ref()).ok());
            Ok(serde_json::to_value(WorkspaceBootPayload {
                security,
                bootstrap: Some(bootstrap),
                initial_object,
                pending_initial_sync: false,
            })?)
        }
        "createSpace" => {
            let inp: CreateSpaceInput = serde_json::from_value(params)?;
            let sp = rt.db_mut()?.create_space(inp)?;
            Ok(serde_json::to_value(sp)?)
        }
        "updateSpace" => {
            let inp: UpdateSpaceInput = serde_json::from_value(params)?;
            let sp = rt.db_mut()?.update_space(inp)?;
            Ok(serde_json::to_value(sp)?)
        }

        // ---------- Object Types ----------
        "upsertObjectType" => {
            let inp: UpsertObjectTypeInput = serde_json::from_value(params)?;
            let ot = rt.db_mut()?.upsert_object_type(inp)?;
            Ok(serde_json::to_value(ot)?)
        }
        "deleteObjectType" => {
            let sid = req_str("spaceId")?;
            let tid = req_str("typeId")?;
            rt.db_mut()?.delete_object_type(&sid, &tid)?;
            Ok(json!({ "deleted": true }))
        }

        // ---------- Objects & Canonical Blocks ----------
        "listObjects" => {
            let filter: ListObjectsFilter = serde_json::from_value(params)?;
            let dek = rt.crypto.dek().copied();
            let objs = rt.db()?.list_objects(filter, dek.as_ref())?;
            Ok(serde_json::to_value(objs)?)
        }
        "getObjectDetail" => {
            let oid = req_str("objectId")?;
            let dek = rt.crypto.dek().copied();
            let detail = rt.db()?.get_object_detail(&oid, dek.as_ref())?;
            Ok(serde_json::to_value(detail)?)
        }
        "createObject" => {
            let inp: CreateObjectInput = serde_json::from_value(params)?;
            let dek = rt.crypto.dek().copied();
            let created = rt.db_mut()?.create_object(inp, dek.as_ref())?;
            Ok(serde_json::to_value(created)?)
        }
        "updateObjectMeta" => {
            let inp: UpdateObjectMetaInput = serde_json::from_value(params)?;
            let dek = rt.crypto.dek().copied();
            let updated = rt.db_mut()?.update_object_meta(inp, dek.as_ref())?;
            Ok(serde_json::to_value(updated)?)
        }
        "saveObjectBlocks" => {
            let oid = req_str("objectId")?;
            let expected_rev = params.get("expectedRevision").and_then(Value::as_i64);
            let blocks: Vec<BlockInput> = serde_json::from_value(
                params
                    .get("blocks")
                    .cloned()
                    .ok_or_else(|| AppError::Validation("Missing 'blocks'".into()))?,
            )?;
            let dek = rt.crypto.dek().copied();
            let saved = rt
                .db_mut()?
                .save_object_blocks_detail(&oid, blocks, expected_rev, dek.as_ref())?;
            Ok(serde_json::to_value(saved)?)
        }
        "setObjectConfidential" => {
            let oid = req_str("objectId")?;
            let is_conf = params
                .get("isConfidential")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let dek = rt.crypto.dek().copied();
            let updated = rt
                .db_mut()?
                .set_object_confidential(&oid, is_conf, dek.as_ref())?;
            Ok(serde_json::to_value(updated)?)
        }
        "softDeleteObject" => {
            let oid = req_str("objectId")?;
            rt.db_mut()?.soft_delete_object(&oid)?;
            Ok(json!({ "deleted": true }))
        }
        "restoreObject" => {
            let oid = req_str("objectId")?;
            let dek = rt.crypto.dek().copied();
            if params.get("spaceId").is_some() {
                let sid = req_str("spaceId")?;
                // The Android runtime lock spans this check and the restore transaction.
                let object = rt.db()?.get_object_summary(&oid, None)?;
                if object.space_id != sid {
                    return Err(AppError::NotFound("object in this space".into()));
                }
                if object.is_confidential && dek.is_none() {
                    return Err(AppError::VaultLocked);
                }
                if !object.is_deleted {
                    return Ok(json!({ "restored": false }));
                }
            }
            rt.db_mut()?.restore_object(&oid, dek.as_ref())?;
            Ok(json!({ "restored": true }))
        }
        "purgeObject" => {
            let oid = req_str("objectId")?;
            let dek = rt.crypto.dek().copied();
            rt.db_mut()?.purge_object(&oid, dek.as_ref())?;
            Ok(json!({ "purged": true }))
        }
        "listObjectRevisions" => {
            let oid = req_str("objectId")?;
            let dek = rt.crypto.dek().copied();
            let revs = rt.db()?.list_object_revisions(&oid, dek.as_ref())?;
            Ok(serde_json::to_value(revs)?)
        }
        "restoreObjectRevision" => {
            let oid = req_str("objectId")?;
            let rid = req_str("revisionId")?;
            let dek = rt.crypto.dek().copied();
            let detail = rt
                .db_mut()?
                .restore_object_revision(&oid, &rid, dek.as_ref())?;
            Ok(serde_json::to_value(detail)?)
        }
        "dismissConflictRevisions" => {
            let oid = req_str("objectId")?;
            let removed = rt.db_mut()?.dismiss_conflict_revisions(&oid)?;
            Ok(json!({ "removed": removed }))
        }

        // ---------- Daily Notes, Calendar & Tasks Hub ----------
        "getDailyNoteOrDraft" => {
            let sid = req_str("spaceId")?;
            let date = req_str("date")?;
            let dek = rt.crypto.dek().copied();
            let db = rt.db()?;
            let detail = match db.find_daily_note(&sid, &date, dek.as_ref())? {
                Some(detail) => detail,
                None => {
                    db.preview_object_draft(PreviewObjectDraftInput {
                        space_id: sid,
                        type_id: None,
                        template_id: None,
                        daily_date: Some(date),
                        skip_default_template: false,
                        title_override: None,
                    })?
                    .detail
                }
            };
            Ok(serde_json::to_value(detail)?)
        }
        "createDailyNoteFromDraft" => {
            let pinned = params
                .get("pinned")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let wide_mode = params
                .get("wideMode")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let input: CreateObjectInput = serde_json::from_value(params)?;
            let date = input
                .daily_date
                .as_deref()
                .ok_or_else(|| AppError::Validation("Missing 'dailyDate'".into()))?;
            let dek = rt.crypto.dek().copied();
            let db = rt.db_mut()?;
            if let Some(detail) = db.find_daily_note(&input.space_id, date, dek.as_ref())? {
                return Ok(json!({ "detail": detail, "created": false }));
            }
            let detail = db.create_object_with_initial_state(
                input,
                false,
                true,
                wide_mode,
                pinned,
                dek.as_ref(),
            )?;
            Ok(json!({ "detail": detail, "created": true }))
        }
        "getOrCreateDailyNote" => {
            let sid = req_str("spaceId")?;
            let date = req_str("date")?;
            let dek = rt.crypto.dek().copied();
            let detail = rt
                .db_mut()?
                .get_or_create_daily_note(&sid, &date, dek.as_ref())?;
            Ok(serde_json::to_value(detail)?)
        }
        "getCalendarRange" => {
            let sid = req_str("spaceId")?;
            let start = req_str("startDate")?;
            let end = req_str("endDate")?;
            let dek = rt.crypto.dek().copied();
            let days = rt
                .db()?
                .get_calendar_range(&sid, &start, &end, dek.as_ref())?;
            Ok(serde_json::to_value(days)?)
        }
        "getCalendarDay" => {
            let sid = req_str("spaceId")?;
            let date = req_str("date")?;
            let dek = rt.crypto.dek().copied();
            let day = rt.db()?.get_calendar_day(&sid, &date, dek.as_ref())?;
            Ok(serde_json::to_value(day)?)
        }
        "getHomeActivity" => {
            let sid = req_str("spaceId")?;
            let today = params.get("today").and_then(Value::as_str);
            let dek = rt.crypto.dek().copied();
            let dashboard = rt.db()?.get_space_dashboard(&sid, today, dek.as_ref())?;
            Ok(json!({
                "today": dashboard.today,
                "availableYears": dashboard.available_years,
                "activityDays": dashboard.activity_days,
                "totalObjects": dashboard.total_objects,
                "createdThisWeek": dashboard.created_this_week,
                "createdThisMonth": dashboard.created_this_month,
                "currentStreak": dashboard.current_streak,
                "longestStreak": dashboard.longest_streak,
                "activeDaysLastYear": dashboard.active_days_last_year,
                "totalWords": dashboard.total_words,
                "totalLinks": dashboard.total_links,
                "openTaskCount": dashboard.open_task_count,
                "dueTodayTaskCount": dashboard.due_today_task_count,
                "todayDailyHasContent": dashboard.today_daily_has_content,
                "recentCreated": dashboard.recent_created,
                "recentUpdated": dashboard.recent_updated,
                "openTasks": dashboard.open_tasks,
                "onThisDay": dashboard.on_this_day,
                "rediscover": dashboard.rediscover,
            }))
        }
        "listTasks" => {
            let sid = req_str("spaceId")?;
            let only_open = params
                .get("onlyOpen")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let dek = rt.crypto.dek().copied();
            let tasks = rt.db()?.list_tasks_filtered(&sid, dek.as_ref(), only_open)?;
            Ok(serde_json::to_value(tasks)?)
        }
        "toggleTask" => {
            let source = req_str("source")?;
            let object_id = req_str("objectId")?;
            let block_id = opt_str("blockId");
            let completed = params
                .get("completed")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let dek = rt.crypto.dek().copied();
            rt.db_mut()?.toggle_task(
                &source,
                &object_id,
                block_id.as_deref(),
                completed,
                dek.as_ref(),
            )?;
            Ok(json!({ "ok": true }))
        }

        // ---------- Tags, Collections & Triple-FTS5 Search ----------
        "createTag" => {
            let inp: CreateTagInput = serde_json::from_value(params)?;
            let tag = rt.db_mut()?.create_tag(inp)?;
            Ok(serde_json::to_value(tag)?)
        }
        "updateTag" => {
            let inp: UpdateTagInput = serde_json::from_value(params)?;
            let dek = rt.crypto.dek().copied();
            let tag = rt.db_mut()?.update_tag(inp, dek.as_ref())?;
            Ok(serde_json::to_value(tag)?)
        }
        "deleteTag" => {
            let tid = req_str("tagId")?;
            rt.db_mut()?.delete_tag(&tid)?;
            Ok(json!({ "deleted": true }))
        }
        "createCollection" => {
            let inp: CreateCollectionInput = serde_json::from_value(params)?;
            let col = rt.db()?.create_collection(inp)?;
            Ok(serde_json::to_value(col)?)
        }
        "deleteCollection" => {
            let cid = req_str("collectionId")?;
            rt.db_mut()?.delete_collection(&cid)?;
            Ok(json!({ "deleted": true }))
        }
        "searchObjects" => {
            let sid = req_str("spaceId")?;
            let query = req_str("query")?;
            let limit = params.get("limit").and_then(Value::as_i64).unwrap_or(40);
            let dek = rt.crypto.dek().copied();
            let hits = rt.db()?.search_objects(&sid, &query, limit, dek.as_ref())?;
            Ok(serde_json::to_value(hits)?)
        }

        // ---------- Cloudflare R2 Post-Quantum E2EE Sync ----------
        "getSyncStatus" => Ok(serde_json::to_value(sync_engine::get_sync_status(rt)?)?),
        "pingSyncWorker" => {
            let endpoint = req_str("workerEndpoint")?;
            let ping = sync_engine::ping_worker_endpoint(&endpoint)?;
            Ok(serde_json::to_value(ping)?)
        }
        "initSyncGenesis" => {
            let dname = req_str("displayName")?;
            let endpoint = req_str("workerEndpoint")?;
            let bootstrap_token = opt_str("bootstrapToken");
            let shares = sync_engine::init_vault_sync_genesis_with_token(
                rt,
                &dname,
                "android",
                &endpoint,
                bootstrap_token.as_deref(),
            )?;
            let transport =
                WorkerHttpTransport::with_bootstrap_token(&endpoint, bootstrap_token.as_deref())?;
            let _ = sync_engine::sync_now(
                rt,
                &transport,
                BlobSyncPolicy::LazyOverBytes(MOBILE_LAZY_BLOB_THRESHOLD_BYTES),
            );
            let list: Vec<String> = shares.into_iter().map(|z| (*z).clone()).collect();
            Ok(json!({ "shares": list }))
        }
        "createPairingInvite" => {
            let endpoint = sync_engine::get_sync_status(rt)?.worker_endpoint;
            if endpoint.trim().is_empty() {
                let (invite, _psk) = sync_engine::create_pairing_invite(rt)?;
                let compact = sync_engine::encode_compact_invite_code(&invite)?;
                Ok(json!({
                    "invite": invite,
                    "compactCode": compact,
                    "relayRegistered": false,
                    "pairingPskB64": invite.pairing_psk_b64,
                }))
            } else {
                let transport = WorkerHttpTransport::new(&endpoint)?;
                let bundle = sync_engine::create_and_publish_pairing_invite(
                    rt,
                    Some(&transport as &dyn SyncTransport),
                )?;
                Ok(json!({
                    "invite": bundle.invite,
                    "compactCode": bundle.compact_code,
                    "relayRegistered": bundle.relay_registered,
                    "pairingPskB64": bundle.invite.pairing_psk_b64,
                }))
            }
        }
        "pollPairingJoin" => {
            let endpoint = sync_engine::get_sync_status(rt)?.worker_endpoint;
            let transport = WorkerHttpTransport::new(&endpoint)?;
            let cand = sync_engine::poll_pending_pairing_join(rt, &transport)?;
            Ok(serde_json::to_value(cand)?)
        }
        "preparePairingJoin" => {
            let dname = req_str("displayName")?;
            if let Some(code) = opt_str("inviteCode").filter(|s| !s.trim().is_empty()) {
                let prep = sync_engine::prepare_and_submit_joining_device(
                    rt,
                    None,
                    &code,
                    &dname,
                    "android",
                )?;
                Ok(serde_json::to_value(prep)?)
            } else {
                let invite: PairingInviteToken = serde_json::from_value(
                    params
                        .get("invite")
                        .cloned()
                        .ok_or_else(|| AppError::Validation("Missing 'inviteCode' or 'invite'".into()))?,
                )?;
                let code = serde_json::to_string(&invite)?;
                let prep = sync_engine::prepare_and_submit_joining_device(
                    rt,
                    None,
                    &code,
                    &dname,
                    "android",
                )?;
                Ok(serde_json::to_value(prep)?)
            }
        }
        "approvePairingJoin" => {
            let psk_b64 = opt_str("pairingPskB64").filter(|s| !s.trim().is_empty());
            let req: PairingJoinRequest = serde_json::from_value(
                params
                    .get("request")
                    .cloned()
                    .ok_or_else(|| AppError::Validation("Missing 'request'".into()))?,
            )?;
            let endpoint = sync_engine::get_sync_status(rt)?.worker_endpoint;
            let transport = WorkerHttpTransport::new(&endpoint)?;
            let seq =
                sync_engine::approve_pending_pairing_join(rt, &transport, &req, psk_b64.as_deref())?;
            Ok(json!({ "commitSeq": seq }))
        }
        "completePairingJoin" => {
            let psk_b64 = opt_str("pairingPskB64").filter(|s| !s.trim().is_empty());
            let endpoint = opt_str("workerEndpoint").filter(|s| !s.trim().is_empty());
            let rep = sync_engine::complete_pending_joining_device(
                rt,
                None,
                psk_b64.as_deref(),
                endpoint.as_deref(),
                BlobSyncPolicy::LazyOverBytes(MOBILE_LAZY_BLOB_THRESHOLD_BYTES),
            )?;
            Ok(serde_json::to_value(rep)?)
        }
        "cancelPairingJoin" => {
            sync_engine::cancel_pending_pairing_join(rt)?;
            Ok(json!({ "cancelled": true }))
        }
        "revokeSyncMember" => {
            let target_id = req_str("targetDeviceId")?;
            let endpoint = sync_engine::get_sync_status(rt)?.worker_endpoint;
            let transport = WorkerHttpTransport::new(&endpoint)?;
            let ep = sync_engine::revoke_member_and_rotate_epoch(rt, &transport, &target_id)?;
            Ok(json!({ "keyEpoch": ep }))
        }
        "recoverSyncFromShamir" => {
            let share_a = req_str("shareA")?;
            let share_b = req_str("shareB")?;
            let expected_vid = req_str("expectedVaultIdHex")?;
            let dname = req_str("displayName")?;
            let endpoint = req_str("workerEndpoint")?;
            let transport = WorkerHttpTransport::new(&endpoint)?;
            let rep = sync_engine::recover_vault_from_shamir_shares(
                rt,
                &transport,
                &share_a,
                &share_b,
                &expected_vid,
                &dname,
                "android",
                &endpoint,
                BlobSyncPolicy::LazyOverBytes(MOBILE_LAZY_BLOB_THRESHOLD_BYTES),
            )?;
            Ok(serde_json::to_value(rep)?)
        }
        "syncNow" => {
            let endpoint = sync_engine::get_sync_status(rt)?.worker_endpoint;
            let transport = WorkerHttpTransport::new(&endpoint)?;
            let rep = sync_engine::sync_now(
                rt,
                &transport,
                BlobSyncPolicy::LazyOverBytes(MOBILE_LAZY_BLOB_THRESHOLD_BYTES),
            )?;
            Ok(serde_json::to_value(rep)?)
        }
        "hydrateRemoteBlob" => {
            let blob_id = if let Some(bid) = opt_str("blobId") {
                bid
            } else {
                let asset_id = req_str("assetId")?;
                rt.db()?
                    .conn
                    .query_row(
                        "SELECT blob_id FROM file_assets WHERE id = ?1",
                        [&asset_id],
                        |r| r.get::<_, String>(0),
                    )
                    .map_err(|_| AppError::NotFound("指定された添付アセットが見つかりません。".into()))?
            };
            let endpoint = sync_engine::get_sync_status(rt)?.worker_endpoint;
            let transport = WorkerHttpTransport::new(&endpoint)?;
            sync_engine::hydrate_remote_blob(rt, &transport, &blob_id)?;
            Ok(json!({ "ready": true, "blobId": blob_id }))
        }

        // ---------- Cloudflare R2 & Workers Free Tier Monitor ----------
        "getCloudflareMonitorConfig" => Ok(serde_json::to_value(
            gapacities_core::cf_analytics::get_cloudflare_monitor_config(rt)?,
        )?),
        "saveCloudflareMonitorConfig" => {
            let inp: gapacities_core::cf_analytics::SaveCloudflareMonitorConfigInput =
                serde_json::from_value(params)?;
            let saved = gapacities_core::cf_analytics::save_cloudflare_monitor_config(rt, inp)?;
            Ok(serde_json::to_value(saved)?)
        }
        "getCachedCloudflareUsageReport" | "getCloudflareUsageReport" => Ok(serde_json::to_value(
            gapacities_core::cf_analytics::get_cached_cloudflare_usage_report(rt)?,
        )?),

        // ---------- Health & Snapshots ----------
        "getVaultHealth" => {
            let vmk = rt.crypto.vmk().cloned();
            let db = rt.db()?;
            let rep = gapacities_core::backup::verify_vault_health(db, vmk.as_ref())?;
            Ok(serde_json::to_value(rep)?)
        }

        other => Err(AppError::Validation(format!("Unknown RPC method '{other}'"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_rpc_dispatcher_handles_workspace_boot_crud_daily_tasks_and_confidential_stepup() {
        let dir = std::env::temp_dir().join(format!(
            "gap_android_rpc_test_{}",
            gapacities_core::db::new_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let hw_secret = [0x77u8; 32];
        // Open with ConfidentialSession initially LOCKED (exact Android launch behavior!)
        let mut rt = VaultRuntime::open_or_create_hardware(
            &dir,
            &hw_secret,
            "mock_strongbox_blob_b64".into(),
            false,
        )
        .unwrap();

        let boot = dispatch_rpc_on_runtime(&mut rt, "bootWorkspace", json!({})).unwrap();
        assert_eq!(boot["security"]["isLocked"], false);
        assert_eq!(boot["security"]["confidentialLocked"], true);
        let space_id = boot["bootstrap"]["activeSpace"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        // Daily note creation works while ConfidentialSession is locked!
        let daily = dispatch_rpc_on_runtime(
            &mut rt,
            "getOrCreateDailyNote",
            json!({ "spaceId": space_id, "date": "2026-12-02" }),
        )
        .unwrap();
        assert_eq!(daily["object"]["dailyDate"], "2026-12-02");

        // Step-up unlock ConfidentialSession -> promote daily note to Confidential -> re-lock ConfidentialSession!
        let unlocked_sec =
            dispatch_rpc_on_runtime(&mut rt, "unlockConfidentialSession", json!({})).unwrap();
        assert_eq!(unlocked_sec["confidentialLocked"], false);

        let daily_id = daily["object"]["id"].as_str().unwrap().to_string();
        let promoted = dispatch_rpc_on_runtime(
            &mut rt,
            "setObjectConfidential",
            json!({ "objectId": daily_id, "isConfidential": true }),
        )
        .unwrap();
        assert_eq!(promoted["object"]["isConfidential"], true);

        let relocked_sec =
            dispatch_rpc_on_runtime(&mut rt, "lockConfidentialSession", json!({})).unwrap();
        assert_eq!(relocked_sec["confidentialLocked"], true);
    }

    #[test]
    fn android_rpc_dispatcher_handles_compact_pairing_sas_and_shared_sync() {
        use gapacities_core::sync_engine::InMemoryR2Transport;

        let dir_win = std::env::temp_dir().join(format!(
            "gap_win_pair_test_{}",
            gapacities_core::db::new_id()
        ));
        let dir_and = std::env::temp_dir().join(format!(
            "gap_and_pair_test_{}",
            gapacities_core::db::new_id()
        ));
        std::fs::create_dir_all(&dir_win).unwrap();
        std::fs::create_dir_all(&dir_and).unwrap();

        let mut rt_win =
            VaultRuntime::open_or_create_hardware(&dir_win, &[0x11u8; 32], "hw_win".into(), true)
                .unwrap();
        let mut rt_and =
            VaultRuntime::open_or_create_hardware(&dir_and, &[0x22u8; 32], "hw_and".into(), true)
                .unwrap();

        let transport = InMemoryR2Transport::new();
        sync_engine::init_vault_sync_genesis(
            &mut rt_win,
            &*transport,
            "Windows Studio",
            "windows",
            "https://sync.example.workers.dev",
        )
        .unwrap();
        sync_engine::sync_now(&mut rt_win, &*transport, BlobSyncPolicy::EagerAll).unwrap();

        // Windows creates compact GAPB3-... invite and publishes rendezvous slot
        let invite_bundle = sync_engine::create_and_publish_pairing_invite(
            &mut rt_win,
            Some(&*transport as &dyn SyncTransport),
        )
        .unwrap();
        assert!(invite_bundle.compact_code.starts_with("GAPB3-"));
        assert!(invite_bundle.relay_registered);

        // Decode roundtrip check
        let decoded = sync_engine::decode_compact_invite_code(&invite_bundle.compact_code).unwrap();
        assert_eq!(decoded.sync_vault_id_hex, invite_bundle.invite.sync_vault_id_hex);
        assert_eq!(decoded.pairing_psk_b64, invite_bundle.invite.pairing_psk_b64);

        // Android prepares join using ONLY the compact `GAPB3-...` code and submits to rendezvous!
        let prep = sync_engine::prepare_and_submit_joining_device(
            &mut rt_and,
            Some(&*transport as &dyn SyncTransport),
            &invite_bundle.compact_code,
            "Pixel 9 Pro",
            "android",
        )
        .unwrap();
        assert!(prep.relay_submitted);
        assert_eq!(prep.sas_code.len(), 7); // "123-456"

        // Windows polls pending join and gets the EXACT same 6-digit SAS!
        let polled = sync_engine::poll_pending_pairing_join(&mut rt_win, &*transport)
            .unwrap()
            .expect("Expected pending join candidate");
        assert_eq!(polled.sas_code, prep.sas_code);

        // Premature complete_pending_joining_device BEFORE approval does NOT wipe Android's local spaces!
        let spaces_before = rt_and.db().unwrap().list_spaces().unwrap().len();
        assert!(spaces_before >= 1);
        assert!(sync_engine::complete_pending_joining_device(
            &mut rt_and,
            Some(&*transport as &dyn SyncTransport),
            None,
            None,
            BlobSyncPolicy::EagerAll,
        )
        .is_err());
        assert_eq!(rt_and.db().unwrap().list_spaces().unwrap().len(), spaces_before);

        // Windows approves with 1 click (using persisted PSK, `explicit_psk_b64 = None`)
        sync_engine::approve_pending_pairing_join(&mut rt_win, &*transport, &polled.request, None)
            .unwrap();

        // Android completes join via persisted pending join session (`None, None`) and syncs all spaces & objects!
        let rep = sync_engine::complete_pending_joining_device(
            &mut rt_and,
            Some(&*transport as &dyn SyncTransport),
            None,
            None,
            BlobSyncPolicy::EagerAll,
        )
        .unwrap();
        assert!(rep.head_seq >= 2);
        let st_and = sync_engine::get_sync_status(&mut rt_and).unwrap();
        assert!(st_and.initialized);
        assert!(!st_and.has_pending_join);

        // Calling cancelPairingJoin on an already-initialized vault MUST NOT wipe its sync state!
        dispatch_rpc_on_runtime(&mut rt_and, "cancelPairingJoin", json!({})).unwrap();
        let st_after_cancel = sync_engine::get_sync_status(&mut rt_and).unwrap();
        assert!(st_after_cancel.initialized);

        // And on a fresh device with a pending join, cancelPairingJoin clears hasPendingJoin cleanly!
        let dir_and2 = std::env::temp_dir().join(format!(
            "gap_and_cancel_test_{}",
            gapacities_core::db::new_id()
        ));
        std::fs::create_dir_all(&dir_and2).unwrap();
        let mut rt_and2 =
            VaultRuntime::open_or_create_hardware(&dir_and2, &[0x33u8; 32], "hw_and2".into(), true)
                .unwrap();
        let inv2 = sync_engine::create_and_publish_pairing_invite(
            &mut rt_win,
            Some(&*transport as &dyn SyncTransport),
        )
        .unwrap();
        let prep2 = sync_engine::prepare_and_submit_joining_device(
            &mut rt_and2,
            Some(&*transport as &dyn SyncTransport),
            &inv2.compact_code,
            "Pixel Cancel Test",
            "android",
        )
        .unwrap();
        assert!(prep2.relay_submitted);
        assert!(sync_engine::get_sync_status(&mut rt_and2).unwrap().has_pending_join);
        dispatch_rpc_on_runtime(&mut rt_and2, "cancelPairingJoin", json!({})).unwrap();
        let st2 = sync_engine::get_sync_status(&mut rt_and2).unwrap();
        assert!(!st2.initialized);
        assert!(!st2.has_pending_join);
        assert!(st2.pending_join_sas.is_none());

        // Cloudflare Free Tier Monitor RPCs work over Android JNI dispatcher & expose synced Vault R2 ledger!
        let cf_cfg =
            dispatch_rpc_on_runtime(&mut rt_and, "getCloudflareMonitorConfig", json!({})).unwrap();
        assert_eq!(cf_cfg["hasApiToken"], false);
        assert_eq!(cf_cfg["hardBrakeEnabled"], true);
        assert_eq!(cf_cfg["hardBrakePct"], 90);

        let saved_cf = dispatch_rpc_on_runtime(
            &mut rt_and,
            "saveCloudflareMonitorConfig",
            json!({
                "accountId": "0123456789abcdef0123456789abcdef",
                "apiToken": "cf_android_readonly_test_token",
                "billableEnabled": false,
                "hardBrakeEnabled": true,
                "hardBrakePct": 90
            }),
        )
        .unwrap();
        assert_eq!(saved_cf["hasApiToken"], true);

        let cached_rep = dispatch_rpc_on_runtime(
            &mut rt_and,
            "getCachedCloudflareUsageReport",
            json!({}),
        )
        .unwrap();
        assert_eq!(cached_rep["vaultLedger"]["syncInitialized"], true);
        assert!(cached_rep["vaultLedger"]["estimatedTotalR2Bytes"].as_u64().unwrap() > 0);
    }
}
