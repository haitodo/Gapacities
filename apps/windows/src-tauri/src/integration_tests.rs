use std::collections::HashSet;
use std::io::Cursor;

use image::{codecs::gif::GifEncoder, Delay, DynamicImage, Frame, ImageFormat, Rgba, RgbaImage};
use serde_json::json;
use url::Url;

use crate::models::*;
use crate::{
    backup, blob_store,
    commands::VaultRuntime,
    db,
    error::AppError,
    image_sanitizer, is_allowed_webview_url, security,
    win_fs::OriginZone,
};

fn temp_vault(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("gapacities_test_{}_{}", name, db::new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_tiny_png(r: u8, g: u8, b: u8) -> Vec<u8> {
    let mut img = RgbaImage::new(4, 3);
    for px in img.pixels_mut() {
        *px = Rgba([r, g, b, 255]);
    }
    let mut out = Vec::new();
    DynamicImage::ImageRgba8(img)
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .unwrap();
    out
}

fn make_two_frame_gif() -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = GifEncoder::new(&mut out);
        let f1 = Frame::from_parts(
            RgbaImage::from_pixel(6, 5, Rgba([220, 40, 60, 255])),
            0,
            0,
            Delay::from_numer_denom_ms(100, 1),
        );
        let f2 = Frame::from_parts(
            RgbaImage::from_pixel(6, 5, Rgba([40, 180, 90, 255])),
            0,
            0,
            Delay::from_numer_denom_ms(100, 1),
        );
        enc.encode_frame(f1).unwrap();
        enc.encode_frame(f2).unwrap();
    }
    out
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
fn full_db_chacha20_encryption_and_external_gcblob02_zero_plaintext_on_disk() {
    let dir = temp_vault("full_db_enc");
    let sentinel = "UNIQUE_PLAINTEXT_SENTINEL_CHACHA20_998877";
    let png_bytes = make_tiny_png(12, 34, 56);
    let expected_sha = security::sha256_hex(&png_bytes);

    let (db_path, asset_id, blob_id_hex) = {
        let mut rt = VaultRuntime::open(&dir).unwrap();
        let sec = rt.security_status().unwrap();
        assert_eq!(sec.db_encryption_cipher, "ChaCha20-Poly1305 + XChaCha20-STREAM");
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
            .store_image_asset(&space_id, "secret_pic.png", &png_bytes)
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
                        sort_key: None,
                        block_type: "paragraph".into(),
                        content: format!("Body with {sentinel}"),
                        props: json!({}),
                    }]),
                },
                None,
            )
            .unwrap();

        assert!(
            !dir.join("media").exists(),
            "Encrypted blob storage must NOT write plaintext image files to vault/media/"
        );

        let loaded_meta = rt.db().unwrap().load_image_asset(&asset.id).unwrap();
        let blob_id = loaded_meta.sha256;
        let gblob_path = blob_store::gblob_path(&dir, &blob_id).unwrap();
        assert!(gblob_path.is_file(), "GCBLOB02 .gblob file must exist on disk");
        let raw_gblob = std::fs::read(&gblob_path).unwrap();
        assert_eq!(&raw_gblob[0..8], blob_store::GCBLOB_MAGIC);
        assert!(
            !raw_gblob
                .windows(png_bytes.len())
                .any(|w| w == png_bytes.as_slice()),
            "Encrypted .gblob must contain ZERO plaintext image bytes"
        );
        (rt.db().unwrap().db_path.clone(), asset.id, blob_id)
    };

    let raw_db = std::fs::read(&db_path).unwrap();
    assert!(!raw_db.starts_with(b"SQLite format 3\0"));
    assert!(
        !raw_db
            .windows(sentinel.len())
            .any(|w| w == sentinel.as_bytes()),
        "Raw encrypted DB must contain ZERO plaintext sentinel bytes"
    );
    assert!(
        !raw_db
            .windows(png_bytes.len())
            .any(|w| w == png_bytes.as_slice()),
        "Raw encrypted DB must NOT embed plaintext image bytes"
    );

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

    {
        let mut rt2 = VaultRuntime::open(&dir).unwrap();
        let loaded = rt2.db().unwrap().load_image_asset(&asset_id).unwrap();
        assert_eq!(loaded.sha256, blob_id_hex);
        let (_, mime, _, sha, raw_bytes) = rt2.db().unwrap().load_image_bytes(&asset_id).unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(sha, expected_sha);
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

    rt.lock();
    assert!(rt.db.is_none(), "Locking vault must close SQLite connection immediately");
    assert!(rt.crypto.vmk().is_none());
    assert!(rt.crypto.dek().is_none());
    assert!(rt.db().is_err());

    assert!(rt.unlock("WrongPass1!").is_err());
    assert!(rt.unlock("WrongPass2!").is_err());
    assert!(rt.unlock("WrongPass3!").is_err());
    drop(rt);

    let mut rt2 = VaultRuntime::open(&dir).unwrap();
    assert!(rt2.db.is_none());
    assert_eq!(rt2.crypto.failed_attempts, 3);
    assert!(matches!(
        rt2.unlock("Ultra2FAPassphrase2026!"),
        Err(AppError::RateLimited(_))
    ));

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
fn envelope_v5_passphrase_rotation_and_offline_recovery_key_survive_dpapi_loss() {
    let dir = temp_vault("env_v5_recovery");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    rt.enable_passphrase("InitialStrongPass2026!", 15, Some("two_factor"))
        .unwrap();

    let rec_key = rt.generate_recovery_key().unwrap();
    assert!(rt.security_status().unwrap().has_recovery_key);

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
    let png_bytes = make_tiny_png(77, 88, 99);
    let img = rt
        .db_mut()
        .unwrap()
        .store_image_asset(&space_id, "rec_test.png", &png_bytes)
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
                    sort_key: None,
                    block_type: "paragraph".into(),
                    content: "CONFIDENTIAL_SURVIVES_RECOVERY_KEY".into(),
                    props: json!({}),
                }]),
            },
            dek.as_ref(),
        )
        .unwrap();
    let conf_detail = rt
        .db_mut()
        .unwrap()
        .set_object_confidential(&obj.object.id, true, dek.as_ref())
        .unwrap();
    let migrated_cover_id = conf_detail.object.cover_media_id.clone().unwrap();
    assert_ne!(
        migrated_cover_id, img.id,
        "Setting object confidential must migrate cover asset into confidential domain"
    );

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

    rt.lock();
    assert!(rt.unlock("InitialStrongPass2026!").is_err());
    rt.unlock("RotatedStrongPass2027!").unwrap();

    // Simulate OS reinstall / Windows DPAPI secret corruption while in 2FA mode
    rt.lock();
    rt.envelope.wrapped_device_secret_dpapi_b64 = Some("Y29ycnVwdGVkX2RwYXBpX3NlY3JldA==".into());
    rt.envelope.save(&dir).unwrap();
    drop(rt);

    let mut rt2 = VaultRuntime::open(&dir).unwrap();
    assert!(rt2.security_status().unwrap().has_recovery_key);
    assert!(rt2.unlock("RotatedStrongPass2027!").is_err());

    let rec_status = rt2
        .recover_with_key(&rec_key, Some("BrandNewPass2028!"), Some("passphrase"))
        .unwrap();
    assert!(!rec_status.is_locked);
    assert_eq!(rec_status.protection_mode, "passphrase");
    assert!(rec_status.has_recovery_key);

    let dek2 = rt2.crypto.dek().copied();
    let detail = rt2
        .db()
        .unwrap()
        .get_object_detail(&obj.object.id, dek2.as_ref())
        .unwrap();
    assert_eq!(detail.object.title, "Must Survive Recovery");
    assert_eq!(detail.blocks[0].content, "CONFIDENTIAL_SURVIVES_RECOVERY_KEY");
    let (_, _, _, _, img_bytes) = rt2.db().unwrap().load_image_bytes(&migrated_cover_id).unwrap();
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
                    sort_key: None,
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
                        sort_key: None,
                        block_type: "paragraph".into(),
                        content: format!(
                            "TOP_SECRET_REV_HISTORY_BODY @[[{}|Public Target]]",
                            target.object.id
                        ),
                        props: json!({}),
                    },
                    BlockInput {
                        id: None,
                        sort_key: None,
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
                    sort_key: Some(secret_obj.blocks[0].sort_key.clone()),
                    block_type: "paragraph".into(),
                    content: format!(
                        "TOP_SECRET_LINK_SNIPPET_2 @[[{}|Public Target]]",
                        target.object.id
                    ),
                    props: json!({}),
                },
                BlockInput {
                    id: Some(secret_obj.blocks[1].id.clone()),
                    sort_key: Some(secret_obj.blocks[1].sort_key.clone()),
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
fn gcap_v6_streaming_media_restore_optimistic_lock_revisions_and_recovery_mode() {
    let dir1 = temp_vault("v6_src");
    let dir2 = temp_vault("v6_dst");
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

    let png_bytes = make_tiny_png(10, 20, 30);
    let asset = rt
        .db_mut()
        .unwrap()
        .store_image_asset(&space_id, "cover_v6.png", &png_bytes)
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
                        sort_key: None,
                        block_type: "paragraph".into(),
                        content: "Unchanged Block 1".into(),
                        props: json!({}),
                    },
                    BlockInput {
                        id: None,
                        sort_key: None,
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
                    sort_key: Some(obj.blocks[0].sort_key.clone()),
                    block_type: "paragraph".into(),
                    content: "Unchanged Block 1".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: Some(obj.blocks[1].id.clone()),
                    sort_key: Some(obj.blocks[1].sort_key.clone()),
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

    let stale_res = rt.db_mut().unwrap().save_object_blocks(
        &obj.object.id,
        vec![BlockInput {
            id: Some(blk1_id),
            sort_key: None,
            block_type: "paragraph".into(),
            content: "Stale overwrite".into(),
            props: json!({}),
        }],
        Some(rev1),
        dek.as_ref(),
    );
    assert!(matches!(stale_res, Err(AppError::Conflict(_))));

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
    let subkeys = rt.current_subkeys().unwrap();
    assert!(matches!(
        backup::export_encrypted_vault(
            rt.db().unwrap(),
            subkeys.conf_dek.as_bytes(),
            &blocked_gcap,
            "PortablePass2026!"
        ),
        Err(AppError::Validation(_))
    ));
    assert!(matches!(
        backup::export_encrypted_vault(
            rt.db().unwrap(),
            subkeys.conf_dek.as_bytes(),
            &blocked_nested,
            "PortablePass2026!"
        ),
        Err(AppError::Validation(_))
    ));

    // Create confidential object + confidential attachment to verify `.gcap` v6 preserves both across vaults
    let conf_doc_asset = rt
        .db_mut()
        .unwrap()
        .store_bytes_as_file_asset(
            &space_id,
            true,
            "secret_contract.pdf",
            b"%PDF-1.7\nCONFIDENTIAL_CONTRACT_BYTES_V6\n",
            OriginZone::Internet,
        )
        .unwrap();
    let conf_obj = rt
        .db_mut()
        .unwrap()
        .create_object_with_confidential(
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
                initial_blocks: Some(vec![
                    BlockInput {
                        id: None,
                        sort_key: None,
                        block_type: "paragraph".into(),
                        content: "CONFIDENTIAL_BODY_MUST_SURVIVE_GCAP_V6".into(),
                        props: json!({}),
                    },
                    BlockInput {
                        id: None,
                        sort_key: None,
                        block_type: "attachment".into(),
                        content: String::new(),
                        props: json!({ "assetId": conf_doc_asset.id }),
                    },
                ]),
            },
            true,
            dek.as_ref(),
        )
        .unwrap();

    let dir_ext = temp_vault("gcap_ext_exports");
    let gcap_path = dir_ext.join("portable_v6.gcap");
    let sz = backup::export_encrypted_vault(
        rt.db().unwrap(),
        subkeys.conf_dek.as_bytes(),
        &gcap_path,
        "PortablePass2026!",
    )
    .unwrap();
    assert!(sz > 200);
    let raw_gcap = std::fs::read(&gcap_path).unwrap();
    assert_eq!(&raw_gcap[0..8], security::BACKUP_MAGIC);

    // Restore `.gcap` v6 into completely fresh vault dir2 (different VMK, different DPAPI secret!)
    let mut rt_dst = VaultRuntime::open(&dir2).unwrap();
    rt_dst
        .import_encrypted_vault(&gcap_path, "PortablePass2026!")
        .unwrap();
    let (_, restored_mime, _, _, restored_bytes) =
        rt_dst.db().unwrap().load_image_bytes(&asset.id).unwrap();
    assert_eq!(restored_mime, "image/png");
    assert_eq!(restored_bytes, png_bytes);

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
        "CONFIDENTIAL_BODY_MUST_SURVIVE_GCAP_V6"
    );
    let (_, _, _, _, restored_pdf) = rt_dst
        .db()
        .unwrap()
        .load_image_bytes(&conf_doc_asset.id)
        .unwrap();
    assert_eq!(restored_pdf, b"%PDF-1.7\nCONFIDENTIAL_CONTRACT_BYTES_V6\n");

    // Create encrypted snapshot, corrupt active live DB, reopen -> MUST enter Recovery Mode & restore cleanly!
    let vmk_dst = rt_dst.crypto.vmk().unwrap().clone();
    let dst_subkeys = rt_dst.current_subkeys().unwrap();
    let snap = backup::create_atomic_snapshot(
        rt_dst.db().unwrap(),
        &vmk_dst,
        Some(&dst_subkeys),
        "manual",
    )
    .unwrap();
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
    let (_, _, _, _, recovered_bytes) = rt_rec.db().unwrap().load_image_bytes(&asset.id).unwrap();
    assert_eq!(recovered_bytes, png_bytes);

    // Markdown + JSON + Attachments export & import roundtrip
    let md_dir = dir_ext.join("md_bundle");
    let exp_count = backup::export_markdown_bundle(
        rt.db().unwrap(),
        &space_id,
        &md_dir,
        dek.as_ref(),
        true,
    )
    .unwrap();
    assert!(exp_count >= 9);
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

    for magic in [b"GCAP0001", b"GCAP0004", b"GCAP0005"] {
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
                    sort_key: None,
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
                    sort_key: None,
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
    let vmk = rt.crypto.vmk().cloned();
    let health = backup::verify_vault_health(rt.db().unwrap(), vmk.as_ref()).unwrap();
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
        .db_mut()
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

    let dup_err = rt.db_mut().unwrap().create_tag(CreateTagInput {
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
                        sort_key: None,
                        block_type: "paragraph".into(),
                        content: "See #OldTopic and #OldTopicExtra in prose.".into(),
                        props: json!({}),
                    },
                    BlockInput {
                        id: None,
                        sort_key: None,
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
        .db_mut()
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
        .db_mut()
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
                    sort_key: None,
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
        .db_mut()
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
fn clean_schema_v2_app_settings_ui_config_and_constraints() {
    let dir = temp_vault("clean_schema_v2");
    let mut rt = VaultRuntime::open(&dir).unwrap();

    let ver: i64 = rt
        .db()
        .unwrap()
        .conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver, db::CURRENT_SCHEMA_VERSION);

    let boot = rt.db().unwrap().get_bootstrap(None, None).unwrap();
    let space_id = boot.active_space.id.clone();
    assert!(
        boot.object_types.iter().any(|t| t.slug == "file"),
        "Seeded v2 workspace must include builtin File object type"
    );

    rt.db_mut()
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

    rt.db()
        .unwrap()
        .set_app_setting("theme", json!("dark"))
        .unwrap();
    rt.db()
        .unwrap()
        .set_app_setting("editorPrefs", json!({ "contentWidth": "wide", "showOutline": false }))
        .unwrap();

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

    // FK objects.cover_media_id REFERENCES file_assets(id) ON DELETE SET NULL
    let png = make_tiny_png(11, 22, 33);
    let asset = rt
        .db_mut()
        .unwrap()
        .store_image_asset(&space_id, "fk_cover.png", &png)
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
    // `object_asset_refs` has ON DELETE RESTRICT to prevent accidental deletion of referenced assets
    assert!(
        rt.db()
            .unwrap()
            .conn
            .execute("DELETE FROM file_assets WHERE id = ?1", rusqlite::params![&asset.id])
            .is_err()
    );
    rt.db()
        .unwrap()
        .conn
        .execute("DELETE FROM object_asset_refs WHERE asset_id = ?1", rusqlite::params![&asset.id])
        .unwrap();
    rt.db()
        .unwrap()
        .conn
        .execute("DELETE FROM file_assets WHERE id = ?1", rusqlite::params![&asset.id])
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
                    sort_key: None,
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
                    sort_key: None,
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
                    sort_key: None,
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
                sort_key: None,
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
    assert_eq!(dash_after.available_years, vec![2026, 2025]);
    assert!(dash_after.activity_days.iter().any(|d| d.date == "2025-11-24"));

    // Multi-year history beyond 377 days must be preserved for year switching without inflating last-year count
    let prev_last_year_days = dash_after.active_days_last_year;
    let n_2024 = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type.clone(),
                title: "Historical 2024 note".into(),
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
                "UPDATE objects SET created_day = '2024-03-15', created_at = '2024-03-15T05:00:00Z', updated_at = '2024-03-15T05:00:00Z'
                 WHERE id = ?1",
                rusqlite::params![&n_2024.object.id],
            )
            .unwrap();
    }
    let dash_multi = rt
        .db()
        .unwrap()
        .get_space_dashboard(&space_id, Some("2026-11-24"), dek.as_ref())
        .unwrap();
    assert_eq!(dash_multi.available_years, vec![2026, 2025, 2024]);
    assert!(dash_multi.activity_days.iter().any(|d| d.date == "2024-03-15" && d.created_count == 1));
    assert_eq!(dash_multi.active_days_last_year, prev_last_year_days);

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn meta_null_clear_orphan_blob_gc_revision_protection_and_noop_save() {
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

    assert!(security::validate_date_yyyy_mm_dd("2026-6-5").is_err());
    assert_eq!(security::validate_date_yyyy_mm_dd("2026-06-05").unwrap(), "2026-06-05");
    assert!(security::validate_safe_filename("CON.png").is_err());
    assert!(security::validate_safe_filename("nul").is_err());
    assert_eq!(security::validate_safe_filename("a..b.png").unwrap(), "a..b.png");

    let png_bytes = make_tiny_png(42, 43, 44);
    let asset = rt
        .db_mut()
        .unwrap()
        .store_image_asset(&space_id, "temp_cover.png", &png_bytes)
        .unwrap();
    let blob_id = rt.db().unwrap().load_image_asset(&asset.id).unwrap().sha256;
    let blob_file = blob_store::gblob_path(&dir, &blob_id).unwrap();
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
                    sort_key: None,
                    block_type: "paragraph".into(),
                    content: "Unchanged text".into(),
                    props: json!({}),
                }]),
            },
            dek.as_ref(),
        )
        .unwrap();
    assert_eq!(obj.object.cover_media_id.as_deref(), Some(asset.id.as_str()));

    // Save a block edit while `cover_media_id` is set so pre-edit `object_revisions` + `revision_asset_refs` pin `asset`
    rt.db_mut()
        .unwrap()
        .save_object_blocks_detail(
            &obj.object.id,
            vec![BlockInput {
                id: Some(obj.blocks[0].id.clone()),
                sort_key: Some(obj.blocks[0].sort_key.clone()),
                block_type: "paragraph".into(),
                content: "Edited text so revision captures cover ref".into(),
                props: json!({}),
            }],
            None,
            dek.as_ref(),
        )
        .unwrap();

    let patch: UpdateObjectMetaInput = serde_json::from_value(json!({
        "id": obj.object.id,
        "coverMediaId": null,
        "icon": null
    }))
    .unwrap();
    let updated = rt
        .db_mut()
        .unwrap()
        .update_object_meta(patch, dek.as_ref())
        .unwrap();
    assert_eq!(updated.object.cover_media_id, None);
    assert_eq!(updated.object.icon, None);
    assert_eq!(updated.object.cover_color.as_deref(), Some("#2563EB"));

    // While pre-update revision still references `asset`, GC MUST protect the `.gblob`!
    let empty_set = HashSet::new();
    let _ = rt.db_mut().unwrap().run_gc_sweep(&empty_set, &empty_set).unwrap();
    assert!(
        blob_file.is_file(),
        "GC must NOT delete .gblob while a revision_asset_ref still points to it"
    );

    // Once the object (and its revisions) are purged, GC reclaims both `file_assets` and `.gblob`!
    rt.db_mut()
        .unwrap()
        .purge_object(&obj.object.id, dek.as_ref())
        .unwrap();
    let _ = rt.db_mut().unwrap().run_gc_sweep(&empty_set, &empty_set).unwrap();
    assert!(rt.db().unwrap().load_image_asset(&asset.id).is_err());
    assert!(!blob_file.exists());
    assert_eq!(rt.db().unwrap().total_ready_blob_disk_bytes(), 0);

    // No-op block save must NOT bump revision
    let obj2 = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id,
                type_id: boot
                    .object_types
                    .iter()
                    .find(|t| t.slug == "page")
                    .unwrap()
                    .id
                    .clone(),
                title: "Noop Save Note".into(),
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
                    sort_key: None,
                    block_type: "paragraph".into(),
                    content: "Unchanged text".into(),
                    props: json!({}),
                }]),
            },
            dek.as_ref(),
        )
        .unwrap();
    let rev_before = obj2.object.revision;
    let same_blocks = vec![BlockInput {
        id: Some(obj2.blocks[0].id.clone()),
        sort_key: Some(obj2.blocks[0].sort_key.clone()),
        block_type: "paragraph".into(),
        content: "Unchanged text".into(),
        props: json!({}),
    }];
    let after_noop = rt
        .db_mut()
        .unwrap()
        .save_object_blocks_detail(&obj2.object.id, same_blocks, Some(rev_before), dek.as_ref())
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

    {
        let db = rt.db().unwrap();
        let ver: i64 = db
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, db::CURRENT_SCHEMA_VERSION);

        let mut stmt = db.conn.prepare("PRAGMA table_info(objects)").unwrap();
        let obj_cols: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert!(!obj_cols.iter().any(|c| c == "layout"));

        let mut ot_stmt = db.conn.prepare("PRAGMA table_info(object_types)").unwrap();
        let ot_cols: Vec<String> = ot_stmt
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert!(ot_cols.iter().any(|c| c == "layout"));
        assert!(!ot_cols.iter().any(|c| c == "default_layout"));
    }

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

