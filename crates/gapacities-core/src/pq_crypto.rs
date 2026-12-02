//! Post-Quantum Hybrid Cryptography (`X-Wing` = `ML-KEM-768` + `X25519`),
//! Hardware-Compatible `ECDSA P-256` Signatures & Merkle Op-Commitments,
//! PADME Metadata-Hiding Padding, and Verifiable 2-of-3 Shamir Threshold Recovery Kit.
//!
//! 100% Pure Safe Rust (`#![forbid(unsafe_code)]`).

#![forbid(unsafe_code)]

use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64URL, Engine as _};
use chacha20poly1305::{
    aead::{AeadInPlace, KeyInit},
    Tag as ChaChaTag, XChaCha20Poly1305, XNonce,
};
use kem::{Decapsulate, Encapsulate};
use ml_kem::{Encoded, EncodedSizeUser, KemCore, MlKem768, B32};
use p256::ecdsa::{
    signature::{Signer, Verifier},
    Signature as P256Signature, SigningKey as P256SigningKey, VerifyingKey as P256VerifyingKey,
};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha3::{
    digest::{ExtendableOutput, Update, XofReader},
    Digest, Sha3_256, Shake256,
};
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519StaticSecret};
use zeroize::{Zeroize, Zeroizing};

use crate::error::{AppError, AppResult};
use crate::vault_crypto::LockedKey;

/// `ML-KEM-768` encapsulation key (1184 B) + `X25519` public key (32 B).
pub const XWING_PUBLIC_KEY_LEN: usize = 1184 + 32;
/// `ML-KEM-768` ciphertext (1088 B) + `X25519` ephemeral public key (32 B).
pub const XWING_CIPHERTEXT_LEN: usize = 1088 + 32;
/// `X-Wing` combiner domain label (`\./` + `/^\` = `0x5c2e2f2f5e5c`) per `draft-connolly-cfrg-xwing-kem`.
const XWING_LABEL_SPEC: &[u8; 6] = &[0x5c, 0x2e, 0x2f, 0x2f, 0x5e, 0x5c];

/// Minimum PADME padded plaintext frame length (4 KiB) to hide short notes/PINs from cloud observers.
pub const MIN_PADME_FRAME_BYTES: usize = 4096;
const PADME_MAGIC: &[u8; 4] = b"GPD3";

type MlKem768Dk = <MlKem768 as KemCore>::DecapsulationKey;
type MlKem768Ek = <MlKem768 as KemCore>::EncapsulationKey;
type MlKem768Ct = ml_kem::Ciphertext<MlKem768>;

/// Derive a self-certifying 256-bit `sync_vault_id` bound directly to the Vault Root Trust Public Key.
/// Prevents malicious relays/servers from substituting the trust anchor during pairing or recovery.
pub fn derive_self_certifying_vault_id(root_trust_pubkey: &[u8]) -> [u8; 32] {
    blake3::derive_key("gapacities.v3.sync_vault_id", root_trust_pubkey)
}

/// Deterministic `X-Wing` (`ML-KEM-768 + X25519`) keypair backed by a 32-byte `LockedKey` seed.
pub struct XWingKeyPair {
    seed: LockedKey,
    pub public_key: [u8; XWING_PUBLIC_KEY_LEN],
}

impl Clone for XWingKeyPair {
    fn clone(&self) -> Self {
        Self {
            seed: self.seed.clone(),
            public_key: self.public_key,
        }
    }
}

impl XWingKeyPair {
    /// Generate a fresh random `X-Wing` keypair using OS CSPRNG.
    pub fn random() -> Self {
        let seed = LockedKey::random();
        Self::from_seed(seed)
    }

    /// Deterministically expand a 32-byte seed via `SHAKE256` (`d || z || sk_x`) per IETF X-Wing spec.
    pub fn from_seed(seed: LockedKey) -> Self {
        let (_, ek, pk_x) = expand_xwing_seed(seed.as_bytes());
        let ek_bytes = ek.as_bytes();
        let mut public_key = [0u8; XWING_PUBLIC_KEY_LEN];
        public_key[..1184].copy_from_slice(ek_bytes.as_slice());
        public_key[1184..1216].copy_from_slice(pk_x.as_bytes());
        Self { seed, public_key }
    }

    pub fn seed(&self) -> &LockedKey {
        &self.seed
    }

    pub fn public_key_b64(&self) -> String {
        B64URL.encode(self.public_key)
    }

    pub fn decapsulate(&self, ciphertext: &[u8]) -> AppResult<Zeroizing<[u8; 32]>> {
        xwing_decapsulate(&self.seed, ciphertext)
    }
}

fn expand_xwing_seed(seed: &[u8; 32]) -> (MlKem768Dk, MlKem768Ek, X25519PublicKey) {
    let mut expanded = Zeroizing::new([0u8; 96]);
    let mut shake = Shake256::default();
    Update::update(&mut shake, seed);
    let mut reader = shake.finalize_xof();
    reader.read(&mut *expanded);

    let mut d = B32::default();
    let mut z = B32::default();
    let mut sk_x_bytes = Zeroizing::new([0u8; 32]);
    d.copy_from_slice(&expanded[0..32]);
    z.copy_from_slice(&expanded[32..64]);
    sk_x_bytes.copy_from_slice(&expanded[64..96]);

    let (dk, ek) = MlKem768::generate_deterministic(&d, &z);
    d.zeroize();
    z.zeroize();

    let sk_x = X25519StaticSecret::from(*sk_x_bytes);
    let pk_x = X25519PublicKey::from(&sk_x);
    (dk, ek, pk_x)
}

