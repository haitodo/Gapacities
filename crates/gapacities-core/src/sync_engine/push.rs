//! One publication path for exclusive and shared vaults. Network calls use
//! owned data, so the shared runtime lock is only held for local operations.

use super::*;
use std::path::PathBuf;

pub(super) enum PushVault<'a> {
    Exclusive(&'a mut VaultRuntime),
    Shared(&'a Mutex<Option<VaultRuntime>>),
}

impl PushVault<'_> {
    fn with_runtime<T>(
        &mut self,
        f: impl FnOnce(&mut VaultRuntime) -> AppResult<T>,
    ) -> AppResult<T> {
        match self {
            Self::Exclusive(rt) => f(rt),
            Self::Shared(shared) => {
                let mut guard = shared
                    .lock()
                    .map_err(|_| AppError::Database("Vault runtime mutex poisoned".into()))?;
                let rt = guard.as_mut().ok_or(AppError::VaultLocked)?;
                rt.crypto.require_unlocked()?;
                f(rt)
            }
        }
    }

    pub(super) fn drain(
        mut self,
        transport: &dyn SyncTransport,
        blob_policy: BlobSyncPolicy,
        report: &mut SyncCycleReport,
    ) -> AppResult<()> {
        let shared = matches!(self, Self::Shared(_));
        let mut retries = 0;
        loop {
            let batch = self.with_runtime(|rt| {
                if shared {
                    // The editor may have committed more changes during the previous request.
                    ensure_not_quarantined(rt)?;
                    require_no_join_replay(&rt.db()?.conn)?;
                    harvest_local_changes_to_outbox(rt)?;
                }
                PushBatch::prepare(rt, report)
            })?;
            let Some(batch) = batch else {
                self.with_runtime(|rt| {
                    let _ = crate::cf_analytics::flush_ledger_after_sync(&rt.db()?.conn);
                    Ok(())
                })?;
                return Ok(());
            };
            if let Some(seq) = batch.publish(&mut self, transport)? {
                report.pushed_commit_seq = Some(seq);
                report.head_seq = report.head_seq.max(seq);
                retries = 0;
                continue;
            }

            // Never publish on an unseen parent. Pull it and build a fresh batch.
            report.include_pull(match &mut self {
                Self::Exclusive(rt) => pull_and_apply_remote(rt, transport, blob_policy, None)?,
                Self::Shared(shared) => {
                    pull_remote_shared_unlocked(shared, transport, blob_policy)?
                }
            });
            retries += 1;
            if retries >= 8 {
                return Err(AppError::Conflict(
                    "CAS retries exhausted due to sustained concurrent contention".into(),
                ));
            }
        }
    }
}

struct PendingPack {
    protection: u8,
    key: LockedKey,
    ops: Vec<CommittedOp>,
}

struct PushBatch {
    signer: WorkerAuthSigner,
    root_trust_pubkey_b64: String,
    cur_epoch: u64,
    rec_epoch: u64,
    min_ckpt: u64,
    local_head: (u64, String),
    conf_locked: bool,
    packs: Vec<PendingPack>,
    included_op_seqs: Vec<u64>,
    uploads: BlobUploads,
}