// =========================================================================
// STORAGE ENGINE V2 ACCEPTANCE TESTS (SPECIFICATION §9)
// =========================================================================

#[test]
fn v2_universal_files_boundary_sizes_no_fts_body_index_and_domain_dedup() {
    let dir = temp_vault("v2_universal_files");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    rt.enable_passphrase("V2AcceptPassphrase2026!", 15, Some("passphrase"))
        .unwrap();
    let dek = rt.crypto.dek().copied();

    let boot = rt.db().unwrap().get_bootstrap(None, dek.as_ref()).unwrap();
    let space1 = boot.active_space.id.clone();
    let space2 = rt
        .db_mut()
        .unwrap()
        .create_space(CreateSpaceInput {
            name: "Second Isolated Space".into(),
            icon: "briefcase".into(),
            color: "#10B981".into(),
            description: String::new(),
        })
        .unwrap()
        .id;

    // 1. Boundary sizes: 0 B, 1 B, 1 MiB - 1, 1 MiB, 1 MiB + 1, and 2.25 MiB (multi-chunk)
    let chunk_sz = blob_store::CHUNK_PLAIN_BYTES;
    let boundary_sizes = [
        0usize,
        1,
        chunk_sz - 1,
        chunk_sz,
        chunk_sz + 1,
        chunk_sz * 2 + 262_144,
    ];

    for (idx, &sz) in boundary_sizes.iter().enumerate() {
        let payload: Vec<u8> = (0..sz)
            .map(|i| ((i.wrapping_mul(31).wrapping_add(idx * 17)) & 0xFF) as u8)
            .collect();
        let fname = format!("archive_case_{idx}.zip");
        let summary = rt
            .db_mut()
            .unwrap()
            .store_bytes_as_file_asset(&space1, false, &fname, &payload, OriginZone::Internet)
            .unwrap();
        assert_eq!(summary.size_bytes, sz as i64);
        assert_eq!(summary.preview_kind, "card");
        assert!(summary.store_available);

        let file_obj = rt
            .db_mut()
            .unwrap()
            .create_standalone_file_object(&space1, &summary, false, dek.as_ref())
            .unwrap();

        let access = rt
            .db()
            .unwrap()
            .authorize_asset_access(
                &AssetOwnerScope {
                    space_id: space1.clone(),
                    owner_kind: "object".into(),
                    owner_id: Some(file_obj.object.id.clone()),
                    asset_id: summary.id.clone(),
                },
                true,
            )
            .unwrap();
        let mut decrypted = Vec::with_capacity(sz);
        blob_store::stream_decrypt_verified_blob(
            &dir,
            &access.domain,
            &access.blob_id_hex,
            &access.dek,
            access.byte_len,
            &access.content_hmac,
            None,
            &mut decrypted,
        )
        .unwrap();
        assert_eq!(decrypted, payload, "Exact roundtrip failed for boundary size {sz}");
    }

    // 2. Search boundary: File body contents MUST NEVER be indexed in FTS5!
    let body_secret = "UNIQUE_UNINDEXED_FILE_BODY_NEEDLE_778899";
    let md_bytes = format!("# Spec File\n\nSecret inside attached file: {body_secret}\n").into_bytes();
    let md_asset = rt
        .db_mut()
        .unwrap()
        .store_bytes_as_file_asset(
            &space1,
            false,
            "architecture_spec.md",
            &md_bytes,
            OriginZone::LocalUntrusted,
        )
        .unwrap();
    assert_eq!(md_asset.preview_kind, "text");

    let file_obj = rt
        .db_mut()
        .unwrap()
        .create_standalone_file_object(&space1, &md_asset, false, dek.as_ref())
        .unwrap();
    assert!(file_obj.asset_refs.contains_key("primary_file"));

    let fts_body_hits = rt
        .db()
        .unwrap()
        .search_objects(&space1, body_secret, 10, dek.as_ref())
        .unwrap();
    assert!(
        fts_body_hits.is_empty(),
        "File body text must NEVER be indexed in FTS5"
    );

    // Searching by File object title DOES hit, and reusable asset prefix search hits non-confidential files!
    let title_hits = rt
        .db()
        .unwrap()
        .search_objects(&space1, "architecture_spec", 10, dek.as_ref())
        .unwrap();
    assert!(title_hits.iter().any(|h| h.object_id == file_obj.object.id));

    let reusable = rt
        .db()
        .unwrap()
        .search_reusable_file_assets(&space1, "ARCH", 20, None)
        .unwrap();
    assert!(reusable.iter().any(|a| a.id == md_asset.id));

    // 3. Domain-scoped deduplication:
    // - Same `(space1, protection=0)` reuses existing `blob_id`
    // - `(space2, protection=0)` or `(space1, protection=1)` derives an isolated `blob_id`!
    let md_dup_same = rt
        .db_mut()
        .unwrap()
        .store_bytes_as_file_asset(
            &space1,
            false,
            "copy_of_spec.md",
            &md_bytes,
            OriginZone::LocalUntrusted,
        )
        .unwrap();
    let md_space2 = rt
        .db_mut()
        .unwrap()
        .store_bytes_as_file_asset(
            &space2,
            false,
            "space2_spec.md",
            &md_bytes,
            OriginZone::LocalUntrusted,
        )
        .unwrap();
    let md_conf = rt
        .db_mut()
        .unwrap()
        .store_bytes_as_file_asset(
            &space1,
            true,
            "secret_hidden_name.md",
            &md_bytes,
            OriginZone::LocalUntrusted,
        )
        .unwrap();

    let bid_1: String = rt
        .db()
        .unwrap()
        .conn
        .query_row("SELECT blob_id FROM file_assets WHERE id = ?1", [&md_asset.id], |r| r.get(0))
        .unwrap();
    let bid_dup: String = rt
        .db()
        .unwrap()
        .conn
        .query_row("SELECT blob_id FROM file_assets WHERE id = ?1", [&md_dup_same.id], |r| r.get(0))
        .unwrap();
    let bid_sp2: String = rt
        .db()
        .unwrap()
        .conn
        .query_row("SELECT blob_id FROM file_assets WHERE id = ?1", [&md_space2.id], |r| r.get(0))
        .unwrap();
    let bid_conf: String = rt
        .db()
        .unwrap()
        .conn
        .query_row("SELECT blob_id FROM file_assets WHERE id = ?1", [&md_conf.id], |r| r.get(0))
        .unwrap();

    assert_eq!(bid_1, bid_dup, "Same (space_id, protection) must deduplicate underlying .gblob");
    assert_ne!(bid_1, bid_sp2, "Different spaces must NOT share or link blob_id");
    assert_ne!(bid_1, bid_conf, "Normal and confidential domains must NOT share blob_id");

    // Confidential filename must NOT appear in reusable picker or plaintext SQLite column!
    let conf_picker = rt
        .db()
        .unwrap()
        .search_reusable_file_assets(&space1, "secret_hidden", 20, None)
        .unwrap();
    assert!(conf_picker.is_empty());
    let (raw_conf_name, raw_norm_col): (String, Option<String>) = rt
        .db()
        .unwrap()
        .conn
        .query_row(
            "SELECT display_name, normalized_name FROM file_assets WHERE id = ?1",
            [&md_conf.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(!raw_conf_name.contains("secret_hidden"));
    assert!(raw_norm_col.is_none());

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn v2_strict_utf8_text_preview_bidi_escape_and_unsafe_fallbacks() {
    let dir = temp_vault("v2_text_preview");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    let boot = rt.db().unwrap().get_bootstrap(None, None).unwrap();
    let space_id = boot.active_space.id;

    // 1. Valid UTF-8 with Trojan-Source Bidi overrides -> previewable with visible ⟦U+202E⟧ escaping
    let trojan_src = "fn check() {\n    // safe \u{202E}evil\u{202C}\n}\n";
    let rs_asset = rt
        .db_mut()
        .unwrap()
        .store_bytes_as_file_asset(
            &space_id,
            false,
            "trojan.rs",
            trojan_src.as_bytes(),
            OriginZone::Internet,
        )
        .unwrap();
    assert_eq!(rs_asset.preview_kind, "text");
    let preview = db::decode_strict_utf8_text_preview(&rs_asset, trojan_src.as_bytes());
    assert!(preview.previewable);
    assert!(!preview.text.contains('\u{202E}'));
    assert!(preview.text.contains("\u{27E6}U+202E\u{27E7}"));
    assert_eq!(preview.total_lines, 4);

    // 2. Invalid UTF-8 bytes in `.txt` -> graceful fallback (`previewable == false`)
    let non_utf8: &[u8] = &[0x82, 0xA0, 0xFF, 0xFE, 0x00, 0x10];
    let bad_txt = rt
        .db_mut()
        .unwrap()
        .store_bytes_as_file_asset(&space_id, false, "legacy_sjis.txt", non_utf8, OriginZone::Internet)
        .unwrap();
    let bad_preview = db::decode_strict_utf8_text_preview(&bad_txt, non_utf8);
    assert!(!bad_preview.previewable);

    // 3. `.svg`, `.html`, `.exe` MUST always classify as `"card"`, NEVER `"image"` or `"text"`!
    for (fname, body) in [
        ("vector.svg", b"<svg onload='alert(1)'></svg>".as_slice()),
        ("page.html", b"<!doctype html><script>alert(1)</script>".as_slice()),
        ("tool.exe", b"MZ\x90\x00\x03\x00\x00\x00".as_slice()),
    ] {
        let summary = rt
            .db_mut()
            .unwrap()
            .store_bytes_as_file_asset(&space_id, false, fname, body, OriginZone::Internet)
            .unwrap();
        assert_eq!(summary.preview_kind, "card", "{fname} must NEVER preview in-app");
    }

    // 4. Oversized `.log` (> 512 KiB) -> stored verbatim as `"card"`
    let huge_log = vec![b'A'; security::MAX_TEXT_PREVIEW_BYTES + 1024];
    let huge_summary = rt
        .db_mut()
        .unwrap()
        .store_bytes_as_file_asset(&space_id, false, "server.log", &huge_log, OriginZone::LocalUntrusted)
        .unwrap();
    assert_eq!(huge_summary.preview_kind, "card");
    assert_eq!(huge_summary.size_bytes, huge_log.len() as i64);

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn v2_cdr_image_sanitization_strips_metadata_handles_animated_gif_and_rejects_bombs() {
    // 1. Strip ancillary PNG metadata chunks (`tEXt`) and preserve exact small dimensions without upscaling
    let mut png_with_meta = make_tiny_png(200, 100, 50);
    let secret_meta = b"tEXtComment\0GPS_SECRET_EXIF_LAT_35_LON_139";
    // Inject a valid PNG ancillary chunk right before IEND (last 12 bytes of PNG)
    let iend_pos = png_with_meta.len() - 12;
    let data_len = (secret_meta.len() - 4) as u32;
    // Compute IEEE CRC32 for chunk type + data
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in secret_meta {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    crc = !crc;
    let mut chunk_buf = Vec::new();
    chunk_buf.extend_from_slice(&data_len.to_be_bytes());
    chunk_buf.extend_from_slice(secret_meta);
    chunk_buf.extend_from_slice(&crc.to_be_bytes());
    png_with_meta.splice(iend_pos..iend_pos, chunk_buf);
    assert!(png_with_meta
        .windows(b"GPS_SECRET_EXIF".len())
        .any(|w| w == b"GPS_SECRET_EXIF"));

    let cdr_out = image_sanitizer::sanitize_image_bytes_in_memory(&png_with_meta, 384).unwrap();
    assert_eq!(cdr_out.width, 4);
    assert_eq!(cdr_out.height, 3);
    assert!(!cdr_out.is_animated_source);
    assert!(
        !cdr_out
            .bytes
            .windows(b"GPS_SECRET_EXIF".len())
            .any(|w| w == b"GPS_SECRET_EXIF"),
        "CDR re-encoding must strip all metadata chunks"
    );

    // 2. Animated GIF -> static frame 0 PNG + `is_animated_source == true`
    let gif_bytes = make_two_frame_gif();
    let gif_cdr = image_sanitizer::sanitize_image_bytes_in_memory(&gif_bytes, 384).unwrap();
    assert!(gif_cdr.is_animated_source);
    assert_eq!(gif_cdr.mime_type, "image/png");
    assert_eq!(gif_cdr.width, 6);
    assert_eq!(gif_cdr.height, 5);

    // 3. Header decompression bomb (20,000 x 20,000 > 12,000 px / 50 MP) rejected immediately!
    let mut bomb = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    bomb.extend_from_slice(&13u32.to_be_bytes());
    bomb.extend_from_slice(b"IHDR");
    bomb.extend_from_slice(&20_000u32.to_be_bytes());
    bomb.extend_from_slice(&20_000u32.to_be_bytes());
    bomb.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    assert!(image_sanitizer::sanitize_image_bytes_in_memory(&bomb, 2048).is_err());

    // 4. Disguised `.png` with PDF magic header -> classified as `"card"`, never `"image"`!
    let dir = temp_vault("v2_fake_png");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    let space_id = rt.db().unwrap().get_bootstrap(None, None).unwrap().active_space.id;
    let fake_png = rt
        .db_mut()
        .unwrap()
        .store_bytes_as_file_asset(
            &space_id,
            false,
            "disguised.png",
            b"%PDF-1.7\nnot an image",
            OriginZone::Internet,
        )
        .unwrap();
    assert_eq!(fake_png.preview_kind, "card");
    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn v2_scoped_auth_confidential_migration_and_snapshot_gc_retention() {
    let dir = temp_vault("v2_auth_gc_snap");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    rt.enable_passphrase("ScopedAuthPass2026!", 15, Some("passphrase"))
        .unwrap();
    let dek = rt.crypto.dek().copied();
    let vmk = rt.crypto.vmk().cloned().unwrap();

    let boot = rt.db().unwrap().get_bootstrap(None, dek.as_ref()).unwrap();
    let space1 = boot.active_space.id.clone();
    let page_type = boot
        .object_types
        .iter()
        .find(|t| t.slug == "page")
        .unwrap()
        .id
        .clone();
    let space2 = rt
        .db_mut()
        .unwrap()
        .create_space(CreateSpaceInput {
            name: "Other Space".into(),
            icon: "folder".into(),
            color: "#F59E0B".into(),
            description: String::new(),
        })
        .unwrap()
        .id;

    let doc_bytes = b"Confidential migration & snapshot GC payload";
    let asset_norm = rt
        .db_mut()
        .unwrap()
        .store_bytes_as_file_asset(&space1, false, "design.txt", doc_bytes, OriginZone::LocalUntrusted)
        .unwrap();
    let norm_blob_id: String = rt
        .db()
        .unwrap()
        .conn
        .query_row("SELECT blob_id FROM file_assets WHERE id = ?1", [&asset_norm.id], |r| r.get(0))
        .unwrap();
    let norm_blob_path = blob_store::gblob_path(&dir, &norm_blob_id).unwrap();
    assert!(norm_blob_path.is_file());

    let note = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space1.clone(),
                type_id: page_type,
                title: "Scoped Note".into(),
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
                    sort_key: None,
                    block_type: "attachment".into(),
                    content: String::new(),
                    props: json!({ "assetId": asset_norm.id }),
                }]),
            },
            dek.as_ref(),
        )
        .unwrap();

    // 1. Cross-space authorization MUST fail!
    let cross_space_err = rt.db().unwrap().authorize_asset_access(
        &AssetOwnerScope {
            space_id: space2,
            owner_kind: "object".into(),
            owner_id: Some(note.object.id.clone()),
            asset_id: asset_norm.id.clone(),
        },
        true,
    );
    assert!(cross_space_err.is_err());

    // 2. Create snapshot S1 while `norm_blob_id` is active (`retained_blobs.gbin` pins `norm_blob_id`!)
    let subkeys = rt.current_subkeys().unwrap();
    let _snap =
        backup::create_atomic_snapshot(rt.db().unwrap(), &vmk, Some(&subkeys), "before_conf")
            .unwrap();

    // 3. Toggle note confidential -> migrates attachment to `protection = 1`
    let conf_note = rt
        .db_mut()
        .unwrap()
        .set_object_confidential(&note.object.id, true, dek.as_ref())
        .unwrap();
    let conf_asset_id = conf_note.blocks[0].props["assetId"].as_str().unwrap().to_string();
    assert_ne!(conf_asset_id, asset_norm.id);

    // Locked (`dek_unlocked = false`) access to confidential asset MUST fail with VaultLocked!
    let locked_err = rt.db().unwrap().authorize_asset_access(
        &AssetOwnerScope {
            space_id: space1.clone(),
            owner_kind: "object".into(),
            owner_id: Some(note.object.id.clone()),
            asset_id: conf_asset_id.clone(),
        },
        false,
    );
    assert!(matches!(locked_err, Err(AppError::VaultLocked)));

    // 4. Soft-delete to Trash -> GC MUST NOT delete confidential blob!
    let conf_blob_id: String = rt
        .db()
        .unwrap()
        .conn
        .query_row("SELECT blob_id FROM file_assets WHERE id = ?1", [&conf_asset_id], |r| r.get(0))
        .unwrap();
    let conf_blob_path = blob_store::gblob_path(&dir, &conf_blob_id).unwrap();
    rt.db_mut().unwrap().soft_delete_object(&note.object.id).unwrap();
    let retained =
        backup::collect_snapshot_retained_blobs(&dir, rt.active_gen.as_deref(), &vmk).unwrap();
    let empty_leases = HashSet::new();
    let _ = rt.db_mut().unwrap().run_gc_sweep(&retained, &empty_leases).unwrap();
    assert!(
        conf_blob_path.is_file(),
        "Blobs owned by objects in Trash must NEVER be deleted by GC"
    );

    // 5. Purge object -> `conf_blob_path` (not in snapshot S1) is deleted, while `norm_blob_path` (pinned by snapshot S1!) survives!
    rt.db_mut()
        .unwrap()
        .purge_object(&note.object.id, dek.as_ref())
        .unwrap();
    let _ = rt.db_mut().unwrap().run_gc_sweep(&retained, &empty_leases).unwrap();
    assert!(!conf_blob_path.exists(), "Unpinned purged blob must be deleted by GC");
    assert!(
        norm_blob_path.is_file(),
        "Blob pinned by local snapshot retained_blobs.gbin must survive GC"
    );

    let health_pinned = backup::verify_vault_health(rt.db().unwrap(), Some(&vmk)).unwrap();
    assert!(health_pinned.snapshot_only_blob_bytes > 0);

    // 6. Purge inactive snapshots + re-run GC -> `norm_blob_path` is reclaimed too!
    backup::purge_all_inactive_snapshots(&dir, rt.active_gen.as_deref()).unwrap();
    let retained_after =
        backup::collect_snapshot_retained_blobs(&dir, rt.active_gen.as_deref(), &vmk).unwrap();
    assert!(retained_after.is_empty());
    let _ = rt
        .db_mut()
        .unwrap()
        .run_gc_sweep(&retained_after, &empty_leases)
        .unwrap();
    assert!(
        !norm_blob_path.exists(),
        "Once snapshots are purged, previously snapshot-pinned blob must be reclaimed"
    );
    assert_eq!(rt.db().unwrap().total_ready_blob_disk_bytes(), 0);

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn v2_gcap_v6_vacuum_wipes_freelist_and_fails_closed_on_missing_blob() {
    let dir = temp_vault("v2_gcap_freelist");
    let ext = temp_vault("v2_gcap_freelist_ext");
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

    // Create & purge a large multi-page note to create SQLite freelist pages before export
    let big_note = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type,
                title: "Temporary Large Note".into(),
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
                    sort_key: None,
                    block_type: "paragraph".into(),
                    content: "DELETED_FREELIST_SENTINEL_".repeat(1500),
                    props: json!({}),
                }]),
            },
            None,
        )
        .unwrap();
    rt.db_mut()
        .unwrap()
        .purge_object(&big_note.object.id, None)
        .unwrap();

    let asset = rt
        .db_mut()
        .unwrap()
        .store_bytes_as_file_asset(
            &space_id,
            false,
            "bundle.bin",
            &[1, 2, 3, 4, 5, 6, 7, 8],
            OriginZone::LocalUntrusted,
        )
        .unwrap();
    let _fobj = rt
        .db_mut()
        .unwrap()
        .create_standalone_file_object(&space_id, &asset, false, None)
        .unwrap();

    let subkeys = rt.current_subkeys().unwrap();
    let gcap_ok = ext.join("clean_vacuumed.gcap");
    backup::export_encrypted_vault(
        rt.db().unwrap(),
        subkeys.conf_dek.as_bytes(),
        &gcap_ok,
        "StrongExportPass2026!",
    )
    .unwrap();

    // Stage & inspect exported DB inside `.gcap` v6 -> `freelist_count` MUST be 0!
    let dir_verify = temp_vault("v2_gcap_verify_dst");
    let mut rt_verify = VaultRuntime::open(&dir_verify).unwrap();
    rt_verify
        .import_encrypted_vault(&gcap_ok, "StrongExportPass2026!")
        .unwrap();
    let freelist_cnt: i64 = rt_verify
        .db()
        .unwrap()
        .conn
        .query_row("PRAGMA freelist_count", [], |r| r.get(0))
        .unwrap();
    assert_eq!(freelist_cnt, 0, "GCAP v6 export must VACUUM away all freelist pages");

    // Delete underlying `.gblob` on source vault -> export MUST fail closed with Integrity error!
    let bid: String = rt
        .db()
        .unwrap()
        .conn
        .query_row("SELECT blob_id FROM file_assets WHERE id = ?1", [&asset.id], |r| r.get(0))
        .unwrap();
    std::fs::remove_file(blob_store::gblob_path(&dir, &bid).unwrap()).unwrap();
    let gcap_bad = ext.join("missing_blob.gcap");
    let bad_res = backup::export_encrypted_vault(
        rt.db().unwrap(),
        subkeys.conf_dek.as_bytes(),
        &gcap_bad,
        "StrongExportPass2026!",
    );
    assert!(
        matches!(bad_res, Err(AppError::Integrity(_))),
        "Export must fail closed if any referenced .gblob is missing"
    );

    drop(rt);
    drop(rt_verify);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir_verify);
    let _ = std::fs::remove_dir_all(&ext);
}

