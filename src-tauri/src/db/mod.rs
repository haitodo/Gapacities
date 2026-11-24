mod calendar;
mod helpers;
mod media;
mod objects;
mod revisions;
mod search;
mod seed;
mod spaces;
mod taxonomy;

pub use helpers::{
    decrypt_field_if_encrypted, decrypt_field_or_placeholder, encrypt_field_if_conf,
    extract_mention_ids, format_daily_title, local_today_ymd, new_id, now_iso,
    rekey_confidential_db_conn, strip_inline_markdown, strip_mention_markup,
};
pub use search::{normalize_search_text, rebuild_object_fts_conn, to_unigram_hex};
pub use taxonomy::replace_inline_tag_tokens;

use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::error::{AppError, AppResult};
use crate::vault_crypto::{self, LockedKey};

pub struct Database {
    pub conn: Connection,
    pub db_path: PathBuf,
    pub vault_dir: PathBuf,
    pub gen_name: String,
    pub gen_key: LockedKey,
    pub media_key: LockedKey,
}

impl Database {
    /// Open an encrypted SQLite3 Multiple Ciphers (ChaCha20-Poly1305) vault generation.
    pub fn open_encrypted(
        vault_dir: &Path,
        db_path: &Path,
        gen_name: String,
        gen_key: LockedKey,
        media_key: LockedKey,
        seed_if_new: bool,
    ) -> AppResult<Self> {
        let conn = vault_crypto::open_live_encrypted_connection(db_path, gen_key.as_bytes())?;
        let mut db = Self {
            conn,
            db_path: db_path.to_path_buf(),
            vault_dir: vault_dir.to_path_buf(),
            gen_name,
            gen_key,
            media_key,
        };
        db.init_schema()?;
        if seed_if_new {
            db.seed_if_empty()?;
        }
        Ok(db)
    }

    pub fn init_schema(&mut self) -> AppResult<()> {
        const CURRENT_SCHEMA_VERSION: i64 = 1;
        let user_ver: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap_or(0);
        if user_ver == CURRENT_SCHEMA_VERSION {
            return Ok(());
        }
        if user_ver > CURRENT_SCHEMA_VERSION {
            return Err(AppError::Integrity(format!(
                "Unsupported newer database schema version: {user_ver}"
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

            CREATE TABLE IF NOT EXISTS spaces (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                icon TEXT NOT NULL DEFAULT 'sparkles',
                color TEXT NOT NULL DEFAULT '#2563EB',
                description TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS media_assets (
                id TEXT PRIMARY KEY,
                space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
                filename TEXT NOT NULL,
                mime_type TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                sha256 TEXT NOT NULL,
                created_at TEXT NOT NULL,
                UNIQUE(space_id, sha256)
            );

            CREATE INDEX IF NOT EXISTS idx_media_assets_sha
                ON media_assets(sha256);

            CREATE TABLE IF NOT EXISTS object_types (
                id TEXT PRIMARY KEY,
                space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
                slug TEXT NOT NULL,
                name TEXT NOT NULL,
                plural_name TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                icon TEXT NOT NULL DEFAULT 'file-text',
                color TEXT NOT NULL DEFAULT '#2563EB',
                default_layout TEXT NOT NULL DEFAULT 'standard',
                is_builtin INTEGER NOT NULL DEFAULT 0,
                sort_order INTEGER NOT NULL DEFAULT 0,
                properties_schema TEXT NOT NULL DEFAULT '[]',
                ui_config_json TEXT NOT NULL DEFAULT '{}',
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
                cover_media_id TEXT REFERENCES media_assets(id) ON DELETE SET NULL,
                layout TEXT NOT NULL DEFAULT 'standard',
                wide_mode INTEGER NOT NULL DEFAULT 0,
                daily_date TEXT,
                properties_json TEXT NOT NULL DEFAULT '{}',
                excerpt TEXT NOT NULL DEFAULT '',
                pinned INTEGER NOT NULL DEFAULT 0,
                is_confidential INTEGER NOT NULL DEFAULT 0,
                deleted_at TEXT,
                word_count INTEGER NOT NULL DEFAULT 0,
                revision INTEGER NOT NULL DEFAULT 1,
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

            CREATE TABLE IF NOT EXISTS blocks (
                id TEXT PRIMARY KEY,
                object_id TEXT NOT NULL REFERENCES objects(id) ON DELETE CASCADE,
                position INTEGER NOT NULL,
                block_type TEXT NOT NULL DEFAULT 'paragraph',
                content TEXT NOT NULL DEFAULT '',
                props_json TEXT NOT NULL DEFAULT '{}',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_blocks_object_pos
                ON blocks(object_id, position ASC);

            CREATE INDEX IF NOT EXISTS idx_blocks_todo
                ON blocks(object_id)
                WHERE block_type = 'todo';

            CREATE INDEX IF NOT EXISTS idx_blocks_image
                ON blocks(object_id)
                WHERE block_type = 'image';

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
                created_at TEXT NOT NULL,
                UNIQUE(space_id, name COLLATE NOCASE)
            );

            CREATE TABLE IF NOT EXISTS object_tags (
                object_id TEXT NOT NULL REFERENCES objects(id) ON DELETE CASCADE,
                tag_id TEXT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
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
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS collection_objects (
                collection_id TEXT NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
                object_id TEXT NOT NULL REFERENCES objects(id) ON DELETE CASCADE,
                position INTEGER NOT NULL DEFAULT 0,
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
                properties_json TEXT NOT NULL DEFAULT '{}',
                blocks_json TEXT NOT NULL DEFAULT '[]',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_object_templates_space_type
                ON object_templates(space_id, type_id);

            -- Triple FTS5 engines (rowid always mirrors `objects.rowid` for O(log N) deletes & PK joins):
            -- 1. trigram: Japanese/CJK substring + snippet extraction (>= 3 chars)
            -- 2. unicode61: English/Latin word prefix + snippet extraction
            -- 3. unigram (NFKC hex codepoints): 1-2 char & multi-word Japanese/CJK + full/half-width normalized O(log N) search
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

            PRAGMA user_version = 1;
            COMMIT;
            ",
        )?;
        Ok(())
    }
}
