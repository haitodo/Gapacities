//! Gapacities Storage Engine v2 — Immutable Encrypted Blob Store (`GCBLOB02`) & Encrypted Thumbnail LRU.
//!
//! Features:
//! - Pure-Rust `STREAM` (Indexed Chunked AEAD) supporting `XChaCha20-Poly1305` (Suite `0x01`) and
//!   `AES-256-GCM` (Suite `0x02`), with fixed `1 MiB` non-final chunks, header/vault/space/protection AAD
//!   binding, exact `disk_len` pre-validation (immune to tiny-record DoS), and `O(1)` random-access chunk seek.
//! - Per-blob random 256-bit `DEK` wrapped under domain-separated HKDF keys (`normal_att_root` vs `conf_att_root`).
//! - Randomized 128-bit `blob_id` filenames (`blobs/<p2>/<blob_id>.gblob`) — zero plaintext filename, extension,
//!   or raw SHA-256 leakage on disk.
//! - Encrypted CDR thumbnail cache (`thumbs/<p2>/<cache_id>.gthumb`) with 128 MiB bounded LRU eviction.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use aes_gcm::{
    aead::{AeadInPlace, KeyInit},
    Aes256Gcm, Nonce as AesNonce, Tag as AesTag,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use chacha20poly1305::{Tag as ChaChaTag, XChaCha20Poly1305, XNonce};
use rand::{rngs::OsRng, RngCore};
use zeroize::Zeroizing;

use crate::error::{AppError, AppResult};
use crate::security;
use crate::vault_crypto::{
    self, generate_hex_id_128, hkdf_sha256_32, hmac_sha256, parse_hex_id_128, HmacSha256Streamer,
    LockedKey,
};
use crate::win_fs;

pub const BLOBS_DIR_NAME: &str = "blobs";
pub const THUMBS_DIR_NAME: &str = "thumbs";
pub const STAGING_DIR_NAME: &str = "staging";
pub const STORE_ID_FILE: &str = ".store_id";

pub const GCBLOB_MAGIC: &[u8; 8] = b"GCBLOB02";
pub const SUITE_XCHACHA20_POLY1305: u8 = 0x01;
pub const SUITE_AES256_GCM: u8 = 0x02;
pub const DEFAULT_BLOB_SUITE: u8 = SUITE_XCHACHA20_POLY1305;
pub const CHUNK_SHIFT: u8 = 20; // 1 MiB
pub const CHUNK_PLAIN_BYTES: usize = 1 << (CHUNK_SHIFT as usize);
pub const AEAD_TAG_BYTES: usize = 16;
pub const GCBLOB_HEADER_LEN: usize = 48;

pub const MAX_BLOB_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB
pub const MAX_THUMB_CACHE_BYTES: u64 = 128 * 1024 * 1024; // 128 MiB

const WRAPPED_DEK_PREFIX: &str = "wdek:v2:";
const CONF_META_PREFIX: &str = "cmeta:v2:";
const THUMB_MAGIC: &[u8; 8] = b"GTHM0002";
const THUMB_HEADER_LEN: usize = 8 + 24; // magic + XNonce

/// Domain-separated keys derived from `normal_att_root` (`protection = 0`) or `conf_att_root` (`protection = 1`)
/// scoped strictly to `(logical_vault_id, space_id, protection)`.
pub struct DomainAttachmentKeys {
    pub dek_wrap_key: LockedKey,
    pub content_hmac_key: LockedKey,
    pub meta_aead_key: LockedKey,
    pub logical_vault_id: [u8; 16],
    pub space_id: String,
    pub protection: u8,
}

fn encode_domain_info(
    purpose: &[u8],
    logical_vault_id: &[u8; 16],
    space_id: &str,
    protection: u8,
) -> Vec<u8> {
    let mut info = Vec::with_capacity(32 + purpose.len() + space_id.len());
    info.extend_from_slice(b"gapacities:att:v2:");
    info.extend_from_slice(&(purpose.len() as u16).to_be_bytes());
    info.extend_from_slice(purpose);
    info.extend_from_slice(logical_vault_id);
    info.extend_from_slice(&(space_id.len() as u16).to_be_bytes());
    info.extend_from_slice(space_id.as_bytes());
    info.push(protection);
    info
}

impl DomainAttachmentKeys {
    pub fn derive(
        domain_root: &LockedKey,
        logical_vault_id: &[u8; 16],
        space_id: &str,
        protection: u8,
    ) -> Self {
        let salt = b"gapacities:att-domain-salt:v2";
        let wrap_info = encode_domain_info(b"dek-wrap", logical_vault_id, space_id, protection);
        let hmac_info = encode_domain_info(b"content-hmac", logical_vault_id, space_id, protection);
        let meta_info = encode_domain_info(b"conf-meta", logical_vault_id, space_id, protection);

        Self {
            dek_wrap_key: LockedKey::new(*hkdf_sha256_32(salt, domain_root.as_bytes(), &wrap_info)),
            content_hmac_key: LockedKey::new(*hkdf_sha256_32(
                salt,
                domain_root.as_bytes(),
                &hmac_info,
            )),
            meta_aead_key: LockedKey::new(*hkdf_sha256_32(salt, domain_root.as_bytes(), &meta_info)),
            logical_vault_id: *logical_vault_id,
            space_id: space_id.to_string(),
            protection,
        }
    }

    fn dek_wrap_aad(&self, blob_id: &[u8; 16], key_ver: u32) -> Vec<u8> {
        let mut aad = Vec::with_capacity(64 + self.space_id.len());
        aad.extend_from_slice(b"gapacities:wdek:v2:");
        aad.extend_from_slice(&self.logical_vault_id);
        aad.extend_from_slice(blob_id);
        aad.extend_from_slice(&(self.space_id.len() as u16).to_be_bytes());
        aad.extend_from_slice(self.space_id.as_bytes());
        aad.push(self.protection);
        aad.extend_from_slice(&key_ver.to_be_bytes());
        aad
    }

    /// Wrap a 256-bit per-blob `DEK` using `XChaCha20-Poly1305` + random 192-bit nonce + context AAD.
    pub fn wrap_dek(&self, blob_id_hex: &str, key_ver: u32, dek: &LockedKey) -> AppResult<String> {
        let blob_id = parse_hex_id_128(blob_id_hex)?;
        let aad = self.dek_wrap_aad(&blob_id, key_ver);
        let cipher = XChaCha20Poly1305::new_from_slice(self.dek_wrap_key.as_bytes())
            .map_err(|_| AppError::Crypto("Invalid DEK wrap key".into()))?;
        let mut nonce = [0u8; 24];
        OsRng.fill_bytes(&mut nonce);

        let mut buf = Zeroizing::new(Vec::with_capacity(24 + 32 + 16));
        buf.extend_from_slice(&nonce);
        buf.extend_from_slice(dek.as_bytes());
        let tag = cipher
            .encrypt_in_place_detached(XNonce::from_slice(&nonce), &aad, &mut buf[24..])
            .map_err(|_| AppError::Crypto("DEK wrap failed".into()))?;
        buf.extend_from_slice(&tag);

        let mut out = String::with_capacity(WRAPPED_DEK_PREFIX.len() + 100);
        out.push_str(WRAPPED_DEK_PREFIX);
        B64.encode_string(&*buf, &mut out);
        Ok(out)
    }