fn xwing_combiner(
    ss_m: &[u8; 32],
    ss_x: &[u8; 32],
    ct_x: &[u8; 32],
    pk_x: &[u8; 32],
) -> Zeroizing<[u8; 32]> {
    let mut hasher = Sha3_256::new();
    Digest::update(&mut hasher, XWING_LABEL_SPEC);
    Digest::update(&mut hasher, ss_m);
    Digest::update(&mut hasher, ss_x);
    Digest::update(&mut hasher, ct_x);
    Digest::update(&mut hasher, pk_x);
    let digest = hasher.finalize();
    let mut out = Zeroizing::new([0u8; 32]);
    out.copy_from_slice(&digest);
    out
}

/// Encapsulate a 256-bit shared secret to a recipient's 1216-byte `X-Wing` public key.
pub fn xwing_encapsulate(
    recipient_pubkey: &[u8],
) -> AppResult<([u8; XWING_CIPHERTEXT_LEN], Zeroizing<[u8; 32]>)> {
    if recipient_pubkey.len() != XWING_PUBLIC_KEY_LEN {
        return Err(AppError::Validation(format!(
            "Invalid X-Wing public key length: {} (expected {XWING_PUBLIC_KEY_LEN})",
            recipient_pubkey.len()
        )));
    }
    let mut ek_enc = Encoded::<MlKem768Ek>::default();
    ek_enc.copy_from_slice(&recipient_pubkey[..1184]);
    let ek = MlKem768Ek::from_bytes(&ek_enc);
    // FIPS 203 Section 7.2 encapsulation key canonical re-encoding check (rejects non-reduced coefficients!)
    if ek.as_bytes().as_slice() != &recipient_pubkey[..1184] {
        return Err(AppError::Crypto(
            "Invalid non-canonical ML-KEM-768 encapsulation key".into(),
        ));
    }

    let mut pk_x_bytes = [0u8; 32];
    pk_x_bytes.copy_from_slice(&recipient_pubkey[1184..1216]);
    let pk_x = X25519PublicKey::from(pk_x_bytes);

    let (ct_m, ss_m_arr) = ek
        .encapsulate(&mut OsRng)
        .map_err(|_| AppError::Crypto("ML-KEM-768 encapsulation failed".into()))?;

    let mut eph_seed = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(&mut *eph_seed);
    let ek_x = X25519StaticSecret::from(*eph_seed);
    let ct_x = X25519PublicKey::from(&ek_x);
    let ss_x = ek_x.diffie_hellman(&pk_x);

    let mut ss_m = Zeroizing::new([0u8; 32]);
    ss_m.copy_from_slice(ss_m_arr.as_slice());

    let shared = xwing_combiner(&ss_m, ss_x.as_bytes(), ct_x.as_bytes(), &pk_x_bytes);

    let mut ct = [0u8; XWING_CIPHERTEXT_LEN];
    ct[..1088].copy_from_slice(ct_m.as_slice());
    ct[1088..1120].copy_from_slice(ct_x.as_bytes());
    Ok((ct, shared))
}

