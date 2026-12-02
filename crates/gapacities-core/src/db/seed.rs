use std::collections::HashMap;

use chrono::Local;
use rusqlite::params;
use serde_json::{json, Value};

use crate::error::AppResult;
use crate::models::*;

use super::helpers::{format_daily_title, new_id, now_iso};
use super::Database;

impl Database {
    pub(super) fn seed_if_empty(&mut self) -> AppResult<()> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM spaces", [], |r| r.get(0))?;
        if count > 0 {
            return Ok(());
        }

        // Execute the entire initial workspace seed inside a single atomic transaction (1 fsync instead of ~20).
        self.conn.execute_batch("BEGIN IMMEDIATE;")?;
        match self.seed_initial_workspace_inner() {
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

    fn seed_initial_workspace_inner(&mut self) -> AppResult<()> {
        let now = now_iso();
        let today = Local::now().format("%Y-%m-%d").to_string();
        let yesterday = (Local::now() - chrono::Duration::days(1))
            .format("%Y-%m-%d")
            .to_string();

        let space_id = new_id();
        self.conn.execute(
            "INSERT INTO spaces (id, name, icon, color, description, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                space_id,
                "My Studio",
                "sparkles",
                "#2563EB",
                "完全ローカル・高速・セキュアなオブジェクトベース知識スタジオ",
                now,
                now
            ],
        )?;

        let types = self.seed_default_object_types(&space_id)?;
        let t_page = types["page"].clone();
        let t_daily = types["daily_note"].clone();
        let t_person = types["person"].clone();
        let t_book = types["book"].clone();
        let t_project = types["project"].clone();
        let t_concept = types["concept"].clone();
        let t_meeting = types["meeting"].clone();
        let t_weblink = types["weblink"].clone();
        let t_task = types["task"].clone();

        // Tags
        let tag_pkm = self.insert_seed_tag(&space_id, "PKM", "#2563EB", "Personal Knowledge Management と情報整理", false)?;
        let tag_rust = self.insert_seed_tag(&space_id, "Rust", "#D97706", "システム設計・安全性・高速化", false)?;
        let tag_design = self.insert_seed_tag(&space_id, "Design", "#EC4899", "UI/UX・デザインシステム・心地よい操作感", false)?;
        let tag_reading = self.insert_seed_tag(&space_id, "Reading", "#0D9488", "読書ノート・引用・学び", false)?;
        let tag_active = self.insert_seed_tag(&space_id, "Active", "#10B981", "現在進行中のトピック", true)?;

        // Collections
        let col_core = self.insert_seed_collection(
            &space_id,
            None,
            "Core Workspace",
            "日常的に参照する中核ノートと設計資料",
            "compass",
            "#2563EB",
        )?;
        let col_library = self.insert_seed_collection(
            &space_id,
            Some(&t_book),
            "Essential Reading",
            "繰り返し読み返したい名著とエッセンス",
            "book-marked",
            "#0D9488",
        )?;

        // Seed Objects
        let obj_concept = self.create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: t_concept.clone(),
                title: "オブジェクトベース知識管理 (Object-Based PKM)".into(),
                subtitle: Some("フォルダ階層ではなく「意味の型」とネットワークで思考をつなぐ設計思想".into()),
                icon: Some("lightbulb".into()),
                cover_color: Some("#6366F1".into()),
                cover_media_id: None,
                daily_date: None,
                properties: Some(json!({
                    "domain": "Knowledge Architecture",
                    "maturity": "Evergreen",
                    "summary": "すべての情報を Person・Book・Project・Daily Note などの明確な型で表現し、双方向リンクで有機的に結合します。"
                })),
                tag_ids: Some(vec![tag_pkm.clone(), tag_design.clone()]),
                collection_ids: Some(vec![col_core.clone()]),
                initial_blocks: None,
            },
            None,
        )?;

        let obj_person = self.create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: t_person.clone(),
                title: "佐藤 健二 (Kenji Sato)".into(),
                subtitle: Some("Lead Systems Architect — Rust & Local-First Software".into()),
                icon: Some("user".into()),
                cover_color: Some("#0EA5E9".into()),
                cover_media_id: None,
                daily_date: None,
                properties: Some(json!({
                    "role": "Principal Architect",
                    "organization": "Studio Local Labs",
                    "location": "Tokyo, Japan",
                    "email": "kenji@local.invalid"
                })),
                tag_ids: Some(vec![tag_rust.clone()]),
                collection_ids: Some(vec![]),
                initial_blocks: Some(vec![
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "heading2".into(),
                        content: "プロフィール・メモ".into(),
                        props: json!({}),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "paragraph".into(),
                        content: format!(
                            "SQLite WAL モードや Argon2id によるローカル暗号化設計のアドバイザー。@[[{}|オブジェクトベース知識管理 (Object-Based PKM)]] のデータモデル設計でも議論した。",
                            obj_concept.object.id
                        ),
                        props: json!({}),
                    },
                ]),
            },
            None,
        )?;

        let obj_book = self.create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: t_book.clone(),
                title: "How to Take Smart Notes (Zettelkasten入門)".into(),
                subtitle: Some("Sönke Ahrens — 思考を資産に変えるアトミックノートの実践".into()),
                icon: Some("book-open".into()),
                cover_color: Some("#0D9488".into()),
                cover_media_id: None,
                daily_date: None,
                properties: Some(json!({
                    "author": "Sönke Ahrens",
                    "status": "Completed",
                    "rating": 5,
                    "year": 2022
                })),
                tag_ids: Some(vec![tag_reading.clone(), tag_pkm.clone()]),
                collection_ids: Some(vec![col_library.clone()]),
                initial_blocks: Some(vec![
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "quote".into(),
                        content: "書くことは思考の結果ではなく、思考そのものの媒体である。".into(),
                        props: json!({}),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "heading2".into(),
                        content: "重要なポイント".into(),
                        props: json!({}),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "bullet".into(),
                        content: "日々の気づきは迷わず Daily Note に記録し、振り返りで永続ノートに昇華する。".into(),
                        props: json!({}),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "bullet".into(),
                        content: format!(
                            "@[[{}|オブジェクトベース知識管理 (Object-Based PKM)]] と組み合わせることで、インデックスカード単位で再利用可能になる。",
                            obj_concept.object.id
                        ),
                        props: json!({}),
                    },
                ]),
            },
            None,
        )?;

        let obj_project = self.create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: t_project.clone(),
                title: "Gapacities Local Studio 設計プロジェクト".into(),
                subtitle: Some("Rust + SQLite FTS5 + Security by Design による次世代デスクトップPKM".into()),
                icon: Some("rocket".into()),
                cover_color: Some("#F59E0B".into()),
                cover_media_id: None,
                daily_date: None,
                properties: Some(json!({
                    "status": "In Progress",
                    "priority": "High",
                    "dueDate": today.clone(),
                    "lead": "You"
                })),
                tag_ids: Some(vec![tag_rust.clone(), tag_active.clone(), tag_design.clone()]),
                collection_ids: Some(vec![col_core.clone()]),
                initial_blocks: Some(vec![
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "callout".into(),
                        content: "完全ローカル動作・外部通信ゼロ・WAL+FULL同期による耐障害性を最優先で設計されています。".into(),
                        props: json!({ "tone": "info" }),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "heading2".into(),
                        content: "主要マイルストーン".into(),
                        props: json!({}),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "todo".into(),
                        content: "SQLite FTS5 (Trigram + Unicode61) で日本語部分一致を5ms未満に最適化".into(),
                        props: json!({ "checked": true, "priority": "high" }),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "todo".into(),
                        content: "設定画面の Security Center からマスターパスフレーズと自動バックアップを確認する".into(),
                        props: json!({ "checked": false, "priority": "high", "dueDate": today.clone() }),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "todo".into(),
                        content: format!(
                            "@[[{}|佐藤 健二 (Kenji Sato)]] と暗号化アーカイブ仕様をレビューする",
                            obj_person.object.id
                        ),
                        props: json!({ "checked": false, "priority": "medium" }),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "heading2".into(),
                        content: "関連リファレンス".into(),
                        props: json!({}),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "object_ref".into(),
                        content: "".into(),
                        props: json!({
                            "refObjectId": obj_concept.object.id,
                            "display": "wide_card"
                        }),
                    },
                ]),
            },
            None,
        )?;

        let obj_meeting = self.create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: t_meeting.clone(),
                title: "アーキテクチャ設計レビュー定例".into(),
                subtitle: Some("ストレージ耐障害性とUIレスポンス最適化の議事録".into()),
                icon: Some("users".into()),
                cover_color: Some("#8B5CF6".into()),
                cover_media_id: None,
                daily_date: None,
                properties: Some(json!({
                    "meetingDate": yesterday.clone(),
                    "attendees": "Kenji Sato, Design Lead",
                    "status": "Completed"
                })),
                tag_ids: Some(vec![tag_rust.clone(), tag_design.clone()]),
                collection_ids: Some(vec![]),
                initial_blocks: Some(vec![
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "paragraph".into(),
                        content: format!(
                            "参加者: @[[{}|佐藤 健二 (Kenji Sato)]] / 対象: @[[{}|Gapacities Local Studio 設計プロジェクト]]",
                            obj_person.object.id, obj_project.object.id
                        ),
                        props: json!({}),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "code".into(),
                        content: "PRAGMA journal_mode = WAL;\nPRAGMA synchronous = FULL;\nPRAGMA secure_delete = ON;\nPRAGMA foreign_keys = ON;".into(),
                        props: json!({ "language": "sql" }),
                    },
                ]),
            },
            None,
        )?;

        let _obj_weblink = self.create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: t_weblink.clone(),
                title: "Local-First Software: You Own Your Data".into(),
                subtitle: Some("Ink & Switch — ローカルファーストソフトウェアの7原則".into()),
                icon: Some("globe".into()),
                cover_color: Some("#EC4899".into()),
                cover_media_id: None,
                daily_date: None,
                properties: Some(json!({
                    "url": "https://www.inkandswitch.com/local-first/",
                    "source": "Ink & Switch",
                    "readStatus": "Read"
                })),
                tag_ids: Some(vec![tag_pkm.clone(), tag_reading.clone()]),
                collection_ids: Some(vec![col_core.clone()]),
                initial_blocks: Some(vec![BlockInput {
                    id: None, sort_key: None,
                    block_type: "paragraph".into(),
                    content: format!(
                        "オフラインファースト・即時応答・長期保存性という原則は @[[{}|Gapacities Local Studio 設計プロジェクト]] の中核理念と一致している。",
                        obj_project.object.id
                    ),
                    props: json!({}),
                }]),
            },
            None,
        )?;

        let _obj_task = self.create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: t_task.clone(),
                title: "週次バックアップの暗号化エクスポートを試す".into(),
                subtitle: Some("Settings → Data Safety & Backups から .gcap 形式で保存".into()),
                icon: Some("check-square".into()),
                cover_color: Some("#10B981".into()),
                cover_media_id: None,
                daily_date: None,
                properties: Some(json!({
                    "completed": false,
                    "priority": "Medium",
                    "dueDate": today.clone()
                })),
                tag_ids: Some(vec![tag_active.clone()]),
                collection_ids: Some(vec![]),
                initial_blocks: Some(vec![BlockInput {
                    id: None, sort_key: None,
                    block_type: "paragraph".into(),
                    content: "Argon2id + AES-256-GCM で保護されたバックアップファイルをローカルの安全なドライブへ保存しておく。".into(),
                    props: json!({}),
                }]),
            },
            None,
        )?;

        // Update Concept blocks with links now that sibling objects exist
        self.save_object_blocks(
            &obj_concept.object.id,
            vec![
                BlockInput {
                    id: None, sort_key: None,
                    block_type: "callout".into(),
                    content: "Encyclopedia レイアウトでは、高密度なメタデータ・見出しアウトライン・バックリンクが統合表示されます。右上のレイアウト切替ボタンから Standard / Index Card / Profile / Encyclopedia をいつでも切り替えられます。".into(),
                    props: json!({ "tone": "tip" }),
                },
                BlockInput {
                    id: None, sort_key: None,
                    block_type: "heading2".into(),
                    content: "なぜオブジェクト型なのか？".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: None, sort_key: None,
                    block_type: "paragraph".into(),
                    content: format!(
                        "人間の記憶は階層フォルダではなく「誰と」「どの本で」「どのプロジェクトで」という連想ネットワークで構造化されています。たとえば @[[{}|How to Take Smart Notes (Zettelkasten入門)]] で語られるアトミックノートも、型を与えることで一覧性・検索性が劇的に向上します。",
                        obj_book.object.id
                    ),
                    props: json!({}),
                },
                BlockInput {
                    id: None, sort_key: None,
                    block_type: "heading2".into(),
                    content: "4つのビューで多角的に俯瞰する".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: None, sort_key: None,
                    block_type: "bullet".into(),
                    content: "List — 高速にスキャンできる標準リスト表示".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: None, sort_key: None,
                    block_type: "bullet".into(),
                    content: "Gallery — 均一なビジュアルカードグリッド".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: None, sort_key: None,
                    block_type: "bullet".into(),
                    content: "Wall — Capacities 特有のメーソンリー（壁面）カード一覧".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: None, sort_key: None,
                    block_type: "bullet".into(),
                    content: "Table — カスタムプロパティを列で比較・ソートするスプレッドシート表示".into(),
                    props: json!({}),
                },
            ],
            None,
            None,
        )?;

        // Welcome Page (Pinned)
        let welcome = self.create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: t_page.clone(),
                title: "Welcome to Gapacities".into(),
                subtitle: Some("完全ローカル・Rust製・オブジェクトベース知識スタジオへようこそ".into()),
                icon: Some("sparkles".into()),
                cover_color: Some("#2563EB".into()),
                cover_media_id: None,
                daily_date: None,
                properties: Some(json!({})),
                tag_ids: Some(vec![tag_pkm.clone(), tag_active.clone()]),
                collection_ids: Some(vec![col_core.clone()]),
                initial_blocks: Some(vec![
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "callout".into(),
                        content: "すべてのデータはローカルの SQLite (WAL + FULL同期 + FTS5) に保存され、外部サーバーへの通信は一切発生しません。".into(),
                        props: json!({ "tone": "info" }),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "heading2".into(),
                        content: "最初に試したい操作ガイド".into(),
                        props: json!({}),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "todo".into(),
                        content: "Ctrl + K でコマンドパレットを開き、高速な日本語・英語全文検索を体験する".into(),
                        props: json!({ "checked": false, "priority": "high" }),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "todo".into(),
                        content: "エディタ内で / (スラッシュ) や @ (オブジェクト参照) や + (新規作成リンク) を入力してみる".into(),
                        props: json!({ "checked": false, "priority": "medium" }),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "todo".into(),
                        content: "左サイドバーの Graph View を開き、ノート同士のつながりを可視化する".into(),
                        props: json!({ "checked": false, "priority": "low" }),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "heading2".into(),
                        content: "サンプルオブジェクトへのショートカット".into(),
                        props: json!({}),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "object_ref".into(),
                        content: "".into(),
                        props: json!({ "refObjectId": obj_project.object.id, "display": "small_card" }),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "object_ref".into(),
                        content: "".into(),
                        props: json!({ "refObjectId": obj_book.object.id, "display": "small_card" }),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "toggle".into(),
                        content: "セキュリティとデータ安全性の仕組みを見る".into(),
                        props: json!({
                            "collapsed": false,
                            "details": "1. Argon2id + AES-256-GCM によるボールトロック＆機密オブジェクト暗号化\n2. SQLite Online Backup API + SHA-256 による破損ゼロの自動スナップショット\n3. 厳格なローカル専用 CSP と Rust バックエンド境界検証"
                        }),
                    },
                ]),
            },
            None,
        )?;
        self.conn.execute(
            "UPDATE objects SET pinned = 1 WHERE id = ?1",
            params![welcome.object.id],
        )?;
        self.conn.execute(
            "UPDATE objects SET pinned = 1 WHERE id = ?1",
            params![obj_project.object.id],
        )?;

        // Today's Daily Note
        let _today_note = self.create_object(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: t_daily.clone(),
                title: format_daily_title(&today),
                subtitle: Some("今日の思考・タスク・出来事を迷わず記録するキャプチャノート".into()),
                icon: Some("calendar".into()),
                cover_color: Some("#D97706".into()),
                cover_media_id: None,
                daily_date: Some(today.clone()),
                properties: Some(json!({ "mood": "Focused" })),
                tag_ids: Some(vec![tag_active.clone()]),
                collection_ids: Some(vec![]),
                initial_blocks: Some(vec![
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "heading2".into(),
                        content: "今日のフォーカス".into(),
                        props: json!({}),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "todo".into(),
                        content: format!(
                            "@[[{}|Gapacities Local Studio 設計プロジェクト]] の最新ドキュメントを確認する",
                            obj_project.object.id
                        ),
                        props: json!({ "checked": false, "priority": "high", "dueDate": today.clone() }),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "todo".into(),
                        content: "右サイドパネルにノートを並べてマルチタスク編集を試す（Shift+クリックでサイドパネル表示）".into(),
                        props: json!({ "checked": false, "priority": "medium", "dueDate": today.clone() }),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "heading2".into(),
                        content: "メモ & 参照".into(),
                        props: json!({}),
                    },
                    BlockInput {
                        id: None, sort_key: None,
                        block_type: "paragraph".into(),
                        content: format!(
                            "昨日の @[[{}|アーキテクチャ設計レビュー定例]] を踏まえ、@[[{}|オブジェクトベース知識管理 (Object-Based PKM)]] の運用ルールを整理した。",
                            obj_meeting.object.id, obj_concept.object.id
                        ),
                        props: json!({}),
                    },
                ]),
            },
            None,
        )?;

        // Saved Query
        self.upsert_saved_query(UpsertQueryInput {
            id: None,
            space_id: space_id.clone(),
            name: "Active & Core Knowledge".into(),
            description: "Active タグまたはピン留めされた重要オブジェクトを動的に集約".into(),
            icon: "sparkles".into(),
            view_mode: "wall".into(),
            filter_json: json!({
                "tagId": tag_active,
                "sortBy": "updated_at",
                "sortDir": "desc"
            }),
        })?;

        // Starter Templates (Capacities-inspired out-of-the-box blueprints)
        self.upsert_template(UpsertTemplateInput {
            id: None,
            space_id: space_id.clone(),
            type_id: t_daily.clone(),
            name: "日次ジャーナル".into(),
            description: "今日のフォーカス・主要タスク・振り返りログを整える日次テンプレート".into(),
            icon: "calendar".into(),
            default_title: String::new(),
            subtitle: "{{date:YYYY/MM/DD (ddd)}} — Daily Studio".into(),
            cover_color: Some(Some("#D97706".into())),
            cover_media_id: None,
            wide_mode: Some(false),
            properties: json!({ "mood": "Focused" }),
            tag_ids: Some(vec![]),
            collection_ids: Some(vec![]),
            blocks: vec![
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "heading2".into(),
                    content: "今日のフォーカス".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "todo".into(),
                    content: "最優先で完了させるタスクを1つ書く".into(),
                    props: json!({ "checked": false, "priority": "high", "dueDate": "$today" }),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "heading2".into(),
                    content: "ログ & 気づき".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "paragraph".into(),
                    content: String::new(),
                    props: json!({}),
                },
            ],
            sort_order: Some(0),
            set_as_default: Some(true),
        })?;

        self.upsert_template(UpsertTemplateInput {
            id: None,
            space_id: space_id.clone(),
            type_id: t_meeting.clone(),
            name: "定例議事録".into(),
            description: "アジェンダ・決定事項・ネクストアクションを標準化するミーティング型".into(),
            icon: "users".into(),
            default_title: "{{date:YYYY-MM-DD}} ミーティング".into(),
            subtitle: "議題・合意事項・アクションアイテム".into(),
            cover_color: Some(Some("#8B5CF6".into())),
            cover_media_id: None,
            wide_mode: Some(false),
            properties: json!({
                "meetingDate": "$today",
                "status": "Scheduled"
            }),
            tag_ids: Some(vec![]),
            collection_ids: Some(vec![]),
            blocks: vec![
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "heading2".into(),
                    content: "アジェンダ".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "bullet".into(),
                    content: String::new(),
                    props: json!({}),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "heading2".into(),
                    content: "決定事項".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "callout".into(),
                    content: "合意した方針・背景理由を記録".into(),
                    props: json!({ "tone": "info" }),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "heading2".into(),
                    content: "ネクストアクション".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "todo".into(),
                    content: "次回までのフォローアップ項目".into(),
                    props: json!({ "checked": false, "priority": "medium", "dueDate": "$next_week" }),
                },
            ],
            sort_order: Some(0),
            set_as_default: Some(true),
        })?;

        self.upsert_template(UpsertTemplateInput {
            id: None,
            space_id: space_id.clone(),
            type_id: t_project.clone(),
            name: "プロジェクト企画書".into(),
            description: "目的・成功指標・マイルストーンを整理するプロジェクト初期設計テンプレート".into(),
            icon: "rocket".into(),
            default_title: String::new(),
            subtitle: "目的・スコープ・マイルストーン定義".into(),
            cover_color: Some(Some("#F59E0B".into())),
            cover_media_id: None,
            wide_mode: Some(false),
            properties: json!({
                "status": "Planning",
                "priority": "Medium",
                "dueDate": "$next_month"
            }),
            tag_ids: Some(vec![tag_active]),
            collection_ids: Some(vec![]),
            blocks: vec![
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "callout".into(),
                    content: "解決したい課題とゴールを1〜2文で定義します。".into(),
                    props: json!({ "tone": "tip" }),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "heading2".into(),
                    content: "背景とゴール".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "paragraph".into(),
                    content: String::new(),
                    props: json!({}),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "heading2".into(),
                    content: "主要マイルストーン".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "todo".into(),
                    content: "要件整理と初期スコープ確定".into(),
                    props: json!({ "checked": false, "priority": "high", "dueDate": "$next_week" }),
                },
            ],
            sort_order: Some(0),
            set_as_default: Some(false),
        })?;

        self.upsert_template(UpsertTemplateInput {
            id: None,
            space_id: space_id.clone(),
            type_id: t_book.clone(),
            name: "読書インサイトノート".into(),
            description: "核心メッセージ・印象的な引用・自分の実践メモを残す読書カード".into(),
            icon: "book-open".into(),
            default_title: String::new(),
            subtitle: String::new(),
            cover_color: Some(Some("#0D9488".into())),
            cover_media_id: None,
            wide_mode: Some(false),
            properties: json!({
                "status": "Reading"
            }),
            tag_ids: Some(vec![tag_reading]),
            collection_ids: Some(vec![]),
            blocks: vec![
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "heading2".into(),
                    content: "本書のコア・メッセージ".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "paragraph".into(),
                    content: String::new(),
                    props: json!({}),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "heading2".into(),
                    content: "印象に残った引用".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "quote".into(),
                    content: String::new(),
                    props: json!({}),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "heading2".into(),
                    content: "自分の知識・行動への接続".into(),
                    props: json!({}),
                },
                BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "bullet".into(),
                    content: String::new(),
                    props: json!({}),
                },
            ],
            sort_order: Some(0),
            set_as_default: Some(false),
        })?;

        Ok(())
    }

    pub fn seed_default_object_types(&mut self, space_id: &str) -> AppResult<HashMap<String, String>> {
        type DefaultTypeDef<'a> = (
            &'a str,
            &'a str,
            &'a str,
            &'a str,
            &'a str,
            &'a str,
            &'a str,
            bool,
            i64,
            Value,
        );
        let now = now_iso();
        let defs: Vec<DefaultTypeDef<'_>> = vec![
            (
                "daily_note",
                "Daily Note",
                "Daily Notes",
                "毎日の思考・タスク・リンクを集約する時系列ノート",
                "calendar",
                "#D97706",
                "standard",
                true,
                0,
                json!([
                    {"key":"mood","label":"Mood","propType":"select","options":["Focused","Calm","Energized","Reflective"],"showInCard":true}
                ]),
            ),
            (
                "page",
                "Page",
                "Pages",
                "自由形式のドキュメント・設計書・アイデアメモ",
                "file-text",
                "#2563EB",
                "standard",
                true,
                1,
                json!([
                    {"key":"status","label":"Status","propType":"select","options":["Draft","Active","Archived"],"showInCard":true}
                ]),
            ),
            (
                "project",
                "Project",
                "Projects",
                "目標・期限・進捗を持つプロジェクト",
                "rocket",
                "#F59E0B",
                "standard",
                false,
                2,
                json!([
                    {"key":"status","label":"Status","propType":"select","options":["Planning","In Progress","Review","Done"],"showInCard":true},
                    {"key":"priority","label":"Priority","propType":"select","options":["High","Medium","Low"],"showInCard":true},
                    {"key":"dueDate","label":"Due Date","propType":"date","options":[],"showInCard":true},
                    {"key":"lead","label":"Lead","propType":"text","options":[],"showInCard":false}
                ]),
            ),
            (
                "concept",
                "Concept",
                "Concepts",
                "百科事典のように育てる永続的な概念・知見",
                "lightbulb",
                "#6366F1",
                "encyclopedia",
                false,
                3,
                json!([
                    {"key":"domain","label":"Domain","propType":"text","options":[],"showInCard":true},
                    {"key":"maturity","label":"Maturity","propType":"select","options":["Seedling","Budding","Evergreen"],"showInCard":true},
                    {"key":"summary","label":"Summary","propType":"text","options":[],"showInCard":false}
                ]),
            ),
            (
                "book",
                "Book",
                "Books",
                "読書ログ・引用・インサイト管理",
                "book-open",
                "#0D9488",
                "index_card",
                false,
                4,
                json!([
                    {"key":"author","label":"Author","propType":"text","options":[],"showInCard":true},
                    {"key":"status","label":"Status","propType":"select","options":["To Read","Reading","Completed"],"showInCard":true},
                    {"key":"rating","label":"Rating","propType":"rating","options":[],"showInCard":true},
                    {"key":"year","label":"Year","propType":"number","options":[],"showInCard":false}
                ]),
            ),
            (
                "person",
                "Person",
                "People",
                "人物プロフィール・関係性・やり取りの記録",
                "user",
                "#0EA5E9",
                "profile",
                false,
                5,
                json!([
                    {"key":"role","label":"Role","propType":"text","options":[],"showInCard":true},
                    {"key":"organization","label":"Organization","propType":"text","options":[],"showInCard":true},
                    {"key":"location","label":"Location","propType":"text","options":[],"showInCard":false},
                    {"key":"email","label":"Email","propType":"text","options":[],"showInCard":false}
                ]),
            ),
            (
                "meeting",
                "Meeting",
                "Meetings",
                "打ち合わせ議事録・決定事項・アクション項目",
                "users",
                "#8B5CF6",
                "standard",
                false,
                6,
                json!([
                    {"key":"meetingDate","label":"Meeting Date","propType":"date","options":[],"showInCard":true},
                    {"key":"attendees","label":"Attendees","propType":"text","options":[],"showInCard":true},
                    {"key":"status","label":"Status","propType":"select","options":["Scheduled","Completed"],"showInCard":false}
                ]),
            ),
            (
                "weblink",
                "Weblink",
                "Weblinks",
                "記事・論文・リファレンスURLのローカル保存カード",
                "globe",
                "#EC4899",
                "index_card",
                true,
                7,
                json!([
                    {"key":"url","label":"URL","propType":"url","options":[],"showInCard":true},
                    {"key":"source","label":"Source","propType":"text","options":[],"showInCard":true},
                    {"key":"readStatus","label":"Status","propType":"select","options":["Unread","Reading","Read"],"showInCard":true}
                ]),
            ),
            (
                "file",
                "File",
                "Files",
                "暗号化保存された原本ファイルと要約ノート・タグ・参照リンクを統合するオブジェクト",
                "paperclip",
                "#64748B",
                "standard",
                true,
                8,
                json!([
                    {"key":"fileExt","label":"Format","propType":"text","options":[],"showInCard":true},
                    {"key":"fileSize","label":"Size","propType":"text","options":[],"showInCard":true},
                    {"key":"status","label":"Status","propType":"select","options":["Reference","Review","Archived"],"showInCard":false}
                ]),
            ),
            (
                "task",
                "Task",
                "Tasks",
                "優先度・期限を持つ独立タスクオブジェクト",
                "check-square",
                "#10B981",
                "index_card",
                true,
                9,
                json!([
                    {"key":"completed","label":"Completed","propType":"checkbox","options":[],"showInCard":true},
                    {"key":"priority","label":"Priority","propType":"select","options":["High","Medium","Low"],"showInCard":true},
                    {"key":"dueDate","label":"Due Date","propType":"date","options":[],"showInCard":true}
                ]),
            ),
            (
                "highlight",
                "Highlight",
                "Highlights",
                "Webページや書籍から抜き出した印象的な引用・ハイライトカード",
                "quote",
                "#EAB308",
                "index_card",
                true,
                10,
                json!([
                    {"key":"sourceUrl","label":"Source URL","propType":"url","options":[],"showInCard":false},
                    {"key":"sourceTitle","label":"Source","propType":"text","options":[],"showInCard":true},
                    {"key":"highlightColor","label":"Color","propType":"select","options":["Yellow","Green","Blue","Pink","Gray"],"showInCard":true}
                ]),
            ),
        ];

        let mut map = HashMap::new();
        for (slug, name, plural, desc, icon, color, layout, builtin, order, schema) in defs {
            let id = new_id();
            self.conn.execute(
                "INSERT INTO object_types
                 (id, space_id, slug, name, plural_name, description, icon, color, layout, is_builtin, sort_order, properties_schema, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    id,
                    space_id,
                    slug,
                    name,
                    plural,
                    desc,
                    icon,
                    color,
                    layout,
                    if builtin { 1 } else { 0 },
                    order,
                    schema.to_string(),
                    now,
                    now
                ],
            )?;
            map.insert(slug.to_string(), id);
        }
        Ok(map)
    }

    fn insert_seed_tag(
        &self,
        space_id: &str,
        name: &str,
        color: &str,
        desc: &str,
        pinned: bool,
    ) -> AppResult<String> {
        let id = new_id();
        self.conn.execute(
            "INSERT INTO tags (id, space_id, name, color, description, pinned, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, space_id, name, color, desc, if pinned { 1 } else { 0 }, now_iso()],
        )?;
        Ok(id)
    }

    fn insert_seed_collection(
        &self,
        space_id: &str,
        type_id: Option<&str>,
        name: &str,
        desc: &str,
        icon: &str,
        color: &str,
    ) -> AppResult<String> {
        let id = new_id();
        let now = now_iso();
        self.conn.execute(
            "INSERT INTO collections (id, space_id, type_id, name, description, icon, color, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![id, space_id, type_id, name, desc, icon, color, now, now],
        )?;
        Ok(id)
    }

    pub(super) fn ensure_highlight_type_for_space_conn(
        conn: &rusqlite::Connection,
        space_id: &str,
    ) -> AppResult<String> {
        use rusqlite::OptionalExtension;
        if let Some(existing_id) = conn
            .prepare_cached("SELECT id FROM object_types WHERE space_id = ?1 AND slug = 'highlight' LIMIT 1")?
            .query_row(params![space_id], |r| r.get::<_, String>(0))
            .optional()?
        {
            return Ok(existing_id);
        }
        let max_order: i64 = conn
            .prepare_cached("SELECT COALESCE(MAX(sort_order), 9) FROM object_types WHERE space_id = ?1")?
            .query_row(params![space_id], |r| r.get(0))
            .unwrap_or(9);
        let id = new_id();
        let now = now_iso();
        let schema = json!([
            {"key":"sourceUrl","label":"Source URL","propType":"url","options":[],"showInCard":false},
            {"key":"sourceTitle","label":"Source","propType":"text","options":[],"showInCard":true},
            {"key":"highlightColor","label":"Color","propType":"select","options":["Yellow","Green","Blue","Pink","Gray"],"showInCard":true}
        ]);
        conn.execute(
            "INSERT INTO object_types
             (id, space_id, slug, name, plural_name, description, icon, color, layout, is_builtin, sort_order, properties_schema, created_at, updated_at)
             VALUES (?1, ?2, 'highlight', 'Highlight', 'Highlights', ?3, 'quote', '#EAB308', 'index_card', 1, ?4, ?5, ?6, ?7)",
            params![
                id,
                space_id,
                "Webページや書籍から抜き出した印象的な引用・ハイライトカード",
                max_order + 1,
                schema.to_string(),
                now,
                now
            ],
        )?;
        Ok(id)
    }
}
