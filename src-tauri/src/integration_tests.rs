use crate::models::*;
use crate::{backup, blob_store, commands::VaultRuntime, db, error::AppError, is_allowed_webview_url, security};
use serde_json::json;
use url::Url;

fn temp_vault(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("gapacities_test_{}_{}", name, db::new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn webview_navigation_allowlist_blocks_external_origins() {
    assert!(is_allowed_webview_url(&Url::parse("https://tauri.localhost/index.html").unwrap()));
    assert!(is_allowed_webview_url(&Url::parse("http://tauri.localhost/").unwrap()));
    assert!(is_allowed_webview_url(&Url::parse("tauri://localhost/").unwrap()));
    assert!(!is_allowed_webview_url(&Url::parse("https://example.com/").unwrap()));
    assert!(!is_allowed_webview_url(&Url::parse("file:///C:/Windows/win.ini").unwrap()));
    assert!(!is_allowed_webview_url(&Url::parse("javascript:alert(1)").unwrap()));
}

#[test]
fn full_db_chacha20_encryption_and_external_cas_blob_zero_plaintext_on_disk() {
    let dir = temp_vault("full_db_enc");
    let sentinel = "UNIQUE_PLAINTEXT_SENTINEL_CHACHA20_998877";
    let png_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 9, 8, 7, 6];
    let expected_sha = security::sha256_hex(png_bytes);

    let (db_path, asset_id) = {
        let mut rt = VaultRuntime::open(&dir).unwrap();
        let sec = rt.security_status().unwrap();
        assert_eq!(sec.db_encryption_cipher, "ChaCha20-Poly1305");
        assert_eq!(sec.protection_mode, "dpapi");
        assert!(!sec.has_recovery_key);

        let boot = rt.db().unwrap().get_bootstrap(None, None).unwrap();
        let space_id = boot.active_space.id;
        let page_type = boot
            .object_types
            .iter()
            .find(|t| t.slug == "page")
            .unwrap()
            .id
            .clone();

        let asset = rt
            .db_mut()
            .unwrap()
            .store_image_asset(&space_id, "secret_pic.png", png_bytes)
            .unwrap();
        assert_eq!(asset.sha256, expected_sha);

        rt.db_mut()
            .unwrap()
            .create_object(
                CreateObjectInput {
                    space_id,
                    type_id: page_type,
                    title: sentinel.into(),
                    subtitle: Some("Subtle subtitle".into()),
                    icon: None,
                    cover_color: None,
                    cover_media_id: Some(asset.id.clone()),
                    daily_date: None,
                    properties: None,
                    tag_ids: None,
                    collection_ids: None,
                    initial_blocks: Some(vec![BlockInput {
                        id: None,
                        block_type: "paragraph".into(),
                        content: format!("Body with {sentinel}"),
                        props: json!({}),
                    }]),
                },
                None,
            )
            .unwrap();

        // Verify zero plaintext image files exist under vault/media/
        assert!(
            !dir.join("media").exists(),
            "Encrypted CAS blob storage must NOT write plaintext image files to vault/media/"
        );
        // Verify encrypted CAS blob exists under vault/blobs/<prefix>/<sha256>.gblob and has ZERO plaintext PNG header!
        let gblob_path = blob_store::blob_path(&dir, &expected_sha).unwrap();
        assert!(gblob_path.is_file(), "CAS .gblob file must exist on disk");
        let raw_gblob = std::fs::read(&gblob_path).unwrap();
        assert!(raw_gblob.starts_with(b"GBLB"));
        assert!(
            !raw_gblob.windows(png_bytes.len()).any(|w| w == png_bytes),
            "Encrypted .gblob must contain ZERO plaintext image bytes"
        );
        (rt.db().unwrap().db_path.clone(), asset.id)
    };

    // Raw DB bytes must NOT start with SQLite magic header and must NOT contain sentinel or raw PNG bytes!
    let raw_db = std::fs::read(&db_path).unwrap();
    assert!(!raw_db.starts_with(b"SQLite format 3\0"));
    assert!(
        !raw_db
            .windows(sentinel.len())
            .any(|w| w == sentinel.as_bytes()),
        "Raw encrypted DB must contain ZERO plaintext sentinel bytes"
    );
    assert!(
        !raw_db.windows(png_bytes.len()).any(|w| w == png_bytes),
        "Raw encrypted DB must NOT embed plaintext image bytes"
    );

    // Check WAL file if present
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = std::path::PathBuf::from(wal_os);
    if wal_path.is_file() {
        let raw_wal = std::fs::read(&wal_path).unwrap();
        assert!(
            !raw_wal
                .windows(sentinel.len())
                .any(|w| w == sentinel.as_bytes()),
            "Raw encrypted WAL must contain ZERO plaintext sentinel bytes"
        );
    }

    // Reopen and verify external CAS blob & note decrypt cleanly via DPAPI-derived media key
    {
        let mut rt2 = VaultRuntime::open(&dir).unwrap();
        let loaded = rt2.db().unwrap().load_image_asset(&asset_id).unwrap();
        assert_eq!(loaded.sha256, expected_sha);
        let (_, mime, _, _, raw_bytes) = rt2.db().unwrap().load_image_bytes(&asset_id).unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(raw_bytes, png_bytes);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_factor_dpapi_argon2id_lock_closes_db_and_reopens_cleanly() {
    let dir = temp_vault("two_factor_2fa");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    let sec = rt
        .enable_passphrase("Ultra2FAPassphrase2026!", 10, Some("two_factor"))
        .unwrap();
    assert_eq!(sec.protection_mode, "two_factor");
    assert!(sec.passphrase_enabled && !sec.is_locked);
    assert!(rt.db.is_some());

    // Lock MUST drop SQLite Connection (`db == None`) and zeroize all RAM keys!
    rt.lock();
    assert!(rt.db.is_none(), "Locking vault must close SQLite connection immediately");
    assert!(rt.crypto.vmk().is_none());
    assert!(rt.crypto.dek().is_none());
    assert!(rt.db().is_err());

    // Wrong passphrase fails and increments persisted counter
    assert!(rt.unlock("WrongPass1!").is_err());
    assert!(rt.unlock("WrongPass2!").is_err());
    assert!(rt.unlock("WrongPass3!").is_err());
    drop(rt);

    // Reopen in fresh runtime -> starts LOCKED (DB closed!) and retains lockout state
    let mut rt2 = VaultRuntime::open(&dir).unwrap();
    assert!(rt2.db.is_none());
    assert_eq!(rt2.crypto.failed_attempts, 3);
    assert!(matches!(
        rt2.unlock("Ultra2FAPassphrase2026!"),
        Err(AppError::RateLimited(_))
    ));

    // Simulate lockout expiration and unlock cleanly with 2FA (DPAPI x Argon2id)
    rt2.crypto.lockout_until_epoch = None;
    let unlocked = rt2.unlock("Ultra2FAPassphrase2026!").unwrap();
    assert!(!unlocked.is_locked);
    assert_eq!(unlocked.protection_mode, "two_factor");
    assert!(rt2.db.is_some());
    assert_eq!(rt2.crypto.failed_attempts, 0);

    drop(rt2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn envelope_v4_passphrase_rotation_and_offline_recovery_key_survive_dpapi_loss() {
    let dir = temp_vault("env_v4_recovery");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    rt.enable_passphrase("InitialStrongPass2026!", 15, Some("two_factor"))
        .unwrap();

    // Generate 160-bit offline Recovery Key
    let rec_key = rt.generate_recovery_key().unwrap();
    assert!(rt.security_status().unwrap().has_recovery_key);

    // Store a confidential note and an image so we verify all keys survive passphrase rotation AND recovery
    let dek = rt.crypto.dek().copied();
    let boot = rt.db().unwrap().get_bootstrap(None, dek.as_ref()).unwrap();
    let space_id = boot.active_space.id;
    let page_type = boot
        .object_types
        .iter()
        .find(|t| t.slug == "page")
        .unwrap()
        .id
        .clone();
    let png_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 7, 7, 7, 7];
    let img = rt
        .db_mut()
        .unwrap()
        .store_image_asset(&space_id, "rec_test.png", png_bytes)
        .unwrap();
    let obj = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type,
                title: "Must Survive Recovery".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: Some(img.id.clone()),
                daily_date: None,
                properties: None,
                tag_ids: None,
                collection_ids: None,
                initial_blocks: Some(vec![BlockInput {
                    id: None,
                    block_type: "paragraph".into(),
                    content: "CONFIDENTIAL_SURVIVES_RECOVERY_KEY".into(),
                    props: json!({}),
                }]),
            },
            dek.as_ref(),
        )
        .unwrap();
    rt.db_mut()
        .unwrap()
        .set_object_confidential(&obj.object.id, true, dek.as_ref())
        .unwrap();

    // 1. Rotate passphrase via change_passphrase -> recovery key must remain valid!
    let rotated = rt
        .change_passphrase(
            "InitialStrongPass2026!",
            "RotatedStrongPass2027!",
            20,
            Some("two_factor"),
        )
        .unwrap();
    assert_eq!(rotated.auto_lock_minutes, 20);
    assert!(rotated.has_recovery_key);

    // Lock -> old passphrase rejected, new passphrase succeeds
    rt.lock();
    assert!(rt.unlock("InitialStrongPass2026!").is_err());
    rt.unlock("RotatedStrongPass2027!").unwrap();

    // 2. Simulate OS reinstall / Windows DPAPI secret corruption while in 2FA mode
    rt.lock();
    rt.envelope.wrapped_device_secret_dpapi_b64 = Some("Y29ycnVwdGVkX2RwYXBpX3NlY3JldA==".into());
    rt.envelope.save(&dir).unwrap();
    drop(rt);

    // Reopen -> passphrase unlock fails because 2FA DPAPI factor is broken
    let mut rt2 = VaultRuntime::open(&dir).unwrap();
    assert!(rt2.security_status().unwrap().has_recovery_key);
    assert!(rt2.unlock("RotatedStrongPass2027!").is_err());

    // 3. Recover vault using offline Recovery Key and set a fresh passphrase!
    let rec_status = rt2
        .recover_with_key(&rec_key, Some("BrandNewPass2028!"), Some("passphrase"))
        .unwrap();
    assert!(!rec_status.is_locked);
    assert_eq!(rec_status.protection_mode, "passphrase");
    assert!(rec_status.has_recovery_key);

    // Verify both confidential object AND external CAS blob still decrypt seamlessly!
    let dek2 = rt2.crypto.dek().copied();
    let detail = rt2
        .db()
        .unwrap()
        .get_object_detail(&obj.object.id, dek2.as_ref())
        .unwrap();
    assert_eq!(detail.object.title, "Must Survive Recovery");
    assert_eq!(detail.blocks[0].content, "CONFIDENTIAL_SURVIVES_RECOVERY_KEY");
    let (_, _, _, _, img_bytes) = rt2.db().unwrap().load_image_bytes(&img.id).unwrap();
    assert_eq!(img_bytes, png_bytes);

    drop(rt2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fts5_bm25_matches_deep_body_multiword_short_and_nfkc_japanese() {
    let dir = temp_vault("fts5_deep_nfkc");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    let boot = rt.db().unwrap().get_bootstrap(None, None).unwrap();
    let space_id = boot.active_space.id;
    let page_type = boot
        .object_types
        .iter()
        .find(|t| t.slug == "page")
        .unwrap()
        .id
        .clone();

    let filler = "これは先頭220文字の抜粋を十分に超えるための長文ダミーテキストです。".repeat(25);
    let deep_body = format!(
        "{filler}\n深部検索トークン紫陽花暗号機構 標本番号19999\n葉脈の設計ノート\nDeepEnglishNeedleZirconium"
    );

    let obj = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type,
                title: "長文テストドキュメント".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: None,
                tag_ids: None,
                collection_ids: None,
                initial_blocks: Some(vec![BlockInput {
                    id: None,
                    block_type: "paragraph".into(),
                    content: deep_body,
                    props: json!({}),
                }]),
            },
            None,
        )
        .unwrap();

    assert!(!obj.object.excerpt.contains("紫陽花暗号機構"));

    let jp_hits = rt
        .db()
        .unwrap()
        .search_objects(&space_id, "紫陽花暗号機構", 10, None)
        .unwrap();
    let jp_hit = jp_hits.iter().find(|h| h.object_id == obj.object.id).unwrap();
    assert!(jp_hit.score < 0.0);

    let multi = rt
        .db()
        .unwrap()
        .search_objects(&space_id, "設計 暗号", 10, None)
        .unwrap();
    let multi_hit = multi.iter().find(|h| h.object_id == obj.object.id).unwrap();
    assert!(multi_hit.score < 0.0);

    let single = rt
        .db()
        .unwrap()
        .search_objects(&space_id, "葉", 10, None)
        .unwrap();
    let single_hit = single.iter().find(|h| h.object_id == obj.object.id).unwrap();
    assert!(single_hit.score < 0.0);

    let nfkc = rt
        .db()
        .unwrap()
        .search_objects(&space_id, "１９９９９", 10, None)
        .unwrap();
    assert!(nfkc.iter().any(|h| h.object_id == obj.object.id));

    let en_hits = rt
        .db()
        .unwrap()
        .search_objects(&space_id, "DeepEnglishNeedleZirconium", 10, None)
        .unwrap();
    assert!(en_hits.iter().any(|h| h.object_id == obj.object.id && h.score < 0.0));

    let _ = rt.db().unwrap().search_objects(&space_id, "\"\"\"", 10, None).unwrap();

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn single_instance_lock_prevents_concurrent_open_and_releases_on_drop() {
    let dir = temp_vault("single_lock");
    let rt1 = VaultRuntime::open(&dir).unwrap();
    let second = VaultRuntime::open(&dir);
    assert!(matches!(second, Err(AppError::Conflict(_))));
    drop(rt1);

    let rt2 = VaultRuntime::open(&dir).unwrap();
    drop(rt2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn calendar_uses_local_created_day_and_counts_references() {
    let dir = temp_vault("cal_local");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    let boot = rt.db().unwrap().get_bootstrap(None, None).unwrap();
    let space_id = boot.active_space.id;
    let project_type = boot
        .object_types
        .iter()
        .find(|t| t.slug == "project")
        .unwrap()
        .id
        .clone();

    let target_date = "2026-06-15";
    let obj = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: project_type,
                title: "June Milestone".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: Some(json!({ "dueDate": target_date })),
                tag_ids: None,
                collection_ids: None,
                initial_blocks: None,
            },
            None,
        )
        .unwrap();

    rt.db_mut()
        .unwrap()
        .conn
        .execute(
            "UPDATE objects SET created_at = '2026-06-14T20:00:00Z', created_day = ?1 WHERE id = ?2",
            rusqlite::params![target_date, obj.object.id],
        )
        .unwrap();

    let range = rt
        .db()
        .unwrap()
        .get_calendar_range(&space_id, "2026-06-01", "2026-06-30", None)
        .unwrap();
    let june15 = range.iter().find(|d| d.date == target_date).unwrap();
    assert!(june15.created_count >= 1);
    assert!(june15.reference_count >= 1);

    let day = rt
        .db()
        .unwrap()
        .get_calendar_day(&space_id, target_date, None)
        .unwrap();
    assert!(day.created_today.iter().any(|o| o.id == obj.object.id));
    assert!(day.date_references.iter().any(|o| o.id == obj.object.id));

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn confidential_objects_revisions_summary_and_duplicate_have_zero_plaintext_leak() {
    let dir = temp_vault("conf_zero_leak");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    rt.enable_passphrase("UltraSecretPass2026!", 15, Some("passphrase"))
        .unwrap();
    let dek = rt.crypto.dek().copied();

    let boot = rt.db().unwrap().get_bootstrap(None, dek.as_ref()).unwrap();
    let space_id = boot.active_space.id;
    let page_type = boot
        .object_types
        .iter()
        .find(|t| t.slug == "page")
        .unwrap()
        .id
        .clone();

    let target = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type.clone(),
                title: "Public Target".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: None,
                tag_ids: None,
                collection_ids: None,
                initial_blocks: None,
            },
            dek.as_ref(),
        )
        .unwrap();

    let secret_obj = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type,
                title: "TOP_SECRET_TITLE_XYZ".into(),
                subtitle: Some("TOP_SECRET_SUBTITLE_XYZ".into()),
                icon: None,
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: Some(json!({ "secretField": "TOP_SECRET_PROP_XYZ" })),
                tag_ids: None,
                collection_ids: None,
                initial_blocks: Some(vec![
                    BlockInput {
                        id: None,
                        block_type: "paragraph".into(),
                        content: format!(
                            "TOP_SECRET_REV_HISTORY_BODY @[[{}|Public Target]]",
                            target.object.id
                        ),
                        props: json!({}),
                    },
                    BlockInput {
                        id: None,
                        block_type: "toggle".into(),
                        content: "TOP_SECRET_TOGGLE_HEAD".into(),
                        props: json!({
                            "collapsed": false,
                            "details": "TOP_SECRET_TOGGLE_DETAILS_XYZ"
                        }),
                    },
                ]),
            },
            dek.as_ref(),
        )
        .unwrap();

    rt.db_mut()
        .unwrap()
        .save_object_blocks(
            &secret_obj.object.id,
            vec![
                BlockInput {
                    id: Some(secret_obj.blocks[0].id.clone()),
                    block_type: "paragraph".into(),
                    content: format!(
                        "TOP_SECRET_LINK_SNIPPET_2 @[[{}|Public Target]]",
                        target.object.id
                    ),
                    props: json!({}),
                },
                BlockInput {
                    id: Some(secret_obj.blocks[1].id.clone()),
                    block_type: "toggle".into(),
                    content: "TOP_SECRET_TOGGLE_HEAD_2".into(),
                    props: json!({
                        "collapsed": false,
                        "details": "TOP_SECRET_TOGGLE_DETAILS_2"
                    }),
                },
            ],
            None,
            dek.as_ref(),
        )
        .unwrap();

    rt.db_mut()
        .unwrap()
        .set_object_confidential(&secret_obj.object.id, true, dek.as_ref())
        .unwrap();

    let (raw_t, raw_s, raw_p): (String, String, String) = rt
        .db()
        .unwrap()
        .conn
        .query_row(
            "SELECT title, subtitle, properties_json FROM objects WHERE id = ?1",
            rusqlite::params![secret_obj.object.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert!(raw_t.starts_with(security::ENCRYPTED_PREFIX));
    assert!(raw_s.starts_with(security::ENCRYPTED_PREFIX));
    assert!(raw_p.starts_with(security::ENCRYPTED_PREFIX));

    let raw_rev_summary: String = rt
        .db()
        .unwrap()
        .conn
        .query_row(
            "SELECT summary FROM object_revisions WHERE object_id = ?1 LIMIT 1",
            rusqlite::params![secret_obj.object.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(raw_rev_summary, "[Encrypted revision]");

    let raw_link_snip: String = rt
        .db()
        .unwrap()
        .conn
        .query_row(
            "SELECT context_snippet FROM object_links WHERE source_object_id = ?1 LIMIT 1",
            rusqlite::params![secret_obj.object.id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(raw_link_snip.starts_with(security::ENCRYPTED_PREFIX));

    let fts_uni_cnt: i64 = rt
        .db()
        .unwrap()
        .conn
        .query_row(
            "SELECT COUNT(*) FROM objects_fts_unigram WHERE object_id = ?1",
            rusqlite::params![secret_obj.object.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(fts_uni_cnt, 0);

    let dup = rt
        .db_mut()
        .unwrap()
        .duplicate_object(&secret_obj.object.id, dek.as_ref())
        .unwrap();
    assert!(dup.object.is_confidential);
    let raw_dup_title: String = rt
        .db()
        .unwrap()
        .conn
        .query_row(
            "SELECT title FROM objects WHERE id = ?1",
            rusqlite::params![dup.object.id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(raw_dup_title.starts_with(security::ENCRYPTED_PREFIX));

    let detail = rt
        .db()
        .unwrap()
        .get_object_detail(&secret_obj.object.id, dek.as_ref())
        .unwrap();
    assert_eq!(detail.object.title, "TOP_SECRET_TITLE_XYZ");
    assert_eq!(detail.blocks[1].props["details"], "TOP_SECRET_TOGGLE_DETAILS_2");

    let unlocked_search = rt
        .db()
        .unwrap()
        .search_objects(&space_id, "TOP_SECRET_TOGGLE_DETAILS_2", 10, dek.as_ref())
        .unwrap();
    assert!(unlocked_search.iter().any(|h| h.object_id == secret_obj.object.id));

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn gcap_v5_streaming_media_restore_optimistic_lock_revisions_and_recovery_mode() {
    let dir1 = temp_vault("v5_src");
    let dir2 = temp_vault("v5_dst");
    let mut rt = VaultRuntime::open(&dir1).unwrap();
    rt.enable_passphrase("MasterPass2026!", 10, Some("passphrase"))
        .unwrap();
    let dek = rt.crypto.dek().copied();
    let boot = rt.db().unwrap().get_bootstrap(None, dek.as_ref()).unwrap();
    let space_id = boot.active_space.id;
    let page_type = boot
        .object_types
        .iter()
        .find(|t| t.slug == "page")
        .unwrap()
        .id
        .clone();

    let png_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
    let asset = rt
        .db_mut()
        .unwrap()
        .store_image_asset(&space_id, "cover_v5.png", png_bytes)
        .unwrap();
    let obj = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type.clone(),
                title: "Revision & Media Test".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: Some(asset.id.clone()),
                daily_date: None,
                properties: Some(json!({ "status": "Active" })),
                tag_ids: None,
                collection_ids: None,
                initial_blocks: Some(vec![
                    BlockInput {
                        id: None,
                        block_type: "paragraph".into(),
                        content: "Unchanged Block 1".into(),
                        props: json!({}),
                    },
                    BlockInput {
                        id: None,
                        block_type: "paragraph".into(),
                        content: "Editable Block 2".into(),
                        props: json!({}),
                    },
                ]),
            },
            dek.as_ref(),
        )
        .unwrap();

    let rev1 = obj.object.revision;
    let blk1_id = obj.blocks[0].id.clone();
    let blk1_created = obj.blocks[0].created_at.clone();

    let saved = rt
        .db_mut()
        .unwrap()
        .save_object_blocks(
            &obj.object.id,
            vec![
                BlockInput {
                    id: Some(blk1_id.clone()),
                    block_type: "paragraph".into(),
                    content: "Unchanged Block 1".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: Some(obj.blocks[1].id.clone()),
                    block_type: "paragraph".into(),
                    content: "Edited Block 2".into(),
                    props: json!({}),
                },
            ],
            Some(rev1),
            dek.as_ref(),
        )
        .unwrap();
    assert_eq!(saved[0].created_at, blk1_created);

    // Stale revision rejected
    let stale_res = rt.db_mut().unwrap().save_object_blocks(
        &obj.object.id,
        vec![BlockInput {
            id: Some(blk1_id),
            block_type: "paragraph".into(),
            content: "Stale overwrite".into(),
            props: json!({}),
        }],
        Some(rev1),
        dek.as_ref(),
    );
    assert!(matches!(stale_res, Err(AppError::Conflict(_))));

    // Restore revision creates mandatory pre-restore checkpoint too
    let revs_before = rt
        .db()
        .unwrap()
        .list_object_revisions(&obj.object.id, dek.as_ref())
        .unwrap();
    assert_eq!(revs_before.len(), 1);
    let restored = rt
        .db_mut()
        .unwrap()
        .restore_object_revision(&obj.object.id, &revs_before[0].id, dek.as_ref())
        .unwrap();
    assert_eq!(restored.blocks[1].content, "Editable Block 2");
    let revs_after = rt
        .db()
        .unwrap()
        .list_object_revisions(&obj.object.id, dek.as_ref())
        .unwrap();
    assert!(revs_after.len() >= 2);

    // Exporting inside the vault directory MUST be rejected
    let blocked_gcap = dir1.join("inside_vault_blocked.gcap");
    let blocked_nested = dir1.join("new_sub").join("deep").join("nested.gcap");
    let conf_key = rt.crypto.dek().copied().unwrap();
    assert!(matches!(
        backup::export_encrypted_vault(rt.db().unwrap(), &conf_key, &blocked_gcap, "PortablePass2026!"),
        Err(AppError::Validation(_))
    ));
    assert!(matches!(
        backup::export_encrypted_vault(rt.db().unwrap(), &conf_key, &blocked_nested, "PortablePass2026!"),
        Err(AppError::Validation(_))
    ));

    // Create confidential object to verify `.gcap` v5 preserves confidential data + CAS blobs across vaults
    let conf_obj = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type.clone(),
                title: "Portable Confidential Secret".into(),
                subtitle: Some("Conf Sub".into()),
                icon: None,
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: Some(json!({ "classification": "top-secret" })),
                tag_ids: None,
                collection_ids: None,
                initial_blocks: Some(vec![BlockInput {
                    id: None,
                    block_type: "paragraph".into(),
                    content: "CONFIDENTIAL_BODY_MUST_SURVIVE_GCAP_V5".into(),
                    props: json!({}),
                }]),
            },
            dek.as_ref(),
        )
        .unwrap();
    rt.db_mut()
        .unwrap()
        .set_object_confidential(&conf_obj.object.id, true, dek.as_ref())
        .unwrap();

    // Export streaming `.gcap` v5 (DB + external CAS blobs + conf_dek)
    let dir_ext = temp_vault("gcap_ext_exports");
    let gcap_path = dir_ext.join("portable_v5.gcap");
    let sz = backup::export_encrypted_vault(
        rt.db().unwrap(),
        &conf_key,
        &gcap_path,
        "PortablePass2026!",
    )
    .unwrap();
    assert!(sz > 200);
    let raw_gcap = std::fs::read(&gcap_path).unwrap();
    assert_eq!(&raw_gcap[0..8], security::BACKUP_MAGIC);

    // Restore `.gcap` v5 into completely fresh vault dir2 (different VMK, different media_key, different conf_dek!)
    let mut rt_dst = VaultRuntime::open(&dir2).unwrap();
    rt_dst
        .import_encrypted_vault(&gcap_path, "PortablePass2026!")
        .unwrap();
    let restored_img = rt_dst.db().unwrap().load_image_asset(&asset.id).unwrap();
    assert_eq!(restored_img.sha256, asset.sha256);
    let (_, restored_mime, _, _, restored_bytes) = rt_dst.db().unwrap().load_image_bytes(&asset.id).unwrap();
    assert_eq!(restored_mime, "image/png");
    assert_eq!(restored_bytes, png_bytes);

    // Verify confidential object survived cross-vault restore & re-keying!
    let dst_dek = rt_dst.crypto.dek().copied();
    let restored_conf = rt_dst
        .db()
        .unwrap()
        .get_object_detail(&conf_obj.object.id, dst_dek.as_ref())
        .unwrap();
    assert!(restored_conf.object.is_confidential);
    assert_eq!(restored_conf.object.title, "Portable Confidential Secret");
    assert_eq!(
        restored_conf.blocks[0].content,
        "CONFIDENTIAL_BODY_MUST_SURVIVE_GCAP_V5"
    );

    // Create encrypted snapshot, corrupt active live DB, reopen -> MUST enter Recovery Mode & restore cleanly!
    let vmk_dst = rt_dst.crypto.vmk().unwrap().clone();
    let snap = backup::create_atomic_snapshot(rt_dst.db().unwrap(), &vmk_dst, "manual").unwrap();
    assert!(snap.verified);
    let live_db_path = rt_dst.db().unwrap().db_path.clone();
    drop(rt_dst);

    std::fs::write(&live_db_path, b"CORRUPTED_BYTES_NOT_A_VALID_DB").unwrap();
    let mut rt_rec = VaultRuntime::open(&dir2).unwrap();
    let rec_status = rt_rec.security_status().unwrap();
    assert!(rec_status.recovery_mode, "Damaged DB must boot into Recovery Mode");
    assert!(rt_rec.db.is_none());

    let available = backup::list_snapshots(&dir2, rt_rec.active_gen.as_deref()).unwrap();
    assert!(available.iter().any(|s| s.filename == snap.filename));
    rt_rec.restore_snapshot(&snap.filename).unwrap();
    assert!(!rt_rec.security_status().unwrap().recovery_mode);
    let recovered_img = rt_rec.db().unwrap().load_image_asset(&asset.id).unwrap();
    assert_eq!(recovered_img.sha256, asset.sha256);

    // Markdown + JSON export & import roundtrip from external CAS blobs
    let md_dir = dir_ext.join("md_bundle");
    let exp_count =
        backup::export_markdown_bundle(rt.db().unwrap(), &space_id, &md_dir, dek.as_ref())
            .unwrap();
    assert!(exp_count >= 9);
    assert!(md_dir.join("media").exists());
    let imp_report = backup::import_markdown_or_json(
        rt.db_mut().unwrap(),
        &space_id,
        &md_dir,
        dek.as_ref(),
    )
    .unwrap();
    assert_eq!(imp_report.imported_objects, exp_count);

    drop(rt);
    drop(rt_rec);
    let _ = std::fs::remove_dir_all(&dir1);
    let _ = std::fs::remove_dir_all(&dir2);
    let _ = std::fs::remove_dir_all(&dir_ext);
}

#[test]
fn rejects_legacy_gcap_headers_and_enforces_strict_block_aad() {
    let dir = temp_vault("strict_format_and_aad");
    let ext = temp_vault("strict_format_ext");

    // 1. Legacy `GCAP0001` AND `GCAP0004` archives must both be rejected cleanly by v5 reader
    for magic in [b"GCAP0001", b"GCAP0004"] {
        let legacy_path = ext.join(format!("legacy_{}.gcap", std::str::from_utf8(magic).unwrap()));
        let mut fake = magic.to_vec();
        fake.extend_from_slice(&[0u8; 96]);
        std::fs::write(&legacy_path, fake).unwrap();

        let mut rt_check = VaultRuntime::open(&dir).unwrap();
        assert!(matches!(
            rt_check.import_encrypted_vault(&legacy_path, "StrongBackupPass2026!"),
            Err(AppError::Integrity(_))
        ));
    }

    let mut rt = VaultRuntime::open(&dir).unwrap();
    // 2. Strict domain-separated AAD (`{object_id}:block_content`) prevents cross-field ciphertext substitution
    rt.enable_passphrase("UltraSecretPass2026!", 15, Some("passphrase"))
        .unwrap();
    let dek = rt.crypto.dek().copied().unwrap();
    let boot = rt.db().unwrap().get_bootstrap(None, Some(&dek)).unwrap();
    let page_type = boot
        .object_types
        .iter()
        .find(|t| t.slug == "page")
        .unwrap()
        .id
        .clone();
    let obj = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: boot.active_space.id,
                type_id: page_type,
                title: "AAD Title".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: None,
                tag_ids: None,
                collection_ids: None,
                initial_blocks: Some(vec![BlockInput {
                    id: None,
                    block_type: "paragraph".into(),
                    content: "AAD Secret Block".into(),
                    props: json!({}),
                }]),
            },
            Some(&dek),
        )
        .unwrap();
    rt.db_mut()
        .unwrap()
        .set_object_confidential(&obj.object.id, true, Some(&dek))
        .unwrap();

    let enc_title: String = rt
        .db()
        .unwrap()
        .conn
        .query_row(
            "SELECT title FROM objects WHERE id = ?1",
            rusqlite::params![obj.object.id],
            |r| r.get(0),
        )
        .unwrap();
    rt.db_mut()
        .unwrap()
        .conn
        .execute(
            "UPDATE blocks SET content = ?1 WHERE id = ?2",
            rusqlite::params![enc_title, obj.blocks[0].id],
        )
        .unwrap();
    let tampered = rt.db().unwrap().load_blocks(&obj.object.id, Some(&dek));
    assert!(
        matches!(tampered, Err(AppError::Crypto(_))),
        "Cross-field ciphertext swap must fail strict domain-separated AAD verification"
    );

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&ext);
}

#[test]
fn crash_writer_helper() {
    let Ok(dir) = std::env::var("GAPACITIES_CRASH_TEST") else {
        return;
    };
    let path = std::path::PathBuf::from(dir);
    let mut rt = VaultRuntime::open(&path).unwrap();
    let boot = rt.db().unwrap().get_bootstrap(None, None).unwrap();
    let page_type = boot
        .object_types
        .iter()
        .find(|t| t.slug == "page")
        .unwrap()
        .id
        .clone();
    let created = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: boot.active_space.id,
                type_id: page_type,
                title: "Committed Before Crash".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: None,
                tag_ids: None,
                collection_ids: None,
                initial_blocks: Some(vec![BlockInput {
                    id: None,
                    block_type: "paragraph".into(),
                    content: "This committed encrypted write must survive exit(65).".into(),
                    props: json!({}),
                }]),
            },
            None,
        )
        .unwrap();

    let db = rt.db_mut().unwrap();
    db.conn.execute_batch("BEGIN IMMEDIATE;").unwrap();
    db.conn
        .execute(
            "UPDATE objects SET title = 'UNCOMMITTED_GHOST' WHERE id = ?1",
            rusqlite::params![created.object.id],
        )
        .unwrap();
    std::process::exit(65);
}

#[test]
fn true_subprocess_crash_recovery_on_encrypted_wal() {
    let dir = temp_vault("real_crash_wal");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "integration_tests::crash_writer_helper"])
        .env("GAPACITIES_CRASH_TEST", &dir)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(65));

    let mut rt = VaultRuntime::open(&dir).unwrap();
    let health = backup::verify_vault_health(rt.db().unwrap()).unwrap();
    assert!(health.integrity_ok && health.foreign_keys_ok);

    let boot = rt.db().unwrap().get_bootstrap(None, None).unwrap();
    let hits = rt
        .db()
        .unwrap()
        .search_objects(&boot.active_space.id, "Committed Before Crash", 10, None)
        .unwrap();
    assert_eq!(hits.len(), 1);
    let ghost = rt
        .db()
        .unwrap()
        .search_objects(&boot.active_space.id, "UNCOMMITTED_GHOST", 10, None)
        .unwrap();
    assert!(ghost.is_empty(), "Uncommitted write must roll back after crash");

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tag_update_rename_pin_and_inline_sync() {
    let dir = temp_vault("tag_update_sync");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    let boot = rt.db().unwrap().get_bootstrap(None, None).unwrap();
    let space_id = boot.active_space.id;
    let page_type = boot
        .object_types
        .iter()
        .find(|t| t.slug == "page")
        .unwrap()
        .id
        .clone();

    let created_tag = rt
        .db()
        .unwrap()
        .create_tag(CreateTagInput {
            space_id: space_id.clone(),
            name: "#OldTopic".into(),
            color: "#2563EB".into(),
            description: "Initial desc".into(),
            pinned: Some(false),
        })
        .unwrap();
    assert_eq!(created_tag.name, "OldTopic");
    assert!(!created_tag.pinned);

    // Case-insensitive duplicate rejected (enforced by COLLATE NOCASE constraint AND app check)
    let dup_err = rt.db().unwrap().create_tag(CreateTagInput {
        space_id: space_id.clone(),
        name: "oldtopic".into(),
        color: "#10B981".into(),
        description: String::new(),
        pinned: None,
    });
    assert!(matches!(dup_err, Err(AppError::Conflict(_))));

    let obj = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type,
                title: "Tag Rename Target".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: None,
                tag_ids: Some(vec![created_tag.id.clone()]),
                collection_ids: None,
                initial_blocks: Some(vec![
                    BlockInput {
                        id: None,
                        block_type: "paragraph".into(),
                        content: "See #OldTopic and #OldTopicExtra in prose.".into(),
                        props: json!({}),
                    },
                    BlockInput {
                        id: None,
                        block_type: "code".into(),
                        content: "const keep = '#OldTopic';".into(),
                        props: json!({}),
                    },
                ]),
            },
            None,
        )
        .unwrap();

    let updated = rt
        .db_mut()
        .unwrap()
        .update_tag(
            UpdateTagInput {
                id: created_tag.id.clone(),
                name: Some("NewTopic".into()),
                color: Some("#EC4899".into()),
                description: Some("Refined topic description".into()),
                pinned: Some(true),
            },
            None,
        )
        .unwrap();

    assert_eq!(updated.name, "NewTopic");
    assert_eq!(updated.color, "#EC4899");
    assert_eq!(updated.description, "Refined topic description");
    assert!(updated.pinned);
    assert_eq!(updated.object_count, 1);

    let blocks = rt.db().unwrap().load_blocks(&obj.object.id, None).unwrap();
    assert_eq!(blocks[0].content, "See #NewTopic and #OldTopicExtra in prose.");
    assert_eq!(blocks[1].content, "const keep = '#OldTopic';");

    let hits = rt
        .db()
        .unwrap()
        .search_objects(&space_id, "NewTopic", 10, None)
        .unwrap();
    assert!(hits.iter().any(|h| h.object_id == obj.object.id));

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tag_merge_transfers_objects_queries_inline_and_metadata() {
    let dir = temp_vault("tag_merge_full");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    let boot = rt.db().unwrap().get_bootstrap(None, None).unwrap();
    let space_id = boot.active_space.id;
    let page_type = boot
        .object_types
        .iter()
        .find(|t| t.slug == "page")
        .unwrap()
        .id
        .clone();

    let src_tag = rt
        .db()
        .unwrap()
        .create_tag(CreateTagInput {
            space_id: space_id.clone(),
            name: "LegacyUI".into(),
            color: "#EA580C".into(),
            description: "Source description to inherit".into(),
            pinned: Some(true),
        })
        .unwrap();
    let dst_tag = rt
        .db()
        .unwrap()
        .create_tag(CreateTagInput {
            space_id: space_id.clone(),
            name: "ModernUI".into(),
            color: "#4F46E5".into(),
            description: String::new(),
            pinned: Some(false),
        })
        .unwrap();

    let self_err = rt.db_mut().unwrap().merge_tags(
        MergeTagsInput {
            source_tag_id: src_tag.id.clone(),
            target_tag_id: src_tag.id.clone(),
        },
        None,
    );
    assert!(matches!(self_err, Err(AppError::Validation(_))));

    let obj_src = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type.clone(),
                title: "Only Source".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: None,
                tag_ids: Some(vec![src_tag.id.clone()]),
                collection_ids: None,
                initial_blocks: Some(vec![BlockInput {
                    id: None,
                    block_type: "paragraph".into(),
                    content: "Tracking #LegacyUI improvements".into(),
                    props: json!({}),
                }]),
            },
            None,
        )
        .unwrap();

    let _obj_both = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type.clone(),
                title: "Both Tags".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: None,
                tag_ids: Some(vec![src_tag.id.clone(), dst_tag.id.clone()]),
                collection_ids: None,
                initial_blocks: None,
            },
            None,
        )
        .unwrap();

    let _obj_dst = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type,
                title: "Only Target".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: None,
                tag_ids: Some(vec![dst_tag.id.clone()]),
                collection_ids: None,
                initial_blocks: None,
            },
            None,
        )
        .unwrap();

    let saved_q = rt
        .db()
        .unwrap()
        .upsert_saved_query(UpsertQueryInput {
            id: None,
            space_id: space_id.clone(),
            name: "Legacy UI Query".into(),
            description: String::new(),
            icon: "filter".into(),
            view_mode: "wall".into(),
            filter_json: json!({
                "tagId": src_tag.id,
                "filters": [{ "id": "f1", "field": "tag", "op": "is", "value": src_tag.id }]
            }),
        })
        .unwrap();

    let merged = rt
        .db_mut()
        .unwrap()
        .merge_tags(
            MergeTagsInput {
                source_tag_id: src_tag.id.clone(),
                target_tag_id: dst_tag.id.clone(),
            },
            None,
        )
        .unwrap();

    assert_eq!(merged.id, dst_tag.id);
    assert_eq!(merged.object_count, 3);
    assert!(merged.pinned);
    assert_eq!(merged.description, "Source description to inherit");

    let tags_after = rt.db().unwrap().list_tags(&space_id).unwrap();
    assert!(!tags_after.iter().any(|t| t.id == src_tag.id));

    let blocks = rt.db().unwrap().load_blocks(&obj_src.object.id, None).unwrap();
    assert_eq!(blocks[0].content, "Tracking #ModernUI improvements");

    let queries_after = rt.db().unwrap().list_saved_queries(&space_id).unwrap();
    let updated_q = queries_after.iter().find(|q| q.id == saved_q.id).unwrap();
    assert_eq!(
        updated_q.filter_json.get("tagId").and_then(|v| v.as_str()),
        Some(dst_tag.id.as_str())
    );
    assert_eq!(
        updated_q.filter_json["filters"][0]["value"].as_str(),
        Some(dst_tag.id.as_str())
    );

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn clean_schema_v1_app_settings_ui_config_and_constraints() {
    let dir = temp_vault("clean_schema_v1");
    let mut rt = VaultRuntime::open(&dir).unwrap();

    // 1. Clean Schema v1 user_version
    let ver: i64 = rt
        .db()
        .unwrap()
        .conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver, 1);

    // 2. DB-level COLLATE NOCASE uniqueness on tags
    let boot = rt.db().unwrap().get_bootstrap(None, None).unwrap();
    let space_id = boot.active_space.id.clone();
    rt.db()
        .unwrap()
        .create_tag(CreateTagInput {
            space_id: space_id.clone(),
            name: "AlphaTag".into(),
            color: "#6366F1".into(),
            description: String::new(),
            pinned: None,
        })
        .unwrap();
    let direct_dup = rt.db().unwrap().conn.execute(
        "INSERT INTO tags (id, space_id, name, color, description, pinned, created_at)
         VALUES ('t_dup', ?1, 'ALPHATAG', '#6366F1', '', 0, '2026-01-01T00:00:00Z')",
        rusqlite::params![&space_id],
    );
    assert!(
        direct_dup.is_err(),
        "UNIQUE(space_id, name COLLATE NOCASE) must enforce case-insensitive uniqueness in SQLite"
    );

    // 3. Encrypted DB-backed app_settings roundtrip via bootstrap
    rt.db()
        .unwrap()
        .set_app_setting("theme", json!("dark"))
        .unwrap();
    rt.db()
        .unwrap()
        .set_app_setting("editorPrefs", json!({ "contentWidth": "wide", "showOutline": false }))
        .unwrap();

    // 4. ObjectType ui_config persistence via update_object_type_ui_config AND upsert_object_type
    let page_ot = boot
        .object_types
        .iter()
        .find(|t| t.slug == "page")
        .unwrap()
        .clone();
    let custom_ui = json!({
        "defaultView": "gallery",
        "showCover": false,
        "hiddenProperties": ["status"]
    });
    rt.db()
        .unwrap()
        .update_object_type_ui_config(&page_ot.id, custom_ui.clone())
        .unwrap();

    let boot2 = rt.db().unwrap().get_bootstrap(Some(&space_id), None).unwrap();
    assert_eq!(boot2.app_settings.get("theme"), Some(&json!("dark")));
    assert_eq!(
        boot2.app_settings.get("editorPrefs"),
        Some(&json!({ "contentWidth": "wide", "showOutline": false }))
    );
    let page_ot2 = boot2
        .object_types
        .iter()
        .find(|t| t.id == page_ot.id)
        .unwrap();
    assert_eq!(page_ot2.ui_config, custom_ui);

    // 5. FK objects.cover_media_id REFERENCES media_assets(id) ON DELETE SET NULL
    let png: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 11, 22, 33, 44];
    let asset = rt
        .db_mut()
        .unwrap()
        .store_image_asset(&space_id, "fk_cover.png", png)
        .unwrap();
    let obj = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_ot.id,
                title: "FK Cover Note".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: Some(asset.id.clone()),
                daily_date: None,
                properties: None,
                tag_ids: None,
                collection_ids: None,
                initial_blocks: None,
            },
            None,
        )
        .unwrap();
    rt.db()
        .unwrap()
        .conn
        .execute("DELETE FROM media_assets WHERE id = ?1", rusqlite::params![&asset.id])
        .unwrap();
    let reloaded = rt.db().unwrap().get_object_detail(&obj.object.id, None).unwrap();
    assert_eq!(reloaded.object.cover_media_id, None);

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn space_dashboard_computes_activity_streaks_on_this_day_and_rediscover() {
    let dir = temp_vault("space_dashboard");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    let dek = rt.crypto.dek().copied();
    let boot = rt.db().unwrap().get_bootstrap(None, dek.as_ref()).unwrap();
    let space_id = boot.active_space.id.clone();
    let page_type = boot
        .object_types
        .iter()
        .find(|t| t.slug == "page")
        .unwrap()
        .id
        .clone();

    let n_prev_year = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type.clone(),
                title: "Last Year Reflection".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: None,
                tag_ids: None,
                collection_ids: None,
                initial_blocks: Some(vec![BlockInput {
                    id: None,
                    block_type: "paragraph".into(),
                    content: "One two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen words".into(),
                    props: json!({}),
                }]),
            },
            dek.as_ref(),
        )
        .unwrap();

    let n_old_rediscover = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type.clone(),
                title: "Deep Dormant Idea".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: None,
                tag_ids: None,
                collection_ids: None,
                initial_blocks: Some(vec![BlockInput {
                    id: None,
                    block_type: "paragraph".into(),
                    content: "This forgotten concept has more than fifteen distinct words so that the rediscover card picks it reliably".into(),
                    props: json!({}),
                }]),
            },
            dek.as_ref(),
        )
        .unwrap();

    let n_yday = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type.clone(),
                title: "Yesterday Note".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: None,
                tag_ids: None,
                collection_ids: None,
                initial_blocks: Some(vec![BlockInput {
                    id: None,
                    block_type: "todo".into(),
                    content: "Follow up on Home dashboard".into(),
                    props: json!({ "checked": false, "dueDate": "2026-11-24", "priority": "high" }),
                }]),
            },
            dek.as_ref(),
        )
        .unwrap();

    let n_2days = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type.clone(),
                title: "Two Days Ago Note".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: None,
                tag_ids: None,
                collection_ids: None,
                initial_blocks: None,
            },
            dek.as_ref(),
        )
        .unwrap();

    {
        let db = rt.db_mut().unwrap();
        db.conn
            .execute(
                "DELETE FROM object_revisions WHERE object_id IN (SELECT id FROM objects WHERE space_id = ?1)",
                rusqlite::params![&space_id],
            )
            .unwrap();
        db.conn
            .execute(
                "UPDATE objects SET created_day = '2026-08-01', created_at = '2026-08-01T10:00:00Z', updated_at = '2026-08-01T10:00:00Z',
                                    daily_date = CASE WHEN daily_date IS NOT NULL THEN '2026-08-01' ELSE NULL END
                 WHERE space_id = ?1",
                rusqlite::params![&space_id],
            )
            .unwrap();
        db.conn
            .execute(
                "UPDATE objects SET created_day = '2025-11-24', created_at = '2025-11-24T05:00:00Z', updated_at = '2025-11-24T05:00:00Z'
                 WHERE id = ?1",
                rusqlite::params![&n_prev_year.object.id],
            )
            .unwrap();
        db.conn
            .execute(
                "UPDATE objects SET created_day = '2026-09-10', created_at = '2026-09-10T05:00:00Z', updated_at = '2026-09-10T05:00:00Z'
                 WHERE id = ?1",
                rusqlite::params![&n_old_rediscover.object.id],
            )
            .unwrap();
        db.conn
            .execute(
                "UPDATE objects SET created_day = '2026-11-23', created_at = '2026-11-23T05:00:00Z', updated_at = '2026-11-23T05:00:00Z'
                 WHERE id = ?1",
                rusqlite::params![&n_yday.object.id],
            )
            .unwrap();
        db.conn
            .execute(
                "UPDATE objects SET created_day = '2026-11-22', created_at = '2026-11-22T05:00:00Z', updated_at = '2026-11-22T05:00:00Z'
                 WHERE id = ?1",
                rusqlite::params![&n_2days.object.id],
            )
            .unwrap();
    }

    let empty_daily = rt
        .db_mut()
        .unwrap()
        .get_or_create_daily_note(&space_id, "2026-11-24", dek.as_ref())
        .unwrap();
    {
        let db = rt.db_mut().unwrap();
        db.conn
            .execute(
                "UPDATE objects SET created_day = '2026-11-24', created_at = '2026-11-24T05:00:00Z', updated_at = '2026-11-24T05:00:00Z', revision = 1, word_count = 0
                 WHERE id = ?1",
                rusqlite::params![&empty_daily.object.id],
            )
            .unwrap();
    }

    let dash = rt
        .db()
        .unwrap()
        .get_space_dashboard(&space_id, Some("2026-11-24"), dek.as_ref())
        .unwrap();

    assert_eq!(dash.today, "2026-11-24");
    assert!(!dash.active_today);
    assert_eq!(dash.current_streak, 2);
    assert!(dash.longest_streak >= 2);
    assert!(dash.total_objects >= 4);
    assert!(dash.created_this_week >= 2);
    assert!(dash.due_today_task_count >= 1);
    assert!(dash.open_tasks.iter().any(|t| t.text.contains("Follow up on Home dashboard")));
    assert!(dash.on_this_day.iter().any(|m| {
        m.object.id == n_prev_year.object.id && m.label_kind == "years_ago" && m.years_ago == 1
    }));
    assert!(dash.rediscover.is_some());
    let red_id = dash.rediscover.as_ref().unwrap().id.clone();
    let dash2 = rt
        .db()
        .unwrap()
        .get_space_dashboard(&space_id, Some("2026-11-24"), dek.as_ref())
        .unwrap();
    assert_eq!(dash2.rediscover.as_ref().unwrap().id, red_id);

    rt.db_mut()
        .unwrap()
        .save_object_blocks(
            &empty_daily.object.id,
            vec![BlockInput {
                id: None,
                block_type: "paragraph".into(),
                content: "Wrote my daily journal entry today".into(),
                props: json!({}),
            }],
            None,
            dek.as_ref(),
        )
        .unwrap();
    {
        let db = rt.db_mut().unwrap();
        db.conn
            .execute(
                "UPDATE objects SET updated_at = '2026-11-24T05:10:00Z' WHERE id = ?1",
                rusqlite::params![&empty_daily.object.id],
            )
            .unwrap();
    }
    let dash_after = rt
        .db()
        .unwrap()
        .get_space_dashboard(&space_id, Some("2026-11-24"), dek.as_ref())
        .unwrap();
    assert!(dash_after.active_today);
    assert!(dash_after.today_daily_has_content);
    assert_eq!(dash_after.current_streak, 3);
    assert!(dash_after.longest_streak >= 3);

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn meta_null_clear_orphan_cas_blob_disk_gc_noop_save_and_validators() {
    let dir = temp_vault("opt_regression");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    let dek = rt.crypto.dek().copied();
    let boot = rt.db().unwrap().get_bootstrap(None, dek.as_ref()).unwrap();
    let space_id = boot.active_space.id;
    let page_type = boot
        .object_types
        .iter()
        .find(|t| t.slug == "page")
        .unwrap()
        .id
        .clone();

    // 1. Validators reject unpadded dates and Windows reserved filenames while allowing `a..b.png`
    assert!(security::validate_date_yyyy_mm_dd("2026-6-5").is_err());
    assert_eq!(security::validate_date_yyyy_mm_dd("2026-06-05").unwrap(), "2026-06-05");
    assert!(security::validate_safe_filename("CON.png").is_err());
    assert!(security::validate_safe_filename("nul").is_err());
    assert_eq!(security::validate_safe_filename("a..b.png").unwrap(), "a..b.png");

    // 2. Cover removal via JSON `"coverMediaId": null` clears field AND deletes orphaned CAS `.gblob` from disk!
    let png_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 42, 43, 44, 45];
    let asset = rt
        .db_mut()
        .unwrap()
        .store_image_asset(&space_id, "temp_cover.png", png_bytes)
        .unwrap();
    let blob_file = blob_store::blob_path(&dir, &asset.sha256).unwrap();
    assert!(blob_file.is_file());

    let obj = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type,
                title: "Cover Clear Test".into(),
                subtitle: None,
                icon: Some("star".into()),
                cover_color: Some("#2563EB".into()),
                cover_media_id: Some(asset.id.clone()),
                daily_date: None,
                properties: None,
                tag_ids: None,
                collection_ids: None,
                initial_blocks: Some(vec![BlockInput {
                    id: None,
                    block_type: "paragraph".into(),
                    content: "Unchanged text".into(),
                    props: json!({}),
                }]),
            },
            dek.as_ref(),
        )
        .unwrap();
    assert_eq!(obj.object.cover_media_id.as_deref(), Some(asset.id.as_str()));

    let patch: UpdateObjectMetaInput = serde_json::from_value(json!({
        "id": obj.object.id,
        "coverMediaId": null,
        "icon": null
    }))
    .unwrap();
    assert_eq!(patch.cover_media_id, Some(None));
    assert_eq!(patch.icon, Some(None));
    assert_eq!(patch.cover_color, None);

    let updated = rt
        .db_mut()
        .unwrap()
        .update_object_meta(patch, dek.as_ref())
        .unwrap();
    assert_eq!(updated.object.cover_media_id, None);
    assert_eq!(updated.object.icon, None);
    assert_eq!(updated.object.cover_color.as_deref(), Some("#2563EB"));
    // Both SQLite row AND external CAS `.gblob` file must be removed!
    assert!(rt.db().unwrap().load_image_asset(&asset.id).is_err());
    assert!(
        !blob_file.exists(),
        "Orphaned CAS .gblob file must be deleted from disk after commit"
    );

    // 3. No-op block save must NOT bump revision
    let rev_before = updated.object.revision;
    let same_blocks = vec![BlockInput {
        id: Some(updated.blocks[0].id.clone()),
        block_type: "paragraph".into(),
        content: "Unchanged text".into(),
        props: json!({}),
    }];
    let after_noop = rt
        .db_mut()
        .unwrap()
        .save_object_blocks_detail(&updated.object.id, same_blocks, Some(rev_before), dek.as_ref())
        .unwrap();
    assert_eq!(after_noop.object.revision, rev_before);

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn object_type_layout_single_source_of_truth() {
    let dir = temp_vault("type_layout_ssot");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    let boot = rt.db().unwrap().get_bootstrap(None, None).unwrap();
    let space_id = boot.active_space.id.clone();

    // 1. Clean v1 schema must NOT contain objects.layout and MUST contain object_types.layout
    {
        let db = rt.db().unwrap();
        let ver: i64 = db
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, 1);

        let mut stmt = db.conn.prepare("PRAGMA table_info(objects)").unwrap();
        let obj_cols: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert!(
            !obj_cols.iter().any(|c| c == "layout"),
            "objects table must not have redundant layout column"
        );

        let mut ot_stmt = db.conn.prepare("PRAGMA table_info(object_types)").unwrap();
        let ot_cols: Vec<String> = ot_stmt
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert!(ot_cols.iter().any(|c| c == "layout"));
        assert!(!ot_cols.iter().any(|c| c == "default_layout"));
    }

    // 2. update_object_type_layout updates weblink type layout cleanly & rejects invalid values
    let weblink_ot = boot
        .object_types
        .iter()
        .find(|t| t.slug == "weblink")
        .unwrap()
        .clone();
    assert_eq!(weblink_ot.layout, "index_card");

    rt.db()
        .unwrap()
        .update_object_type_layout(&weblink_ot.id, "standard")
        .unwrap();
    assert!(
        rt.db()
            .unwrap()
            .update_object_type_layout(&weblink_ot.id, "bogus_layout")
            .is_err()
    );
    assert!(
        rt.db()
            .unwrap()
            .update_object_type_layout("nonexistent_type_id", "standard")
            .is_err()
    );

    let boot2 = rt.db().unwrap().get_bootstrap(Some(&space_id), None).unwrap();
    let weblink_ot2 = boot2
        .object_types
        .iter()
        .find(|t| t.id == weblink_ot.id)
        .unwrap();
    assert_eq!(weblink_ot2.layout, "standard");

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}