/// Decapsulate a 1120-byte `X-Wing` ciphertext using the 32-byte `LockedKey` seed.
pub fn xwing_decapsulate(seed: &LockedKey, ciphertext: &[u8]) -> AppResult<Zeroizing<[u8; 32]>> {
    if ciphertext.len() != XWING_CIPHERTEXT_LEN {
        return Err(AppError::Integrity(format!(
            "Invalid X-Wing ciphertext length: {} (expected {XWING_CIPHERTEXT_LEN})",
            ciphertext.len()
        )));
    }

    let mut expanded = Zeroizing::new([0u8; 96]);
    let mut shake = Shake256::default();
    Update::update(&mut shake, seed.as_bytes());
    let mut reader = shake.finalize_xof();
    reader.read(&mut *expanded);

    let mut d = B32::default();
    let mut z = B32::default();
    let mut sk_x_bytes = Zeroizing::new([0u8; 32]);
    d.copy_from_slice(&expanded[0..32]);
    z.copy_from_slice(&expanded[32..64]);
    sk_x_bytes.copy_from_slice(&expanded[64..96]);

    let (dk, _ek) = MlKem768::generate_deterministic(&d, &z);
    d.zeroize();
    z.zeroize();

    let mut ct_m = MlKem768Ct::default();
    ct_m.copy_from_slice(&ciphertext[..1088]);
    let ss_m_arr = dk
        .decapsulate(&ct_m)
        .map_err(|_| AppError::Integrity("ML-KEM-768 decapsulation failed".into()))?;

    let mut ct_x_bytes = [0u8; 32];
    ct_x_bytes.copy_from_slice(&ciphertext[1088..1120]);
    let ct_x = X25519PublicKey::from(ct_x_bytes);

    let sk_x = X25519StaticSecret::from(*sk_x_bytes);
    let pk_x = X25519PublicKey::from(&sk_x);
    let ss_x = sk_x.diffie_hellman(&ct_x);

    let mut ss_m = Zeroizing::new([0u8; 32]);
    ss_m.copy_from_slice(ss_m_arr.as_slice());

    Ok(xwing_combiner(
        &ss_m,
        ss_x.as_bytes(),
        &ct_x_bytes,
        pk_x.as_bytes(),
    ))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SealedEpochKeyBundle {
    pub recipient_id: String,
    pub key_epoch: u64,
    pub protection: u8,
    pub kem_ct_b64: String,
    pub nonce_b64: String,
    pub wrapped_kek_b64: String,
}

fn epoch_key_wrap_aad(
    sync_vault_id: &[u8; 32],
    recipient_id: &str,
    key_epoch: u64,
    protection: u8,
    has_psk: bool,
) -> Vec<u8> {
    let mut aad = Vec::with_capacity(64 + recipient_id.len());
    aad.extend_from_slice(b"gapacities.v3.xwing_kek:");
    aad.extend_from_slice(sync_vault_id);
    aad.extend_from_slice(&(recipient_id.len() as u16).to_be_bytes());
    aad.extend_from_slice(recipient_id.as_bytes());
    aad.extend_from_slice(&key_epoch.to_be_bytes());
    aad.push(protection);
    aad.push(u8::from(has_psk));
    aad
}

fn derive_hybrid_wrap_key(
    xwing_ss: &[u8; 32],
    pairing_psk: Option<&[u8; 32]>,
    aad: &[u8],
) -> Zeroizing<[u8; 32]> {
    let mut hasher = blake3::Hasher::new_derive_key("gapacities.v3.xwing_psk_wrap_key");
    hasher.update(xwing_ss);
    if let Some(psk) = pairing_psk {
        hasher.update(&[1u8]);
        hasher.update(psk);
    } else {
        hasher.update(&[0u8]);
    }
    hasher.update(aad);
    Zeroizing::new(*hasher.finalize().as_bytes())
}

/// Seal a 256-bit `epoch_kek` to `recipient_pubkey` using `X-Wing` + optional 256-bit `pairing_psk` + `XChaCha20-Poly1305`.
pub fn seal_epoch_kek_xwing(
    sync_vault_id: &[u8; 32],
    recipient_id: &str,
    recipient_pubkey: &[u8],
    key_epoch: u64,
    protection: u8,
    pairing_psk: Option<&[u8; 32]>,
    epoch_kek: &LockedKey,
) -> AppResult<SealedEpochKeyBundle> {
    let (kem_ct, ss) = xwing_encapsulate(recipient_pubkey)?;
    let aad = epoch_key_wrap_aad(
        sync_vault_id,
        recipient_id,
        key_epoch,
        protection,
        pairing_psk.is_some(),
    );
    let wrap_key = derive_hybrid_wrap_key(&ss, pairing_psk, &aad);

    let cipher = XChaCha20Poly1305::new_from_slice(&*wrap_key)
        .map_err(|_| AppError::Crypto("Invalid X-Wing wrap key".into()))?;
    let mut nonce = [0u8; 24];
    OsRng.fill_bytes(&mut nonce);

    let mut buf = Zeroizing::new([0u8; 32]);
    buf.copy_from_slice(epoch_kek.as_bytes());
    let tag = cipher
        .encrypt_in_place_detached(XNonce::from_slice(&nonce), &aad, &mut *buf)
        .map_err(|_| AppError::Crypto("X-Wing KEK seal failed".into()))?;

    let mut ct_and_tag = Zeroizing::new(Vec::with_capacity(48));
    ct_and_tag.extend_from_slice(&*buf);
    ct_and_tag.extend_from_slice(&tag);

    Ok(SealedEpochKeyBundle {
        recipient_id: recipient_id.to_string(),
        key_epoch,
        protection,
        kem_ct_b64: B64URL.encode(kem_ct),
        nonce_b64: B64URL.encode(nonce),
        wrapped_kek_b64: B64URL.encode(&*ct_and_tag),
    })
}

/// Unseal a `SealedEpochKeyBundle` into a page-locked `LockedKey`.
pub fn open_epoch_kek_xwing(
    sync_vault_id: &[u8; 32],
    recipient_seed: &LockedKey,
    pairing_psk: Option<&[u8; 32]>,
    bundle: &SealedEpochKeyBundle,
) -> AppResult<LockedKey> {
    let kem_ct = B64URL
        .decode(&bundle.kem_ct_b64)
        .map_err(|_| AppError::Integrity("Malformed X-Wing ciphertext base64".into()))?;
    let nonce_vec = B64URL
        .decode(&bundle.nonce_b64)
        .map_err(|_| AppError::Integrity("Malformed X-Wing nonce base64".into()))?;
    let mut wrapped = Zeroizing::new(
        B64URL
            .decode(&bundle.wrapped_kek_b64)
            .map_err(|_| AppError::Integrity("Malformed wrapped KEK base64".into()))?,
    );
    if nonce_vec.len() != 24 || wrapped.len() != 48 {
        return Err(AppError::Integrity(
            "Invalid X-Wing bundle nonce or ciphertext length".into(),
        ));
    }

    let ss = xwing_decapsulate(recipient_seed, &kem_ct)?;
    let aad = epoch_key_wrap_aad(
        sync_vault_id,
        &bundle.recipient_id,
        bundle.key_epoch,
        bundle.protection,
        pairing_psk.is_some(),
    );
    let wrap_key = derive_hybrid_wrap_key(&ss, pairing_psk, &aad);

    let cipher = XChaCha20Poly1305::new_from_slice(&*wrap_key)
        .map_err(|_| AppError::Crypto("Invalid X-Wing wrap key".into()))?;
    let mut tag = [0u8; 16];
    tag.copy_from_slice(&wrapped[32..48]);
    cipher
        .decrypt_in_place_detached(
            XNonce::from_slice(&nonce_vec),
            &aad,
            &mut wrapped[..32],
            ChaChaTag::from_slice(&tag),
        )
        .map_err(|_| AppError::AuthenticationFailed)?;

    LockedKey::from_slice(&wrapped[..32])
}

// ---------- Hardware-Compatible `ECDSA P-256` Signing & Verification ----------

pub struct P256KeyPair {
    secret_bytes: LockedKey,
    /// Uncompressed SEC1 public key (`0x04 || X(32B) || Y(32B)` = 65 bytes).
    pub public_key_sec1: [u8; 65],
}

impl Clone for P256KeyPair {
    fn clone(&self) -> Self {
        Self {
            secret_bytes: self.secret_bytes.clone(),
            public_key_sec1: self.public_key_sec1,
        }
    }
}

impl P256KeyPair {
    pub fn random() -> Self {
        loop {
            let sk_raw = LockedKey::random();
            if let Ok(kp) = Self::from_secret_bytes(sk_raw) {
                return kp;
            }
        }
    }

    pub fn from_deterministic_seed(domain: &str, seed: &[u8]) -> Self {
        for counter in 0u32..1024 {
            let mut hasher = blake3::Hasher::new_derive_key(domain);
            hasher.update(seed);
            hasher.update(&counter.to_be_bytes());
            let raw = LockedKey::new(*hasher.finalize().as_bytes());
            if let Ok(kp) = Self::from_secret_bytes(raw) {
                return kp;
            }
        }
        unreachable!("P-256 rejection sampling failed after 1024 iterations")
    }

    pub fn from_secret_bytes(secret_bytes: LockedKey) -> AppResult<Self> {
        let sk = P256SigningKey::from_slice(secret_bytes.as_bytes())
            .map_err(|_| AppError::Crypto("Invalid P-256 scalar".into()))?;
        let vk = P256VerifyingKey::from(&sk);
        let pt = vk.to_encoded_point(false);
        let mut public_key_sec1 = [0u8; 65];
        public_key_sec1.copy_from_slice(pt.as_bytes());
        Ok(Self {
            secret_bytes,
            public_key_sec1,
        })
    }

    pub fn secret_bytes(&self) -> &LockedKey {
        &self.secret_bytes
    }

    pub fn public_key_b64(&self) -> String {
        B64URL.encode(self.public_key_sec1)
    }

    /// Produce a canonical low-S normalized 64-byte IEEE P1363 ECDSA-P256-SHA256 signature.
    pub fn sign(&self, msg: &[u8]) -> AppResult<[u8; 64]> {
        let sk = P256SigningKey::from_slice(self.secret_bytes.as_bytes())
            .map_err(|_| AppError::Crypto("Invalid P-256 signing key".into()))?;
        let sig: P256Signature = sk.sign(msg);
        let normalized = sig.normalize_s().unwrap_or(sig);
        let mut out = [0u8; 64];
        out.copy_from_slice(normalized.to_bytes().as_slice());
        Ok(out)
    }
}

/// Normalize an ECDSA P-256 signature from either Android StrongBox ASN.1 DER or Windows TPM/WebCrypto
/// 64-byte IEEE P1363 into canonical low-S 64-byte P1363 form (eliminating signature malleability).
pub fn normalize_p256_signature_bytes(sig_der_or_raw: &[u8]) -> AppResult<[u8; 64]> {
    let sig = if sig_der_or_raw.len() == 64 {
        P256Signature::from_slice(sig_der_or_raw)
            .map_err(|_| AppError::Crypto("Malformed 64-byte P-256 signature".into()))?
    } else {
        P256Signature::from_der(sig_der_or_raw)
            .map_err(|_| AppError::Crypto("Malformed ASN.1 DER P-256 signature".into()))?
    };
    let canonical = sig.normalize_s().unwrap_or(sig);
    let mut out = [0u8; 64];
    out.copy_from_slice(canonical.to_bytes().as_slice());
    Ok(out)
}

/// Verify an ECDSA-P256-SHA256 signature (accepting only canonical low-S 64-byte P1363 on the wire,
/// or DER when explicitly normalized by hardware bridges).
pub fn verify_p256_signature_strict(
    pubkey_sec1: &[u8],
    msg: &[u8],
    sig_p1363_low_s: &[u8],
) -> AppResult<()> {
    if sig_p1363_low_s.len() != 64 {
        return Err(AppError::Integrity(
            "Wire P-256 signature must be canonical 64-byte P1363".into(),
        ));
    }
    let vk = P256VerifyingKey::from_sec1_bytes(pubkey_sec1)
        .map_err(|_| AppError::Integrity("Invalid SEC1 P-256 public key".into()))?;
    let sig = P256Signature::from_slice(sig_p1363_low_s)
        .map_err(|_| AppError::Integrity("Malformed P-256 signature".into()))?;
    if sig.normalize_s().is_some() {
        return Err(AppError::Integrity(
            "Rejected non-canonical high-S P-256 signature".into(),
        ));
    }
    vk.verify(msg, &sig)
        .map_err(|_| AppError::AuthenticationFailed)
}

// ---------- Merkle Op-Commitment Tree (`BLAKE3` Domain-Separated) ----------

pub fn compute_op_commitment(op_secret_nonce: &[u8; 32], canonical_op_bytes: &[u8]) -> [u8; 32] {
    *blake3::keyed_hash(op_secret_nonce, canonical_op_bytes).as_bytes()
}

fn merkle_leaf_hash(op_commitment: &[u8; 32]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(&[0x00]);
    h.update(b"gapacities.v3.merkle.leaf:");
    h.update(op_commitment);
    *h.finalize().as_bytes()
}

fn merkle_node_hash(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(&[0x01]);
    h.update(b"gapacities.v3.merkle.node:");
    h.update(left);
    h.update(right);
    *h.finalize().as_bytes()
}

pub fn compute_merkle_root(op_commitments: &[[u8; 32]]) -> [u8; 32] {
    if op_commitments.is_empty() {
        return *blake3::hash(b"gapacities.v3.merkle.empty").as_bytes();
    }
    let mut level: Vec<[u8; 32]> = op_commitments.iter().map(merkle_leaf_hash).collect();
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        for pair in level.chunks(2) {
            if pair.len() == 2 {
                next.push(merkle_node_hash(&pair[0], &pair[1]));
            } else {
                next.push(pair[0]);
            }
        }
        level = next;
    }
    level[0]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MerkleProofStep {
    pub sibling_hex: String,
    pub is_right_sibling: bool,
}

pub fn build_merkle_proof(
    op_commitments: &[[u8; 32]],
    target_index: usize,
) -> AppResult<Vec<MerkleProofStep>> {
    if target_index >= op_commitments.len() {
        return Err(AppError::Validation("Merkle proof index out of bounds".into()));
    }
    let mut proof = Vec::new();
    let mut idx = target_index;
    let mut level: Vec<[u8; 32]> = op_commitments.iter().map(merkle_leaf_hash).collect();
    while level.len() > 1 {
        let sibling_idx = if idx % 2 == 0 { idx + 1 } else { idx - 1 };
        if sibling_idx < level.len() {
            proof.push(MerkleProofStep {
                sibling_hex: crate::security::bytes_to_hex(&level[sibling_idx]),
                is_right_sibling: idx % 2 == 0,
            });
        }
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        for pair in level.chunks(2) {
            if pair.len() == 2 {
                next.push(merkle_node_hash(&pair[0], &pair[1]));
            } else {
                next.push(pair[0]);
            }
        }
        idx /= 2;
        level = next;
    }
    Ok(proof)
}

pub fn verify_merkle_proof(
    op_commitment: &[u8; 32],
    proof: &[MerkleProofStep],
    expected_root: &[u8; 32],
) -> AppResult<()> {
    let mut cur = merkle_leaf_hash(op_commitment);
    for step in proof {
        if step.sibling_hex.len() != 64 {
            return Err(AppError::Integrity("Malformed Merkle sibling hash".into()));
        }
        let mut sib = [0u8; 32];
        for i in 0..32 {
            sib[i] = u8::from_str_radix(&step.sibling_hex[i * 2..i * 2 + 2], 16)
                .map_err(|_| AppError::Integrity("Invalid Merkle sibling hex".into()))?;
        }
        cur = if step.is_right_sibling {
            merkle_node_hash(&cur, &sib)
        } else {
            merkle_node_hash(&sib, &cur)
        };
    }
    if &cur != expected_root {
        return Err(AppError::Integrity("Merkle inclusion proof mismatch".into()));
    }
    Ok(())
}

// ---------- PADME Length Padding (`O(log log L)` leakage, <= 12% overhead) ----------

/// Compute PADME padded byte length (clamped to `>= MIN_PADME_FRAME_BYTES` = 4 KiB).
pub fn padme_padded_len(raw_len: usize) -> usize {
    let l = raw_len.max(MIN_PADME_FRAME_BYTES);
    let e = (usize::BITS - 1 - l.leading_zeros()) as usize; // floor(log2(l))
    let s = (usize::BITS - 1 - e.leading_zeros()) as usize + 1; // floor(log2(e)) + 1
    if e <= s {
        return l;
    }
    let zero_bits = e - s;
    let mask = (1usize << zero_bits) - 1;
    (l + mask) & !mask
}

/// Frame and PADME-pad plaintext BEFORE AEAD encryption so R2 ciphertexts reveal no exact character counts.
pub fn padme_pad(plaintext: &[u8]) -> AppResult<Zeroizing<Vec<u8>>> {
    if plaintext.len() > 64 * 1024 * 1024 {
        return Err(AppError::Validation(
            "Op-Pack payload exceeds 64 MiB safety limit".into(),
        ));
    }
    let framed_len = 8 + plaintext.len();
    let target_len = padme_padded_len(framed_len);
    let mut out = Zeroizing::new(vec![0u8; target_len]);
    out[0..4].copy_from_slice(PADME_MAGIC);
    out[4..8].copy_from_slice(&(plaintext.len() as u32).to_be_bytes());
    out[8..8 + plaintext.len()].copy_from_slice(plaintext);
    Ok(out)
}

/// Validate and strip PADME padding after AEAD authentication succeeds.
pub fn padme_unpad(padded: &[u8]) -> AppResult<Zeroizing<Vec<u8>>> {
    if padded.len() < MIN_PADME_FRAME_BYTES || &padded[0..4] != PADME_MAGIC {
        return Err(AppError::Integrity("Invalid PADME frame header".into()));
    }
    let real_len = u32::from_be_bytes(padded[4..8].try_into().unwrap()) as usize;
    let framed_len = 8usize
        .checked_add(real_len)
        .ok_or_else(|| AppError::Integrity("PADME length overflow".into()))?;
    if framed_len > padded.len() || padme_padded_len(framed_len) != padded.len() {
        return Err(AppError::Integrity("Non-canonical PADME frame length".into()));
    }
    if padded[framed_len..].iter().any(|&b| b != 0) {
        return Err(AppError::Integrity("Non-zero PADME padding bytes".into()));
    }
    let mut out = Zeroizing::new(Vec::with_capacity(real_len));
    out.extend_from_slice(&padded[8..framed_len]);
    Ok(out)
}

// ---------- Verifiable 2-of-3 Shamir Secret Sharing over `GF(2^8)` & Deterministic Recovery Kit ----------

const RECOVERY_SHARD_PREFIX: &str = "GCRK3";

/// Constant-time multiplication in `GF(2^8)` modulo `x^8 + x^4 + x^3 + x + 1` (`0x11b`).
fn gf256_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        let mask = 0u8.wrapping_sub(b & 1);
        p ^= a & mask;
        let hi = a & 0x80;
        a <<= 1;
        let red_mask = 0u8.wrapping_sub(hi >> 7);
        a ^= 0x1b & red_mask;
        b >>= 1;
    }
    p
}

