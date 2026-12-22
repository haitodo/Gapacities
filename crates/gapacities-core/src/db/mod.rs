mod calendar;
mod helpers;
mod media;
mod objects;
mod reconcile;
mod revisions;
mod search;
mod seed;
mod spaces;
mod taxonomy;
mod templates;

pub(crate) use helpers::insert_object_links_conn;
pub use helpers::{
    decrypt_field_if_encrypted, decrypt_field_or_placeholder, encrypt_field_if_conf,
    extract_mention_ids, format_daily_title, local_today_ymd, new_id, normalize_iso_timestamp,
    now_iso, rekey_confidential_db_conn, slugify, strip_inline_markdown, strip_mention_markup,
};
pub use media::{
    classify_file_preview, decode_strict_utf8_text_preview, normalize_asset_search_name,
    sniff_and_stage_reader, AuthorizedBlobAccess, PreviewClassification,
};
pub use search::{normalize_search_text, rebuild_object_fts_conn, to_unigram_hex};
pub(crate) use reconcile::reconcile_object_derived_indexes;
pub(crate) use search::delete_object_fts_conn;
pub use taxonomy::replace_inline_tag_tokens;
pub use templates::{resolve_relative_date_token, resolve_template_variables, TemplateVarContext};

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::Connection;

use crate::blob_store::{self, DomainAttachmentKeys};
use crate::error::{AppError, AppResult};
use crate::sync_primitives::HlcClock;
use crate::vault_crypto::{self, LockedKey};

pub const CURRENT_SCHEMA_VERSION: i64 = 5;

pub struct Database {
    pub conn: Connection,
    pub db_path: PathBuf,
    pub vault_dir: PathBuf,
    pub gen_name: String,
    pub gen_key: LockedKey,
    pub normal_att_root: LockedKey,
    pub conf_att_root: Option<LockedKey>,
    pub logical_vault_id: [u8; 16],
    pub hlc: Arc<HlcClock>,
}

impl Database {
    /// Open an encrypted SQLite3 Multiple Ciphers (ChaCha20-Poly1305) vault generation.
    #[allow(clippy::too_many_arguments)]
    pub fn open_encrypted(
        vault_dir: &Path,
        db_path: &Path,
        gen_name: String,
        gen_key: LockedKey,
        normal_att_root: LockedKey,
        conf_att_root: Option<LockedKey>,
        logical_vault_id: [u8; 16],
        hlc: Arc<HlcClock>,
        seed_if_new: bool,
    ) -> AppResult<Self> {
        let conn = vault_crypto::open_live_encrypted_connection(db_path, gen_key.as_bytes())?;
        let mut db = Self {
            conn,
            db_path: db_path.to_path_buf(),
            vault_dir: vault_dir.to_path_buf(),
            gen_name,
            gen_key,
            normal_att_root,
            conf_att_root,
            logical_vault_id,
            hlc,
        };
        db.init_schema()?;
        if seed_if_new {
            let store_id = blob_store::ensure_store_initialized(vault_dir)?;
            db.register_store_id(&store_id)?;
            db.seed_if_empty()?;
        }
        Ok(db)
    }

    pub fn domain_keys(&self, space_id: &str, is_confidential: bool) -> AppResult<DomainAttachmentKeys> {
        let prot = u8::from(is_confidential);
        let root = if is_confidential {
            self.conf_att_root.as_ref().ok_or(AppError::VaultLocked)?
        } else {
            &self.normal_att_root
        };
        Ok(DomainAttachmentKeys::derive(
            root,
            &self.logical_vault_id,
            space_id,
            prot,
        ))
    }

    pub fn register_store_id(&self, store_id: &str) -> AppResult<()> {
        let now = now_iso();
        self.conn.execute(
            "INSERT OR IGNORE INTO store_registry (store_id, kind, created_at) VALUES (?1, 'local_primary', ?2)",
            rusqlite::params![store_id, now],
        )?;
        Ok(())
    }

    pub fn primary_store_id(&self) -> AppResult<Option<String>> {
        use rusqlite::OptionalExtension;
        let id = self
            .conn
            .prepare_cached(
                "SELECT store_id FROM store_registry WHERE kind = 'local_primary' LIMIT 1",
            )?
            .query_row([], |r| r.get::<_, String>(0))
            .optional()?;
        Ok(id)
    }

    pub fn verify_store_online(&self) -> bool {
        match self.primary_store_id() {
            Ok(Some(expected)) => blob_store::verify_store_marker(&self.vault_dir, &expected).is_ok(),
            Ok(None) => self.vault_dir.join(blob_store::BLOBS_DIR_NAME).is_dir(),
            Err(_) => false,
        }
    }