    /// Unwrap a 256-bit per-blob `DEK`, authenticating `(logical_vault_id, blob_id, space_id, protection, key_ver)`.
    pub fn unwrap_dek(
        &self,
        blob_id_hex: &str,
        key_ver: u32,
        wrapped_token: &str,
    ) -> AppResult<LockedKey> {
        let blob_id = parse_hex_id_128(blob_id_hex)?;
        let encoded = wrapped_token
            .strip_prefix(WRAPPED_DEK_PREFIX)
            .ok_or_else(|| AppError::Integrity("Malformed wrapped DEK prefix".into()))?;
        let mut raw = Zeroizing::new(
            B64.decode(encoded)
                .map_err(|_| AppError::Integrity("Corrupted wrapped DEK base64".into()))?,
        );
        if raw.len() != 24 + 32 + 16 {
            return Err(AppError::Integrity("Invalid wrapped DEK byte length".into()));
        }
        let mut nonce = [0u8; 24];
        nonce.copy_from_slice(&raw[..24]);
        let mut tag = [0u8; 16];
        tag.copy_from_slice(&raw[56..72]);

        let aad = self.dek_wrap_aad(&blob_id, key_ver);
        let cipher = XChaCha20Poly1305::new_from_slice(self.dek_wrap_key.as_bytes())
            .map_err(|_| AppError::Crypto("Invalid DEK wrap key".into()))?;
        cipher
            .decrypt_in_place_detached(
                XNonce::from_slice(&nonce),
                &aad,
                &mut raw[24..56],
                ChaChaTag::from_slice(&tag),
            )
            .map_err(|_| AppError::Integrity("DEK unwrap authentication failed".into()))?;

        LockedKey::from_slice(&raw[24..56])
    }

    fn meta_aad(&self, asset_id: &str, field: &str) -> Vec<u8> {
        let mut aad = Vec::with_capacity(48 + self.space_id.len() + asset_id.len() + field.len());
        aad.extend_from_slice(b"gapacities:cmeta:v2:");
        aad.extend_from_slice(&self.logical_vault_id);
        aad.extend_from_slice(&(self.space_id.len() as u16).to_be_bytes());
        aad.extend_from_slice(self.space_id.as_bytes());
        aad.push(self.protection);
        aad.extend_from_slice(&(asset_id.len() as u16).to_be_bytes());
        aad.extend_from_slice(asset_id.as_bytes());
        aad.extend_from_slice(field.as_bytes());
        aad
    }

    pub fn encrypt_meta_str(&self, asset_id: &str, field: &str, plain: &str) -> AppResult<String> {
        let aad = self.meta_aad(asset_id, field);
        let cipher = XChaCha20Poly1305::new_from_slice(self.meta_aead_key.as_bytes())
            .map_err(|_| AppError::Crypto("Invalid meta AEAD key".into()))?;
        let mut nonce = [0u8; 24];
        OsRng.fill_bytes(&mut nonce);

        let mut buf = Vec::with_capacity(24 + plain.len() + 16);
        buf.extend_from_slice(&nonce);
        buf.extend_from_slice(plain.as_bytes());
        let tag = cipher
            .encrypt_in_place_detached(XNonce::from_slice(&nonce), &aad, &mut buf[24..])
            .map_err(|_| AppError::Crypto("Confidential metadata encryption failed".into()))?;
        buf.extend_from_slice(&tag);

        let mut out = String::with_capacity(CONF_META_PREFIX.len() + (buf.len() * 4 / 3) + 8);
        out.push_str(CONF_META_PREFIX);
        B64.encode_string(&buf, &mut out);
        Ok(out)
    }

    pub fn decrypt_meta_str(&self, asset_id: &str, field: &str, stored: &str) -> AppResult<String> {
        let Some(encoded) = stored.strip_prefix(CONF_META_PREFIX) else {
            return Err(AppError::Integrity(
                "Confidential asset metadata is missing encryption prefix".into(),
            ));
        };
        let mut buf = Zeroizing::new(
            B64.decode(encoded)
                .map_err(|_| AppError::Integrity("Corrupted confidential metadata".into()))?,
        );
        if buf.len() < 24 + 16 {
            return Err(AppError::Integrity("Truncated confidential metadata".into()));
        }
        let mut nonce = [0u8; 24];
        nonce.copy_from_slice(&buf[..24]);
        let tag_start = buf.len() - 16;
        let mut tag = [0u8; 16];
        tag.copy_from_slice(&buf[tag_start..]);

        let aad = self.meta_aad(asset_id, field);
        let cipher = XChaCha20Poly1305::new_from_slice(self.meta_aead_key.as_bytes())
            .map_err(|_| AppError::Crypto("Invalid meta AEAD key".into()))?;
        cipher
            .decrypt_in_place_detached(
                XNonce::from_slice(&nonce),
                &aad,
                &mut buf[24..tag_start],
                ChaChaTag::from_slice(&tag),
            )
            .map_err(|_| AppError::Integrity("Confidential metadata authentication failed".into()))?;

        String::from_utf8(buf[24..tag_start].to_vec())
            .map_err(|_| AppError::Integrity("Confidential metadata is not valid UTF-8".into()))
    }
}

// ---------- Store Marker & Path Layout ----------

pub fn ensure_store_initialized(vault_dir: &Path) -> AppResult<String> {
    let blobs_root = vault_dir.join(BLOBS_DIR_NAME);
    let staging_root = vault_dir.join(STAGING_DIR_NAME);
    let thumbs_root = vault_dir.join(THUMBS_DIR_NAME);
    fs::create_dir_all(&blobs_root)?;
    fs::create_dir_all(&staging_root)?;
    fs::create_dir_all(&thumbs_root)?;
    win_fs::verify_directory_no_reparse(&blobs_root)?;
    win_fs::verify_directory_no_reparse(&staging_root)?;
    win_fs::verify_directory_no_reparse(&thumbs_root)?;

    let marker = blobs_root.join(STORE_ID_FILE);
    if marker.is_file() {
        let id = fs::read_to_string(&marker)?.trim().to_string();
        let _ = parse_hex_id_128(&id)?;
        return Ok(id);
    }
    let (_, store_id) = generate_hex_id_128();
    vault_crypto::atomic_write_file(&marker, store_id.as_bytes())?;
    Ok(store_id)
}

pub fn verify_store_marker(vault_dir: &Path, expected_store_id: &str) -> AppResult<()> {
    let blobs_root = vault_dir.join(BLOBS_DIR_NAME);
    if !blobs_root.is_dir() {
        return Err(AppError::Io("添付ファイルの保存先（blobs）が見つかりません。".into()));
    }
    win_fs::verify_directory_no_reparse(&blobs_root)?;
    let marker = blobs_root.join(STORE_ID_FILE);
    let actual = fs::read_to_string(&marker)
        .map_err(|_| AppError::Integrity("Store identity marker (.store_id) is missing".into()))?;
    if actual.trim() != expected_store_id {
        return Err(AppError::Integrity(
            "添付ファイルストアの識別子（.store_id）がデータベースの登録値と一致しません。".into(),
        ));
    }
    Ok(())
}