/// Constant-time multiplicative inverse in `GF(2^8)` via Fermat's Little Theorem ($a^{254}$).
fn gf256_inv(a: u8) -> u8 {
    let mut res = 1u8;
    let mut base = a;
    let mut exp = 254u8;
    while exp > 0 {
        if (exp & 1) != 0 {
            res = gf256_mul(res, base);
        }
        base = gf256_mul(base, base);
        exp >>= 1;
    }
    res
}

fn compute_seed_commitment(
    sync_vault_id: &[u8; 32],
    recovery_epoch: u32,
    master_seed: &[u8; 32],
) -> [u8; 16] {
    let mut h = blake3::Hasher::new_derive_key("gapacities.v3.recovery.seed_commitment");
    h.update(sync_vault_id);
    h.update(&recovery_epoch.to_be_bytes());
    h.update(master_seed);
    let full = h.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&full.as_bytes()[..16]);
    out
}

fn compute_shard_mac(
    sync_vault_id: &[u8; 32],
    recovery_epoch: u32,
    shard_index: u8,
    y_bytes: &[u8; 32],
    seed_commitment: &[u8; 16],
) -> [u8; 8] {
    let mut h = blake3::Hasher::new_derive_key("gapacities.v3.recovery.shard_mac");
    h.update(sync_vault_id);
    h.update(&recovery_epoch.to_be_bytes());
    h.update(&[shard_index]);
    h.update(y_bytes);
    h.update(seed_commitment);
    let full = h.finalize();
    let mut out = [0u8; 8];
    out.copy_from_slice(&full.as_bytes()[..8]);
    out
}