impl PushBatch {
    fn prepare(rt: &mut VaultRuntime, report: &mut SyncCycleReport) -> AppResult<Option<Self>> {
        let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
        let conf_locked = rt.crypto.is_confidential_locked();
        let vault_dir = rt.vault_dir.clone();
        let conn = &rt.db()?.conn;
        let mut stmt = conn.prepare_cached(
            "SELECT writer_id, op_seq, edit_id, protection, op_hlc, observed_hlc,
                    op_secret_nonce_b64, payload_enc, blob_deps_json
             FROM sync_outbox WHERE published_commit_seq IS NULL
             ORDER BY op_seq ASC LIMIT 512",
        )?;
        let mut rows = stmt.query([])?;
        // Idle sync needs no device key unwrapping or uploaded-blob list.
        let Some(mut row) = rows.next()? else {
            return Ok(None);
        };
        let keys = load_local_device_keys(conn, &vmk)?;
        let (cur_epoch, rec_epoch, min_ckpt) = conn.prepare_cached(
            "SELECT current_key_epoch, recovery_epoch, min_checkpoint_seq FROM sync_vault_state WHERE id = 1",
        )?.query_row([], |r| Ok((
            r.get::<_, i64>(0)? as u64,
            r.get::<_, i64>(1)? as u64,
            r.get::<_, i64>(2)? as u64,
        )))?;
        let mut normal = PendingPack {
            protection: 0,
            key: load_local_epoch_kek(conn, &vmk, &keys.sync_vault_id_hex, cur_epoch, 0)?,
            ops: Vec::new(),
        };
        let mut confidential =
            load_local_epoch_kek(conn, &vmk, &keys.sync_vault_id_hex, cur_epoch, 1)
                .ok()
                .map(|key| PendingPack {
                    protection: 1,
                    key,
                    ops: Vec::new(),
                });
        let mut included_op_seqs = Vec::new();
        let mut blobs_to_upload = Vec::new();
        let mut seen = HashSet::new();
        loop {
            let protection: u8 = row.get(3)?;
            let pack = match protection {
                0 => Some(&mut normal),
                1 => confidential.as_mut(),
                _ => return Err(AppError::Integrity("Invalid outbox protection".into())),
            };
            if let Some(pack) = pack {
                let writer_id: String = row.get(0)?;
                let op_seq = row.get::<_, i64>(1)? as u64;
                let aad = format!(
                    "gapacities.v3.outbox:{}:{writer_id}:{op_seq}:{protection}",
                    keys.sync_vault_id_hex
                );
                let payload: String = row.get(7)?;
                let op_bytes =
                    security::decrypt_token_to_bytes(vmk.as_bytes(), &payload, aad.as_bytes())?;
                pack.ops.push(CommittedOp {
                    writer_id,
                    op_seq,
                    edit_id: row.get(2)?,
                    op_hlc: row.get(4)?,
                    observed_hlc: row.get(5)?,
                    op_secret_nonce_b64: row.get(6)?,
                    op: serde_json::from_slice(&op_bytes)?,
                });
                included_op_seqs.push(op_seq);
                let deps: Vec<String> = serde_json::from_str(&row.get::<_, String>(8)?)
                    .map_err(|_| AppError::Integrity("Invalid outbox attachment list".into()))?;
                for bid in deps {
                    if seen.insert(bid.clone()) {
                        blobs_to_upload.push(bid);
                    }
                }
            }
            let Some(next) = rows.next()? else { break };
            row = next;
        }
        drop(rows);
        if included_op_seqs.is_empty() {
            return Ok(None);
        }
        if !blobs_to_upload.is_empty() {
            let uploaded = load_uploaded_blob_set(conn)?;
            blobs_to_upload.retain(|bid| !uploaded.contains(bid));
        }
        let uploads = BlobUploads::prepare(&vault_dir, blobs_to_upload)?;
        let pause = uploads.check_quota(conn, included_op_seqs.len())?;
        let _ = crate::cf_analytics::set_last_hard_brake_reason(conn, pause.as_deref());
        if pause.is_some() {
            report.quota_paused_reason = pause;
            return Ok(None);
        }
        Ok(Some(Self {
            signer: WorkerAuthSigner {
                sync_vault_id_hex: keys.sync_vault_id_hex,
                device_id: keys.device_id,
                sign_kp: keys.sign_kp,
            },
            root_trust_pubkey_b64: keys.root_trust_pubkey_b64,
            cur_epoch,
            rec_epoch,
            min_ckpt,
            local_head: read_verified_head(conn)?,
            conf_locked,
            packs: std::iter::once(normal)
                .chain(confidential)
                .filter(|p| !p.ops.is_empty())
                .collect(),
            included_op_seqs,
            uploads,
        }))
    }