pub fn gblob_path(vault_dir: &Path, blob_id_hex: &str) -> AppResult<PathBuf> {
    let _ = parse_hex_id_128(blob_id_hex)?;
    let shard = &blob_id_hex[0..2];
    Ok(vault_dir
        .join(BLOBS_DIR_NAME)
        .join(shard)
        .join(format!("{blob_id_hex}.gblob")))
}

// ---------- `GCBLOB02` Arithmetic & Framing ----------

pub fn expected_chunk_count(plain_len: u64) -> AppResult<u64> {
    if plain_len > MAX_BLOB_BYTES {
        return Err(AppError::Validation(
            "ファイルサイズが上限（4 GiB）を超えています。".into(),
        ));
    }
    if plain_len == 0 {
        Ok(1)
    } else {
        Ok(plain_len.div_ceil(CHUNK_PLAIN_BYTES as u64))
    }
}

pub fn expected_disk_len(plain_len: u64) -> AppResult<u64> {
    let chunks = expected_chunk_count(plain_len)?;
    let tag_overhead = chunks
        .checked_mul(AEAD_TAG_BYTES as u64)
        .ok_or_else(|| AppError::Validation("Blob tag length overflow".into()))?;
    (GCBLOB_HEADER_LEN as u64)
        .checked_add(plain_len)
        .and_then(|v| v.checked_add(tag_overhead))
        .ok_or_else(|| AppError::Validation("Blob total length overflow".into()))
}

fn encode_gcblob_header(
    suite_id: u8,
    blob_id: &[u8; 16],
    stream_seed: &[u8; 12],
    total_plain_len: u64,
) -> [u8; GCBLOB_HEADER_LEN] {
    let mut hdr = [0u8; GCBLOB_HEADER_LEN];
    hdr[0..8].copy_from_slice(GCBLOB_MAGIC);
    hdr[8] = suite_id;
    hdr[9] = CHUNK_SHIFT;
    hdr[10..12].copy_from_slice(&[0u8; 2]);
    hdr[12..28].copy_from_slice(blob_id);
    hdr[28..40].copy_from_slice(stream_seed);
    hdr[40..48].copy_from_slice(&total_plain_len.to_be_bytes());
    hdr
}

fn build_chunk_aad(
    header: &[u8; GCBLOB_HEADER_LEN],
    logical_vault_id: &[u8; 16],
    space_id: &str,
    protection: u8,
    chunk_index: u64,
    is_final: u8,
) -> Vec<u8> {
    let mut aad = Vec::with_capacity(GCBLOB_HEADER_LEN + 16 + 2 + space_id.len() + 1 + 8 + 1);
    aad.extend_from_slice(header);
    aad.extend_from_slice(logical_vault_id);
    aad.extend_from_slice(&(space_id.len() as u16).to_be_bytes());
    aad.extend_from_slice(space_id.as_bytes());
    aad.push(protection);
    aad.extend_from_slice(&chunk_index.to_be_bytes());
    aad.push(is_final);
    aad
}

fn xchacha_chunk_nonce(seed: &[u8; 12], chunk_index: u64, is_final: u8) -> [u8; 24] {
    let mut n = [0u8; 24];
    n[0..12].copy_from_slice(seed);
    n[15..23].copy_from_slice(&chunk_index.to_be_bytes());
    n[23] = is_final;
    n
}

fn aes_chunk_nonce(seed: &[u8; 12], chunk_index: u64, is_final: u8) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[0..3].copy_from_slice(&seed[0..3]);
    n[3..11].copy_from_slice(&chunk_index.to_be_bytes());
    n[11] = is_final;
    n
}

enum StreamCipherImpl {
    XChaCha(Box<XChaCha20Poly1305>),
    AesGcm(Box<Aes256Gcm>),
}

impl StreamCipherImpl {
    fn new(suite_id: u8, dek: &LockedKey) -> AppResult<Self> {
        match suite_id {
            SUITE_XCHACHA20_POLY1305 => {
                let c = XChaCha20Poly1305::new_from_slice(dek.as_bytes())
                    .map_err(|_| AppError::Crypto("Invalid XChaCha20 DEK".into()))?;
                Ok(Self::XChaCha(Box::new(c)))
            }
            SUITE_AES256_GCM => {
                let c = Aes256Gcm::new_from_slice(dek.as_bytes())
                    .map_err(|_| AppError::Crypto("Invalid AES-256-GCM DEK".into()))?;
                Ok(Self::AesGcm(Box::new(c)))
            }
            _ => Err(AppError::Integrity(format!(
                "Unsupported GCBLOB02 cipher suite: {suite_id}"
            ))),
        }
    }

    fn seal_in_place(
        &self,
        seed: &[u8; 12],
        chunk_index: u64,
        is_final: u8,
        aad: &[u8],
        buf: &mut [u8],
    ) -> AppResult<[u8; AEAD_TAG_BYTES]> {
        match self {
            Self::XChaCha(c) => {
                let n = xchacha_chunk_nonce(seed, chunk_index, is_final);
                let tag = c
                    .encrypt_in_place_detached(XNonce::from_slice(&n), aad, buf)
                    .map_err(|_| AppError::Crypto("GCBLOB02 chunk seal failed".into()))?;
                let mut out = [0u8; 16];
                out.copy_from_slice(&tag);
                Ok(out)
            }
            Self::AesGcm(c) => {
                let n = aes_chunk_nonce(seed, chunk_index, is_final);
                let tag = c
                    .encrypt_in_place_detached(AesNonce::from_slice(&n), aad, buf)
                    .map_err(|_| AppError::Crypto("GCBLOB02 chunk seal failed".into()))?;
                let mut out = [0u8; 16];
                out.copy_from_slice(&tag);
                Ok(out)
            }
        }
    }

    fn open_in_place(
        &self,
        seed: &[u8; 12],
        chunk_index: u64,
        is_final: u8,
        aad: &[u8],
        buf: &mut [u8],
        tag: &[u8; AEAD_TAG_BYTES],
    ) -> AppResult<()> {
        match self {
            Self::XChaCha(c) => {
                let n = xchacha_chunk_nonce(seed, chunk_index, is_final);
                c.decrypt_in_place_detached(
                    XNonce::from_slice(&n),
                    aad,
                    buf,
                    ChaChaTag::from_slice(tag),
                )
                .map_err(|_| {
                    AppError::Integrity(
                        "GCBLOB02 chunk authentication failed — file may be tampered".into(),
                    )
                })
            }
            Self::AesGcm(c) => {
                let n = aes_chunk_nonce(seed, chunk_index, is_final);
                c.decrypt_in_place_detached(
                    AesNonce::from_slice(&n),
                    aad,
                    buf,
                    AesTag::from_slice(tag),
                )
                .map_err(|_| {
                    AppError::Integrity(
                        "GCBLOB02 chunk authentication failed — file may be tampered".into(),
                    )
                })
            }
        }
    }
}

