use std::fs;
use std::path::{Path, PathBuf};

use aes_gcm::{
    aead::{AeadInPlace, KeyInit},
    Aes256Gcm, Nonce, Tag,
};
use rand::{rngs::OsRng, RngCore};

use crate::error::{AppError, AppResult};
use crate::security;
use crate::vault_crypto::{self, LockedKey};

pub const BLOBS_DIR_NAME: &str = "blobs";
const BLOB_MAGIC: &[u8; 4] = b"GBLB";
const BLOB_VERSION: u8 = 1;
const BLOB_HEADER_LEN: usize = 4 + 1 + 12; // magic + version + nonce
const BLOB_TAG_LEN: usize = 16;

/// Derive the dedicated 256-bit AES-GCM key for the external CAS media blob store from VMK via HKDF-SHA256.
pub fn derive_media_key(vmk: &LockedKey) -> LockedKey {
    let derived = vault_crypto::hkdf_sha256_32(
        b"gapacities:media-salt:v1",
        vmk.as_bytes(),
        b"gapacities:media-key:v1",
    );
    LockedKey::new(*derived)
}

/// Strictly validate a 64-character lowercase SHA-256 hex digest (blocks all path traversal).
pub fn validate_sha256_hex(sha256: &str) -> AppResult<()> {
    if sha256.len() != 64
        || !sha256
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(AppError::Validation("Invalid SHA-256 blob identifier".into()));
    }
    Ok(())
}

pub fn blob_path(vault_dir: &Path, sha256: &str) -> AppResult<PathBuf> {
    validate_sha256_hex(sha256)?;
    let prefix = &sha256[0..2];
    Ok(vault_dir
        .join(BLOBS_DIR_NAME)
        .join(prefix)
        .join(format!("{sha256}.gblob")))
}

fn blob_aad(sha256: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(19 + sha256.len());
    aad.extend_from_slice(b"gapacities:blob:v1:");
    aad.extend_from_slice(sha256.as_bytes());
    aad
}

/// Encrypt `plaintext` with AES-256-GCM (1x in-place buffer) and store atomically in `vault/blobs/<p>/<sha>.gblob`.
/// Idempotent: if an identical blob already exists on disk, skips rewriting.
pub fn write_encrypted_blob(
    vault_dir: &Path,
    media_key: &LockedKey,
    sha256: &str,
    plaintext: &[u8],
) -> AppResult<()> {
    let dest = blob_path(vault_dir, sha256)?;
    if dest.is_file() {
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut nonce);
    let cipher = Aes256Gcm::new_from_slice(media_key.as_bytes())
        .map_err(|_| AppError::Crypto("Invalid media cipher key".into()))?;
    let aad = blob_aad(sha256);

    let mut buf = Vec::with_capacity(BLOB_HEADER_LEN + plaintext.len() + BLOB_TAG_LEN);
    buf.extend_from_slice(BLOB_MAGIC);
    buf.push(BLOB_VERSION);
    buf.extend_from_slice(&nonce);
    buf.extend_from_slice(plaintext);

    let tag = cipher
        .encrypt_in_place_detached(Nonce::from_slice(&nonce), &aad, &mut buf[BLOB_HEADER_LEN..])
        .map_err(|_| AppError::Crypto("Media blob encryption failed".into()))?;
    buf.extend_from_slice(&tag);

    vault_crypto::atomic_write_file(&dest, &buf)
}

/// Read and authenticate an encrypted CAS blob from `vault/blobs/<p>/<sha>.gblob`.
pub fn read_decrypted_blob(
    vault_dir: &Path,
    media_key: &LockedKey,
    sha256: &str,
) -> AppResult<Vec<u8>> {
    let src = blob_path(vault_dir, sha256)?;
    if !src.is_file() {
        return Err(AppError::NotFound(format!("media blob {sha256}")));
    }
    let mut raw = fs::read(&src)?;
    if raw.len() < BLOB_HEADER_LEN + BLOB_TAG_LEN {
        return Err(AppError::Integrity("Media blob is truncated".into()));
    }
    if &raw[0..4] != BLOB_MAGIC || raw[4] != BLOB_VERSION {
        return Err(AppError::Integrity("Unsupported media blob header".into()));
    }
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&raw[5..17]);
    let tag_start = raw.len() - BLOB_TAG_LEN;
    let mut tag = [0u8; 16];
    tag.copy_from_slice(&raw[tag_start..]);

    let cipher = Aes256Gcm::new_from_slice(media_key.as_bytes())
        .map_err(|_| AppError::Crypto("Invalid media cipher key".into()))?;
    let aad = blob_aad(sha256);
    cipher
        .decrypt_in_place_detached(
            Nonce::from_slice(&nonce),
            &aad,
            &mut raw[BLOB_HEADER_LEN..tag_start],
            Tag::from_slice(&tag),
        )
        .map_err(|_| {
            AppError::Integrity("Media blob authentication failed — file may be tampered".into())
        })?;

    let plain_len = tag_start - BLOB_HEADER_LEN;
    raw.copy_within(BLOB_HEADER_LEN..tag_start, 0);
    raw.truncate(plain_len);

    if security::sha256_hex(&raw) != sha256 {
        return Err(AppError::Integrity("Media blob SHA-256 digest mismatch".into()));
    }
    Ok(raw)
}

/// Remove a CAS blob file from disk (best-effort if already absent).
pub fn delete_blob(vault_dir: &Path, sha256: &str) -> AppResult<()> {
    let p = blob_path(vault_dir, sha256)?;
    match fs::remove_file(&p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Sum total encrypted `.gblob` disk usage in `vault/blobs/`.
pub fn total_blobs_disk_bytes(vault_dir: &Path) -> u64 {
    let root = vault_dir.join(BLOBS_DIR_NAME);
    let Ok(entries) = fs::read_dir(&root) else {
        return 0;
    };
    let mut total = 0u64;
    for shard in entries.flatten() {
        let path = shard.path();
        if !path.is_dir() {
            continue;
        }
        if let Ok(files) = fs::read_dir(&path) {
            for f in files.flatten() {
                if let Ok(meta) = f.metadata()
                    && meta.is_file()
                {
                    total = total.saturating_add(meta.len());
                }
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypted_blob_roundtrip_and_tamper_detection() {
        let dir = tempfile::tempdir().unwrap();
        let vmk = LockedKey::random();
        let media_key = derive_media_key(&vmk);
        let payload = b"\x89PNG\r\n\x1a\nhello_cas_encrypted_media_payload_2026";
        let sha = security::sha256_hex(payload);

        write_encrypted_blob(dir.path(), &media_key, &sha, payload).unwrap();
        let on_disk = fs::read(blob_path(dir.path(), &sha).unwrap()).unwrap();
        assert!(!on_disk.windows(payload.len()).any(|w| w == payload));

        let dec = read_decrypted_blob(dir.path(), &media_key, &sha).unwrap();
        assert_eq!(dec, payload);

        // Wrong key must fail authentication
        let wrong_key = derive_media_key(&LockedKey::random());
        assert!(read_decrypted_blob(dir.path(), &wrong_key, &sha).is_err());

        // Tampered byte on disk must fail authentication
        let mut tampered = on_disk;
        let mid = tampered.len() / 2;
        tampered[mid] ^= 0xFF;
        fs::write(blob_path(dir.path(), &sha).unwrap(), tampered).unwrap();
        assert!(read_decrypted_blob(dir.path(), &media_key, &sha).is_err());

        // Path traversal rejected
        assert!(blob_path(dir.path(), "../etc/passwd").is_err());
    }
}