/// Owner Recovery Keyset deterministically derived from the 256-bit `recovery_master_seed`.
pub struct OwnerRecoveryKeySet {
    pub admin_sign: P256KeyPair,
    pub kem: XWingKeyPair,
}

pub fn derive_owner_recovery_keys(
    master_seed: &LockedKey,
    sync_vault_id: &[u8; 32],
    recovery_epoch: u32,
) -> OwnerRecoveryKeySet {
    let mut ctx = Vec::with_capacity(68);
    ctx.extend_from_slice(master_seed.as_bytes());
    ctx.extend_from_slice(sync_vault_id);
    ctx.extend_from_slice(&recovery_epoch.to_be_bytes());
    let ctx_zero = Zeroizing::new(ctx);

    let admin_sign =
        P256KeyPair::from_deterministic_seed("gapacities.v3.recovery.admin_p256", &ctx_zero);
    let kem_seed_raw = blake3::derive_key("gapacities.v3.recovery.xwing_seed", &ctx_zero);
    let kem = XWingKeyPair::from_seed(LockedKey::new(kem_seed_raw));
    OwnerRecoveryKeySet { admin_sign, kem }
}

/// Split a 256-bit `recovery_master_seed` into 3 verifiable 2-of-3 Shamir shares bound to `(sync_vault_id, recovery_epoch)`.
/// Any 2 shares reconstruct `master_seed`; any single share leaks 0 bits of `master_seed`.
pub fn split_recovery_seed_2_of_3(
    master_seed: &LockedKey,
    sync_vault_id: &[u8; 32],
    recovery_epoch: u32,
) -> [Zeroizing<String>; 3] {
    let mut slope = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(&mut *slope);

    let commitment = compute_seed_commitment(sync_vault_id, recovery_epoch, master_seed.as_bytes());
    let vault_tag_hex = crate::security::bytes_to_hex(&sync_vault_id[..4]);

    std::array::from_fn(|idx| {
        let x = (idx + 1) as u8; // x in {1, 2, 3}
        let mut y = Zeroizing::new([0u8; 32]);
        for i in 0..32 {
            // f_i(x) = seed[i] ^ (slope[i] * x) in GF(2^8)
            y[i] = master_seed.as_bytes()[i] ^ gf256_mul(slope[i], x);
        }
        let mac = compute_shard_mac(sync_vault_id, recovery_epoch, x, &y, &commitment);
        let mut payload = Zeroizing::new(Vec::with_capacity(1 + 4 + 32 + 16 + 8));
        payload.push(x);
        payload.extend_from_slice(&recovery_epoch.to_be_bytes());
        payload.extend_from_slice(&*y);
        payload.extend_from_slice(&commitment);
        payload.extend_from_slice(&mac);

        Zeroizing::new(format!(
            "{RECOVERY_SHARD_PREFIX}-{x}-{vault_tag_hex}-{}",
            B64URL.encode(&*payload)
        ))
    })
}