/// Auto-cleaning staged encrypted blob in `vault-v2/staging/`.
/// Automatically deletes the temporary ciphertext file on drop unless `publish()` succeeded.
pub struct StagedEncryptedBlob {
    file: Option<File>,
    staged_path: PathBuf,
    published: bool,
    pub blob_id_hex: String,
    pub dek: LockedKey,
    pub wrapped_dek: String,
    pub key_ver: u32,
    pub suite_id: u8,
    pub content_hmac: [u8; 32],
    pub plain_len: u64,
    pub disk_len: u64,
}

impl StagedEncryptedBlob {
    /// Atomically publish the staged ciphertext to `blobs/<p2>/<blob_id>.gblob` without overwriting.
    pub fn publish(mut self, vault_dir: &Path) -> AppResult<PathBuf> {
        let dest = gblob_path(vault_dir, &self.blob_id_hex)?;
        let f = self
            .file
            .take()
            .ok_or_else(|| AppError::Io("Staging handle already consumed".into()))?;
        #[cfg(target_os = "windows")]
        {
            let ok = win_fs::atomic_publish_no_overwrite(&f, &dest)?;
            drop(f);
            if !ok {
                let _ = fs::remove_file(&self.staged_path);
                return Err(AppError::Conflict(
                    "Blob ID collision on publish — retry operation".into(),
                ));
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            f.sync_all()?;
            drop(f);
            let ok = win_fs::atomic_rename_noreplace_unix(&self.staged_path, &dest)?;
            if !ok {
                let _ = fs::remove_file(&self.staged_path);
                return Err(AppError::Conflict(
                    "Blob ID collision on publish — retry operation".into(),
                ));
            }
        }
        self.published = true;
        Ok(dest)
    }
}

impl Drop for StagedEncryptedBlob {
    fn drop(&mut self) {
        self.file = None;
        if !self.published {
            let _ = fs::remove_file(&self.staged_path);
        }
    }
}

fn read_full_or_eof<R: Read>(reader: &mut R, dst: &mut [u8]) -> AppResult<usize> {
    let mut read_total = 0usize;
    while read_total < dst.len() {
        match reader.read(&mut dst[read_total..]) {
            Ok(0) => break,
            Ok(n) => read_total += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(read_total)
}

/// Stream-encrypt `src` (`expected_plain_len` bytes) in a single pass with constant ~1 MiB buffer,
/// computing `HMAC-SHA256(content_hmac_key, plaintext)` simultaneously and checking `epoch_guard` on each chunk.
pub fn stream_encrypt_to_staging<R: Read>(
    vault_dir: &Path,
    domain: &DomainAttachmentKeys,
    suite_id: u8,
    key_ver: u32,
    mut src: R,
    expected_plain_len: u64,
    epoch_guard: Option<(&AtomicU64, u64)>,
) -> AppResult<StagedEncryptedBlob> {
    let total_chunks = expected_chunk_count(expected_plain_len)?;
    let expected_total_disk = expected_disk_len(expected_plain_len)?;

    // Ensure disk has room for ciphertext + 512 MiB DB/WAL safety margin
    let staging_dir = vault_dir.join(STAGING_DIR_NAME);
    win_fs::check_volume_free_space(&staging_dir, expected_total_disk, 512 * 1024 * 1024)?;

    let (blob_id_bytes, blob_id_hex) = generate_hex_id_128();
    let dek = LockedKey::random();
    let wrapped_dek = domain.wrap_dek(&blob_id_hex, key_ver, &dek)?;
    let cipher = StreamCipherImpl::new(suite_id, &dek)?;

    let mut stream_seed = [0u8; 12];
    OsRng.fill_bytes(&mut stream_seed);
    let header = encode_gcblob_header(suite_id, &blob_id_bytes, &stream_seed, expected_plain_len);

    let (mut stg_file, stg_path) = win_fs::create_exclusive_staging_file(&staging_dir, ".gblob")?;
    let mut staged = StagedEncryptedBlob {
        file: None,
        staged_path: stg_path,
        published: false,
        blob_id_hex,
        dek,
        wrapped_dek,
        key_ver,
        suite_id,
        content_hmac: [0u8; 32],
        plain_len: expected_plain_len,
        disk_len: expected_total_disk,
    };

    stg_file.write_all(&header)?;
    let mut written_disk: u64 = GCBLOB_HEADER_LEN as u64;
    let mut read_plain: u64 = 0;
    let mut hmac_state = HmacSha256Streamer::new(domain.content_hmac_key.as_bytes());
    let mut chunk_buf = Zeroizing::new(vec![0u8; CHUNK_PLAIN_BYTES]);

    for chunk_idx in 0..total_chunks {
        if let Some((atom, expected_epoch)) = epoch_guard
            && atom.load(Ordering::SeqCst) != expected_epoch
        {
            return Err(AppError::VaultLocked);
        }

        let is_last = chunk_idx + 1 == total_chunks;
        let expected_this_chunk = if expected_plain_len == 0 {
            0usize
        } else if !is_last {
            CHUNK_PLAIN_BYTES
        } else {
            let rem = expected_plain_len - read_plain;
            usize::try_from(rem).map_err(|_| AppError::Integrity("Chunk length overflow".into()))?
        };

        let n = read_full_or_eof(&mut src, &mut chunk_buf[..expected_this_chunk])?;
        if n != expected_this_chunk {
            return Err(AppError::Io(
                "取り込み中に元ファイルのサイズが変化しました（同時書き込み検出）。".into(),
            ));
        }

        if is_last {
            // Confirm source reached exact EOF (did not grow mid-read)
            let mut probe = [0u8; 1];
            if read_full_or_eof(&mut src, &mut probe)? != 0 {
                return Err(AppError::Io(
                    "取り込み中に元ファイルへデータが追記されたため中止しました。".into(),
                ));
            }
        }

        hmac_state.update(&chunk_buf[..n]);
        read_plain = read_plain.saturating_add(n as u64);

        let is_final = u8::from(is_last);
        let aad = build_chunk_aad(
            &header,
            &domain.logical_vault_id,
            &domain.space_id,
            domain.protection,
            chunk_idx,
            is_final,
        );
        let tag = cipher.seal_in_place(
            &stream_seed,
            chunk_idx,
            is_final,
            &aad,
            &mut chunk_buf[..n],
        )?;

        if n > 0 {
            stg_file.write_all(&chunk_buf[..n])?;
        }
        stg_file.write_all(&tag)?;
        written_disk = written_disk.saturating_add((n + AEAD_TAG_BYTES) as u64);
    }

    if read_plain != expected_plain_len || written_disk != expected_total_disk {
        return Err(AppError::Integrity(
            "Encrypted stream byte count mismatch".into(),
        ));
    }

    staged.content_hmac = hmac_state.finalize();
    staged.file = Some(stg_file);
    Ok(staged)
}

/// Fast `O(1)` verification of an existing deduplicated `ready` `.gblob` on disk:
/// checks handle safety (no reparse point), exact `disk_len`, magic, `blob_id`, and `total_plain_len`.
pub fn quick_verify_existing_gblob(
    vault_dir: &Path,
    blob_id_hex: &str,
    expected_plain_len: u64,
    expected_suite: u8,
) -> AppResult<()> {
    let expected_id = parse_hex_id_128(blob_id_hex)?;
    let exp_disk = expected_disk_len(expected_plain_len)?;
    let blobs_root = vault_dir.join(BLOBS_DIR_NAME);
    let path = gblob_path(vault_dir, blob_id_hex)?;
    let mut file = win_fs::open_internal_file_verified(&blobs_root, &path)?;
    let actual_disk = file.metadata()?.len();
    if actual_disk != exp_disk {
        return Err(AppError::Integrity(
            "Existing blob file length mismatch".into(),
        ));
    }
    let mut hdr = [0u8; GCBLOB_HEADER_LEN];
    file.read_exact(&mut hdr)?;
    if &hdr[0..8] != GCBLOB_MAGIC
        || hdr[8] != expected_suite
        || hdr[9] != CHUNK_SHIFT
        || hdr[10..12] != [0u8; 2]
        || hdr[12..28] != expected_id
        || u64::from_be_bytes(hdr[40..48].try_into().unwrap()) != expected_plain_len
    {
        return Err(AppError::Integrity("Existing blob header mismatch".into()));
    }
    Ok(())
}

/// Stream-decrypt and authenticate an entire `GCBLOB02` file into `dst`, verifying:
/// 1. Exact pre-read file size == `expected_disk_len(expected_plain_len)`
/// 2. Header `blob_id`, `suite_id`, `total_plain_len`
/// 3. Per-chunk AEAD tag bound to `(logical_vault_id, space_id, protection, chunk_index, is_final)`
/// 4. Physical EOF right after `TAG_FINAL`
/// 5. Full-stream `HMAC-SHA256` == `expected_hmac`
#[allow(clippy::too_many_arguments)]
pub fn stream_decrypt_verified_blob<W: Write>(
    vault_dir: &Path,
    domain: &DomainAttachmentKeys,
    blob_id_hex: &str,
    dek: &LockedKey,
    expected_plain_len: u64,
    expected_hmac: &[u8; 32],
    epoch_guard: Option<(&AtomicU64, u64)>,
    mut dst: W,
) -> AppResult<()> {
    let expected_id = parse_hex_id_128(blob_id_hex)?;
    let total_chunks = expected_chunk_count(expected_plain_len)?;
    let exp_disk = expected_disk_len(expected_plain_len)?;

    let blobs_root = vault_dir.join(BLOBS_DIR_NAME);
    let path = gblob_path(vault_dir, blob_id_hex)?;
    let mut file = win_fs::open_internal_file_verified(&blobs_root, &path)?;
    if file.metadata()?.len() != exp_disk {
        return Err(AppError::Integrity(
            "Encrypted blob file length does not match expected size".into(),
        ));
    }

    let mut header = [0u8; GCBLOB_HEADER_LEN];
    file.read_exact(&mut header)?;
    if &header[0..8] != GCBLOB_MAGIC
        || header[9] != CHUNK_SHIFT
        || header[10..12] != [0u8; 2]
        || header[12..28] != expected_id
        || u64::from_be_bytes(header[40..48].try_into().unwrap()) != expected_plain_len
    {
        return Err(AppError::Integrity(
            "Invalid or mismatched GCBLOB02 header".into(),
        ));
    }
    let suite_id = header[8];
    let mut stream_seed = [0u8; 12];
    stream_seed.copy_from_slice(&header[28..40]);

    let cipher = StreamCipherImpl::new(suite_id, dek)?;
    let mut hmac_state = HmacSha256Streamer::new(domain.content_hmac_key.as_bytes());
    let mut buf = Zeroizing::new(vec![0u8; CHUNK_PLAIN_BYTES]);
    let mut tag = [0u8; AEAD_TAG_BYTES];
    let mut decoded_plain: u64 = 0;

    for chunk_idx in 0..total_chunks {
        if let Some((atom, expected_epoch)) = epoch_guard
            && atom.load(Ordering::SeqCst) != expected_epoch
        {
            return Err(AppError::VaultLocked);
        }

        let is_last = chunk_idx + 1 == total_chunks;
        let pt_len = if expected_plain_len == 0 {
            0usize
        } else if !is_last {
            CHUNK_PLAIN_BYTES
        } else {
            (expected_plain_len - decoded_plain) as usize
        };

        if pt_len > 0 {
            file.read_exact(&mut buf[..pt_len])?;
        }
        file.read_exact(&mut tag)?;

        let is_final = u8::from(is_last);
        let aad = build_chunk_aad(
            &header,
            &domain.logical_vault_id,
            &domain.space_id,
            domain.protection,
            chunk_idx,
            is_final,
        );
        // Never emit a single byte of plaintext before authenticating the chunk!
        cipher.open_in_place(&stream_seed, chunk_idx, is_final, &aad, &mut buf[..pt_len], &tag)?;

        hmac_state.update(&buf[..pt_len]);
        if pt_len > 0 {
            dst.write_all(&buf[..pt_len])?;
        }
        decoded_plain = decoded_plain.saturating_add(pt_len as u64);
    }

    let mut trailing = [0u8; 1];
    if file.read(&mut trailing)? != 0 {
        return Err(AppError::Integrity(
            "Unexpected trailing bytes after GCBLOB02 final chunk".into(),
        ));
    }
    if decoded_plain != expected_plain_len {
        return Err(AppError::Integrity("Decoded byte count mismatch".into()));
    }
    let actual_hmac = hmac_state.finalize();
    if actual_hmac != *expected_hmac {
        return Err(AppError::Integrity(
            "Blob content HMAC mismatch — integrity verification failed".into(),
        ));
    }
    Ok(())
}

/// Authenticate a downloaded `GCBLOB02` byte stream chunk-by-chunk (verifying exact `disk_len`,
/// header, every chunk's Poly1305/GCM tag + domain AAD, and computing `HMAC-SHA256(content_hmac_key, plaintext)`),
/// then atomically publish it into `blobs/<p2>/<blob_id>.gblob`.
pub fn verify_and_publish_remote_gblob_bytes(
    vault_dir: &Path,
    domain: &DomainAttachmentKeys,
    blob_id_hex: &str,
    dek: &LockedKey,
    expected_plain_len: u64,
    expected_hmac: Option<&[u8; 32]>,
    raw_gblob: &[u8],
) -> AppResult<[u8; 32]> {
    let expected_id = parse_hex_id_128(blob_id_hex)?;
    let total_chunks = expected_chunk_count(expected_plain_len)?;
    let exp_disk = expected_disk_len(expected_plain_len)?;
    if raw_gblob.len() as u64 != exp_disk {
        return Err(AppError::Integrity(
            "Remote GCBLOB02 byte length does not match expected disk_len".into(),
        ));
    }

    let mut cursor = std::io::Cursor::new(raw_gblob);
    let mut header = [0u8; GCBLOB_HEADER_LEN];
    cursor.read_exact(&mut header)?;
    if &header[0..8] != GCBLOB_MAGIC
        || header[9] != CHUNK_SHIFT
        || header[10..12] != [0u8; 2]
        || header[12..28] != expected_id
        || u64::from_be_bytes(header[40..48].try_into().unwrap()) != expected_plain_len
    {
        return Err(AppError::Integrity(
            "Invalid or mismatched remote GCBLOB02 header".into(),
        ));
    }
    let suite_id = header[8];
    let mut stream_seed = [0u8; 12];
    stream_seed.copy_from_slice(&header[28..40]);

    let cipher = StreamCipherImpl::new(suite_id, dek)?;
    let mut hmac_state = HmacSha256Streamer::new(domain.content_hmac_key.as_bytes());
    let mut buf = Zeroizing::new(vec![0u8; CHUNK_PLAIN_BYTES]);
    let mut tag = [0u8; AEAD_TAG_BYTES];
    let mut decoded_plain: u64 = 0;

    for chunk_idx in 0..total_chunks {
        let is_last = chunk_idx + 1 == total_chunks;
        let pt_len = if expected_plain_len == 0 {
            0usize
        } else if !is_last {
            CHUNK_PLAIN_BYTES
        } else {
            (expected_plain_len - decoded_plain) as usize
        };
        if pt_len > 0 {
            cursor.read_exact(&mut buf[..pt_len])?;
        }
        cursor.read_exact(&mut tag)?;

        let is_final = u8::from(is_last);
        let aad = build_chunk_aad(
            &header,
            &domain.logical_vault_id,
            &domain.space_id,
            domain.protection,
            chunk_idx,
            is_final,
        );
        cipher.open_in_place(&stream_seed, chunk_idx, is_final, &aad, &mut buf[..pt_len], &tag)?;
        hmac_state.update(&buf[..pt_len]);
        decoded_plain = decoded_plain.saturating_add(pt_len as u64);
    }

    if cursor.position() != exp_disk || decoded_plain != expected_plain_len {
        return Err(AppError::Integrity("Remote GCBLOB02 trailing data or length mismatch".into()));
    }
    let actual_hmac = hmac_state.finalize();
    if let Some(exp) = expected_hmac
        && &actual_hmac != exp
    {
        return Err(AppError::Integrity(
            "Remote GCBLOB02 content HMAC mismatch".into(),
        ));
    }

    let _ = ensure_store_initialized(vault_dir)?;
    let dest = gblob_path(vault_dir, blob_id_hex)?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
        win_fs::verify_directory_no_reparse(parent)?;
    }
    if !dest.is_file() {
        vault_crypto::atomic_write_file(&dest, raw_gblob)?;
    }
    Ok(actual_hmac)
}

/// Read & full-stream authenticate a bounded blob into memory (e.g. ≤ 32 MiB image or ≤ 512 KiB text).
#[allow(clippy::too_many_arguments)]
pub fn read_verified_blob_bounded(
    vault_dir: &Path,
    domain: &DomainAttachmentKeys,
    blob_id_hex: &str,
    dek: &LockedKey,
    expected_plain_len: u64,
    expected_hmac: &[u8; 32],
    max_allowed_bytes: usize,
    epoch_guard: Option<(&AtomicU64, u64)>,
) -> AppResult<Zeroizing<Vec<u8>>> {
    if expected_plain_len > max_allowed_bytes as u64 {
        return Err(AppError::Validation(format!(
            "File exceeds bounded in-memory limit ({max_allowed_bytes} bytes)"
        )));
    }
    let mut out = Zeroizing::new(Vec::with_capacity(expected_plain_len as usize));
    stream_decrypt_verified_blob(
        vault_dir,
        domain,
        blob_id_hex,
        dek,
        expected_plain_len,
        expected_hmac,
        epoch_guard,
        &mut *out,
    )?;
    Ok(out)
}

/// `O(1)` Random-access single-chunk authenticated read (enables future range/seek video & large-file viewing
/// without redesigning the `GCBLOB02` format!).
pub fn read_verified_blob_chunk(
    vault_dir: &Path,
    domain: &DomainAttachmentKeys,
    blob_id_hex: &str,
    dek: &LockedKey,
    expected_plain_len: u64,
    chunk_index: u64,
) -> AppResult<Zeroizing<Vec<u8>>> {
    let expected_id = parse_hex_id_128(blob_id_hex)?;
    let total_chunks = expected_chunk_count(expected_plain_len)?;
    if chunk_index >= total_chunks {
        return Err(AppError::Validation("Chunk index out of bounds".into()));
    }
    let exp_disk = expected_disk_len(expected_plain_len)?;
    let blobs_root = vault_dir.join(BLOBS_DIR_NAME);
    let path = gblob_path(vault_dir, blob_id_hex)?;
    let mut file = win_fs::open_internal_file_verified(&blobs_root, &path)?;
    if file.metadata()?.len() != exp_disk {
        return Err(AppError::Integrity("Blob file size mismatch".into()));
    }

    let mut header = [0u8; GCBLOB_HEADER_LEN];
    file.read_exact(&mut header)?;
    if &header[0..8] != GCBLOB_MAGIC
        || header[9] != CHUNK_SHIFT
        || header[10..12] != [0u8; 2]
        || header[12..28] != expected_id
        || u64::from_be_bytes(header[40..48].try_into().unwrap()) != expected_plain_len
    {
        return Err(AppError::Integrity("Invalid GCBLOB02 header".into()));
    }
    let suite_id = header[8];
    let mut stream_seed = [0u8; 12];
    stream_seed.copy_from_slice(&header[28..40]);
    let cipher = StreamCipherImpl::new(suite_id, dek)?;

    let frame_stride = (CHUNK_PLAIN_BYTES + AEAD_TAG_BYTES) as u64;
    let seek_pos = (GCBLOB_HEADER_LEN as u64) + chunk_index * frame_stride;
    file.seek(SeekFrom::Start(seek_pos))?;

    let is_last = chunk_index + 1 == total_chunks;
    let pt_len = if expected_plain_len == 0 {
        0usize
    } else if !is_last {
        CHUNK_PLAIN_BYTES
    } else {
        (expected_plain_len - chunk_index * (CHUNK_PLAIN_BYTES as u64)) as usize
    };

    let mut out = Zeroizing::new(vec![0u8; pt_len]);
    if pt_len > 0 {
        file.read_exact(&mut out)?;
    }
    let mut tag = [0u8; AEAD_TAG_BYTES];
    file.read_exact(&mut tag)?;

    let is_final = u8::from(is_last);
    let aad = build_chunk_aad(
        &header,
        &domain.logical_vault_id,
        &domain.space_id,
        domain.protection,
        chunk_index,
        is_final,
    );
    cipher.open_in_place(&stream_seed, chunk_index, is_final, &aad, &mut out, &tag)?;
    Ok(out)
}

pub fn remove_gblob_file(vault_dir: &Path, blob_id_hex: &str) -> AppResult<()> {
    let p = gblob_path(vault_dir, blob_id_hex)?;
    match fs::remove_file(&p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

// ---------- Encrypted Persistent Thumbnail Cache (`thumbs/`, 128 MiB LRU) ----------

fn derive_thumb_cache_id_and_key(
    dek: &LockedKey,
    blob_id_hex: &str,
    size_class: &str,
    policy_ver: u32,
) -> (String, LockedKey) {
    let mut msg = Vec::with_capacity(64);
    msg.extend_from_slice(b"gapacities:thumb-id:v2:");
    msg.extend_from_slice(blob_id_hex.as_bytes());
    msg.push(b':');
    msg.extend_from_slice(size_class.as_bytes());
    msg.push(b':');
    msg.extend_from_slice(&policy_ver.to_be_bytes());
    let mac = hmac_sha256(dek.as_bytes(), &msg);
    let cache_id = security::bytes_to_hex(&mac[..16]);

    let key_raw = hkdf_sha256_32(
        b"gapacities:thumb-salt:v2",
        dek.as_bytes(),
        cache_id.as_bytes(),
    );
    (cache_id, LockedKey::new(*key_raw))
}

fn thumb_aad(blob_id_hex: &str, size_class: &str, policy_ver: u32) -> Vec<u8> {
    let mut aad = Vec::with_capacity(64);
    aad.extend_from_slice(b"gapacities:thumb-aad:v2:");
    aad.extend_from_slice(blob_id_hex.as_bytes());
    aad.push(b':');
    aad.extend_from_slice(size_class.as_bytes());
    aad.push(b':');
    aad.extend_from_slice(&policy_ver.to_be_bytes());
    aad
}

fn thumb_path(vault_dir: &Path, cache_id: &str) -> PathBuf {
    vault_dir
        .join(THUMBS_DIR_NAME)
        .join(&cache_id[0..2])
        .join(format!("{cache_id}.gthumb"))
}

pub fn read_encrypted_thumb_cache(
    vault_dir: &Path,
    dek: &LockedKey,
    blob_id_hex: &str,
    size_class: &str,
    policy_ver: u32,
) -> Option<Vec<u8>> {
    let (cache_id, key) = derive_thumb_cache_id_and_key(dek, blob_id_hex, size_class, policy_ver);
    let thumbs_root = vault_dir.join(THUMBS_DIR_NAME);
    let path = thumb_path(vault_dir, &cache_id);
    let mut file = win_fs::open_internal_file_verified(&thumbs_root, &path).ok()?;
    let len = file.metadata().ok()?.len();
    if len < (THUMB_HEADER_LEN + AEAD_TAG_BYTES) as u64 || len > 8 * 1024 * 1024 {
        let _ = fs::remove_file(&path);
        return None;
    }
    let mut raw = vec![0u8; len as usize];
    file.read_exact(&mut raw).ok()?;
    if &raw[0..8] != THUMB_MAGIC {
        let _ = fs::remove_file(&path);
        return None;
    }
    let mut nonce = [0u8; 24];
    nonce.copy_from_slice(&raw[8..32]);
    let tag_start = raw.len() - AEAD_TAG_BYTES;
    let mut tag = [0u8; 16];
    tag.copy_from_slice(&raw[tag_start..]);

    let aad = thumb_aad(blob_id_hex, size_class, policy_ver);
    let cipher = XChaCha20Poly1305::new_from_slice(key.as_bytes()).ok()?;
    if cipher
        .decrypt_in_place_detached(
            XNonce::from_slice(&nonce),
            &aad,
            &mut raw[THUMB_HEADER_LEN..tag_start],
            ChaChaTag::from_slice(&tag),
        )
        .is_err()
    {
        let _ = fs::remove_file(&path);
        return None;
    }
    Some(raw[THUMB_HEADER_LEN..tag_start].to_vec())
}

pub fn write_encrypted_thumb_cache(
    vault_dir: &Path,
    dek: &LockedKey,
    blob_id_hex: &str,
    size_class: &str,
    policy_ver: u32,
    clean_bytes: &[u8],
) -> AppResult<()> {
    let (cache_id, key) = derive_thumb_cache_id_and_key(dek, blob_id_hex, size_class, policy_ver);
    let dest = thumb_path(vault_dir, &cache_id);
    if dest.is_file() {
        return Ok(());
    }

    let cipher = XChaCha20Poly1305::new_from_slice(key.as_bytes())
        .map_err(|_| AppError::Crypto("Invalid thumb AEAD key".into()))?;
    let mut nonce = [0u8; 24];
    OsRng.fill_bytes(&mut nonce);
    let aad = thumb_aad(blob_id_hex, size_class, policy_ver);

    let mut out = Vec::with_capacity(THUMB_HEADER_LEN + clean_bytes.len() + AEAD_TAG_BYTES);
    out.extend_from_slice(THUMB_MAGIC);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(clean_bytes);
    let tag = cipher
        .encrypt_in_place_detached(XNonce::from_slice(&nonce), &aad, &mut out[THUMB_HEADER_LEN..])
        .map_err(|_| AppError::Crypto("Thumb encryption failed".into()))?;
    out.extend_from_slice(&tag);

    let staging_dir = vault_dir.join(STAGING_DIR_NAME);
    let (mut stg_file, stg_path) = win_fs::create_exclusive_staging_file(&staging_dir, ".gthumb")?;
    stg_file.write_all(&out)?;
    let published = win_fs::atomic_publish_no_overwrite(&stg_file, &dest)?;
    drop(stg_file);
    if !published {
        let _ = fs::remove_file(&stg_path);
    } else {
        #[cfg(not(target_os = "windows"))]
        {
            if let Some(p) = dest.parent() {
                fs::create_dir_all(p)?;
            }
            let _ = fs::rename(&stg_path, &dest);
        }
    }
    let _ = enforce_thumb_cache_budget(vault_dir, MAX_THUMB_CACHE_BYTES);
    Ok(())
}

pub fn enforce_thumb_cache_budget(vault_dir: &Path, max_bytes: u64) -> AppResult<()> {
    let root = vault_dir.join(THUMBS_DIR_NAME);
    if !root.is_dir() {
        return Ok(());
    }
    let mut entries_vec: Vec<(std::time::SystemTime, u64, PathBuf)> = Vec::new();
    let mut total: u64 = 0;
    for shard in fs::read_dir(&root)?.flatten() {
        let sp = shard.path();
        if !sp.is_dir() {
            continue;
        }
        if let Ok(files) = fs::read_dir(&sp) {
            for f in files.flatten() {
                if let Ok(m) = f.metadata()
                    && m.is_file()
                {
                    let len = m.len();
                    let mtime = m.modified().unwrap_or(std::time::UNIX_EPOCH);
                    total = total.saturating_add(len);
                    entries_vec.push((mtime, len, f.path()));
                }
            }
        }
    }
    if total <= max_bytes {
        return Ok(());
    }
    entries_vec.sort_by_key(|e| e.0);
    for (_mtime, len, path) in entries_vec {
        if total <= max_bytes {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn make_domain(space: &str, prot: u8) -> DomainAttachmentKeys {
        let root = LockedKey::random();
        let vid = [0x42u8; 16];
        DomainAttachmentKeys::derive(&root, &vid, space, prot)
    }

    #[test]
    fn gcblob02_roundtrip_empty_boundary_multichunk_and_random_seek() {
        let dir = tempfile::tempdir().unwrap();
        let _store_id = ensure_store_initialized(dir.path()).unwrap();
        let domain = make_domain("space_alpha", 0);

        for &suite in &[SUITE_XCHACHA20_POLY1305, SUITE_AES256_GCM] {
            for &size in &[
                0usize,
                1,
                CHUNK_PLAIN_BYTES - 1,
                CHUNK_PLAIN_BYTES,
                CHUNK_PLAIN_BYTES + 1,
                CHUNK_PLAIN_BYTES * 2 + 777,
            ] {
                let payload: Vec<u8> = (0..size).map(|i| ((i * 131 + 17) & 0xff) as u8).collect();
                let staged = stream_encrypt_to_staging(
                    dir.path(),
                    &domain,
                    suite,
                    1,
                    Cursor::new(&payload),
                    payload.len() as u64,
                    None,
                )
                .unwrap();

                let blob_id = staged.blob_id_hex.clone();
                let wrapped = staged.wrapped_dek.clone();
                let hmac = staged.content_hmac;
                let on_disk_path = staged.publish(dir.path()).unwrap();
                assert!(on_disk_path.is_file());

                // Quick verify succeeds in O(1)
                quick_verify_existing_gblob(dir.path(), &blob_id, size as u64, suite).unwrap();

                // Unwrap DEK & full decrypt
                let dek = domain.unwrap_dek(&blob_id, 1, &wrapped).unwrap();
                let mut recovered = Vec::new();
                stream_decrypt_verified_blob(
                    dir.path(),
                    &domain,
                    &blob_id,
                    &dek,
                    size as u64,
                    &hmac,
                    None,
                    &mut recovered,
                )
                .unwrap();
                assert_eq!(recovered, payload);

                // O(1) Random seek chunk verification on multi-chunk file
                if size > CHUNK_PLAIN_BYTES * 2 {
                    let chunk1 = read_verified_blob_chunk(
                        dir.path(),
                        &domain,
                        &blob_id,
                        &dek,
                        size as u64,
                        1,
                    )
                    .unwrap();
                    assert_eq!(&chunk1[..], &payload[CHUNK_PLAIN_BYTES..CHUNK_PLAIN_BYTES * 2]);

                    let chunk2 = read_verified_blob_chunk(
                        dir.path(),
                        &domain,
                        &blob_id,
                        &dek,
                        size as u64,
                        2,
                    )
                    .unwrap();
                    assert_eq!(&chunk2[..], &payload[CHUNK_PLAIN_BYTES * 2..]);
                }

                // Cross-space or cross-protection domain MUST fail both DEK unwrap and stream auth!
                let other_space = DomainAttachmentKeys {
                    dek_wrap_key: domain.dek_wrap_key.clone(),
                    content_hmac_key: domain.content_hmac_key.clone(),
                    meta_aead_key: domain.meta_aead_key.clone(),
                    logical_vault_id: domain.logical_vault_id,
                    space_id: "space_beta".into(),
                    protection: 0,
                };
                assert!(other_space.unwrap_dek(&blob_id, 1, &wrapped).is_err());
                assert!(
                    stream_decrypt_verified_blob(
                        dir.path(),
                        &other_space,
                        &blob_id,
                        &dek,
                        size as u64,
                        &hmac,
                        None,
                        Vec::new(),
                    )
                    .is_err()
                );
            }
        }
    }

    #[test]
    fn gcblob02_rejects_truncation_append_and_chunk_swap() {
        let dir = tempfile::tempdir().unwrap();
        ensure_store_initialized(dir.path()).unwrap();
        let domain = make_domain("space_sec", 1);
        let payload = vec![0xABu8; CHUNK_PLAIN_BYTES * 2 + 500];

        let staged = stream_encrypt_to_staging(
            dir.path(),
            &domain,
            DEFAULT_BLOB_SUITE,
            1,
            Cursor::new(&payload),
            payload.len() as u64,
            None,
        )
        .unwrap();
        let blob_id = staged.blob_id_hex.clone();
        let dek = staged.dek.clone();
        let hmac = staged.content_hmac;
        let path = staged.publish(dir.path()).unwrap();
        let orig = fs::read(&path).unwrap();

        // 1. Swapping chunk 0 and chunk 1 (both 1 MiB + 16B) preserves file size, MUST fail chunk index AAD/Nonce!
        let stride = CHUNK_PLAIN_BYTES + AEAD_TAG_BYTES;
        let mut swapped = orig.clone();
        swapped[GCBLOB_HEADER_LEN..GCBLOB_HEADER_LEN + stride]
            .copy_from_slice(&orig[GCBLOB_HEADER_LEN + stride..GCBLOB_HEADER_LEN + stride * 2]);
        swapped[GCBLOB_HEADER_LEN + stride..GCBLOB_HEADER_LEN + stride * 2]
            .copy_from_slice(&orig[GCBLOB_HEADER_LEN..GCBLOB_HEADER_LEN + stride]);
        fs::write(&path, &swapped).unwrap();
        assert!(
            stream_decrypt_verified_blob(
                dir.path(),
                &domain,
                &blob_id,
                &dek,
                payload.len() as u64,
                &hmac,
                None,
                Vec::new(),
            )
            .is_err()
        );

        // 2. Appending 1 trailing byte MUST fail pre-read size check!
        let mut appended = orig.clone();
        appended.push(0x00);
        fs::write(&path, &appended).unwrap();
        assert!(
            stream_decrypt_verified_blob(
                dir.path(),
                &domain,
                &blob_id,
                &dek,
                payload.len() as u64,
                &hmac,
                None,
                Vec::new(),
            )
            .is_err()
        );
    }

    #[test]
    fn encrypted_thumb_cache_roundtrip_and_conf_meta() {
        let dir = tempfile::tempdir().unwrap();
        ensure_store_initialized(dir.path()).unwrap();
        let domain = make_domain("sp1", 1);
        let enc_name = domain
            .encrypt_meta_str("asset_1", "display_name", "極秘設計書.pdf")
            .unwrap();
        assert!(!enc_name.contains("極秘"));
        assert!(domain.decrypt_meta_str("asset_2", "display_name", &enc_name).is_err());
        assert_eq!(
            domain.decrypt_meta_str("asset_1", "display_name", &enc_name).unwrap(),
            "極秘設計書.pdf"
        );

        let dek = LockedKey::random();
        let (_, bid) = generate_hex_id_128();
        write_encrypted_thumb_cache(dir.path(), &dek, &bid, "thumb384", 1, b"clean_png_bytes")
            .unwrap();
        let hit = read_encrypted_thumb_cache(dir.path(), &dek, &bid, "thumb384", 1).unwrap();
        assert_eq!(hit, b"clean_png_bytes");
        let wrong_dek = LockedKey::random();
        assert!(read_encrypted_thumb_cache(dir.path(), &wrong_dek, &bid, "thumb384", 1).is_none());
    }
}