    /// Return None on a stale head. The next attempt must pull before retrying.
    fn publish(
        self,
        vault: &mut PushVault<'_>,
        transport: &dyn SyncTransport,
    ) -> AppResult<Option<u64>> {
        let Self {
            signer,
            root_trust_pubkey_b64,
            cur_epoch,
            rec_epoch,
            min_ckpt,
            local_head,
            conf_locked,
            packs,
            included_op_seqs,
            uploads,
        } = self;

        // Record successful file uploads even when a peer wins the head race.
        let uploaded = uploads.send(transport, &signer)?;
        if !uploaded.is_empty() {
            vault.with_runtime(|rt| {
                let conn = &rt.db()?.conn;
                require_same_device(conn, &signer)?;
                let mut set = load_uploaded_blob_set(conn)?;
                set.extend(uploaded);
                save_uploaded_blob_set(conn, &set)
            })?;
        }
        let (head_bytes, head_etag) = transport
            .get_head(Some(&signer))?
            .ok_or_else(|| AppError::Integrity("Missing remote head before push".into()))?;
        let prev_head: SignedHead = serde_json::from_slice(&head_bytes)?;
        if !prev_head.matches_verified_parent(&local_head) {
            return Ok(None);
        }
        if !prev_head
            .active_members
            .iter()
            .any(|m| m.device_id == signer.device_id && m.status == "active")
        {
            return Err(AppError::AuthenticationFailed);
        }
        let next_seq = prev_head.head_seq + 1;
        let mut pack_refs = Vec::with_capacity(packs.len());
        for pack in packs {
            pack_refs.push(pack.upload(transport, &signer, next_seq, cur_epoch)?);
        }
        let now = now_iso();
        let mut receipt = DeviceSyncReceipt {
            device_id: signer.device_id.clone(),
            normal_applied_seq: next_seq,
            conf_applied_seq: if conf_locked { 0 } else { next_seq },
            head_hash_hex: String::new(),
            updated_at: now.clone(),
            signature_b64: String::new(),
        };

        let mut commit = CommitRecord {
            sync_vault_id_hex: signer.sync_vault_id_hex.clone(),
            seq: next_seq,
            prev_commit_hash_hex: prev_head.head_commit_hash_hex,
            writer_id: signer.device_id.clone(),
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
        let commit_hash = sign_commit_record(&mut commit, &signer.sign_kp)?;
        let commit_hash_hex = security::bytes_to_hex(&commit_hash);
        receipt.head_hash_hex = commit_hash_hex.clone();
        sign_receipt(&mut receipt, &signer.sync_vault_id_hex, &signer.sign_kp)?;

        let mut new_head = SignedHead {
            sync_vault_id_hex: signer.sync_vault_id_hex.clone(),
            root_trust_pubkey_b64,
            head_seq: next_seq,
            head_commit_hash_hex: commit_hash_hex.clone(),
            key_epoch: cur_epoch,
            recovery_epoch: rec_epoch,
            min_checkpoint_seq: min_ckpt,
            active_members: prev_head.active_members,
            updated_at: now.clone(),
            signer_device_id: signer.device_id.clone(),
            signature_b64: String::new(),
        };
        sign_head_record(&mut new_head, &signer.sign_kp)?;

        let raw_commit_bytes = serde_json::to_vec(&commit)?;
        let raw_head_bytes = serde_json::to_vec(&new_head)?;

        match transport.put_immutable(
            &commit_r2_key(&commit_hash_hex),
            &raw_commit_bytes,
            Some(&signer),
        ) {
            Ok(()) => {}
            Err(AppError::Conflict(_)) => return Ok(None),
            Err(e) => return Err(e),
        }
        match transport.cas_head(Some(&head_etag), &raw_head_bytes, Some(&signer)) {
            Ok(CasOutcome::Updated { .. }) => {}
            Ok(CasOutcome::PreconditionFailed { .. }) => return Ok(None),
            Err(error @ AppError::Network(_)) => {
                // A lost response is a success only if the server confirms this exact commit.
                let confirmed = transport
                    .get_head(Some(&signer))
                    .ok()
                    .flatten()
                    .and_then(|(bytes, _)| serde_json::from_slice::<SignedHead>(&bytes).ok())
                    .is_some_and(|head| {
                        head.head_seq == next_seq && head.head_commit_hash_hex == commit_hash_hex
                    });
                if !confirmed {
                    return Err(error);
                }
            }
            Err(error) => return Err(error),
        }

        vault.with_runtime(|rt| {
            let conn = &mut rt.db_mut()?.conn;
            require_same_device(conn, &signer)?;
            record_publication(conn, &receipt, included_op_seqs)?;
            let pack_sizes: Vec<_> = commit.packs.iter().map(|p| p.byte_len).collect();
            let _ = crate::cf_analytics::record_observed_commit_and_packs(
                conn,
                next_seq,
                raw_commit_bytes.len() as u64,
                &pack_sizes,
            );
            let _ =
                crate::cf_analytics::record_observed_head_bytes(conn, raw_head_bytes.len() as u64);
            Ok(())
        })?;
        Ok(Some(next_seq))
    }
}

impl PendingPack {
    fn upload(
        self,
        transport: &dyn SyncTransport,
        signer: &WorkerAuthSigner,
        commit_seq: u64,
        key_epoch: u64,
    ) -> AppResult<PackEnvelopeRef> {
        // Rows arrive in ascending sequence order within each protection class.
        let min_op_seq = self.ops.first().map(|op| op.op_seq);
        let max_op_seq = self.ops.last().map(|op| op.op_seq);
        let (_, pack_id) = generate_hex_id_128();
        let pack = PackPlaintext {
            sync_vault_id_hex: signer.sync_vault_id_hex.clone(),
            commit_seq,
            writer_id: signer.device_id.clone(),
            protection: self.protection,
            key_epoch,
            ops: self.ops,
        };
        let (ciphertext, merkle_root_hex) = encrypt_pack_padme(&self.key, &pack, &pack_id)?;
        transport.put_immutable(&pack_r2_key(&pack_id), &ciphertext, Some(signer))?;
        Ok(PackEnvelopeRef {
            pack_id,
            protection: self.protection,
            key_epoch,
            op_count: pack.ops.len(),
            merkle_root_hex,
            byte_len: ciphertext.len() as u64,
            min_op_seq,
            max_op_seq,
        })
    }
}

/// A shared vault can have been replaced or paired again during a network request.
fn require_same_device(conn: &Connection, signer: &WorkerAuthSigner) -> AppResult<()> {
    let matches: bool = conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM sync_vault_state
            WHERE id = 1 AND sync_vault_id_hex = ?1 AND local_device_id = ?2)",
        )?
        .query_row(params![signer.sync_vault_id_hex, signer.device_id], |row| {
            row.get(0)
        })?;
    if !matches {
        return Err(AppError::Conflict(
            "Sync device changed during publication".into(),
        ));
    }
    Ok(())
}