struct ParsedShard {
    x: u8,
    epoch: u32,
    y: Zeroizing<[u8; 32]>,
    commitment: [u8; 16],
}

fn parse_and_verify_shard(
    shard_str: &str,
    expected_vault_id: &[u8; 32],
    expected_epoch: u32,
) -> AppResult<ParsedShard> {
    let clean = shard_str.trim();
    let parts: Vec<&str> = clean.splitn(4, '-').collect();
    if parts.len() != 4 || parts[0] != RECOVERY_SHARD_PREFIX {
        return Err(AppError::Validation("復旧片の形式が不正です。".into()));
    }
    let expected_vtag = crate::security::bytes_to_hex(&expected_vault_id[..4]);
    if !parts[2].eq_ignore_ascii_case(&expected_vtag) {
        return Err(AppError::Validation(
            "この復旧片は別のボールト用のものです。".into(),
        ));
    }
    let raw = Zeroizing::new(
        B64URL
            .decode(parts[3])
            .map_err(|_| AppError::Validation("復旧片のエンコードが破損しています。".into()))?,
    );
    if raw.len() != 1 + 4 + 32 + 16 + 8 {
        return Err(AppError::Validation("復旧片のデータ長が不正です。".into()));
    }
    let x = raw[0];
    if !(1..=3).contains(&x) {
        return Err(AppError::Validation("復旧片の番号が範囲外です。".into()));
    }
    let epoch = u32::from_be_bytes(raw[1..5].try_into().unwrap());
    if epoch != expected_epoch {
        return Err(AppError::Validation(format!(
            "復旧片の世代（v{epoch}）が現在の有効世代（v{expected_epoch}）と一致しません。"
        )));
    }
    let mut y = Zeroizing::new([0u8; 32]);
    y.copy_from_slice(&raw[5..37]);
    let mut commitment = [0u8; 16];
    commitment.copy_from_slice(&raw[37..53]);
    let expected_mac = compute_shard_mac(expected_vault_id, epoch, x, &y, &commitment);
    if &raw[53..61] != expected_mac.as_slice() {
        return Err(AppError::Integrity(
            "復旧片の改ざん検知チェックサムが一致しません。".into(),
        ));
    }
    Ok(ParsedShard {
        x,
        epoch,
        y,
        commitment,
    })
}