#[test]
fn v2_delta_sync_fractional_sort_key_minimal_changelog_and_conflict_revision_protection() {
    let dir = temp_vault("v2_delta_sync");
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

    // 1. Create a 4-block note
    let created = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type,
                title: "Delta Sync Fractional Test".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: None,
                tag_ids: None,
                collection_ids: None,
                initial_blocks: Some(
                    (1..=4)
                        .map(|i| BlockInput {
                            id: Some(format!("blk_fixed_{i}")),
                            sort_key: None,
                            block_type: "paragraph".into(),
                            content: format!("Paragraph {i}"),
                            props: json!({}),
                        })
                        .collect(),
                ),
            },
            None,
        )
        .unwrap();
    assert_eq!(created.blocks.len(), 4);
    assert!(created.blocks.windows(2).all(|w| w[0].sort_key < w[1].sort_key));

    // Clear baseline change log so we measure ONLY the incremental mid-document insertion!
    rt.db_mut()
        .unwrap()
        .conn
        .execute("DELETE FROM sync_change_log", [])
        .unwrap();

    // 2. Insert 1 new block between block 2 and block 3, preserving existing sort_keys!
    let mut next_inputs: Vec<BlockInput> = created
        .blocks
        .iter()
        .map(|b| BlockInput {
            id: Some(b.id.clone()),
            sort_key: Some(b.sort_key.clone()),
            block_type: b.block_type.clone(),
            content: b.content.clone(),
            props: b.props.clone(),
        })
        .collect();
    next_inputs.insert(
        2,
        BlockInput {
            id: Some("blk_inserted_mid".into()),
            sort_key: None,
            block_type: "paragraph".into(),
            content: "Inserted Middle Block".into(),
            props: json!({}),
        },
    );
    let after_insert = rt
        .db_mut()
        .unwrap()
        .save_object_blocks_detail(&created.object.id, next_inputs, None, None)
        .unwrap();
    assert_eq!(after_insert.blocks.len(), 5);
    assert!(after_insert.blocks.windows(2).all(|w| w[0].sort_key < w[1].sort_key));

    // Verify ONLY `blk_inserted_mid` was logged as a `block` upsert in `sync_change_log`!
    let logged_block_ids: Vec<(String, String)> = {
        let mut stmt = rt
            .db()
            .unwrap()
            .conn
            .prepare("SELECT entity_id, op FROM sync_change_log WHERE entity_type = 'block'")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    assert_eq!(
        logged_block_ids,
        vec![("blk_inserted_mid".to_string(), "upsert".to_string())],
        "Inserting 1 block with Fractional Indexing must emit ONLY 1 block upsert in sync_change_log"
    );

    // 3. Delete `blk_inserted_mid` -> emits `op = 'delete'` tombstone!
    rt.db_mut()
        .unwrap()
        .conn
        .execute("DELETE FROM sync_change_log", [])
        .unwrap();
    let without_mid: Vec<BlockInput> = after_insert
        .blocks
        .iter()
        .filter(|b| b.id != "blk_inserted_mid")
        .map(|b| BlockInput {
            id: Some(b.id.clone()),
            sort_key: Some(b.sort_key.clone()),
            block_type: b.block_type.clone(),
            content: b.content.clone(),
            props: b.props.clone(),
        })
        .collect();
    rt.db_mut()
        .unwrap()
        .save_object_blocks_detail(&created.object.id, without_mid, None, None)
        .unwrap();
    let tombstones: Vec<(String, String)> = {
        let mut stmt = rt
            .db()
            .unwrap()
            .conn
            .prepare("SELECT entity_id, op FROM sync_change_log WHERE entity_type = 'block'")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    assert_eq!(tombstones, vec![("blk_inserted_mid".to_string(), "delete".to_string())]);

    // 4. Conflict backup revision (`is_conflict_backup = 1`) MUST survive >30 revision rotations!
    rt.db_mut()
        .unwrap()
        .conn
        .execute(
            "UPDATE object_revisions SET is_conflict_backup = 1 WHERE id = (
                SELECT id FROM object_revisions WHERE object_id = ?1 LIMIT 1
            )",
            [&created.object.id],
        )
        .unwrap();

    for step in 0..35 {
        let cur_detail = rt
            .db()
            .unwrap()
            .get_object_detail(&created.object.id, None)
            .unwrap();
        let blocks_step = vec![BlockInput {
            id: Some(cur_detail.blocks[0].id.clone()),
            sort_key: Some(cur_detail.blocks[0].sort_key.clone()),
            block_type: "paragraph".into(),
            content: format!("Rotation edit step {step}"),
            props: json!({}),
        }];
        rt.db_mut()
            .unwrap()
            .save_object_blocks_detail(&created.object.id, blocks_step, None, None)
            .unwrap();
    }

    let detail_after_rot = rt
        .db()
        .unwrap()
        .get_object_detail(&created.object.id, None)
        .unwrap();
    assert!(
        detail_after_rot.has_conflict_backups,
        "Conflict backup revision must survive 30-revision rotation indefinitely"
    );
    let revs = rt
        .db()
        .unwrap()
        .list_object_revisions(&created.object.id, None)
        .unwrap();
    assert!(revs.iter().any(|r| r.is_conflict_backup));

    // Dismissing conflict backups clears `has_conflict_backups`
    rt.db_mut()
        .unwrap()
        .dismiss_conflict_revisions(&created.object.id)
        .unwrap();
    let after_dismiss = rt
        .db()
        .unwrap()
        .get_object_detail(&created.object.id, None)
        .unwrap();
    assert!(!after_dismiss.has_conflict_backups);

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn templates_variable_engine_and_code_block_isolation() {
    use chrono::TimeZone;
    use crate::db::{resolve_relative_date_token, resolve_template_variables, TemplateVarContext};

    let fixed_dt = chrono::Local
        .with_ymd_and_hms(2026, 11, 25, 14, 35, 9)
        .single()
        .unwrap();
    let ctx_ja = TemplateVarContext {
        now: fixed_dt,
        target_date: chrono::NaiveDate::from_ymd_opt(2026, 11, 25).unwrap(),
        lang: "ja".into(),
    };

    assert_eq!(
        resolve_template_variables("Meeting {{date}} {{time}}", &ctx_ja),
        "Meeting 2026-11-25 14:35"
    );
    assert_eq!(
        resolve_template_variables("{date:YYYY年MM月DD日 (ddd) [定例]}", &ctx_ja),
        "2026年11月25日 (水) 定例"
    );
    assert_eq!(
        resolve_template_variables("Prev {{yesterday}} / Next {{tomorrow}} / {{week}}", &ctx_ja),
        "Prev 2026-11-24 / Next 2026-11-26 / 2026-W48"
    );
    assert_eq!(
        resolve_template_variables(
            "{{tomorrow:MM/DD (ddd)}} / {{yesterday:yyyy/MM/DD}}",
            &ctx_ja
        ),
        "11/26 (木) / 2026/11/24"
    );
    assert_eq!(
        resolve_relative_date_token("$today", ctx_ja.target_date).as_deref(),
        Some("2026-11-25")
    );
    assert_eq!(
        resolve_relative_date_token("$next_week", ctx_ja.target_date).as_deref(),
        Some("2026-12-02")
    );
    assert_eq!(
        resolve_relative_date_token("@tomorrow", ctx_ja.target_date).as_deref(),
        Some("2026-11-26")
    );

    let dir = temp_vault("tpl_vars_code_iso");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    let boot = rt.db().unwrap().get_bootstrap(None, None).unwrap();
    let space_id = boot.active_space.id.clone();
    let page_type = boot
        .object_types
        .iter()
        .find(|t| t.slug == "page")
        .unwrap()
        .id
        .clone();

    // Template with empty default_title + code block containing `{{date}}`
    let tpl = rt
        .db_mut()
        .unwrap()
        .upsert_template(UpsertTemplateInput {
            id: None,
            space_id: space_id.clone(),
            type_id: page_type,
            name: "RFC Blueprint".into(),
            description: "Technical RFC".into(),
            icon: "file-text".into(),
            default_title: String::new(),
            subtitle: "Drafted on {{date}}".into(),
            cover_color: Some(Some("#2563EB".into())),
            cover_media_id: None,
            wide_mode: Some(true),
            properties: json!({ "status": "Draft" }),
            tag_ids: Some(vec![]),
            collection_ids: Some(vec![]),
            blocks: vec![
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "paragraph".into(),
                    content: "Created {{date}}".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "code".into(),
                    content: "const tpl = \"{{date}} {date:YYYY}\";".into(),
                    props: json!({ "language": "ts" }),
                },
            ],
            sort_order: Some(0),
            set_as_default: Some(false),
        })
        .unwrap();

    let created = rt
        .db_mut()
        .unwrap()
        .create_object_from_template(&tpl.id, None, None, None)
        .unwrap();
    assert_eq!(
        created.object.title, "Untitled",
        "Empty default_title must create an Untitled object instead of copying template name"
    );
    assert!(created.object.wide_mode);
    assert!(created.blocks[0].content.starts_with("Created 20"));
    assert_eq!(
        created.blocks[1].content,
        "const tpl = \"{{date}} {date:YYYY}\";",
        "Code blocks must never expand template date variables"
    );

    // Split persistence: `save_template_blocks` updates blocks without clobbering metadata,
    // and `update_template_meta` updates metadata/properties without clobbering blocks!
    let after_blocks = rt
        .db_mut()
        .unwrap()
        .save_template_blocks(
            &tpl.id,
            vec![BlockInput {
                id: None,
                sort_key: None,
                block_type: "heading2".into(),
                content: "**定例 {{date}}**".into(),
                props: json!({
                    "rich": [{ "type": "text", "text": "定例 {{date}}", "marks": [{ "type": "bold" }] }]
                }),
            }],
        )
        .unwrap();
    assert_eq!(after_blocks.name, "RFC Blueprint");
    assert_eq!(after_blocks.properties["status"], "Draft");
    assert_eq!(after_blocks.blocks.len(), 1);
    assert_eq!(after_blocks.blocks[0].content, "**定例 {{date}}**");

    let after_meta = rt
        .db_mut()
        .unwrap()
        .update_template_meta(UpdateTemplateMetaInput {
            id: tpl.id.clone(),
            type_id: None,
            name: Some("Updated RFC Blueprint".into()),
            description: Some("Split persistence verified".into()),
            icon: None,
            default_title: Some("RFC {{date}}".into()),
            subtitle: None,
            cover_color: None,
            cover_media_id: None,
            wide_mode: None,
            properties: Some(json!({ "status": "Active" })),
            tag_ids: None,
            collection_ids: None,
            sort_order: None,
        })
        .unwrap();
    assert_eq!(after_meta.name, "Updated RFC Blueprint");
    assert_eq!(after_meta.default_title, "RFC {{date}}");
    assert_eq!(after_meta.properties["status"], "Active");
    assert_eq!(
        after_meta.blocks.len(),
        1,
        "update_template_meta must never overwrite blocks_json"
    );
    assert_eq!(after_meta.blocks[0].content, "**定例 {{date}}**");

    // Instantiating from updated template expands default_title & content AND clears stale `props.rich`!
    let created_split = rt
        .db_mut()
        .unwrap()
        .create_object_from_template(&tpl.id, None, None, None)
        .unwrap();
    assert!(created_split.object.title.starts_with("RFC 20"));
    assert_eq!(created_split.object.properties["status"], "Active");
    assert!(created_split.blocks[0].content.starts_with("**定例 20"));
    assert!(
        created_split.blocks[0].props.get("rich").is_none(),
        "Expanded block must drop stale pre-expansion rich AST"
    );

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn templates_default_auto_apply_skip_daily_weekday_and_pre_apply_revision() {
    let dir = temp_vault("tpl_default_daily_rev");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    let boot = rt.db().unwrap().get_bootstrap(None, None).unwrap();
    let space_id = boot.active_space.id.clone();

    // Seeded workspace includes starter templates and Meeting default template
    assert!(boot.templates.len() >= 4);
    let meeting_ot = boot.object_types.iter().find(|t| t.slug == "meeting").unwrap();
    assert!(meeting_ot.default_template_id.is_some());

    let page_type = boot
        .object_types
        .iter()
        .find(|t| t.slug == "page")
        .unwrap()
        .id
        .clone();
    let daily_type = boot
        .object_types
        .iter()
        .find(|t| t.slug == "daily_note")
        .unwrap()
        .id
        .clone();

    let tag_alpha = rt
        .db_mut()
        .unwrap()
        .create_tag(CreateTagInput {
            space_id: space_id.clone(),
            name: "Alpha".into(),
            color: "#6366F1".into(),
            description: String::new(),
            pinned: None,
        })
        .unwrap();
    let tag_gamma = rt
        .db_mut()
        .unwrap()
        .create_tag(CreateTagInput {
            space_id: space_id.clone(),
            name: "Gamma".into(),
            color: "#10B981".into(),
            description: String::new(),
            pinned: None,
        })
        .unwrap();

    let page_tpl = rt
        .db_mut()
        .unwrap()
        .upsert_template(UpsertTemplateInput {
            id: None,
            space_id: space_id.clone(),
            type_id: page_type.clone(),
            name: "Standard Spec".into(),
            description: String::new(),
            icon: "sparkles".into(),
            default_title: "Spec {{date}}".into(),
            subtitle: "Auto Blueprint".into(),
            cover_color: Some(Some("#9333EA".into())),
            cover_media_id: None,
            wide_mode: Some(true),
            properties: json!({ "status": "Active" }),
            tag_ids: Some(vec![tag_alpha.id.clone()]),
            collection_ids: Some(vec![]),
            blocks: vec![
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "heading2".into(),
                    content: "Overview #Alpha".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "todo".into(),
                    content: "Review spec".into(),
                    props: json!({ "checked": false, "dueDate": "$next_week" }),
                },
            ],
            sort_order: Some(0),
            set_as_default: Some(true),
        })
        .unwrap();

    // 1. Default 1-click create_object auto-expands default_template_id!
    let auto_obj = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type.clone(),
                title: "Untitled".into(),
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
            None,
        )
        .unwrap();
    assert!(auto_obj.object.title.starts_with("Spec 20"));
    assert_eq!(auto_obj.object.subtitle, "Auto Blueprint");
    assert!(auto_obj.object.wide_mode);
    assert_eq!(auto_obj.object.properties["status"], "Active");
    assert!(auto_obj.object.tag_ids.contains(&tag_alpha.id));
    assert_eq!(auto_obj.blocks.len(), 2);
    assert!(
        auto_obj.blocks[1].props["dueDate"]
            .as_str()
            .unwrap()
            .starts_with("20"),
        "Relative $next_week dueDate in todo block must resolve to YYYY-MM-DD"
    );

    // 2. Explicit skip_default_template creates a genuinely blank object!
    let blank_obj = rt
        .db_mut()
        .unwrap()
        .create_object_with_options(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type.clone(),
                title: "Untitled".into(),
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
            false,
            true,
            None,
        )
        .unwrap();
    assert_eq!(blank_obj.object.title, "Untitled");
    assert_eq!(blank_obj.blocks.len(), 1);
    assert!(blank_obj.blocks[0].content.is_empty());

    // Applying template onto empty object replaces the single empty paragraph cleanly
    let replaced_empty = rt
        .db_mut()
        .unwrap()
        .apply_template_to_object(
            ApplyTemplateInput {
                object_id: blank_obj.object.id.clone(),
                template_id: page_tpl.id.clone(),
                mode: None,
            },
            None,
        )
        .unwrap();
    assert_eq!(replaced_empty.blocks.len(), 2);

    // Applying template onto non-empty object appends AND captures a pre-apply revision checkpoint!
    let non_empty = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type,
                title: "Existing Doc".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: Some(json!({ "status": "Draft" })),
                tag_ids: None,
                collection_ids: None,
                initial_blocks: Some(vec![BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "paragraph".into(),
                    content: "Pre-existing critical content".into(),
                    props: json!({}),
                }]),
            },
            None,
        )
        .unwrap();
    let appended = rt
        .db_mut()
        .unwrap()
        .apply_template_to_object(
            ApplyTemplateInput {
                object_id: non_empty.object.id.clone(),
                template_id: page_tpl.id.clone(),
                mode: Some("auto".into()),
            },
            None,
        )
        .unwrap();
    assert_eq!(appended.blocks.len(), 3);
    assert_eq!(appended.blocks[0].content, "Pre-existing critical content");
    assert_eq!(
        appended.object.properties["status"], "Draft",
        "Non-empty existing property must not be overwritten on template append"
    );
    let revs = rt
        .db()
        .unwrap()
        .list_object_revisions(&non_empty.object.id, None)
        .unwrap();
    assert!(
        revs.iter().any(|r| r.summary.contains("テンプレート適用前")),
        "Applying a template onto a non-empty object must save a pre-apply revision checkpoint"
    );

    // 3. Daily Note weekdayTemplateIds + streak-safe autoApplyDailyTemplate toggle
    let mon_tpl = rt
        .db_mut()
        .unwrap()
        .upsert_template(UpsertTemplateInput {
            id: None,
            space_id: space_id.clone(),
            type_id: daily_type.clone(),
            name: "Monday Kickoff".into(),
            description: String::new(),
            icon: "calendar".into(),
            default_title: String::new(),
            subtitle: "Week Kickoff {{date}}".into(),
            cover_color: None,
            cover_media_id: None,
            wide_mode: Some(false),
            properties: json!({ "mood": "Energized" }),
            tag_ids: Some(vec![]),
            collection_ids: Some(vec![]),
            blocks: vec![BlockInput {
                id: None,
                sort_key: None,
                block_type: "heading2".into(),
                content: "Weekly Goals ({{date}})".into(),
                props: json!({}),
            }],
            sort_order: Some(1),
            set_as_default: Some(false),
        })
        .unwrap();

    // 2026-11-30 is Monday (`num_days_from_sunday() == 1`). With autoApplyDailyTemplate = false,
    // get_or_create_daily_note stays empty (word_count == 0), while effective template resolves to Monday Kickoff.
    rt.db_mut()
        .unwrap()
        .update_object_type_ui_config(
            &daily_type,
            json!({
                "autoApplyDailyTemplate": false,
                "weekdayTemplateIds": { "1": mon_tpl.id }
            }),
        )
        .unwrap();
    let resolved_mon = rt
        .db()
        .unwrap()
        .resolve_effective_default_template_id(&space_id, &daily_type, Some("2026-11-30"))
        .unwrap();
    assert_eq!(resolved_mon.as_deref(), Some(mon_tpl.id.as_str()));

    let daily_off = rt
        .db_mut()
        .unwrap()
        .get_or_create_daily_note(&space_id, "2026-11-30", None)
        .unwrap();
    assert_eq!(daily_off.object.word_count, 0);

    // Enable autoApplyDailyTemplate -> 2026-12-07 (Monday) auto-expands Monday Kickoff with date 2026-12-07!
    rt.db_mut()
        .unwrap()
        .update_object_type_ui_config(
            &daily_type,
            json!({
                "autoApplyDailyTemplate": true,
                "weekdayTemplateIds": { "1": mon_tpl.id }
            }),
        )
        .unwrap();
    let daily_on = rt
        .db_mut()
        .unwrap()
        .get_or_create_daily_note(&space_id, "2026-12-07", None)
        .unwrap();
    assert_eq!(daily_on.object.subtitle, "Week Kickoff 2026-12-07");
    assert_eq!(daily_on.blocks[0].content, "Weekly Goals (2026-12-07)");

    // 4. Tag rename -> merge -> delete keeps `object_templates` synchronized!
    rt.db_mut()
        .unwrap()
        .update_tag(
            UpdateTagInput {
                id: tag_alpha.id.clone(),
                name: Some("Beta".into()),
                color: None,
                description: None,
                pinned: None,
            },
            None,
        )
        .unwrap();
    let tpl_after_rename = rt.db().unwrap().get_template(&page_tpl.id).unwrap();
    assert_eq!(tpl_after_rename.blocks[0].content, "Overview #Beta");

    rt.db_mut()
        .unwrap()
        .merge_tags(
            MergeTagsInput {
                source_tag_id: tag_alpha.id,
                target_tag_id: tag_gamma.id.clone(),
            },
            None,
        )
        .unwrap();
    let tpl_after_merge = rt.db().unwrap().get_template(&page_tpl.id).unwrap();
    assert_eq!(tpl_after_merge.tag_ids, vec![tag_gamma.id.clone()]);

    rt.db_mut().unwrap().delete_tag(&tag_gamma.id).unwrap();
    let tpl_after_del = rt.db().unwrap().get_template(&page_tpl.id).unwrap();
    assert!(tpl_after_del.tag_ids.is_empty());

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn templates_confidential_boundary_asset_cloning_and_gc_protection() {
    let dir = temp_vault("tpl_conf_boundary_gc");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    rt.enable_passphrase("TemplateVaultPass2026!", 15, Some("passphrase"))
        .unwrap();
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

    // Create confidential object with a `protection = 1` attachment
    let conf_asset = rt
        .db_mut()
        .unwrap()
        .store_bytes_as_file_asset(
            &space_id,
            true,
            "secret_spec.txt",
            b"Confidential blueprint attachment",
            OriginZone::LocalUntrusted,
        )
        .unwrap();
    assert_eq!(conf_asset.protection, 1);

    let conf_obj = rt
        .db_mut()
        .unwrap()
        .create_object_with_options(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: page_type,
                title: "Confidential Source".into(),
                subtitle: Some("Internal".into()),
                icon: Some("lock".into()),
                cover_color: Some("#EF4444".into()),
                cover_media_id: None,
                daily_date: None,
                properties: Some(json!({ "status": "Active" })),
                tag_ids: None,
                collection_ids: None,
                initial_blocks: Some(vec![BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "attachment".into(),
                    content: String::new(),
                    props: json!({ "assetId": conf_asset.id }),
                }]),
            },
            true,
            true,
            dek.as_ref(),
        )
        .unwrap();

    // 1. Saving confidential object as template WITHOUT explicit declassification flag MUST fail!
    let denied = rt.db_mut().unwrap().save_object_as_template(
        SaveObjectAsTemplateInput {
            object_id: conf_obj.object.id.clone(),
            name: "Should Fail".into(),
            description: String::new(),
            default_title: None,
            include_properties: true,
            include_tags: true,
            include_collections: true,
            include_cover: true,
            set_as_default: false,
            allow_declassify_confidential: false,
        },
        dek.as_ref(),
    );
    assert!(matches!(denied, Err(AppError::Validation(_))));

    // 2. With `allow_declassify_confidential = true`, attachment is cloned into `protection = 0`!
    let saved_tpl = rt
        .db_mut()
        .unwrap()
        .save_object_as_template(
            SaveObjectAsTemplateInput {
                object_id: conf_obj.object.id.clone(),
                name: "Declassified Blueprint".into(),
                description: "Approved reusable template".into(),
                default_title: None,
                include_properties: true,
                include_tags: true,
                include_collections: true,
                include_cover: true,
                set_as_default: false,
                allow_declassify_confidential: true,
            },
            dek.as_ref(),
        )
        .unwrap();
    let tpl_asset_id = saved_tpl.blocks[0].props["assetId"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(tpl_asset_id, conf_asset.id);
    let tpl_prot: i64 = rt
        .db()
        .unwrap()
        .conn
        .query_row(
            "SELECT protection FROM file_assets WHERE id = ?1",
            [&tpl_asset_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tpl_prot, 0);

    // Template owner scope must authorize access
    rt.db()
        .unwrap()
        .authorize_asset_access(
            &AssetOwnerScope {
                space_id: space_id.clone(),
                owner_kind: "template".into(),
                owner_id: Some(saved_tpl.id.clone()),
                asset_id: tpl_asset_id.clone(),
            },
            false,
        )
        .unwrap();

    // Purge source confidential object + run GC -> template's `protection = 0` blob MUST survive!
    let tpl_blob_id: String = rt
        .db()
        .unwrap()
        .conn
        .query_row(
            "SELECT blob_id FROM file_assets WHERE id = ?1",
            [&tpl_asset_id],
            |r| r.get(0),
        )
        .unwrap();
    let tpl_blob_path = blob_store::gblob_path(&dir, &tpl_blob_id).unwrap();
    rt.db_mut()
        .unwrap()
        .purge_object(&conf_obj.object.id, dek.as_ref())
        .unwrap();
    let empty_set = HashSet::new();
    let _ = rt
        .db_mut()
        .unwrap()
        .run_gc_sweep(&empty_set, &empty_set)
        .unwrap();
    assert!(
        tpl_blob_path.is_file(),
        "Template-referenced blob must be protected from GC sweep"
    );

    // 3. Expanding / applying template onto a new confidential object clones `protection = 0 -> 1`!
    let target_conf = rt
        .db_mut()
        .unwrap()
        .create_object_with_options(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: saved_tpl.type_id.clone(),
                title: "Target Confidential".into(),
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
            true,
            true,
            dek.as_ref(),
        )
        .unwrap();
    let applied_conf = rt
        .db_mut()
        .unwrap()
        .apply_template_to_object(
            ApplyTemplateInput {
                object_id: target_conf.object.id.clone(),
                template_id: saved_tpl.id.clone(),
                mode: Some("replace".into()),
            },
            dek.as_ref(),
        )
        .unwrap();
    let remapped_conf_aid = applied_conf.blocks[0].props["assetId"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(remapped_conf_aid, tpl_asset_id);
    let remapped_prot: i64 = rt
        .db()
        .unwrap()
        .conn
        .query_row(
            "SELECT protection FROM file_assets WHERE id = ?1",
            [&remapped_conf_aid],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(remapped_prot, 1);

    // Delete template + purge target object -> GC reclaims everything cleanly!
    rt.db_mut().unwrap().delete_template(&saved_tpl.id).unwrap();
    rt.db_mut()
        .unwrap()
        .purge_object(&target_conf.object.id, dek.as_ref())
        .unwrap();
    let _ = rt
        .db_mut()
        .unwrap()
        .run_gc_sweep(&empty_set, &empty_set)
        .unwrap();
    assert!(!tpl_blob_path.exists());

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}


struct TempVaultGuard(std::path::PathBuf);
impl Drop for TempVaultGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn batch_import_preserves_new_and_existing_tags_in_json_and_markdown() {
    let vault = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let mut rt = VaultRuntime::open(vault.path()).unwrap();
    let db = rt.db_mut().unwrap();
    let space = db
        .create_space(CreateSpaceInput {
            name: "Import".into(),
            icon: "sparkles".into(),
            color: "#6366F1".into(),
            description: String::new(),
        })
        .unwrap();
    let manifest = source.path().join("space_export.json");
    std::fs::write(
        &manifest,
        json!({
            "objects": [
                {"object": {"title": "A"}, "tagNames": ["読書", "Rust"]},
                {"object": {"title": "B"}, "tagNames": ["#rust", "Rust"]}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let report = backup::import_markdown_or_json(db, &space.id, &manifest, None).unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(report.imported_objects, 2);
    assert_eq!(report.created_tags, 2);

    let md = source.path().join("markdown");
    std::fs::create_dir(&md).unwrap();
    std::fs::write(md.join("C.md"), "---\ntags: [\"作業\", \"Rust\"]\n---\nC").unwrap();
    let report = backup::import_markdown_or_json(db, &space.id, &md, None).unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(report.imported_objects, 1);
    assert_eq!(report.created_tags, 1);
    let tags = db.list_tags(&space.id).unwrap();
    assert_eq!(tags.len(), 3);
    for (name, count) in [("読書", 1), ("Rust", 3), ("作業", 1)] {
        let tag = tags.iter().find(|t| t.name == name).unwrap();
        assert_eq!(tag.object_count, count, "{name}");
    }
}

#[test]
fn capacities_zip_streaming_import_preserves_types_embeds_tables_tags_and_timestamps() {
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    let guard = TempVaultGuard(temp_vault("cap_stream_import"));
    let dir = guard.0.clone();
    let png_real = make_tiny_png(30, 144, 255);
    let png_ogp = make_tiny_png(250, 128, 40);
    let fake_pdf = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF\n";

    // Build synthetic Capacities export `.zip` entirely in memory
    let mut zip_buf: Vec<u8> = Vec::new();
    {
        let mut zw = zip::ZipWriter::new(Cursor::new(&mut zip_buf));
        let opt = SimpleFileOptions::default();

        // 1. Starter English tutorial sample (must be skipped -> no empty `Definition` type!)
        zw.start_file("Notes/Definitions/📖 How to Use This Definitions Object.md", opt)
            .unwrap();
        zw.write_all(
            b"---\ntype: Definition\ntitle: \xF0\x9F\x93\x96 How to Use This Definitions Object\n---\n\n# \xF0\x9F\x93\x96 How to Use This Definitions Object\n\nWelcome to your Definitions object!\n",
        )
        .unwrap();

        // 2. Empty auto-generated placeholder Daily Note (must be skipped!)
        zw.start_file("Notes/DailyNotes/2026-04-01.md", opt).unwrap();
        zw.write_all(
            b"---\ntype: DailyNote\ntitle: '2026-04-01'\ndate: '2026-04-01T00:00:00.000Z'\n---\n\n# 2026-04-01\n\n_Daily note not created yet._\n*(Bot Auto-generated)*\n",
        )
        .unwrap();

        // 3. Rich Daily Note with 2-line mismatched `(N)` image embed, compound Weblink card,
        //    spaceless + JP-punctuation inline `#tags`, 4-space indented paragraph, AND SNS trend noise
        zw.start_file("Notes/DailyNotes/2026-04-05.md", opt).unwrap();
        zw.write_all(
            "---\ntype: DailyNote\ntitle: '2026-04-05'\ndate: '2026-04-05T00:00:00.000Z'\ntags: []\n---\n\n# 2026-04-05\n\n- 買い物リスト#todo\n    インデントされた補足メモ\u{200b}\n    2行目\n- 映画を観た。#映画\n\n![Untitled](../Images/Media/Untitled%20(1).png)\n[Untitled - Notes](../Images/Untitled%20(2).md)\n\n[Rust Blog](https://blog.rust-lang.org/)[Rust Blog - Notes](../Weblinks/Rust%20Blog.md)\n\n- 03:00 **自動日記(# 2026-04-05)**\n    - **注目ハッシュタグ**: #トピックA #トピックB\n"
                .as_bytes(),
        )
        .unwrap();

        // 4. Real user Image object (`Untitled (2).md` -> `Media/Untitled (1).png`)
        zw.start_file("Notes/Images/Untitled (2).md", opt).unwrap();
        zw.write_all(
            b"---\ntype: Image\ntitle: Untitled\ncreatedAt: '2026-04-05T10:15:00.000Z'\n---\n\n# Untitled\n\nMedia: ![Image](./Media/Untitled%20(1).png)\n\nNote inside image object\n",
        )
        .unwrap();
        zw.start_file("Notes/Images/Media/Untitled (1).png", opt).unwrap();
        zw.write_all(&png_real).unwrap();

        // 5. Pure Weblink OGP thumbnail Image (`Untitled (99).md` -> merged into Weblink cover!)
        zw.start_file("Notes/Images/Untitled (99).md", opt).unwrap();
        zw.write_all(
            b"---\ntype: Image\ntitle: Untitled\n---\n\n# Untitled\n\nMedia: ![Image](./Media/Untitled%20(99).png)\n",
        )
        .unwrap();
        zw.start_file("Notes/Images/Media/Untitled (99).png", opt).unwrap();
        zw.write_all(&png_ogp).unwrap();

        // 6. Weblink referencing `Untitled (99).md` + historical timestamp
        zw.start_file("Notes/Weblinks/Rust Blog.md", opt).unwrap();
        zw.write_all(
            b"---\ntype: Weblink\ntitle: Rust Blog\nurl: 'https://blog.rust-lang.org/'\ndomain: blog.rust-lang.org\npreviewImage: '[Untitled](../Images/Untitled%20(99).md)'\ncreatedAt: '2025-08-10T14:22:33.000Z'\nlastUpdated: '2025-08-11T09:00:00.000Z'\n---\n\n# Rust Blog\n\nOfficial Rust release notes.\n",
        )
        .unwrap();

        // 7. Book with YAML `>-` folded title & `2.5` half-star rating
        zw.start_file("Notes/Books/Sample Book.md", opt).unwrap();
        zw.write_all(
            "---\ntype: Book\ntitle: >-\n  Sample Book:\n  Focused Reading\nauthor: Example Author\nratingScore: 2.5\nmedium: Audiobook\ntags:\n  - 読書\n  - 'Book Club'\n  - '2026'\n---\n\n# Sample Book: Focused Reading\n\nKey takeaways.\n"
                .as_bytes(),
        )
        .unwrap();

        // 8. Custom `VendorAccount` with `[[Done]]`, labeled URL, GFM table using Capacities short `:--` delimiters & `<br>`, and `####` h4
        zw.start_file("Notes/VendorAccounts/ExampleVendor.md", opt).unwrap();
        zw.write_all(
            "---\ntype: VendorAccount\ntitle: サンプルサービス\nstatus: '[[Done]]'\nurl: '[公式サイト](https://example.com/)'\n---\n\n# サンプルサービス\n\n#### 料金比較一覧\n\n| 項目 | 数値 | 備考 |\n| :-- | -: | :-: |\n| 基本プラン | 100円<br>税込 | [[Sample Book: Focused Reading|Sample Book - Notes]] |\n"
                .as_bytes(),
        )
        .unwrap();

        // 9. PDF object (`Spec.pdf` stored encrypted as card, never FTS-indexed)
        zw.start_file("Notes/PDFs/Spec.md", opt).unwrap();
        zw.write_all(
            b"---\ntype: PDF\ntitle: Architecture Spec\npreviewImage: '[[00000000_preview]]'\n---\n\n# Architecture Spec\n\nMedia: ![PDF](./Media/Spec.pdf)\n",
        )
        .unwrap();
        zw.start_file("Notes/PDFs/Media/Spec.pdf", opt).unwrap();
        zw.write_all(fake_pdf).unwrap();

        zw.finish().unwrap();
    }

    let mut rt = VaultRuntime::open(&dir).unwrap();
    let report = crate::capacities_import::import_capacities_zip_reader(
        rt.db_mut().unwrap(),
        "Capacities (2026-04-05 12-00-00).zip",
        Cursor::new(&zip_buf),
        &CapacitiesImportOptions {
            space_id: None,
            create_new_space: true,
            new_space_name: Some("Capacities Test".into()),
            source_kind: "zip".into(),
            skip_boilerplate_and_empty_logs: true,
            merge_weblink_preview_images: true,
            fetch_weblink_metadata: false,
        },
        None,
    )
    .unwrap();

    assert!(report.warnings.is_empty(), "warnings: {:?}", report.warnings);
    assert_eq!(report.skipped, 2, "2 boilerplate/empty files must be skipped");
    assert_eq!(
        report.imported_objects, 6,
        "DailyNote + real Image + Weblink + Book + VendorAccount + PDF = 6 objects (OGP Untitled (99) merged!)"
    );
    assert_eq!(report.imported_media, 3, "real PNG + OGP PNG + Spec PDF = 3 encrypted assets");
    assert!(report.resolved_links >= 3, "Forward & table links must be resolved");

    let target_sid = report.target_space_id.clone().unwrap();
    let vmk = rt.crypto.vmk().cloned();
    let health = backup::verify_vault_health(rt.db().unwrap(), vmk.as_ref()).unwrap();
    assert!(health.integrity_ok && health.foreign_keys_ok);

    let boot = rt.db().unwrap().get_bootstrap(Some(&target_sid), None).unwrap();
    // `Definition` must NOT exist; `Image`, `PDF`, `VendorAccount` MUST exist
    assert!(!boot.object_types.iter().any(|t| t.name == "Definition"));
    let image_ot = boot.object_types.iter().find(|t| t.slug == "image").unwrap();
    assert_eq!(image_ot.object_count, 1, "Only the 1 real Image object should appear in Images");
    let custom_ot = boot
        .object_types
        .iter()
        .find(|t| t.name == "VendorAccount")
        .unwrap();
    assert!(custom_ot.properties_schema.iter().any(|p| p.key == "status" && p.prop_type == "select"));
    assert!(custom_ot.properties_schema.iter().any(|p| p.key == "url" && p.prop_type == "url"));

    // Explicit YAML names and genuine inline tags survive, headings and trends stay plain text.
    let tag_names: HashSet<_> = boot.tags.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(tag_names, HashSet::from(["読書", "Book Club", "2026", "todo", "映画"]));
    assert_eq!(report.created_tags, tag_names.len());
    assert!(boot.tags.iter().all(|tag| tag.object_count == 1));

    // Check Weblink timestamp + merged OGP `coverMediaId`
    let weblink_ot = boot.object_types.iter().find(|t| t.slug == "weblink").unwrap();
    let weblinks = rt
        .db()
        .unwrap()
        .list_objects(
            ListObjectsFilter {
                space_id: target_sid.clone(),
                type_id: Some(weblink_ot.id.clone()),
                tag_id: None,
                collection_id: None,
                search: None,
                pinned_only: None,
                confidential_only: None,
                include_deleted: Some(false),
                sort_by: None,
                sort_dir: None,
                limit: Some(10),
                offset: None,
            },
            None,
        )
        .unwrap();
    assert_eq!(weblinks.len(), 1);
    assert!(weblinks[0].cover_media_id.is_some(), "OGP thumbnail must attach as Weblink cover");
    assert_eq!(weblinks[0].created_at, "2025-08-10T14:22:33Z");
    assert_eq!(weblinks[0].updated_at, "2025-08-11T09:00:00Z");

    // Check Daily Note blocks (`image` with `refObjectId`, `object_ref`, verified `props.rich` on trend line)
    let daily = rt
        .db_mut()
        .unwrap()
        .get_or_create_daily_note(&target_sid, "2026-04-05", None)
        .unwrap();
    assert_eq!(daily.object.tag_ids.len(), 2, "Inline tags must be attached to Daily Note");
    let img_blk = daily.blocks.iter().find(|b| b.block_type == "image").unwrap();
    let real_img_obj_id = img_blk.props["refObjectId"].as_str().unwrap();
    assert!(!real_img_obj_id.is_empty());
    let real_img_detail = rt.db().unwrap().get_object_detail(real_img_obj_id, None).unwrap();
    assert_eq!(
        real_img_detail.backlinks.len(),
        1,
        "2-line media embed must create a real backlink on the Image object!"
    );

    let trend_blk = daily
        .blocks
        .iter()
        .find(|b| b.content.contains("注目ハッシュタグ"))
        .unwrap();
    assert!(
        trend_blk.props.get("rich").is_some(),
        "SNS trend block must carry verified props.rich so #トピックA stays plain text"
    );

    // Check Custom Type `heading4` + `table` + FTS searchability + table cell mention backlink
    let custom_list = rt
        .db()
        .unwrap()
        .list_objects(
            ListObjectsFilter {
                space_id: target_sid.clone(),
                type_id: Some(custom_ot.id.clone()),
                tag_id: None,
                collection_id: None,
                search: None,
                pinned_only: None,
                confidential_only: None,
                include_deleted: Some(false),
                sort_by: None,
                sort_dir: None,
                limit: Some(10),
                offset: None,
            },
            None,
        )
        .unwrap();
    let custom_obj = rt
        .db()
        .unwrap()
        .get_object_detail(&custom_list[0].id, None)
        .unwrap();
    assert_eq!(custom_obj.object.properties["status"], "Done");
    assert_eq!(custom_obj.object.properties["url"], "[公式サイト](https://example.com/)");
    assert!(custom_obj.blocks.iter().any(|b| b.block_type == "heading4"));
    let tbl_blk = custom_obj.blocks.iter().find(|b| b.block_type == "table").unwrap();
    assert_eq!(tbl_blk.props["alignments"], json!(["left", "right", "center"]));
    assert_eq!(tbl_blk.props["rows"][0][1], "100円\n税込");
    let search_hits = rt
        .db()
        .unwrap()
        .search_objects(&target_sid, "100円", 10, None)
        .unwrap();
    assert_eq!(search_hits.len(), 1, "Table cell text must be searchable via FTS5");

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn capacities_imported_weblinks_enrich_metadata_preserving_existing_fields_and_timestamps() {
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    let guard = TempVaultGuard(temp_vault("cap_weblink_enrich"));
    let dir = guard.0.clone();
    let png_ogp_existing = make_tiny_png(240, 120, 40);
    let png_ogp_fetched = make_tiny_png(40, 160, 240);

    let mut zip_buf: Vec<u8> = Vec::new();
    {
        let mut zw = zip::ZipWriter::new(Cursor::new(&mut zip_buf));
        let opt = SimpleFileOptions::default();

        // Weblink A: missing title (`Untitled`), missing description, missing previewImage, missing favicon
        zw.start_file("Notes/Weblinks/Untitled.md", opt).unwrap();
        zw.write_all(
            b"---\ntype: Weblink\ntitle: Untitled\ndescription: null\npreviewImage: null\nurl: 'https://example.com/guide'\ndomain: example.com\ncreatedAt: '2025-05-01T10:00:00.000Z'\nlastUpdated: '2025-05-02T12:00:00.000Z'\n---\n\n# Untitled\n\nPersonal memo body.\n",
        )
        .unwrap();

        // OGP preview image object for Weblink B
        zw.start_file("Notes/Images/Untitled (99).md", opt).unwrap();
        zw.write_all(
            b"---\ntype: Image\ntitle: Untitled\n---\n\n# Untitled\n\nMedia: ![Image](./Media/Untitled%20(99).png)\n",
        )
        .unwrap();
        zw.start_file("Notes/Images/Media/Untitled (99).png", opt)
            .unwrap();
        zw.write_all(&png_ogp_existing).unwrap();

        // Weblink B: already has custom title, description, and previewImage cover (only lacks favicon & polished site_name)
        zw.start_file("Notes/Weblinks/Custom Rust Title.md", opt)
            .unwrap();
        zw.write_all(
            b"---\ntype: Weblink\ntitle: Custom Rust Title\ndescription: User summary\npreviewImage: '[Untitled](../Images/Untitled%20(99).md)'\nurl: 'https://blog.rust-lang.org/'\ndomain: blog.rust-lang.org\ncreatedAt: '2025-08-10T14:22:33.000Z'\nlastUpdated: '2025-08-11T09:00:00.000Z'\n---\n\n# Custom Rust Title\n",
        )
        .unwrap();

        zw.finish().unwrap();
    }

    let mut rt = VaultRuntime::open(&dir).unwrap();
    let report = crate::capacities_import::import_capacities_zip_reader(
        rt.db_mut().unwrap(),
        "Capacities (2026-04-05 12-00-00).zip",
        Cursor::new(&zip_buf),
        &CapacitiesImportOptions {
            space_id: None,
            create_new_space: true,
            new_space_name: Some("Weblink Enrich Test".into()),
            source_kind: "zip".into(),
            skip_boilerplate_and_empty_logs: true,
            merge_weblink_preview_images: true,
            fetch_weblink_metadata: false,
        },
        None,
    )
    .unwrap();

    assert_eq!(report.imported_weblink_ids.len(), 2);
    let target_sid = report.target_space_id.clone().unwrap();

    let targets = rt
        .db()
        .unwrap()
        .collect_weblink_enrichment_targets(&target_sid, Some(&report.imported_weblink_ids), None)
        .unwrap();
    assert_eq!(targets.len(), 2);

    let target_a = targets
        .iter()
        .find(|t| t.url == "https://example.com/guide")
        .unwrap();
    assert!(target_a.needs.needs_title);
    assert!(target_a.needs.needs_subtitle);
    assert!(target_a.needs.needs_cover);
    assert!(target_a.needs.needs_favicon);

    let target_b = targets
        .iter()
        .find(|t| t.url == "https://blog.rust-lang.org/")
        .unwrap();
    assert!(!target_b.needs.needs_title);
    assert!(!target_b.needs.needs_subtitle);
    assert!(!target_b.needs.needs_cover);
    assert!(target_b.needs.needs_favicon);

    let before_b = rt
        .db()
        .unwrap()
        .get_object_detail(&target_b.object_id, None)
        .unwrap();
    let original_cover_b = before_b.object.cover_media_id.clone().unwrap();

    // Enrich Weblink A: fills title, subtitle, cover thumbnail, favicon, site_name, author while preserving timestamps
    let meta_a = WeblinkMetadata {
        url: "https://example.com/guide".into(),
        canonical_url: "https://example.com/guide".into(),
        title: "PKM Complete Handbook".into(),
        description: "Comprehensive guide to object-based note-taking.".into(),
        site_name: "Example Handbook".into(),
        author: Some("Jane Author".into()),
        image_url: Some("https://example.com/og.png".into()),
        favicon_url: Some("https://example.com/favicon.png".into()),
        thumbnail_mime: Some("image/png".into()),
        thumbnail_base64: None,
        thumbnail_filename: Some("weblink_cover.png".into()),
        favicon_data_url: Some("data:image/png;base64,iVBORw0KGgo=".into()),
        fetched: true,
        error_hint: None,
    };
    let enriched_a = rt
        .db_mut()
        .unwrap()
        .apply_weblink_enrichment(&target_a.object_id, &meta_a, Some(&png_ogp_fetched), None)
        .unwrap()
        .expect("Weblink A must be enriched");
    assert_eq!(enriched_a.object.title, "PKM Complete Handbook");
    assert_eq!(
        enriched_a.object.subtitle,
        "Comprehensive guide to object-based note-taking."
    );
    assert!(enriched_a.object.cover_media_id.is_some());
    assert!(enriched_a.asset_refs.contains_key("cover"));
    assert_eq!(
        enriched_a.object.properties["faviconDataUrl"],
        "data:image/png;base64,iVBORw0KGgo="
    );
    assert_eq!(enriched_a.object.properties["source"], "Example Handbook");
    assert_eq!(enriched_a.object.properties["author"], "Jane Author");
    assert_eq!(enriched_a.object.created_at, "2025-05-01T10:00:00Z");
    assert_eq!(enriched_a.object.updated_at, "2025-05-02T12:00:00Z");
    assert_eq!(enriched_a.object.revision, 2);

    // Newly fetched title & subtitle must be searchable via FTS5
    let hits = rt
        .db()
        .unwrap()
        .search_objects(&target_sid, "Handbook", 10, None)
        .unwrap();
    assert!(hits.iter().any(|h| h.object_id == target_a.object_id));

    // Enrich Weblink B: preserves custom title, user summary, and original Capacities cover; adds favicon & site_name
    let meta_b = WeblinkMetadata {
        url: "https://blog.rust-lang.org/".into(),
        canonical_url: "https://blog.rust-lang.org/".into(),
        title: "Rust Blog Official".into(),
        description: "Official announcements from the Rust team.".into(),
        site_name: "Rust Blog".into(),
        author: None,
        image_url: Some("https://blog.rust-lang.org/og.png".into()),
        favicon_url: Some("https://blog.rust-lang.org/favicon.ico".into()),
        thumbnail_mime: Some("image/png".into()),
        thumbnail_base64: None,
        thumbnail_filename: Some("weblink_cover.png".into()),
        favicon_data_url: Some("data:image/x-icon;base64,AAABAAE=".into()),
        fetched: true,
        error_hint: None,
    };
    let enriched_b = rt
        .db_mut()
        .unwrap()
        .apply_weblink_enrichment(&target_b.object_id, &meta_b, Some(&png_ogp_fetched), None)
        .unwrap()
        .expect("Weblink B must receive favicon & source");
    assert_eq!(enriched_b.object.title, "Custom Rust Title");
    assert_eq!(enriched_b.object.subtitle, "User summary");
    assert_eq!(
        enriched_b.object.cover_media_id.as_deref(),
        Some(original_cover_b.as_str())
    );
    assert_eq!(
        enriched_b.object.properties["faviconDataUrl"],
        "data:image/x-icon;base64,AAABAAE="
    );
    assert_eq!(enriched_b.object.properties["source"], "Rust Blog");
    assert_eq!(enriched_b.object.created_at, "2025-08-10T14:22:33Z");
    assert_eq!(enriched_b.object.updated_at, "2025-08-11T09:00:00Z");

    // Re-collecting enrichment targets for the space must now be empty (100% idempotent!)
    let remaining = rt
        .db()
        .unwrap()
        .collect_weblink_enrichment_targets(&target_sid, None, None)
        .unwrap();
    assert!(
        remaining.is_empty(),
        "Expected 0 remaining weblink enrichment targets, got {}",
        remaining.len()
    );

    // Full DB integrity + foreign key check
    let vmk = rt.crypto.vmk().cloned();
    let health = backup::verify_vault_health(rt.db().unwrap(), vmk.as_ref()).unwrap();
    assert!(health.integrity_ok && health.foreign_keys_ok);

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn local_capacities_zip_dry_run_into_temp_encrypted_vault_if_present() {
    let real_zip = if let Some(env_path) = std::env::var_os("GAPACITIES_TEST_CAPACITIES_ZIP") {
        std::path::PathBuf::from(env_path)
    } else {
        let cap_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .unwrap()
            .join("Capacities");
        let found = std::fs::read_dir(&cap_dir)
            .ok()
            .and_then(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .find(|p| p.is_file() && p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("zip")))
            });
        match found {
            Some(p) => p,
            None => return,
        }
    };
    if !real_zip.is_file() {
        return;
    }

    let guard = TempVaultGuard(temp_vault("cap_local_dry_run"));
    let dir = guard.0.clone();
    {
        let mut rt = VaultRuntime::open(&dir).unwrap();
        let report = crate::capacities_import::import_capacities_bundle(
            rt.db_mut().unwrap(),
            &real_zip,
            &CapacitiesImportOptions {
                space_id: None,
                create_new_space: true,
                new_space_name: Some("Capacities Verify".into()),
                source_kind: "zip".into(),
                skip_boilerplate_and_empty_logs: true,
                merge_weblink_preview_images: true,
                fetch_weblink_metadata: false,
            },
            None,
        )
        .unwrap();

        // Privacy-strict assertions: verify aggregate counts & cryptographic DB integrity ONLY (never log content)
        assert!(
            report.warnings.is_empty(),
            "Expected zero import warnings, got {} warning(s)",
            report.warnings.len()
        );
        assert!(
            report.imported_objects >= 500,
            "Unexpected imported_objects count: {}",
            report.imported_objects
        );
        assert!(
            report.imported_media >= 190,
            "Unexpected imported_media count: {}",
            report.imported_media
        );
        assert!(
            report.resolved_links >= 150,
            "Unexpected resolved_links count: {}",
            report.resolved_links
        );

        let vmk = rt.crypto.vmk().cloned();
        let health = backup::verify_vault_health(rt.db().unwrap(), vmk.as_ref()).unwrap();
        assert!(health.integrity_ok, "PRAGMA integrity_check failed");
        assert!(health.foreign_keys_ok, "PRAGMA foreign_key_check failed");

        let table_block_count: i64 = rt
            .db()
            .unwrap()
            .conn
            .query_row(
                "SELECT COUNT(*) FROM blocks WHERE block_type = 'table'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            table_block_count >= 8,
            "Expected all Markdown tables (including short `:--` delimiters) to import as table blocks, got {table_block_count}"
        );

        println!(
            "[Capacities Dry-Run Aggregate Summary] objects={}, media={}, skipped={}, created_types={}, created_tags={}, resolved_links={}, blocks={}, tables={}, file_assets={}",
            report.imported_objects,
            report.imported_media,
            report.skipped,
            report.created_types,
            report.created_tags,
            report.resolved_links,
            health.total_blocks,
            table_block_count,
            health.total_file_assets
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn persisted_active_space_restores_on_reopen_with_workspace_session_fallback() {
    let dir = temp_vault("persisted_active_space");

    let (space1_id, space2_id, space3_id, space2_pinned_id) = {
        let mut rt = VaultRuntime::open(&dir).unwrap();
        let boot1 = rt.db().unwrap().get_bootstrap(None, None).unwrap();
        let space1_id = boot1.active_space.id.clone();

        let space2 = rt
            .db_mut()
            .unwrap()
            .create_space(CreateSpaceInput {
                name: "Work Space".into(),
                icon: "briefcase".into(),
                color: "#2563EB".into(),
                description: "Second space".into(),
            })
            .unwrap();
        let space3 = rt
            .db_mut()
            .unwrap()
            .create_space(CreateSpaceInput {
                name: "Research Space".into(),
                icon: "book-open".into(),
                color: "#10B981".into(),
                description: "Third space".into(),
            })
            .unwrap();

        let boot2 = rt.db().unwrap().get_bootstrap(Some(&space2.id), None).unwrap();
        let page_type = boot2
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
                    space_id: space2.id.clone(),
                    type_id: page_type,
                    title: "Space 2 Pinned Page".into(),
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
                None,
            )
            .unwrap();
        rt.db_mut()
            .unwrap()
            .update_object_meta(
                UpdateObjectMetaInput {
                    id: created.object.id.clone(),
                    expected_revision: None,
                    type_id: None,
                    title: None,
                    subtitle: None,
                    icon: None,
                    cover_color: None,
                    cover_media_id: None,
                    wide_mode: None,
                    properties: None,
                    pinned: Some(true),
                    tag_ids: None,
                    collection_ids: None,
                },
                None,
            )
            .unwrap();

        // 1. Legacy/fallback path: only `workspaceSession.spaceId` is stored
        rt.db()
            .unwrap()
            .set_app_setting(
                "workspaceSession",
                json!({
                    "spaceId": space2.id,
                    "activeTabId": "tab_2",
                    "sidebarOpen": true,
                    "tabs": [{ "id": "tab_2", "title": "Home", "icon": "home", "route": { "kind": "home" } }]
                }),
            )
            .unwrap();
        let from_session = rt.db().unwrap().get_bootstrap(None, None).unwrap();
        assert_eq!(
            from_session.active_space.id, space2.id,
            "get_bootstrap(None) must fall back to workspaceSession.spaceId when activeSpaceId is absent"
        );

        // 2. Explicit `activeSpaceId` takes priority over stale `workspaceSession.spaceId`
        rt.db()
            .unwrap()
            .set_app_setting("activeSpaceId", json!(space3.id))
            .unwrap();
        let from_active_key = rt.db().unwrap().get_bootstrap(None, None).unwrap();
        assert_eq!(
            from_active_key.active_space.id, space3.id,
            "Explicit activeSpaceId setting must take precedence over workspaceSession.spaceId"
        );

        // 3. Explicit `space_id: Some(...)` still overrides persisted activeSpaceId
        let explicit_space1 = rt.db().unwrap().get_bootstrap(Some(&space1_id), None).unwrap();
        assert_eq!(explicit_space1.active_space.id, space1_id);

        // Persist Space 2 as final active space before shutting down runtime
        rt.db()
            .unwrap()
            .set_app_setting("activeSpaceId", json!(space2.id))
            .unwrap();
        (space1_id, space2.id, space3.id, created.object.id)
    };

    // Reopen vault from scratch (simulates full app restart)
    {
        let mut rt2 = VaultRuntime::open(&dir).unwrap();
        let reboot = rt2.db().unwrap().get_bootstrap(None, None).unwrap();
        assert_eq!(
            reboot.active_space.id, space2_id,
            "Reopened vault must boot into the last active space"
        );
        assert!(
            reboot.pinned_objects.iter().any(|o| o.id == space2_pinned_id),
            "Bootstrapped pinned objects must belong to the restored active space"
        );
        assert_ne!(reboot.active_space.id, space1_id);
        assert_ne!(reboot.active_space.id, space3_id);

        // 4. Stale/deleted activeSpaceId falls back to valid workspaceSession.spaceId, then first space
        rt2.db()
            .unwrap()
            .set_app_setting("activeSpaceId", json!("nonexistent_space_id"))
            .unwrap();
        let fallback_to_session = rt2.db().unwrap().get_bootstrap(None, None).unwrap();
        assert_eq!(fallback_to_session.active_space.id, space2_id);

        rt2.db()
            .unwrap()
            .set_app_setting(
                "workspaceSession",
                json!({
                    "spaceId": "also_nonexistent_space_id",
                    "activeTabId": "tab_x",
                    "sidebarOpen": true,
                    "tabs": []
                }),
            )
            .unwrap();
        let fallback_to_first = rt2.db().unwrap().get_bootstrap(None, None).unwrap();
        assert_eq!(
            fallback_to_first.active_space.id, space1_id,
            "When both persisted IDs are invalid, get_bootstrap(None) must fall back to the first space"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reorder_object_types_persists_validates_space_isolation_and_records_sync_changes() {
    let dir = temp_vault("reorder_object_types");

    let (space1_id, expected_ids): (String, Vec<String>) = {
        let mut rt = VaultRuntime::open(&dir).unwrap();
        let boot = rt.db().unwrap().get_bootstrap(None, None).unwrap();
        let space1_id = boot.active_space.id.clone();
        let initial_ids: Vec<String> = boot.object_types.iter().map(|ot| ot.id.clone()).collect();
        assert!(initial_ids.len() >= 5);

        let space2 = rt
            .db_mut()
            .unwrap()
            .create_space(CreateSpaceInput {
                name: "Other Space".into(),
                icon: "folder".into(),
                color: "#0EA5E9".into(),
                description: String::new(),
            })
            .unwrap();
        let space2_types = rt.db().unwrap().list_object_types(&space2.id).unwrap();
        let foreign_type_id = space2_types[0].id.clone();

        // Validation guards: empty, duplicates, nonexistent, and cross-space IDs must all fail.
        assert!(rt
            .db_mut()
            .unwrap()
            .reorder_object_types(&space1_id, &[])
            .is_err());
        assert!(rt
            .db_mut()
            .unwrap()
            .reorder_object_types(&space1_id, &[initial_ids[0].clone(), initial_ids[0].clone()])
            .is_err());
        assert!(rt
            .db_mut()
            .unwrap()
            .reorder_object_types(&space1_id, &["nonexistent_type".into()])
            .is_err());
        assert!(rt
            .db_mut()
            .unwrap()
            .reorder_object_types(&space1_id, &[foreign_type_id])
            .is_err());

        // Move the last item to index 0 and the first item to index 2.
        let mut desired = initial_ids.clone();
        let moved_tail = desired.pop().unwrap();
        desired.insert(0, moved_tail);
        let moved_orig_first = desired.remove(1);
        desired.insert(2, moved_orig_first);

        let reordered = rt
            .db_mut()
            .unwrap()
            .reorder_object_types(&space1_id, &desired)
            .unwrap();
        let reordered_ids: Vec<String> = reordered.iter().map(|ot| ot.id.clone()).collect();
        assert_eq!(reordered_ids, desired);
        for (idx, ot) in reordered.iter().enumerate() {
            assert_eq!(ot.sort_order, idx as i64);
        }

        // Verify sync_change_log recorded object_type upserts for the moved rows.
        let sync_count: i64 = rt
            .db()
            .unwrap()
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sync_change_log WHERE entity_type = 'object_type' AND space_id = ?1",
                rusqlite::params![&space1_id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(sync_count > 0);

        // Partial subset preserves omitted types at the tail in their existing relative order.
        let subset = vec![desired[2].clone(), desired[0].clone()];
        let after_partial = rt
            .db_mut()
            .unwrap()
            .reorder_object_types(&space1_id, &subset)
            .unwrap();
        let after_partial_ids: Vec<String> = after_partial.iter().map(|ot| ot.id.clone()).collect();
        let mut expected_partial = subset;
        for id in &desired {
            if !expected_partial.contains(id) {
                expected_partial.push(id.clone());
            }
        }
        assert_eq!(after_partial_ids, expected_partial);

        // Space 2's order must remain completely untouched.
        let space2_after: Vec<String> = rt
            .db()
            .unwrap()
            .list_object_types(&space2.id)
            .unwrap()
            .into_iter()
            .map(|ot| ot.id)
            .collect();
        let space2_before: Vec<String> = space2_types.into_iter().map(|ot| ot.id).collect();
        assert_eq!(space2_after, space2_before);

        (space1_id, expected_partial)
    };

    // Reopen vault and confirm custom sort order persisted across restart.
    {
        let mut rt2 = VaultRuntime::open(&dir).unwrap();
        let reboot = rt2.db().unwrap().get_bootstrap(Some(&space1_id), None).unwrap();
        let reboot_ids: Vec<String> = reboot.object_types.iter().map(|ot| ot.id.clone()).collect();
        assert_eq!(reboot_ids, expected_ids);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn preview_object_draft_is_read_only_and_resolves_templates() {
    let dir = temp_vault("preview_object_draft");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    let boot = rt.db().unwrap().get_bootstrap(None, None).unwrap();
    let space_id = boot.active_space.id.clone();

    let meeting_ot = boot
        .object_types
        .iter()
        .find(|t| t.slug == "meeting")
        .unwrap()
        .clone();
    let daily_ot = boot
        .object_types
        .iter()
        .find(|t| t.slug == "daily_note")
        .unwrap()
        .clone();

    // Create a weekday template for Daily Note (2026-11-27 is Friday = 5)
    let friday_tpl = rt
        .db_mut()
        .unwrap()
        .upsert_template(UpsertTemplateInput {
            id: None,
            space_id: space_id.clone(),
            type_id: daily_ot.id.clone(),
            name: "Friday Review".into(),
            description: String::new(),
            icon: "calendar".into(),
            default_title: String::new(),
            subtitle: "Review for {{date}}".into(),
            cover_color: Some(Some("#D97706".into())),
            cover_media_id: None,
            wide_mode: Some(true),
            properties: json!({}),
            tag_ids: Some(vec![]),
            collection_ids: Some(vec![]),
            blocks: vec![BlockInput {
                id: None,
                sort_key: None,
                block_type: "heading2".into(),
                content: "Wins on {{date}}".into(),
                props: json!({}),
            }],
            sort_order: None,
            set_as_default: None,
        })
        .unwrap();

    // Capture DB row counts & sync_change_log counts before calling preview_object_draft
    let objects_before: i64 = rt
        .db()
        .unwrap()
        .conn
        .query_row("SELECT COUNT(*) FROM objects", [], |r| r.get(0))
        .unwrap();
    let sync_before: i64 = rt
        .db()
        .unwrap()
        .conn
        .query_row("SELECT COUNT(*) FROM sync_change_log", [], |r| r.get(0))
        .unwrap();

    // 1. Default template preview for Meeting resolves title/blocks without inserting any object
    let meeting_preview = rt
        .db()
        .unwrap()
        .preview_object_draft(PreviewObjectDraftInput {
            space_id: space_id.clone(),
            type_id: Some(meeting_ot.id.clone()),
            template_id: None,
            daily_date: None,
            skip_default_template: false,
            title_override: None,
        })
        .unwrap();
    assert!(meeting_preview.source_template_id.is_some());
    assert!(meeting_preview.detail.object.id.is_empty());
    assert_eq!(meeting_preview.detail.object.revision, 0);
    assert!(!meeting_preview.detail.blocks.is_empty());

    // 2. Skip default template yields empty draft with empty title
    let blank_preview = rt
        .db()
        .unwrap()
        .preview_object_draft(PreviewObjectDraftInput {
            space_id: space_id.clone(),
            type_id: Some(meeting_ot.id.clone()),
            template_id: None,
            daily_date: None,
            skip_default_template: true,
            title_override: None,
        })
        .unwrap();
    assert!(blank_preview.source_template_id.is_none());
    assert_eq!(blank_preview.detail.object.title, "");
    assert_eq!(blank_preview.detail.blocks.len(), 1);
    assert_eq!(blank_preview.detail.blocks[0].content, "");

    // 3. Daily Note draft with autoApplyDailyTemplate OFF returns empty paragraph
    let daily_blank = rt
        .db()
        .unwrap()
        .preview_object_draft(PreviewObjectDraftInput {
            space_id: space_id.clone(),
            type_id: None,
            template_id: None,
            daily_date: Some("2026-11-27".into()),
            skip_default_template: false,
            title_override: None,
        })
        .unwrap();
    assert!(daily_blank.source_template_id.is_none());
    assert_eq!(
        daily_blank.detail.object.daily_date.as_deref(),
        Some("2026-11-27")
    );
    assert_eq!(daily_blank.detail.blocks.len(), 1);
    assert_eq!(daily_blank.detail.blocks[0].content, "");

    // Verify ZERO writes occurred across all previews
    let objects_after: i64 = rt
        .db()
        .unwrap()
        .conn
        .query_row("SELECT COUNT(*) FROM objects", [], |r| r.get(0))
        .unwrap();
    let sync_after: i64 = rt
        .db()
        .unwrap()
        .conn
        .query_row("SELECT COUNT(*) FROM sync_change_log", [], |r| r.get(0))
        .unwrap();
    assert_eq!(objects_before, objects_after);
    assert_eq!(sync_before, sync_after);

    // 4. Turn ON autoApplyDailyTemplate with Friday weekday template -> preview resolves variables without DB writes
    rt.db_mut()
        .unwrap()
        .update_object_type_ui_config(
            &daily_ot.id,
            json!({
                "autoApplyDailyTemplate": true,
                "weekdayTemplateIds": { "5": friday_tpl.id }
            }),
        )
        .unwrap();

    let objects_before_auto: i64 = rt
        .db()
        .unwrap()
        .conn
        .query_row("SELECT COUNT(*) FROM objects", [], |r| r.get(0))
        .unwrap();
    let daily_auto = rt
        .db()
        .unwrap()
        .preview_object_draft(PreviewObjectDraftInput {
            space_id: space_id.clone(),
            type_id: None,
            template_id: None,
            daily_date: Some("2026-11-27".into()),
            skip_default_template: false,
            title_override: None,
        })
        .unwrap();
    assert_eq!(
        daily_auto.source_template_id.as_deref(),
        Some(friday_tpl.id.as_str())
    );
    assert_eq!(daily_auto.detail.object.subtitle, "Review for 2026-11-27");
    assert!(daily_auto.detail.object.wide_mode);
    assert_eq!(daily_auto.detail.blocks[0].content, "Wins on 2026-11-27");
    let objects_after_auto: i64 = rt
        .db()
        .unwrap()
        .conn
        .query_row("SELECT COUNT(*) FROM objects", [], |r| r.get(0))
        .unwrap();
    assert_eq!(objects_before_auto, objects_after_auto);

    // 5. One-shot creation with initial wide_mode + pinned persists in rev 1
    let persisted = rt
        .db_mut()
        .unwrap()
        .create_object_with_initial_state(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: meeting_ot.id.clone(),
                title: "Materialized Meeting".into(),
                subtitle: Some("Sub".into()),
                icon: None,
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: Some(json!({})),
                tag_ids: Some(vec![]),
                collection_ids: Some(vec![]),
                initial_blocks: Some(vec![BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "paragraph".into(),
                    content: "Hello".into(),
                    props: json!({}),
                }]),
            },
            false,
            true,
            true,
            true,
            None,
        )
        .unwrap();
    assert_eq!(persisted.object.revision, 1);
    assert!(persisted.object.wide_mode);
    assert!(persisted.object.pinned);
    assert_eq!(persisted.blocks[0].content, "Hello");

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn delete_space_enforces_guards_cleans_data_fts_settings_and_respects_snapshots() {
    let dir = temp_vault("delete_space_full");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    let vmk = rt.crypto.vmk().unwrap().clone();
    let dek = rt.crypto.dek().copied();
    let empty_leases: HashSet<String> = HashSet::new();

    let boot1 = rt.db().unwrap().get_bootstrap(None, dek.as_ref()).unwrap();
    let space1_id = boot1.active_space.id.clone();
    let space1_name = boot1.active_space.name.clone();
    let space1_page_type = boot1
        .object_types
        .iter()
        .find(|ot| ot.slug == "page")
        .unwrap()
        .id
        .clone();

    // 1. Last remaining space MUST NOT be deletable even when confirm_name matches!
    let sum1 = rt
        .db()
        .unwrap()
        .get_space_deletion_summary(&space1_id)
        .unwrap();
    assert_eq!(sum1.total_spaces, 1);
    assert!(!sum1.can_delete);
    let last_err = rt.db_mut().unwrap().delete_space(
        DeleteSpaceInput {
            space_id: space1_id.clone(),
            confirm_name: space1_name.clone(),
        },
        Some(&HashSet::new()),
        &empty_leases,
    );
    assert!(
        matches!(last_err, Err(AppError::Validation(_))),
        "Deleting the last remaining space must be rejected"
    );

    // Seed an object & attachment in space1 that MUST survive deleting other spaces
    let s1_asset = rt
        .db_mut()
        .unwrap()
        .store_bytes_as_file_asset(
            &space1_id,
            false,
            "keep-me.txt",
            b"Space 1 survivor payload",
            OriginZone::LocalUntrusted,
        )
        .unwrap();
    let s1_blob_id: String = rt
        .db()
        .unwrap()
        .conn
        .query_row(
            "SELECT blob_id FROM file_assets WHERE id = ?1",
            [&s1_asset.id],
            |r| r.get(0),
        )
        .unwrap();
    let s1_blob_path = blob_store::gblob_path(&dir, &s1_blob_id).unwrap();
    let _s1_note = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space1_id.clone(),
                type_id: space1_page_type,
                title: "SpaceOneSurvivorAlpha".into(),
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
                    sort_key: None,
                    block_type: "attachment".into(),
                    content: "Keep this intact".into(),
                    props: json!({ "assetId": s1_asset.id }),
                }]),
            },
            dek.as_ref(),
        )
        .unwrap();

    // 2. Create space2 with rich dependent records (custom type, template + default_template_id,
    //    active object + attachment + revision, trashed object, tag, collection, saved query)
    let space2 = rt
        .db_mut()
        .unwrap()
        .create_space(CreateSpaceInput {
            name: "Project Alpha".into(),
            icon: "folder".into(),
            color: "#10B981".into(),
            description: "Temporary space to be deleted".into(),
        })
        .unwrap();
    let s2_types = rt.db().unwrap().list_object_types(&space2.id).unwrap();
    let s2_seeded_custom_count = s2_types.iter().filter(|ot| !ot.is_builtin).count() as i64;
    let s2_page_type = s2_types.iter().find(|ot| ot.slug == "page").unwrap().id.clone();

    let s2_custom_type = rt
        .db_mut()
        .unwrap()
        .upsert_object_type(UpsertObjectTypeInput {
            id: None,
            space_id: space2.id.clone(),
            name: "Project".into(),
            plural_name: "Projects".into(),
            description: String::new(),
            icon: "layers".into(),
            color: "#2563EB".into(),
            layout: "standard".into(),
            properties_schema: vec![],
            ui_config: None,
            default_template_id: None,
        })
        .unwrap();
    let s2_tag = rt
        .db_mut()
        .unwrap()
        .create_tag(CreateTagInput {
            space_id: space2.id.clone(),
            name: "alpha-tag".into(),
            color: "#6366F1".into(),
            description: String::new(),
            pinned: None,
        })
        .unwrap();
    let s2_col = rt
        .db_mut()
        .unwrap()
        .create_collection(CreateCollectionInput {
            space_id: space2.id.clone(),
            type_id: Some(s2_custom_type.id.clone()),
            name: "Alpha Collection".into(),
            description: String::new(),
            icon: "layers".into(),
            color: "#0EA5E9".into(),
        })
        .unwrap();
    let s2_asset = rt
        .db_mut()
        .unwrap()
        .store_bytes_as_file_asset(
            &space2.id,
            false,
            "doomed.txt",
            b"Space 2 attachment payload to reclaim",
            OriginZone::LocalUntrusted,
        )
        .unwrap();
    let s2_blob_id: String = rt
        .db()
        .unwrap()
        .conn
        .query_row(
            "SELECT blob_id FROM file_assets WHERE id = ?1",
            [&s2_asset.id],
            |r| r.get(0),
        )
        .unwrap();
    let s2_blob_path = blob_store::gblob_path(&dir, &s2_blob_id).unwrap();
    assert!(s2_blob_path.is_file());

    let s2_tpl = rt
        .db_mut()
        .unwrap()
        .upsert_template(UpsertTemplateInput {
            id: None,
            space_id: space2.id.clone(),
            type_id: s2_custom_type.id.clone(),
            name: "Alpha Template".into(),
            description: String::new(),
            icon: "file-text".into(),
            default_title: "Untitled Alpha".into(),
            subtitle: String::new(),
            cover_color: None,
            cover_media_id: Some(Some(s2_asset.id.clone())),
            wide_mode: Some(false),
            properties: json!({}),
            tag_ids: Some(vec![s2_tag.id.clone()]),
            collection_ids: Some(vec![s2_col.id.clone()]),
            blocks: vec![],
            sort_order: None,
            set_as_default: Some(true),
        })
        .unwrap();
    rt.db_mut()
        .unwrap()
        .set_default_template(&space2.id, &s2_custom_type.id, Some(&s2_tpl.id))
        .unwrap();

    let s2_obj = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space2.id.clone(),
                type_id: s2_custom_type.id.clone(),
                title: "DoomedSpaceTwoObjectZeta".into(),
                subtitle: None,
                icon: None,
                cover_color: None,
                cover_media_id: Some(s2_asset.id.clone()),
                daily_date: None,
                properties: None,
                tag_ids: Some(vec![s2_tag.id.clone()]),
                collection_ids: Some(vec![s2_col.id.clone()]),
                initial_blocks: Some(vec![BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "attachment".into(),
                    content: "SpaceTwoUniqueBodyToken".into(),
                    props: json!({ "assetId": s2_asset.id }),
                }]),
            },
            dek.as_ref(),
        )
        .unwrap();
    // Create a second revision to populate `object_revisions` + `revision_asset_refs`
    rt.db_mut()
        .unwrap()
        .save_object_blocks(
            &s2_obj.object.id,
            vec![BlockInput {
                id: None,
                sort_key: None,
                block_type: "paragraph".into(),
                content: "Updated body after revision".into(),
                props: json!({}),
            }],
            None,
            dek.as_ref(),
        )
        .unwrap();
    // Create a trashed object too
    let s2_trash = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space2.id.clone(),
                type_id: s2_page_type,
                title: "Trashed Item".into(),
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
    rt.db_mut()
        .unwrap()
        .soft_delete_object(&s2_trash.object.id)
        .unwrap();

    // Summary reflects exact counts
    let sum2 = rt
        .db()
        .unwrap()
        .get_space_deletion_summary(&space2.id)
        .unwrap();
    assert!(sum2.can_delete);
    assert_eq!(sum2.total_spaces, 2);
    assert_eq!(sum2.space_name, "Project Alpha");
    assert_eq!(sum2.object_count, 1);
    assert_eq!(sum2.trash_count, 1);
    assert_eq!(sum2.custom_type_count, s2_seeded_custom_count + 1);
    assert_eq!(sum2.tag_count, 1);
    assert_eq!(sum2.collection_count, 1);
    assert_eq!(sum2.template_count, 1);
    assert_eq!(sum2.file_asset_count, 1);
    assert!(sum2.blob_disk_bytes > 0);

    // 3. Confirmation name MUST match strictly (case-sensitive, no extra whitespace)
    for bad_confirm in ["", "project alpha", " Project Alpha ", "Project"] {
        let err = rt.db_mut().unwrap().delete_space(
            DeleteSpaceInput {
                space_id: space2.id.clone(),
                confirm_name: bad_confirm.into(),
            },
            Some(&HashSet::new()),
            &empty_leases,
        );
        assert!(
            matches!(err, Err(AppError::Validation(_))),
            "Mismatched confirm_name '{bad_confirm}' must be rejected"
        );
    }

    // Persist space2 as activeSpaceId + workspaceSession to verify cleanup on delete
    rt.db()
        .unwrap()
        .set_app_setting("activeSpaceId", json!(space2.id))
        .unwrap();
    rt.db()
        .unwrap()
        .set_app_setting(
            "workspaceSession",
            json!({ "spaceId": space2.id, "activeTabId": "t1", "sidebarOpen": true, "tabs": [] }),
        )
        .unwrap();

    // 4. Execute valid deletion of space2 (not pinned by any snapshot -> .gblob reclaimed immediately)
    let retained_none =
        backup::collect_snapshot_retained_blobs(&dir, rt.active_gen.as_deref(), &vmk).unwrap();
    let del_res = rt
        .db_mut()
        .unwrap()
        .delete_space(
            DeleteSpaceInput {
                space_id: space2.id.clone(),
                confirm_name: "Project Alpha".into(),
            },
            Some(&retained_none),
            &empty_leases,
        )
        .unwrap();
    assert_eq!(del_res.deleted_space_id, space2.id);
    assert_eq!(del_res.next_space_id, space1_id);
    assert_eq!(del_res.removed_objects, 2);
    assert_eq!(del_res.removed_file_assets, 1);
    assert_eq!(del_res.reclaimed_blobs, 1);
    assert!(!s2_blob_path.exists(), "Unpinned space2 .gblob must be deleted on disk");
    assert!(s1_blob_path.is_file(), "Space1 .gblob must remain intact");

    // Verify FTS5 tables have zero lingering rows for deleted space2
    for fts_tbl in ["objects_fts_trigram", "objects_fts_unicode", "objects_fts_unigram"] {
        let cnt: i64 = rt
            .db()
            .unwrap()
            .conn
            .query_row(
                &format!("SELECT COUNT(*) FROM {fts_tbl} WHERE space_id = ?1"),
                [&space2.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cnt, 0, "{fts_tbl} must have 0 rows for deleted space");
    }

    // Verify persisted activeSpaceId switched to space1 and stale workspaceSession was cleared
    let boot_after = rt.db().unwrap().get_bootstrap(None, dek.as_ref()).unwrap();
    assert_eq!(boot_after.active_space.id, space1_id);
    assert_eq!(boot_after.spaces.len(), 1);
    assert_eq!(
        boot_after
            .app_settings
            .get("activeSpaceId")
            .and_then(|v| v.as_str()),
        Some(space1_id.as_str())
    );
    assert!(!boot_after.app_settings.contains_key("workspaceSession"));

    // Verify space1 search & vault health (PRAGMA integrity_check + foreign_key_check)
    let s1_hits = rt
        .db()
        .unwrap()
        .search_objects(&space1_id, "SpaceOneSurvivorAlpha", 10, dek.as_ref())
        .unwrap();
    assert_eq!(s1_hits.len(), 1);
    let health = backup::verify_vault_health(rt.db().unwrap(), Some(&vmk)).unwrap();
    assert!(health.integrity_ok);
    assert!(health.foreign_keys_ok);

    // 5. Snapshot retention guard: blobs pinned by an older local snapshot MUST survive space deletion
    //    and be reclaimed only after inactive snapshots are purged!
    let space3 = rt
        .db_mut()
        .unwrap()
        .create_space(CreateSpaceInput {
            name: "Snapshot Guard Space".into(),
            icon: "shield".into(),
            color: "#F59E0B".into(),
            description: String::new(),
        })
        .unwrap();
    let s3_asset = rt
        .db_mut()
        .unwrap()
        .store_bytes_as_file_asset(
            &space3.id,
            false,
            "snap-protected.txt",
            b"Blob pinned by local snapshot across space deletion",
            OriginZone::LocalUntrusted,
        )
        .unwrap();
    let s3_blob_id: String = rt
        .db()
        .unwrap()
        .conn
        .query_row(
            "SELECT blob_id FROM file_assets WHERE id = ?1",
            [&s3_asset.id],
            |r| r.get(0),
        )
        .unwrap();
    let s3_blob_path = blob_store::gblob_path(&dir, &s3_blob_id).unwrap();
    assert!(s3_blob_path.is_file());

    let subkeys = rt.current_subkeys().unwrap();
    let _snap = backup::create_atomic_snapshot(
        rt.db().unwrap(),
        &vmk,
        Some(&subkeys),
        "before_space3_delete",
    )
    .unwrap();

    let retained_with_snap =
        backup::collect_snapshot_retained_blobs(&dir, rt.active_gen.as_deref(), &vmk).unwrap();
    assert!(retained_with_snap.contains(&s3_blob_id));

    let del_s3 = rt
        .db_mut()
        .unwrap()
        .delete_space(
            DeleteSpaceInput {
                space_id: space3.id.clone(),
                confirm_name: "Snapshot Guard Space".into(),
            },
            Some(&retained_with_snap),
            &empty_leases,
        )
        .unwrap();
    assert_eq!(
        del_s3.reclaimed_blobs, 0,
        "Snapshot-pinned blob must NOT be unlinked during space deletion"
    );
    assert!(
        s3_blob_path.is_file(),
        "Snapshot-pinned .gblob must remain on disk while snapshot exists"
    );

    // Purge inactive snapshots -> explicit orphan sweep reclaims space3's .gblob while keeping space1's!
    backup::purge_all_inactive_snapshots(&dir, rt.active_gen.as_deref()).unwrap();
    let retained_empty =
        backup::collect_snapshot_retained_blobs(&dir, rt.active_gen.as_deref(), &vmk).unwrap();
    let orphan_reclaimed = rt
        .db()
        .unwrap()
        .reclaim_orphaned_gblob_files(&retained_empty, &empty_leases)
        .unwrap();
    assert_eq!(orphan_reclaimed, 1);
    assert!(
        !s3_blob_path.exists(),
        "Deleted space's .gblob must be reclaimed once snapshots are purged"
    );
    assert!(
        s1_blob_path.is_file(),
        "Active space1 .gblob must remain untouched after orphan sweep"
    );

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dashboard_tracks_type_last_activities_and_object_type_created_at() {
    let dir = temp_vault("dashboard_type_activity");
    let mut rt = VaultRuntime::open(&dir).unwrap();
    let dek = rt.crypto.dek().copied();

    let boot = rt.db().unwrap().get_bootstrap(None, dek.as_ref()).unwrap();
    let space_id = boot.active_space.id.clone();
    assert!(
        boot.object_types.iter().all(|ot| !ot.created_at.is_empty()),
        "Every listed ObjectType must expose a non-empty created_at timestamp"
    );

    let custom_type = rt
        .db_mut()
        .unwrap()
        .upsert_object_type(UpsertObjectTypeInput {
            id: None,
            space_id: space_id.clone(),
            name: "Recipe".into(),
            plural_name: "Recipes".into(),
            description: String::new(),
            icon: "book-open".into(),
            color: "#10B981".into(),
            layout: "standard".into(),
            properties_schema: vec![],
            ui_config: None,
            default_template_id: None,
        })
        .unwrap();
    assert!(!custom_type.created_at.is_empty());

    let o1 = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: custom_type.id.clone(),
                title: "Older created, newer updated".into(),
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
    let o2 = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: custom_type.id.clone(),
                title: "Newer created".into(),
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
    let o3_deleted = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: custom_type.id.clone(),
                title: "Trashed object should be ignored".into(),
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

    // Set deterministic timestamps and soft-delete o3_deleted
    {
        let db = rt.db().unwrap();
        db.conn
            .execute(
                "UPDATE objects SET created_at = '2026-11-10T08:00:00Z', updated_at = '2026-11-26T15:30:00Z' WHERE id = ?1",
                [&o1.object.id],
            )
            .unwrap();
        db.conn
            .execute(
                "UPDATE objects SET created_at = '2026-11-25T12:00:00Z', updated_at = '2026-11-25T12:00:00Z' WHERE id = ?1",
                [&o2.object.id],
            )
            .unwrap();
        db.conn
            .execute(
                "UPDATE objects SET created_at = '2026-11-27T18:00:00Z', updated_at = '2026-11-27T18:00:00Z', deleted_at = '2026-11-27T18:05:00Z' WHERE id = ?1",
                [&o3_deleted.object.id],
            )
            .unwrap();
    }

    let dashboard = rt
        .db()
        .unwrap()
        .get_space_dashboard(&space_id, Some("2026-11-27"), dek.as_ref())
        .unwrap();

    let rec = dashboard
        .type_last_activities
        .iter()
        .find(|item| item.type_id == custom_type.id)
        .expect("custom type must appear in type_last_activities");
    assert_eq!(rec.last_created_at.as_deref(), Some("2026-11-25T12:00:00Z"));
    assert_eq!(rec.last_updated_at.as_deref(), Some("2026-11-26T15:30:00Z"));

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn browser_clipper_url_index_highlight_source_links_and_graph_filter() {
    let dir = temp_vault("browser_clipper_core");
    let mut rt = VaultRuntime::open(&dir).unwrap();

    // 1. Canonical URL normalization rules
    assert_eq!(
        crate::weblink::canonical_compare_url("https://Example.COM:443/article/kyoto/#:~:text=morning"),
        Some("https://example.com/article/kyoto".to_string())
    );
    assert_eq!(
        crate::weblink::canonical_compare_url("https://example.com/article/kyoto#map:~:text=east"),
        Some("https://example.com/article/kyoto#map".to_string())
    );
    assert_ne!(
        crate::weblink::canonical_compare_url("https://example.com/article#map"),
        crate::weblink::canonical_compare_url("https://example.com/article#access")
    );
    assert_eq!(
        crate::weblink::canonical_compare_url("[Kyoto](https://EXAMPLE.com/kyoto/)"),
        Some("https://example.com/kyoto".to_string())
    );

    // 2. Highlight built-in type seeded automatically
    let boot = rt.db().unwrap().get_bootstrap(None, None).unwrap();
    let space_id = boot.active_space.id.clone();
    let weblink_type = boot
        .object_types
        .iter()
        .find(|t| t.slug == "weblink")
        .expect("weblink type must exist")
        .id
        .clone();
    let highlight_type = boot
        .object_types
        .iter()
        .find(|t| t.slug == "highlight")
        .expect("highlight built-in type must exist")
        .id
        .clone();
    let project_type = boot
        .object_types
        .iter()
        .find(|t| t.slug == "project")
        .expect("project type must exist")
        .id
        .clone();

    let project = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: project_type,
                title: "Kyoto Trip".into(),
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
            None,
        )
        .unwrap();

    // 3. Weblink indexed by canonical_url; lookup works across case/slash/text-fragment variants
    let wl = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: weblink_type,
                title: "京都の庭園を朝から歩く".into(),
                subtitle: Some("旅の手帖".into()),
                icon: Some("globe".into()),
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: Some(json!({
                    "url": "https://Travel.Example.jp/kyoto/garden/",
                    "source": "旅の手帖",
                    "readStatus": "Unread"
                })),
                tag_ids: None,
                collection_ids: None,
                initial_blocks: None,
            },
            None,
        )
        .unwrap();

    let found = rt
        .db()
        .unwrap()
        .find_weblinks_by_url(
            &space_id,
            "https://travel.example.jp:443/kyoto/garden#:~:text=9am",
            None,
        )
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, wl.object.id);

    // 4. Create Highlight linked via `sourceObjectId` + `relatedObjectIds`
    let literal_quote = "**庭園**は朝9時が空いている。\n#kyoto @[[fake|not_a_mention]]";
    let rich_ast = crate::browser_clipper::build_literal_rich_ast(literal_quote);
    let hl = rt
        .db_mut()
        .unwrap()
        .create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: highlight_type,
                title: crate::browser_clipper::derive_highlight_title(literal_quote),
                subtitle: Some("京都の庭園を朝から歩く · 旅の手帖".into()),
                icon: Some("quote".into()),
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: Some(json!({
                    "sourceUrl": "https://travel.example.jp/kyoto/garden",
                    "sourceTitle": "京都の庭園を朝から歩く",
                    "highlightColor": "Green",
                    "sourceObjectId": wl.object.id,
                    "relatedObjectIds": [project.object.id],
                })),
                tag_ids: None,
                collection_ids: None,
                initial_blocks: Some(vec![
                    BlockInput {
                        id: None,
                        sort_key: None,
                        block_type: "quote".into(),
                        content: literal_quote.into(),
                        props: json!({ "rich": rich_ast }),
                    },
                    BlockInput {
                        id: None,
                        sort_key: None,
                        block_type: "paragraph".into(),
                        content: "初日の午前に行きたい。".into(),
                        props: json!({}),
                    },
                ]),
            },
            None,
        )
        .unwrap();

    // Source Weblink aggregates Highlight as a `source` backlink & child
    let wl_detail = rt.db().unwrap().get_object_detail(&wl.object.id, None).unwrap();
    let src_bl = wl_detail
        .backlinks
        .iter()
        .find(|b| b.source_object_id == hl.object.id)
        .expect("highlight must appear in source weblink backlinks");
    assert_eq!(src_bl.link_kind, "source");
    assert_eq!(src_bl.source_type_slug, "highlight");
    assert_eq!(src_bl.source_highlight_color.as_deref(), Some("Green"));

    let children = rt.db().unwrap().list_source_children(&wl.object.id, None).unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].id, hl.object.id);

    // Related Project receives a non-destructive `related` backlink
    let proj_detail = rt.db().unwrap().get_object_detail(&project.object.id, None).unwrap();
    assert!(proj_detail
        .backlinks
        .iter()
        .any(|b| b.source_object_id == hl.object.id && b.link_kind == "related"));

    // Editing Highlight blocks preserves structured `source` and `related` links!
    rt.db_mut()
        .unwrap()
        .save_object_blocks(
            &hl.object.id,
            vec![
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "quote".into(),
                    content: literal_quote.into(),
                    props: json!({ "rich": crate::browser_clipper::build_literal_rich_ast(literal_quote) }),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "paragraph".into(),
                    content: "編集後の感想メモ".into(),
                    props: json!({}),
                },
            ],
            None,
            None,
        )
        .unwrap();
    let wl_after_edit = rt.db().unwrap().get_object_detail(&wl.object.id, None).unwrap();
    assert!(wl_after_edit
        .backlinks
        .iter()
        .any(|b| b.source_object_id == hl.object.id && b.link_kind == "source"));

    // 5. Graph View highlight filter excludes/includes highlights cleanly
    let graph_with_hl =
        crate::graph::build_graph(rt.db().unwrap(), &space_id, None, false, true, true, None)
            .unwrap();
    assert!(graph_with_hl.nodes.iter().any(|n| n.id == hl.object.id));
    let graph_without_hl =
        crate::graph::build_graph(rt.db().unwrap(), &space_id, None, false, true, false, None)
            .unwrap();
    assert!(!graph_without_hl.nodes.iter().any(|n| n.id == hl.object.id));

    // 6. Soft-deleted Weblinks are excluded from URL lookup
    rt.db_mut().unwrap().soft_delete_object(&wl.object.id).unwrap();
    let after_del = rt
        .db()
        .unwrap()
        .find_weblinks_by_url(&space_id, "https://travel.example.jp/kyoto/garden", None)
        .unwrap();
    assert!(after_del.is_empty());

    // 7. Extension ID validation
    assert_eq!(
        crate::browser_clipper::validate_extension_id(
            "chrome-extension://ABCDEFGHIJKLMNOPABCDEFGHIJKLMNOP/"
        )
        .unwrap(),
        "abcdefghijklmnopabcdefghijklmnop"
    );
    assert!(crate::browser_clipper::validate_extension_id("invalid-id-123").is_err());

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}