fn record_publication(
    conn: &mut Connection,
    receipt: &DeviceSyncReceipt,
    included_op_seqs: Vec<u64>,
) -> AppResult<()> {
    let seq = receipt.normal_applied_seq as i64;
    let tx = conn.transaction()?;
    {
        let mut mark = tx.prepare_cached(
            "UPDATE sync_outbox SET published_commit_seq = ?1 WHERE writer_id = ?2 AND op_seq = ?3",
        )?;
        for op_seq in included_op_seqs {
            mark.execute(params![seq, receipt.device_id, op_seq as i64])?;
        }
    }
    tx.execute(
        "UPDATE sync_vault_state SET last_verified_head_seq = ?1, last_verified_head_hash = ?2, updated_at = ?3 WHERE id = 1",
        params![seq, receipt.head_hash_hex, receipt.updated_at],
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO sync_receipts (device_id, normal_applied_seq, conf_applied_seq, head_hash, signature_b64, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![receipt.device_id, seq, receipt.conf_applied_seq as i64, receipt.head_hash_hex, receipt.signature_b64, receipt.updated_at],
    )?;
    tx.commit()?;
    Ok(())
}

#[derive(Default)]
struct BlobUploads {
    local: Vec<(String, PathBuf)>,
    missing: Vec<String>,
    disk_bytes: u64,
    class_a: u64,
}

impl BlobUploads {
    fn prepare(vault_dir: &Path, ids: Vec<String>) -> AppResult<Self> {
        let mut plan = Self::default();
        for id in ids {
            let path = blob_store::gblob_path(vault_dir, &id)?;
            let meta = match fs::metadata(&path) {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    plan.missing.push(id);
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            let len = meta.len();
            let parts = len.div_ceil(MULTIPART_PART_BYTES as u64).max(1);
            plan.disk_bytes = plan.disk_bytes.saturating_add(len);
            plan.class_a = plan
                .class_a
                .saturating_add(parts + if parts > 1 { 2 } else { 0 });
            plan.local.push((id, path));
        }
        Ok(plan)
    }

    fn check_quota(&self, conn: &Connection, op_count: usize) -> AppResult<Option<String>> {
        let pack_bytes = ((op_count as u64).saturating_mul(512)).max(4096) + 2048;
        crate::cf_analytics::evaluate_upload_hard_brake(
            conn,
            self.disk_bytes.saturating_add(pack_bytes),
            self.class_a.saturating_add(3),
        )
    }

    fn send(
        self,
        transport: &dyn SyncTransport,
        signer: &WorkerAuthSigner,
    ) -> AppResult<Vec<String>> {
        // Check all missing dependencies before uploading anything. An earlier interrupted
        // attempt may already have put the immutable file without updating our local cache.
        for id in &self.missing {
            let probe = transport.get_range(&blob_r2_key(id), Some((0, 0)), Some(signer))?;
            if probe.is_none_or(|bytes| bytes.is_empty()) {
                return Err(AppError::MissingSyncAttachment(id.clone()));
            }
        }
        let mut confirmed = self.missing;
        for (id, path) in self.local {
            transport.put_immutable_file(&blob_r2_key(&id), &path, Some(signer))?;
            confirmed.push(id);
        }
        Ok(confirmed)
    }
}