/// Reconstruct and verify the 256-bit `recovery_master_seed` from any 2 distinct shards of the 3-shard kit.
pub fn combine_recovery_shards_2_of_3(
    shard_a: &str,
    shard_b: &str,
    expected_vault_id: &[u8; 32],
    expected_epoch: u32,
) -> AppResult<LockedKey> {
    let a = parse_and_verify_shard(shard_a, expected_vault_id, expected_epoch)?;
    let b = parse_and_verify_shard(shard_b, expected_vault_id, expected_epoch)?;
    if a.x == b.x {
        return Err(AppError::Validation(
            "同じ番号の復旧片が2つ指定されています。異なる2つの復旧片を入力してください。".into(),
        ));
    }
    if a.epoch != b.epoch || a.commitment != b.commitment {
        return Err(AppError::Integrity(
            "2つの復旧片が異なる復旧キットから生成されています。".into(),
        ));
    }

    // Lagrange interpolation at x = 0 over GF(2^8):
    // L_a(0) = x_b / (x_a ^ x_b), L_b(0) = x_a / (x_b ^ x_a)
    let denom_inv = gf256_inv(a.x ^ b.x);
    let l_a = gf256_mul(b.x, denom_inv);
    let l_b = gf256_mul(a.x, denom_inv);

    let mut seed = Zeroizing::new([0u8; 32]);
    for i in 0..32 {
        seed[i] = gf256_mul(a.y[i], l_a) ^ gf256_mul(b.y[i], l_b);
    }

    let actual_comm = compute_seed_commitment(expected_vault_id, expected_epoch, &seed);
    if actual_comm != a.commitment {
        return Err(AppError::AuthenticationFailed);
    }
    Ok(LockedKey::new(*seed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xwing_pq_kem_and_psk_epoch_bundle_roundtrip_and_tamper_reject() {
        let vid = derive_self_certifying_vault_id(b"genesis-root-pubkey");
        let recipient = XWingKeyPair::random();
        let epoch_kek = LockedKey::random();
        let psk = [0x5Au8; 32];

        let bundle = seal_epoch_kek_xwing(
            &vid,
            "dev_android_1",
            &recipient.public_key,
            1,
            1,
            Some(&psk),
            &epoch_kek,
        )
        .unwrap();

        let opened = open_epoch_kek_xwing(&vid, recipient.seed(), Some(&psk), &bundle).unwrap();
        assert_eq!(opened.as_bytes(), epoch_kek.as_bytes());

        // Wrong PSK or wrong vault_id or wrong epoch MUST fail authentication!
        let wrong_psk = [0x5Bu8; 32];
        assert!(open_epoch_kek_xwing(&vid, recipient.seed(), Some(&wrong_psk), &bundle).is_err());
        assert!(open_epoch_kek_xwing(&vid, recipient.seed(), None, &bundle).is_err());

        let mut tampered = bundle.clone();
        tampered.key_epoch = 2;
        assert!(open_epoch_kek_xwing(&vid, recipient.seed(), Some(&psk), &tampered).is_err());
    }

    #[test]
    fn p256_der_and_p1363_low_s_normalization_and_merkle_proofs() {
        let kp = P256KeyPair::random();
        let msg = b"commit-header-v3-payload";
        let sig = kp.sign(msg).unwrap();
        verify_p256_signature_strict(&kp.public_key_sec1, msg, &sig).unwrap();

        // Also verify ASN.1 DER signature (Android StrongBox format) normalizes cleanly to 64B low-S!
        let sk = P256SigningKey::from_slice(kp.secret_bytes().as_bytes()).unwrap();
        let raw_sig: P256Signature = sk.sign(msg);
        let der_bytes = raw_sig.to_der();
        let norm_from_der = normalize_p256_signature_bytes(der_bytes.as_bytes()).unwrap();
        verify_p256_signature_strict(&kp.public_key_sec1, msg, &norm_from_der).unwrap();

        // Merkle batch commitments (5 ops)
        let leaves: Vec<[u8; 32]> = (0..5u8)
            .map(|i| compute_op_commitment(&[i + 1; 32], &[i; 64]))
            .collect();
        let root = compute_merkle_root(&leaves);
        for (idx, leaf) in leaves.iter().enumerate() {
            let proof = build_merkle_proof(&leaves, idx).unwrap();
            verify_merkle_proof(leaf, &proof, &root).unwrap();
        }
        assert!(verify_merkle_proof(&[0xFF; 32], &[], &root).is_err());
    }

    #[test]
    fn padme_enforces_4kib_floor_and_canonical_zero_padding() {
        let tiny = b"PIN:1234";
        let padded = padme_pad(tiny).unwrap();
        assert_eq!(padded.len(), MIN_PADME_FRAME_BYTES);
        let unpadded = padme_unpad(&padded).unwrap();
        assert_eq!(&*unpadded, tiny);

        // Larger payload (e.g. 10,000 bytes) pads with <= 12% overhead
        let medium = vec![0xABu8; 10_000];
        let p_med = padme_pad(&medium).unwrap();
        assert!(p_med.len() >= 10_008 && p_med.len() <= 11_200);
        assert_eq!(&*padme_unpad(&p_med).unwrap(), &medium[..]);
    }

    #[test]
    fn shamir_2_of_3_recovery_kit_all_pairs_reconstruct_and_wrong_vault_fails() {
        let vid = derive_self_certifying_vault_id(b"vault-anchor-1");
        let master = LockedKey::random();
        let expected_keys = derive_owner_recovery_keys(&master, &vid, 1);

        let shards = split_recovery_seed_2_of_3(&master, &vid, 1);

        // All 3 pairs (0,1), (0,2), (1,2) in both orders MUST reconstruct the exact master seed & PQ keys!
        for &(i, j) in &[(0, 1), (1, 0), (0, 2), (2, 0), (1, 2), (2, 1)] {
            let recovered = combine_recovery_shards_2_of_3(&shards[i], &shards[j], &vid, 1).unwrap();
            assert_eq!(recovered.as_bytes(), master.as_bytes());
            let rec_keys = derive_owner_recovery_keys(&recovered, &vid, 1);
            assert_eq!(rec_keys.kem.public_key, expected_keys.kem.public_key);
            assert_eq!(
                rec_keys.admin_sign.public_key_sec1,
                expected_keys.admin_sign.public_key_sec1
            );
        }

        // Duplicate shard rejected
        assert!(combine_recovery_shards_2_of_3(&shards[0], &shards[0], &vid, 1).is_err());
        // Wrong epoch rejected
        assert!(combine_recovery_shards_2_of_3(&shards[0], &shards[1], &vid, 2).is_err());
        // Wrong vault rejected
        let other_vid = derive_self_certifying_vault_id(b"vault-anchor-2");
        assert!(combine_recovery_shards_2_of_3(&shards[0], &shards[1], &other_vid, 1).is_err());
    }
}