    pub fn init_schema(&mut self) -> AppResult<()> {
        let user_ver: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap_or(0);
        if user_ver == CURRENT_SCHEMA_VERSION {
            return Ok(());
        }
        if user_ver == 2 {
            self.migrate_v2_to_v3()?;
            self.migrate_v3_to_v4()?;
            return self.migrate_v4_to_v5();
        }
        if user_ver == 3 {
            self.migrate_v3_to_v4()?;
            return self.migrate_v4_to_v5();
        }
        if user_ver == 4 {
            return self.migrate_v4_to_v5();
        }
        if user_ver != 0 {
            return Err(AppError::Integrity(format!(
                "Unsupported database schema version: {user_ver} (expected v{CURRENT_SCHEMA_VERSION})"
            )));
        }

        self.conn.execute_batch(
            "
            BEGIN IMMEDIATE;

            CREATE TABLE IF NOT EXISTS app_settings (
                key TEXT PRIMARY KEY,
                value_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS store_registry (
                store_id TEXT PRIMARY KEY,
                kind TEXT NOT NULL DEFAULT 'local_primary',
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS vault_storage_stats (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                ready_blob_count INTEGER NOT NULL DEFAULT 0,
                ready_plain_bytes INTEGER NOT NULL DEFAULT 0,
                ready_disk_bytes INTEGER NOT NULL DEFAULT 0
            );
            INSERT OR IGNORE INTO vault_storage_stats (id, ready_blob_count, ready_plain_bytes, ready_disk_bytes)
            VALUES (1, 0, 0, 0);

            CREATE TABLE IF NOT EXISTS spaces (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                icon TEXT NOT NULL DEFAULT 'sparkles',
                color TEXT NOT NULL DEFAULT '#2563EB',
                description TEXT NOT NULL DEFAULT '',
                hlc TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS blobs (
                blob_id TEXT PRIMARY KEY,
                space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
                protection INTEGER NOT NULL CHECK (protection IN (0, 1)),
                content_hmac BLOB NOT NULL,
                byte_len INTEGER NOT NULL CHECK (byte_len >= 0),
                disk_len INTEGER NOT NULL CHECK (disk_len >= 0),
                suite_id INTEGER NOT NULL DEFAULT 1,
                wrapped_dek TEXT NOT NULL,
                key_ver INTEGER NOT NULL DEFAULT 1,
                state TEXT NOT NULL DEFAULT 'ready' CHECK (state IN ('staged', 'ready', 'deleting')),
                local_state TEXT NOT NULL DEFAULT 'ready' CHECK (local_state IN ('ready', 'remote_only', 'downloading', 'staged', 'deleting')),
                hlc TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                UNIQUE(space_id, protection, content_hmac)
            );

            CREATE INDEX IF NOT EXISTS idx_blobs_state ON blobs(state);

            -- O(1) Storage stats triggers on `blobs`
            CREATE TRIGGER IF NOT EXISTS trg_blobs_insert_ready
            AFTER INSERT ON blobs
            WHEN NEW.state = 'ready'
            BEGIN
                UPDATE vault_storage_stats
                SET ready_blob_count = ready_blob_count + 1,
                    ready_plain_bytes = ready_plain_bytes + NEW.byte_len,
                    ready_disk_bytes = ready_disk_bytes + NEW.disk_len
                WHERE id = 1;
            END;

            CREATE TRIGGER IF NOT EXISTS trg_blobs_update_ready_in
            AFTER UPDATE OF state ON blobs
            WHEN OLD.state != 'ready' AND NEW.state = 'ready'
            BEGIN
                UPDATE vault_storage_stats
                SET ready_blob_count = ready_blob_count + 1,
                    ready_plain_bytes = ready_plain_bytes + NEW.byte_len,
                    ready_disk_bytes = ready_disk_bytes + NEW.disk_len
                WHERE id = 1;
            END;

            CREATE TRIGGER IF NOT EXISTS trg_blobs_update_ready_out
            AFTER UPDATE OF state ON blobs
            WHEN OLD.state = 'ready' AND NEW.state != 'ready'
            BEGIN
                UPDATE vault_storage_stats
                SET ready_blob_count = MAX(0, ready_blob_count - 1),
                    ready_plain_bytes = MAX(0, ready_plain_bytes - OLD.byte_len),
                    ready_disk_bytes = MAX(0, ready_disk_bytes - OLD.disk_len)
                WHERE id = 1;
            END;

            CREATE TRIGGER IF NOT EXISTS trg_blobs_delete_ready
            AFTER DELETE ON blobs
            WHEN OLD.state = 'ready'
            BEGIN
                UPDATE vault_storage_stats
                SET ready_blob_count = MAX(0, ready_blob_count - 1),
                    ready_plain_bytes = MAX(0, ready_plain_bytes - OLD.byte_len),
                    ready_disk_bytes = MAX(0, ready_disk_bytes - OLD.disk_len)
                WHERE id = 1;
            END;

            CREATE TABLE IF NOT EXISTS file_assets (
                id TEXT PRIMARY KEY,
                space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
                protection INTEGER NOT NULL CHECK (protection IN (0, 1)),
                blob_id TEXT NOT NULL REFERENCES blobs(blob_id) ON DELETE RESTRICT,
                display_name TEXT NOT NULL,
                normalized_name TEXT,
                original_ext TEXT NOT NULL DEFAULT '',
                mime_hint TEXT NOT NULL DEFAULT 'application/octet-stream',
                preview_kind TEXT NOT NULL DEFAULT 'card' CHECK (preview_kind IN ('image', 'text', 'card')),
                origin_zone INTEGER NOT NULL DEFAULT 3,
                hlc TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_file_assets_blob
                ON file_assets(blob_id);

            -- Prefix search index strictly scoped to normal (non-confidential) assets!
            CREATE INDEX IF NOT EXISTS idx_file_assets_picker
                ON file_assets(space_id, normalized_name ASC, id ASC)
                WHERE protection = 0 AND normalized_name IS NOT NULL;

            CREATE TABLE IF NOT EXISTS object_types (
                id TEXT PRIMARY KEY,
                space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
                slug TEXT NOT NULL,
                name TEXT NOT NULL,
                plural_name TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                icon TEXT NOT NULL DEFAULT 'file-text',
                color TEXT NOT NULL DEFAULT '#2563EB',
                layout TEXT NOT NULL DEFAULT 'standard',
                is_builtin INTEGER NOT NULL DEFAULT 0,
                sort_order INTEGER NOT NULL DEFAULT 0,
                properties_schema TEXT NOT NULL DEFAULT '[]',
                schema_hlcs_json TEXT NOT NULL DEFAULT '{}',
                ui_config_json TEXT NOT NULL DEFAULT '{}',
                default_template_id TEXT REFERENCES object_templates(id) ON DELETE SET NULL,
                hlc TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                UNIQUE(space_id, slug)
            );

            CREATE TABLE IF NOT EXISTS objects (
                id TEXT PRIMARY KEY,
                space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
                type_id TEXT NOT NULL REFERENCES object_types(id) ON DELETE RESTRICT,
                title TEXT NOT NULL,
                subtitle TEXT NOT NULL DEFAULT '',
                icon TEXT,
                cover_color TEXT,
                cover_media_id TEXT REFERENCES file_assets(id) ON DELETE SET NULL,
                wide_mode INTEGER NOT NULL DEFAULT 0,
                daily_date TEXT,
                canonical_url TEXT,
                properties_json TEXT NOT NULL DEFAULT '{}',
                prop_hlcs_json TEXT NOT NULL DEFAULT '{}',
                excerpt TEXT NOT NULL DEFAULT '',
                pinned INTEGER NOT NULL DEFAULT 0,
                is_confidential INTEGER NOT NULL DEFAULT 0,
                declassify_epoch INTEGER NOT NULL DEFAULT 0,
                deleted_at TEXT,
                word_count INTEGER NOT NULL DEFAULT 0,
                revision INTEGER NOT NULL DEFAULT 1,
                hlc TEXT NOT NULL DEFAULT '',
                created_day TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE UNIQUE INDEX IF NOT EXISTS idx_objects_space_daily
                ON objects(space_id, daily_date)
                WHERE daily_date IS NOT NULL AND deleted_at IS NULL;

            CREATE INDEX IF NOT EXISTS idx_objects_space_type
                ON objects(space_id, type_id, updated_at DESC)
                WHERE deleted_at IS NULL;

            CREATE INDEX IF NOT EXISTS idx_objects_space_updated
                ON objects(space_id, updated_at DESC)
                WHERE deleted_at IS NULL;

            CREATE INDEX IF NOT EXISTS idx_objects_space_deleted
                ON objects(space_id, updated_at DESC)
                WHERE deleted_at IS NOT NULL;

            CREATE INDEX IF NOT EXISTS idx_objects_space_created_day
                ON objects(space_id, created_day)
                WHERE deleted_at IS NULL;

            CREATE INDEX IF NOT EXISTS idx_objects_space_created_at
                ON objects(space_id, created_at DESC)
                WHERE deleted_at IS NULL;

            CREATE INDEX IF NOT EXISTS idx_objects_cover_media
                ON objects(cover_media_id)
                WHERE cover_media_id IS NOT NULL;

            CREATE INDEX IF NOT EXISTS idx_objects_pinned
                ON objects(space_id, updated_at DESC)
                WHERE pinned = 1 AND deleted_at IS NULL;

            CREATE INDEX IF NOT EXISTS idx_objects_confidential
                ON objects(space_id)
                WHERE is_confidential = 1 AND deleted_at IS NULL;

            CREATE INDEX IF NOT EXISTS idx_objects_space_canonical_url
                ON objects(space_id, canonical_url)
                WHERE canonical_url IS NOT NULL AND deleted_at IS NULL AND is_confidential = 0;

            CREATE TABLE IF NOT EXISTS blocks (
                id TEXT PRIMARY KEY,
                object_id TEXT NOT NULL REFERENCES objects(id) ON DELETE CASCADE,
                position INTEGER NOT NULL,
                sort_key TEXT NOT NULL DEFAULT 'V',
                block_type TEXT NOT NULL DEFAULT 'paragraph',
                content TEXT NOT NULL DEFAULT '',
                props_json TEXT NOT NULL DEFAULT '{}',
                hlc TEXT NOT NULL DEFAULT '',
                placement_hlc TEXT NOT NULL DEFAULT '',
                content_hlc TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_blocks_object_pos
                ON blocks(object_id, position ASC);

            CREATE INDEX IF NOT EXISTS idx_blocks_object_sort
                ON blocks(object_id, sort_key ASC, position ASC);

            CREATE INDEX IF NOT EXISTS idx_blocks_todo
                ON blocks(object_id)
                WHERE block_type = 'todo';

            CREATE INDEX IF NOT EXISTS idx_blocks_attachment
                ON blocks(object_id)
                WHERE block_type IN ('image', 'attachment');

            CREATE TABLE IF NOT EXISTS object_links (
                id TEXT PRIMARY KEY,
                space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
                source_object_id TEXT NOT NULL REFERENCES objects(id) ON DELETE CASCADE,
                target_object_id TEXT NOT NULL REFERENCES objects(id) ON DELETE CASCADE,
                source_block_id TEXT,
                link_kind TEXT NOT NULL DEFAULT 'mention',
                context_snippet TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_links_target ON object_links(target_object_id);
            CREATE INDEX IF NOT EXISTS idx_links_source ON object_links(source_object_id);
            CREATE INDEX IF NOT EXISTS idx_links_space ON object_links(space_id);

            CREATE TABLE IF NOT EXISTS tags (
                id TEXT PRIMARY KEY,
                space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                color TEXT NOT NULL DEFAULT '#6366F1',
                description TEXT NOT NULL DEFAULT '',
                pinned INTEGER NOT NULL DEFAULT 0,
                hlc TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                UNIQUE(space_id, name COLLATE NOCASE)
            );

            CREATE TABLE IF NOT EXISTS object_tags (
                object_id TEXT NOT NULL REFERENCES objects(id) ON DELETE CASCADE,
                tag_id TEXT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
                hlc TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (object_id, tag_id)
            );

            CREATE INDEX IF NOT EXISTS idx_object_tags_tag ON object_tags(tag_id);

            CREATE TABLE IF NOT EXISTS collections (
                id TEXT PRIMARY KEY,
                space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
                type_id TEXT REFERENCES object_types(id) ON DELETE SET NULL,
                name TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                icon TEXT NOT NULL DEFAULT 'layers',
                color TEXT NOT NULL DEFAULT '#0EA5E9',
                hlc TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS collection_objects (
                collection_id TEXT NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
                object_id TEXT NOT NULL REFERENCES objects(id) ON DELETE CASCADE,
                position INTEGER NOT NULL DEFAULT 0,
                hlc TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (collection_id, object_id)
            );

            CREATE INDEX IF NOT EXISTS idx_collection_objects_obj ON collection_objects(object_id);

            CREATE TABLE IF NOT EXISTS saved_queries (
                id TEXT PRIMARY KEY,
                space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                icon TEXT NOT NULL DEFAULT 'filter',
                view_mode TEXT NOT NULL DEFAULT 'list',
                filter_json TEXT NOT NULL DEFAULT '{}',
                hlc TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS object_revisions (
                id TEXT PRIMARY KEY,
                object_id TEXT NOT NULL REFERENCES objects(id) ON DELETE CASCADE,
                revision INTEGER NOT NULL,
                title TEXT NOT NULL,
                subtitle TEXT NOT NULL DEFAULT '',
                properties_json TEXT NOT NULL DEFAULT '{}',
                blocks_json TEXT NOT NULL DEFAULT '[]',
                block_count INTEGER NOT NULL DEFAULT 0,
                is_confidential INTEGER NOT NULL DEFAULT 0,
                is_conflict_backup INTEGER NOT NULL DEFAULT 0,
                conflict_block_ids_json TEXT NOT NULL DEFAULT '[]',
                summary TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_object_revisions_obj
                ON object_revisions(object_id, created_at DESC);

            CREATE TABLE IF NOT EXISTS object_templates (
                id TEXT PRIMARY KEY,
                space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
                type_id TEXT NOT NULL REFERENCES object_types(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                icon TEXT NOT NULL DEFAULT 'file-text',
                default_title TEXT NOT NULL DEFAULT '',
                subtitle TEXT NOT NULL DEFAULT '',
                cover_color TEXT,
                cover_media_id TEXT REFERENCES file_assets(id) ON DELETE SET NULL,
                wide_mode INTEGER NOT NULL DEFAULT 0,
                properties_json TEXT NOT NULL DEFAULT '{}',
                tag_ids_json TEXT NOT NULL DEFAULT '[]',
                collection_ids_json TEXT NOT NULL DEFAULT '[]',
                blocks_json TEXT NOT NULL DEFAULT '[]',
                sort_order INTEGER NOT NULL DEFAULT 0,
                hlc TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_object_templates_space_type
                ON object_templates(space_id, type_id, sort_order ASC);

            CREATE INDEX IF NOT EXISTS idx_object_templates_cover_media
                ON object_templates(cover_media_id)
                WHERE cover_media_id IS NOT NULL;

            -- Structured Typed Asset Reference Tables (FK CASCADE on owner delete, RESTRICT on asset delete)
            CREATE TABLE IF NOT EXISTS gc_candidates (
                asset_id TEXT PRIMARY KEY,
                queued_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS object_asset_refs (
                object_id TEXT NOT NULL REFERENCES objects(id) ON DELETE CASCADE,
                slot_key TEXT NOT NULL,
                asset_id TEXT NOT NULL REFERENCES file_assets(id) ON DELETE RESTRICT,
                hlc TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (object_id, slot_key)
            );
            CREATE INDEX IF NOT EXISTS idx_obj_asset_refs_asset ON object_asset_refs(asset_id);

            CREATE TABLE IF NOT EXISTS revision_asset_refs (
                revision_id TEXT NOT NULL REFERENCES object_revisions(id) ON DELETE CASCADE,
                slot_key TEXT NOT NULL,
                asset_id TEXT NOT NULL REFERENCES file_assets(id) ON DELETE RESTRICT,
                snapshot_name TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (revision_id, slot_key)
            );
            CREATE INDEX IF NOT EXISTS idx_rev_asset_refs_asset ON revision_asset_refs(asset_id);

            CREATE TABLE IF NOT EXISTS template_asset_refs (
                template_id TEXT NOT NULL REFERENCES object_templates(id) ON DELETE CASCADE,
                slot_key TEXT NOT NULL,
                asset_id TEXT NOT NULL REFERENCES file_assets(id) ON DELETE RESTRICT,
                PRIMARY KEY (template_id, slot_key)
            );
            CREATE INDEX IF NOT EXISTS idx_tpl_asset_refs_asset ON template_asset_refs(asset_id);

            -- Automatic GC candidate queueing triggers on reference detachment or owner cascade
            CREATE TRIGGER IF NOT EXISTS trg_obj_asset_ref_del
            AFTER DELETE ON object_asset_refs
            BEGIN
                INSERT OR IGNORE INTO gc_candidates (asset_id, queued_at)
                VALUES (OLD.asset_id, datetime('now'));
            END;

            CREATE TRIGGER IF NOT EXISTS trg_obj_asset_ref_upd
            AFTER UPDATE OF asset_id ON object_asset_refs
            WHEN OLD.asset_id != NEW.asset_id
            BEGIN
                INSERT OR IGNORE INTO gc_candidates (asset_id, queued_at)
                VALUES (OLD.asset_id, datetime('now'));
            END;

            CREATE TRIGGER IF NOT EXISTS trg_rev_asset_ref_del
            AFTER DELETE ON revision_asset_refs
            BEGIN
                INSERT OR IGNORE INTO gc_candidates (asset_id, queued_at)
                VALUES (OLD.asset_id, datetime('now'));
            END;

            CREATE TRIGGER IF NOT EXISTS trg_tpl_asset_ref_del
            AFTER DELETE ON template_asset_refs
            BEGIN
                INSERT OR IGNORE INTO gc_candidates (asset_id, queued_at)
                VALUES (OLD.asset_id, datetime('now'));
            END;

            -- E2EE Delta Sync Change Journal (Tombstones & Upserts ordered by monotonic `seq`)
            CREATE TABLE IF NOT EXISTS sync_change_log (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                entity_type TEXT NOT NULL,
                entity_id TEXT NOT NULL,
                space_id TEXT,
                op TEXT NOT NULL CHECK (op IN ('upsert', 'delete')),
                hlc TEXT NOT NULL,
                UNIQUE(entity_type, entity_id)
            );

            -- Triple FTS5 engines (rowid mirrors `objects.rowid`; zero file body text ever enters FTS5!)
            CREATE VIRTUAL TABLE IF NOT EXISTS objects_fts_trigram USING fts5(
                object_id UNINDEXED,
                space_id UNINDEXED,
                title,
                subtitle,
                body,
                tokenize = 'trigram'
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS objects_fts_unicode USING fts5(
                object_id UNINDEXED,
                space_id UNINDEXED,
                title,
                subtitle,
                body,
                tokenize = 'unicode61 remove_diacritics 2'
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS objects_fts_unigram USING fts5(
                object_id UNINDEXED,
                space_id UNINDEXED,
                title,
                subtitle,
                body,
                tokenize = 'ascii'
            );

            -- E2EE v3 Post-Quantum Sync Engine Tables (Outbox, Causal Tombstones, Inbox, Member Registry, Receipts)
            CREATE TABLE IF NOT EXISTS sync_vault_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                sync_vault_id_hex TEXT NOT NULL,
                root_trust_pubkey_b64 TEXT NOT NULL,
                local_device_id TEXT NOT NULL,
                writer_ord INTEGER NOT NULL DEFAULT 1,
                next_op_seq INTEGER NOT NULL DEFAULT 1,
                current_key_epoch INTEGER NOT NULL DEFAULT 1,
                recovery_epoch INTEGER NOT NULL DEFAULT 1,
                recovery_kem_pubkey_b64 TEXT NOT NULL DEFAULT '',
                recovery_admin_pubkey_b64 TEXT NOT NULL DEFAULT '',
                wrapped_device_sign_sk TEXT NOT NULL DEFAULT '',
                wrapped_device_admin_sk TEXT NOT NULL DEFAULT '',
                wrapped_device_kem_seed TEXT NOT NULL DEFAULT '',
                last_verified_head_seq INTEGER NOT NULL DEFAULT 0,
                last_verified_head_hash TEXT NOT NULL DEFAULT '',
                min_checkpoint_seq INTEGER NOT NULL DEFAULT 0,
                quarantined_reason TEXT,
                worker_endpoint TEXT NOT NULL DEFAULT '',
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS sync_members (
                device_id TEXT PRIMARY KEY,
                display_name TEXT NOT NULL,
                platform TEXT NOT NULL,
                writer_ord INTEGER NOT NULL,
                sign_pubkey_b64 TEXT NOT NULL,
                admin_pubkey_b64 TEXT NOT NULL,
                kem_pubkey_b64 TEXT NOT NULL,
                status TEXT NOT NULL CHECK (status IN ('active', 'revoked')),
                added_at_seq INTEGER NOT NULL DEFAULT 0,
                revoked_at_seq INTEGER,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS sync_epoch_keys (
                key_epoch INTEGER NOT NULL,
                protection INTEGER NOT NULL CHECK (protection IN (0, 1)),
                wrapped_kek_local TEXT NOT NULL,
                created_at TEXT NOT NULL,
                PRIMARY KEY (key_epoch, protection)
            );

            CREATE TABLE IF NOT EXISTS sync_outbox (
                writer_id TEXT NOT NULL,
                op_seq INTEGER NOT NULL,
                edit_id TEXT NOT NULL,
                protection INTEGER NOT NULL CHECK (protection IN (0, 1)),
                entity_type TEXT NOT NULL,
                entity_id TEXT NOT NULL,
                space_id TEXT,
                op_kind TEXT NOT NULL,
                op_hlc TEXT NOT NULL,
                observed_hlc TEXT NOT NULL DEFAULT '',
                op_secret_nonce_b64 TEXT NOT NULL,
                op_commitment_hex TEXT NOT NULL,
                payload_enc TEXT NOT NULL,
                blob_deps_json TEXT NOT NULL DEFAULT '[]',
                published_commit_seq INTEGER,
                created_at TEXT NOT NULL,
                PRIMARY KEY (writer_id, op_seq)
            );
            CREATE INDEX IF NOT EXISTS idx_sync_outbox_pending
                ON sync_outbox(op_seq ASC)
                WHERE published_commit_seq IS NULL;

            CREATE TABLE IF NOT EXISTS sync_tombstones (
                entity_type TEXT NOT NULL,
                entity_id TEXT NOT NULL,
                space_id TEXT,
                observed_frontier_hlc TEXT NOT NULL,
                deleted_hlc TEXT NOT NULL,
                op_id TEXT NOT NULL,
                created_at TEXT NOT NULL,
                PRIMARY KEY (entity_type, entity_id)
            );

            CREATE TABLE IF NOT EXISTS sync_inbox (
                commit_seq INTEGER NOT NULL,
                protection INTEGER NOT NULL CHECK (protection IN (0, 1)),
                pack_id TEXT NOT NULL,
                writer_id TEXT NOT NULL,
                key_epoch INTEGER NOT NULL,
                merkle_root_hex TEXT NOT NULL,
                ciphertext BLOB NOT NULL,
                state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'applied', 'quarantined')),
                error_detail TEXT,
                received_at TEXT NOT NULL,
                PRIMARY KEY (commit_seq, protection, pack_id)
            );

            CREATE TABLE IF NOT EXISTS sync_receipts (
                device_id TEXT PRIMARY KEY,
                normal_applied_seq INTEGER NOT NULL DEFAULT 0,
                conf_applied_seq INTEGER NOT NULL DEFAULT 0,
                head_hash TEXT NOT NULL DEFAULT '',
                signature_b64 TEXT NOT NULL DEFAULT '',
                updated_at TEXT NOT NULL
            );

            PRAGMA user_version = 5;
            COMMIT;
            ",
        )?;
        Ok(())
    }

    fn migrate_v2_to_v3(&mut self) -> AppResult<()> {
        self.conn.execute_batch(
            "
            BEGIN IMMEDIATE;
            ALTER TABLE object_types ADD COLUMN default_template_id TEXT REFERENCES object_templates(id) ON DELETE SET NULL;
            ALTER TABLE object_templates ADD COLUMN cover_color TEXT;
            ALTER TABLE object_templates ADD COLUMN cover_media_id TEXT REFERENCES file_assets(id) ON DELETE SET NULL;
            ALTER TABLE object_templates ADD COLUMN wide_mode INTEGER NOT NULL DEFAULT 0;
            ALTER TABLE object_templates ADD COLUMN tag_ids_json TEXT NOT NULL DEFAULT '[]';
            ALTER TABLE object_templates ADD COLUMN collection_ids_json TEXT NOT NULL DEFAULT '[]';
            ALTER TABLE object_templates ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0;
            CREATE INDEX IF NOT EXISTS idx_object_templates_cover_media
                ON object_templates(cover_media_id)
                WHERE cover_media_id IS NOT NULL;
            PRAGMA user_version = 3;
            COMMIT;
            ",
        )?;
        Ok(())
    }

    fn migrate_v3_to_v4(&mut self) -> AppResult<()> {
        self.conn.execute_batch("BEGIN IMMEDIATE;")?;
        let res = (|| -> AppResult<()> {
            let has_col: bool = {
                let mut stmt = self.conn.prepare("PRAGMA table_info(objects)")?;
                let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
                let mut found = false;
                for name in rows {
                    if name? == "canonical_url" {
                        found = true;
                        break;
                    }
                }
                found
            };
            if !has_col {
                self.conn
                    .execute("ALTER TABLE objects ADD COLUMN canonical_url TEXT", [])?;
            }
            self.conn.execute(
                "CREATE INDEX IF NOT EXISTS idx_objects_space_canonical_url
                 ON objects(space_id, canonical_url)
                 WHERE canonical_url IS NOT NULL AND deleted_at IS NULL AND is_confidential = 0",
                [],
            )?;

            // Ensure built-in `highlight` type exists in every space
            let space_ids: Vec<String> = {
                let mut stmt = self.conn.prepare("SELECT id FROM spaces")?;
                let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
                let mut out = Vec::new();
                for r in rows {
                    out.push(r?);
                }
                out
            };
            for sid in space_ids {
                Self::ensure_highlight_type_for_space_conn(&self.conn, &sid)?;
            }

            // Backfill `canonical_url` for all existing non-confidential Weblinks
            let weblinks: Vec<(String, String)> = {
                let mut stmt = self.conn.prepare(
                    "SELECT o.id, o.properties_json
                     FROM objects o
                     JOIN object_types ot ON ot.id = o.type_id
                     WHERE ot.slug = 'weblink' AND o.is_confidential = 0",
                )?;
                let rows = stmt.query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?;
                let mut out = Vec::new();
                for r in rows {
                    out.push(r?);
                }
                out
            };
            {
                let mut upd = self
                    .conn
                    .prepare("UPDATE objects SET canonical_url = ?1 WHERE id = ?2")?;
                for (oid, raw_props) in weblinks {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw_props)
                        && let Some(raw_url) = val.get("url").and_then(|v| v.as_str())
                        && let Some(canon) = crate::weblink::canonical_compare_url(raw_url)
                    {
                        upd.execute(rusqlite::params![canon, oid])?;
                    }
                }
            }

            self.conn.execute_batch("PRAGMA user_version = 4;")?;
            Ok(())
        })();

        match res {
            Ok(()) => {
                self.conn.execute_batch("COMMIT;")?;
                Ok(())
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK;");
                Err(e)
            }
        }
    }

    fn migrate_v4_to_v5(&mut self) -> AppResult<()> {
        self.conn.execute_batch(
            "
            BEGIN IMMEDIATE;
            ALTER TABLE blobs ADD COLUMN local_state TEXT NOT NULL DEFAULT 'ready';
            ALTER TABLE object_types ADD COLUMN schema_hlcs_json TEXT NOT NULL DEFAULT '{}';
            ALTER TABLE objects ADD COLUMN declassify_epoch INTEGER NOT NULL DEFAULT 0;
            ALTER TABLE blocks ADD COLUMN placement_hlc TEXT NOT NULL DEFAULT '';
            ALTER TABLE blocks ADD COLUMN content_hlc TEXT NOT NULL DEFAULT '';
            UPDATE blocks SET placement_hlc = hlc, content_hlc = hlc WHERE placement_hlc = '';
            ALTER TABLE object_revisions ADD COLUMN conflict_block_ids_json TEXT NOT NULL DEFAULT '[]';

            CREATE TABLE IF NOT EXISTS sync_vault_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                sync_vault_id_hex TEXT NOT NULL,
                root_trust_pubkey_b64 TEXT NOT NULL,
                local_device_id TEXT NOT NULL,
                writer_ord INTEGER NOT NULL DEFAULT 1,
                next_op_seq INTEGER NOT NULL DEFAULT 1,
                current_key_epoch INTEGER NOT NULL DEFAULT 1,
                recovery_epoch INTEGER NOT NULL DEFAULT 1,
                recovery_kem_pubkey_b64 TEXT NOT NULL DEFAULT '',
                recovery_admin_pubkey_b64 TEXT NOT NULL DEFAULT '',
                wrapped_device_sign_sk TEXT NOT NULL DEFAULT '',
                wrapped_device_admin_sk TEXT NOT NULL DEFAULT '',
                wrapped_device_kem_seed TEXT NOT NULL DEFAULT '',
                last_verified_head_seq INTEGER NOT NULL DEFAULT 0,
                last_verified_head_hash TEXT NOT NULL DEFAULT '',
                min_checkpoint_seq INTEGER NOT NULL DEFAULT 0,
                quarantined_reason TEXT,
                worker_endpoint TEXT NOT NULL DEFAULT '',
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS sync_members (
                device_id TEXT PRIMARY KEY,
                display_name TEXT NOT NULL,
                platform TEXT NOT NULL,
                writer_ord INTEGER NOT NULL,
                sign_pubkey_b64 TEXT NOT NULL,
                admin_pubkey_b64 TEXT NOT NULL,
                kem_pubkey_b64 TEXT NOT NULL,
                status TEXT NOT NULL CHECK (status IN ('active', 'revoked')),
                added_at_seq INTEGER NOT NULL DEFAULT 0,
                revoked_at_seq INTEGER,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS sync_epoch_keys (
                key_epoch INTEGER NOT NULL,
                protection INTEGER NOT NULL CHECK (protection IN (0, 1)),
                wrapped_kek_local TEXT NOT NULL,
                created_at TEXT NOT NULL,
                PRIMARY KEY (key_epoch, protection)
            );
            CREATE TABLE IF NOT EXISTS sync_outbox (
                writer_id TEXT NOT NULL,
                op_seq INTEGER NOT NULL,
                edit_id TEXT NOT NULL,
                protection INTEGER NOT NULL CHECK (protection IN (0, 1)),
                entity_type TEXT NOT NULL,
                entity_id TEXT NOT NULL,
                space_id TEXT,
                op_kind TEXT NOT NULL,
                op_hlc TEXT NOT NULL,
                observed_hlc TEXT NOT NULL DEFAULT '',
                op_secret_nonce_b64 TEXT NOT NULL,
                op_commitment_hex TEXT NOT NULL,
                payload_enc TEXT NOT NULL,
                blob_deps_json TEXT NOT NULL DEFAULT '[]',
                published_commit_seq INTEGER,
                created_at TEXT NOT NULL,
                PRIMARY KEY (writer_id, op_seq)
            );
            CREATE INDEX IF NOT EXISTS idx_sync_outbox_pending
                ON sync_outbox(op_seq ASC)
                WHERE published_commit_seq IS NULL;
            CREATE TABLE IF NOT EXISTS sync_tombstones (
                entity_type TEXT NOT NULL,
                entity_id TEXT NOT NULL,
                space_id TEXT,
                observed_frontier_hlc TEXT NOT NULL,
                deleted_hlc TEXT NOT NULL,
                op_id TEXT NOT NULL,
                created_at TEXT NOT NULL,
                PRIMARY KEY (entity_type, entity_id)
            );
            CREATE TABLE IF NOT EXISTS sync_inbox (
                commit_seq INTEGER NOT NULL,
                protection INTEGER NOT NULL CHECK (protection IN (0, 1)),
                pack_id TEXT NOT NULL,
                writer_id TEXT NOT NULL,
                key_epoch INTEGER NOT NULL,
                merkle_root_hex TEXT NOT NULL,
                ciphertext BLOB NOT NULL,
                state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'applied', 'quarantined')),
                error_detail TEXT,
                received_at TEXT NOT NULL,
                PRIMARY KEY (commit_seq, protection, pack_id)
            );
            CREATE TABLE IF NOT EXISTS sync_receipts (
                device_id TEXT PRIMARY KEY,
                normal_applied_seq INTEGER NOT NULL DEFAULT 0,
                conf_applied_seq INTEGER NOT NULL DEFAULT 0,
                head_hash TEXT NOT NULL DEFAULT '',
                signature_b64 TEXT NOT NULL DEFAULT '',
                updated_at TEXT NOT NULL
            );

            PRAGMA user_version = 5;
            COMMIT;
            ",
        )?;
        Ok(())
    }
}
