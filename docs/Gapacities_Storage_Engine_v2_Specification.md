# Gapacities Storage Engine v2　ファイル保存・閲覧・同期基盤仕様

本書は Gapacities（Tauri v2、Rust、React、SQLite3MC — 初版 Windows デスクトップ、将来 Android 展開対応）におけるファイル保存・安全なアプリ内閲覧・バックアップ・差分同期基盤の最終設計および受け入れ基準を定める。2026年11月25日改訂。

## 1. 利用者に提供する機能と基本原則

**すべての通常ファイルは形式を問わず原本のバイト列のまま暗号化して保存する。アプリ内閲覧は「純粋 Safe Rust で無害化再構成した静止画像」と「厳密に検証した UTF-8 プレーンテキスト」に限定し、その他の形式は安全なファイルカードとして保管・書き出しを提供する。ファイル本文の全文検索は行わず、オブジェクトのタイトル・表示名・キャプション・タグ・プロパティ・自身のノート本文で高速に検索する。**

| 利用者の操作 | v2 の動作 |
| --- | --- |
| ファイルを保存 | ①スペース内に単独のビルトイン **`File` オブジェクト** を作成する（上部にファイルカード／プレビュー、下部に通常のブロックエディタを備え、要約メモ・ToDo・`#タグ`・`@メンション`・カスタムプロパティを自由に記述できる）。または ②開いているページの任意位置へ軽量な **`attachment` / `image` ブロック** を追加する（オブジェクト一覧を汚さず、後から 1 クリックで単独 `File` オブジェクトへ昇格できる）。取り込み時に原本を暗号化ストアへコピーするため、以後は元ファイルの移動・削除に依存しない。 |
| ページを開く | `get_object_detail` 時に単一の JOIN クエリでカバー・画像・添付ファイルのメタデータ（表示名、種別、原本サイズ、プレビュー可否、由来ゾーン）を一括取得し、添付ごとの SQL 往復やディスク `stat` を行わない。画像は画面に近いものから無害化済み縮小画像を要求し、テキストは展開時に認証復号して表示する。 |
| 添付を操作 | 表示名変更、同一スペース・保護区分内での再利用、参照の取り外し、原本の差し替え（新実体を作成し対象参照のみ切替）、明示的な「名前を付けて保存」を提供する。別ページや過去リビジョンの添付を上書きしない。 |
| ファイルを探す | 単独 `File` オブジェクトは既存の高速検索（タイトル・サブタイトル・自身のメモ本文・タグ）とバックリンク・グラフに統合される。添付再利用ピッカーでは通常領域のファイル名を NFKC 正規化前方一致で高速検索する。ファイル原本からの本文抽出、OCR、OS インデクサ登録は行わない。 |
| 対応外の形式・上限超過 | 元の名前・拡張子・サイズを持つファイルカードに「アプリ内プレビュー対象外」「表示サイズ上限超過」等の理由と「名前を付けて保存」操作を表示する。ダブルクリックでも外部アプリを自動起動しない。 |

既存ユーザーの移行は行わず、新規ボールトディレクトリ `vault-v2/`・新スキーマ（`user_version = 2`）・新実体形式 `GCBLOB02`・新ポータブルバックアップ形式 `GCAP0006` を一括導入する。

---

## 2. ストレージ配置と暗号化ストリーム形式

### 2.1 ディレクトリ構成とポインタ切替

既定の保存先は `%LOCALAPPDATA%\io.gapacities.desktop\vault-v2\` とする。

- `vault.key.json`: 鍵エンベロープ v5（`logical_vault_id`、`device_id`、DPAPI／Argon2id／2FA／リカバリーキーで保護された `VMK`、通常・機密の添付ルート鍵、機密フィールド鍵を保持）。
- `CURRENT`: アクティブな DB 世代とストア構成 ID を指す原子的ポインタ。復元時は新世代と実体検証を完了させてから `CURRENT` だけを原子的に置換する。
- `vaults/<gen_name>/`: 世代別の ChaCha20-Poly1305 暗号化 SQLite（`vault.db`）、世代鍵（`key.gkey`）、スナップショット整合性ハッシュ（`vault.db.sha256`）、および共有実体の認証済み保持一覧（`retained_blobs.gbin`）。
- `blobs/.store_id` および `blobs/<先頭2桁hex>/<blob_id_hex>.gblob`: 暗号化された不変の原本実体。元のファイル名・拡張子・平文ハッシュをファイルパスに含めない。
- `thumbs/<先頭2桁hex>/<cache_id>.gthumb`: 無害化再構成済み縮小画像の AEAD 暗号化 LRU キャッシュ（上限 128 MiB、バックアップ対象外・いつでも破棄再生成可能）。
- `staging/`: 同一ボリューム上の非公開一時書き込み領域。

内部アーキテクチャはストア ID マーカー検証・ハンドル起点アクセス・未接続状態のエラー分離を備え、初版はローカル標準ボールト配置を対象とする。ネットワーク共有（UNC 等）は拒否する。

### 2.2 鍵階層（Envelope Encryption）

1. **ルート鍵の分離**: `VMK`（256-bit `LockedKey`、`VirtualAlloc` + `VirtualLock` + Drop 時ゼロ化）を頂点とし、通常領域用の `normal_att_root`（256-bit）と機密領域用の `conf_att_root`（256-bit）を独立した乱数鍵として生成しエンベロープにラップ保存する。`logical_vault_id`（128-bit）と `device_id`（128-bit）は OS 非依存の識別子として保持し、将来の Android Keystore ラップおよび E2EE 同期と完全互換にする。
2. **用途別鍵導出**: 各領域ルート鍵から HKDF-SHA256（コンテキストに形式版・用途・`logical_vault_id`・`space_id`・`protection` を長さ付き符号化）により、`dek_wrap_key`、`content_hmac_key`、`meta_aead_key` を分離導出する。
3. **実体ごとの独立 DEK**: 各 Blob には独立した 256-bit 乱数データ鍵（`DEK`）を生成する。`DEK` は `dek_wrap_key` を用いた AEAD でラップし、`blob_id`・`space_id`・`protection`・鍵世代を AAD に結び付けて DB の `blobs.wrapped_dek` に保存する。
4. **内容識別子**: 取り込み時に原本を 1 パスで読みながら `HMAC-SHA256(content_hmac_key, plaintext)` を計算し、同一 `(space_id, protection)` 内の重複排除キー `content_hmac` とする。通常領域と機密領域では鍵も実体も完全に分離される。

### 2.3 Pure Rust `STREAM` 実体形式（`GCBLOB02`）

外部 C ライブラリ（`libsodium` 等）の FFI 依存を避け、Pure Rust（RustCrypto）によるカウンタベース Indexed Chunked AEAD（Hoang–Reyhanitabar–Rogaway–Vizár `STREAM` 構造）を採用する。これにより順序保証・切り詰め耐性と **O(1) ランダムシーク（任意チャンクの単独認証復号）** を両立する。

| 領域 | バイト構造と検証規則 |
| --- | --- |
| 固定ヘッダー（48 B） | `magic` 8B (`GCBLOB02`)、`suite_id` 1B（`0x01` = XChaCha20-Poly1305、`0x02` = AES-256-GCM）、`chunk_shift` 1B（`20` = 1 MiB 固定）、`flags` 2B（`0`）、`blob_id` 16B、`stream_seed` 12B、`total_plain_len` 8B（`u64` BE）。期待する `blob_id`・`total_plain_len` および実ファイル総長と事前照合し、不一致や未知の `suite_id` を即拒否する。 |
| チャンク $i$ ($0 \dots N-1$) | 最終チャンク以外は必ず平文 `1 MiB` + `16 B` タグ。最終チャンク（空ファイル時は $N=1$, 長さ $0$）は `0..=1 MiB` + `16 B` タグとし、`is_final = 1` および直後の物理 EOF を必須とする。 |
| Nonce と AAD | 1 実体につき 1 つの独立ランダム `DEK` を用いる。Nonce は `stream_seed` と `chunk_index` (`u64` BE) と `is_final` (`u8`) から決定論的に構成する。全チャンクの AAD に `48B 固定ヘッダー || logical_vault_id (16B) || space_id_bytes || protection (1B) || chunk_index (8B) || is_final (1B)` を含める。 |

期待平文長 $L$ に対し、チャンク数は $N = \max(1, \lceil L / 2^{20} \rceil)$、暗号文ファイル長は厳密に $48 + L + 16N$ バイトとなる。認証完了前の平文は一切消費・公開しない。

---

## 3. データモデル・参照整合性・検索

### 3.1 コア添付スキーマと SQLite 制約

| テーブル | 役割と主要な列・制約 |
| --- | --- |
| `blobs` | 不変の暗号化実体。`blob_id TEXT PK`（32桁 hex = 128-bit 乱数）、`space_id`、`protection INTEGER`（`0`=通常, `1`=機密）、`content_hmac BLOB`、`byte_len INTEGER`、`disk_len INTEGER`、`suite_id INTEGER`、`wrapped_dek TEXT`、`key_ver INTEGER`、`state TEXT`（`'staged' \| 'ready' \| 'deleting'`）、`hlc TEXT`、`created_at TEXT`。`UNIQUE(space_id, protection, content_hmac)`。 |
| `file_assets` | 論理添付レコード。`id TEXT PK`（UUIDv7）、`space_id`、`protection`、`blob_id REFERENCES blobs(blob_id) ON DELETE RESTRICT`、`display_name TEXT`（機密時は二次暗号化）、`normalized_name TEXT`（機密時は `NULL`）、`original_ext TEXT`、`mime_hint TEXT`、`preview_kind TEXT`（`'image' \| 'text' \| 'card'`）、`origin_zone INTEGER`、`hlc TEXT`、`created_at TEXT`、`updated_at TEXT`。 |
| `object_asset_refs` | 現行・ゴミ箱オブジェクトからの型付き参照。`(object_id REFERENCES objects(id) ON DELETE CASCADE, slot_key TEXT, asset_id REFERENCES file_assets(id) ON DELETE RESTRICT, hlc TEXT, PRIMARY KEY (object_id, slot_key))`。`slot_key` は `'cover'`、`'primary_file'`（`File` オブジェクト本体）、`'block:' \|\| block_id`、`'favicon'`。 |
| `revision_asset_refs` | 履歴からの参照。`(revision_id REFERENCES object_revisions(id) ON DELETE CASCADE, slot_key TEXT, asset_id REFERENCES file_assets(id) ON DELETE RESTRICT, snapshot_name TEXT, PRIMARY KEY (revision_id, slot_key))`。 |
| `template_asset_refs` | テンプレートからの参照。`(template_id REFERENCES object_templates(id) ON DELETE CASCADE, slot_key TEXT, asset_id REFERENCES file_assets(id) ON DELETE RESTRICT, PRIMARY KEY (template_id, slot_key))`。 |
| `gc_candidates` / `vault_storage_stats` | 参照削除トリガーが自動投入する GC 候補キューと、`blobs` の `'ready'` 遷移・削除確定トリガーが O(1) で加減算する単一行容量統計表。 |

### 3.2 検索・一覧・機密保護規則

- **1 クエリ解決**: `get_object_detail` は `object_asset_refs` を `file_assets` / `blobs` と JOIN して対象ページの全添付カード情報を一括返却する。
- **全文索引からの分離**: 添付ブロック（`attachment`, `image`）ではユーザーのキャプションのみを FTS5 の対象とし、添付ファイルの中身やプレビュー文字列は 3 系統の FTS5・抜粋・語数・履歴サマリーへ一切流さない。
- **機密領域の保護**: 機密オブジェクト（`is_confidential = 1`）に属する `file_assets` は `protection = 1` とし、`display_name` を `meta_aead_key`（`asset_id` バインド）で暗号化、`normalized_name = NULL` とすることで通常領域の前方一致インデックス `(space_id, normalized_name, id) WHERE protection = 0` から完全に除外する。ロック中の一覧では汎用プレースホルダのみを返す。

---

## 4. 取り込み・Windows ハンドル境界・D&D・ロック失効

### 4.1 Win32 ハンドル一貫検証（TOCTOU 完全排除）

ファイルの取り込み・ストア読み書き・書き出しでは文字列パスでの再オープンを禁止し、公開 Win32 API によるハンドル一貫パイプラインを用いる：

1. `CreateFileW` に `FILE_FLAG_OPEN_REPARSE_POINT` を指定して一度だけ開く（取り込み時は `FILE_SHARE_READ` で他プロセスの変更・削除を禁止、内部一時ファイルは共有 `0`）。
2. 開いたハンドル `h` に対し、`GetFileType(h) == FILE_TYPE_DISK`、`GetFileInformationByHandleEx(FileAttributeTagInfo)` による非ディレクトリ・非 Reparse Point 検証を実施する。
3. `GetFinalPathNameByHandleW(VOLUME_NAME_DOS | FILE_NAME_NORMALIZED)` および `FileIdInfo`（Volume Serial + 128-bit File ID）を取得し、UNC・デバイス・名前付き ADS（`:stream`）・ボールト内部パスの取り込みを拒否する。ストア内部操作ではルートハンドルの解決パス配下であることを確認する。
4. `File::from_raw_handle(h)` でそのままストリーム処理し、公開は `SetFileInformationByHandle(FileRenameInfoEx, ReplaceIfExists = FALSE)` で既存ファイルを上書きせず原子的に完了する。

### 4.2 入力経路とネイティブ D&D チケット方式

- **ダイアログ選択**: 親ウィンドウ付きのネイティブ複数ファイル選択ダイアログを使用する。WebView から任意パス文字列を渡してファイルを読む汎用 IPC は設けない。
- **ネイティブ D&D チケット**: Tauri の `DragDropEvent` を Rust で捕捉する。`Enter / Over` では論理座標のみを通知してエディタ上のドロップ位置インジケータを更新し、`Drop` では検証済みパス群を Rust メモリ内の短寿命チケット（TTL 30秒・`main` ウィンドウ＆現在セッション世代限定・1回使い切り）に登録して `{ ticketId, fileNames, logicalX, logicalY }` のみを通知する。フロントエンドはドロップ先のオブジェクトとブロック位置を決定してチケット ID で取り込みを要求する。
- **クリップボード貼り付け**: エディタフォーカス中の明示操作に限定し、画素データは Rust 側でサイズ・寸法検証の上で静止 PNG として取り込む。
- **トランザクション分離**: ストリーム暗号化書き込み中は DB ロックおよび `AppState.inner` を保持しない。重複 `content_hmac` にヒットした場合は、既存 `ready` 実体のファイル存在・期待サイズ・固定ヘッダー（48B）の一致を O(1) で確認して参照を結び、不要になった一時暗号文を破棄する。

### 4.3 セッション世代とロック時即時失効

手動・自動ロック、スナップショット復元、バックアップインポート時は `session_epoch`（`AtomicU64`）をインクリメントし、SQLite 接続・ReadPool・作業鍵を即時破棄する。進行中のストリーム処理やプレビュー要求はチャンク境界で `session_epoch` を照合して中断し、WebView 側も `Blob URL` とメモリキャッシュを全破棄する。バックグラウンドジョブはアイドルロックタイマーを延長しない。

---

## 5. アプリ内プレビューと CDR（画像無害化・再構成）

保存時には汎用パーサを走らせず、OS のシェルサムネイル抽出やプレビューハンドラーも一切呼び出さない。

| 種別・対象拡張子 | 上限と検証条件 | アプリ内表示方法 | 条件外の場合 |
| --- | --- | --- | --- |
| **プレーンテキスト / コード / 設定**<br/>`.txt`, `.md`, `.markdown`, `.csv`, `.tsv`, `.json`, `.jsonl`, `.toml`, `.yaml`, `.yml`, `.ini`, `.conf`, `.log`, `.sql`, `.rs`, `.ts`, `.tsx`, `.js`, `.py`, `.go`, `.c`, `.cpp`, `.h`, `.java`, `.cs`, `.sh`, `.ps1`, `.bat` | **512 KiB 以下**、最大 **20,000 行**（1行最大 32 KiB）、厳密な UTF-8（先頭 BOM 可）、NUL バイトなし。 | 全体認証復号後、Bidi 制御文字等を可視化エスケープし、React の純粋テキストノード（`<pre>` 等幅・折り返し切替）として描画。`innerHTML`・Markdown→HTML 変換・外部通信は一切行わない。200 行超は先頭 200 行＋明示的な「全行を展開」バーを表示。 | 理由付きファイルカード（暗黙の切り捨て表示は行わない）。 |
| **ラスタ画像**<br/>`PNG`, `JPEG`, `WebP`, `GIF`（拡張子とマジックバイトが一致するもの） | **原本 32 MiB 以下**、各辺 **12,000 px 以下**、合計 **5,000 万画素（50 MP）以下**。 | 隔離ワーカーによる **CDR（画像無害化・再構成）** を経て、クリーンな縮小 PNG/WebP（カード/カバー長辺 `384 px`、拡大表示長辺 `2,048 px`）を生成し `<img decoding="async">` で表示。アニメ GIF/WebP/APNG は先頭 1 フレームのみ静止画抽出しバッジを表示。 | 理由付きファイルカード（原本はそのまま保存・書き出し可能）。 |
| **その他すべて**<br/>`PDF`, Office, `ZIP`, 音声・動画, `SVG`, `HTML`, `EXE`/`MSI`/`LNK`, 不明拡張子 | 4 GiB 以下（保存のみ） | 同梱の固定種別アイコンによるファイルカード表示。 | 明示的な「名前を付けて保存」で書き出し後に OS 上で利用。 |

### 画像隔離ワーカーと CDR パイプライン

1. **Pure Safe Rust コーデック**: 画像デコード・リサイズ・再エンコードは `#![forbid(unsafe_code)]` で構成可能な純 Safe Rust 実装に限定し、メモリ破壊脆弱性を言語レベルで排除する。
2. **Windows サンドボックス子プロセス**: 同一実行バイナリの `--image-worker` 専用モードを、**Restricted Token（特権全削除・無効化 SID・Low Integrity Level）＋ Job Object（`ACTIVE_PROCESS = 1`、プロセスメモリ上限 `320 MiB`、`KILL_ON_JOB_CLOSE`、UI 制限、1 要求タイムアウト `3 秒`）＋ `SetProcessMitigationPolicy`（動的コード禁止・子プロセス禁止・拡張ポイント無効化）** で起動し、長さ付き無名パイプのみで通信する（NSIS Per-User インストール環境でも ACL 変更不要で確実に起動する）。ワーカーは同一 `(session_epoch, space_id, protection)` 内でのみ短時間再利用し、保護区分やスペースを跨ぐ際は必ず別プロセスとする。
3. **CDR 無害化手順**: ①フレーム確保前にヘッダー寸法（≤ 12,000 px / 50 MP）を検査 → ②JPEG 等の EXIF Orientation（1〜8）のみ読み取ってピクセルを正立回転 → ③EXIF・GPS・ICC・XMP・コメント・未知チャンクを完全破棄した `sRGB RGBA8` へ展開 → ④対象サイズ区分（`384` / `2048`）へ縮小 → ⑤純 Safe Rust エンコーダで真っさらな PNG/WebP バイト列を再構成して返却する。
4. **暗号化サムネイルキャッシュ**: 再構成後の軽量画像（数十〜数百 KiB）を `DEK` 派生鍵＋AAD（`blob_id`, サイズ区分, ポリシー版）で AEAD 暗号化して `thumbs/` に保存（上限 128 MiB LRU）し、数千枚のサムネイルを高速に再利用する。

---

## 6. 原本の書き出しと由来ゾーン（MotW）

1. **保存先の検証**: 親付き「名前を付けて保存」ダイアログで出力先を選択する。予約名、制御・Bidi 文字、末尾のドット・空白、ADS 指定を拒否し、ボールト内部ディレクトリへの出力を禁止する。実行可能形式（`.exe`, `.msi`, `.bat`, `.cmd`, `.ps1`, `.vbs`, `.js`, `.lnk`, `.scr`, `.hta` 等）は保存前に明示警告を表示する。
2. **正確な由来ゾーン記録**: 取り込み時に元ファイルの `:Zone.Identifier` を上限付きで解析し、`LocalUntrusted (0)`（ゾーンなしローカルファイル）、`LocalIntranet (1)`、`Trusted (2)`、`Internet (3)`、`Restricted (4)` を `file_assets.origin_zone` に記録する（URL やリファラー文字列自体は保存しない）。Weblink やクリップボード由来は `Internet (3)` とする。
3. **一時出力と MotW 付与**: 出力先と同一ボリュームの一時ファイルに復号・全体認証・HMAC 照合を完了させる。外部由来（`origin_zone >= 3`）の場合：
   - 出力先ボリュームが `FILE_NAMED_STREAMS`（NTFS 等）に対応していれば、一時ファイルハンドル経由で `:Zone.Identifier`（`[ZoneTransfer]\r\nZoneId=<3|4>\r\n`）を直接書き込み、ストリームの存在を確認してから最終名へ原子的に公開する。
   - 出力先が exFAT / FAT32 等の ADS 非対応ボリュームである場合、ローカル由来（`origin_zone == 0`）はそのまま公開し、外部由来または実行可能形式のみ「保護マーク（MotW）を保持できないドライブ形式です。このまま保存しますか？」と明示確認を行った上で公開する。
4. **一括 Markdown / JSON 入出力**: 既定のノート書き出しは添付位置に参照印のみを出力し、「添付ファイルを含める」指定時のみ上記と同じ検証・MotW 処理を適用する。

---

## 7. 履歴・GC・スナップショット・ポータブルバックアップ（`.gcap` v6）

- **保持集合と非同期 GC**: 現行・ゴミ箱（`object_asset_refs`）、履歴（`revision_asset_refs`）、テンプレート（`template_asset_refs`）、進行中ジョブのメモリ保持リース、およびローカルスナップショット世代の `retained_blobs.gbin` に含まれる実体を保護する。通常の削除は参照を外して `gc_candidates` に入れるだけで即時完了し、GC はアイドル時または手動保守時に保持集合と照合して `'deleting'` 状態へ排他遷移させた上で実体を削除する。
- **スナップショット容量の可視化**: 設定画面では「現在のワークスペース使用量」と「過去スナップショットのみが保持している容量（整理で解放可能）」を分離表示し、古いスナップショットを整理して即時空き容量を回復できる操作を提供する。
- **ローカルスナップショット**: GC 削除開始を一時保留し、SQLite Online Backup API（非排他分割ステップ）で新世代鍵の暗号化 DB を作成、その複製 DB から到達可能な `blob_id`（ソート済み 16B 配列）を VMK 派生鍵で AEAD 認証保存（`retained_blobs.gbin`）して公開する。
- **ポータブル完全バックアップ `.gcap` v6 (`GCAP0006`)**:
  - 外側はバックアップ専用パスフレーズから Argon2id（64 MiB, t=3, p=4）で導出した鍵による `STREAM` チャンク暗号化ストリームとする。
  - 収録用 DB は `Online Backup` → 端末固有テーブル（ジョブ・GC・ローカル設定等）の `DELETE` → 新エフェメラル鍵への `VACUUM INTO` によって生成し、フリーリストや削除済みページの残骸を物理的に完全消去しつつ高速に出力する。
  - 収録対象の全 `.gblob` は内側の `STREAM` 認証・サイズを全チャンク検査しながら、再暗号化コストなしでそのままストリームへ収録する（1 件でも欠損・破損があれば失敗とし公開しない）。
  - 復元時は新ステージング領域へ展開し、`SQLITE_DBCONFIG_DEFENSIVE`・`trusted_schema=OFF`・`integrity_check`・`foreign_key_check`・DB 参照集合と収録 Blob 集合の完全一致を確認した後、`logical_vault_id` と添付ルート鍵を新端末の `VMK` で再ラップして `CURRENT` を一度で切り替える。

---

## 8. 将来の Android 展開・E2EE 差分同期・競合解決基盤

リリース後のスキーマ破壊的変更を防ぎ、将来 Windows ⇄ Android 間の E2EE 差分同期（およびスマホでのオンデマンドファイル取得）をそのまま実装できるよう、v2 スキーマに以下の基盤を組み込む。

### 8.1 差分同期プリミティブ

1. **端末 ID と HLC（Hybrid Logical Clock）**: ボールトごとに `device_id` を発行し、すべての同期対象正本レコードに `<wall_ms_hex_12>-<counter_hex_4>-<device_prefix_8>` 形式の `hlc TEXT` を記録する。辞書順比較のみで時計ズレに強い全順序と因果順序を保証する。
2. **変更ジャーナル（`sync_change_log`）**: 正本テーブルの `INSERT / UPDATE / DELETE` ごとに `(seq INTEGER PRIMARY KEY AUTOINCREMENT, entity_type TEXT, entity_id TEXT, op TEXT, hlc TEXT)` を自動記録し、物理削除（Tombstone）を含めて `seq > cursor` の O(変更数) で差分抽出できるようにする。未ペアリング時は古い削除エントリを自動圧縮する。
3. **Fractional Indexing（`blocks.sort_key TEXT`）**: ブロックの順序に辞書順の中間キー（`"a0"`, `"a0V"`, `"a1"` 等）を併用する。途中に 1 ブロック挿入した際の更新差分を 1 行だけに抑え、別端末からのオフライン同時追記も位置衝突なく自動整列させる。
4. **ペア単位の集合差分更新**: `object_tags`・`collection_objects`・`object_asset_refs` は全削除再挿入を行わず、追加ペアの `INSERT` と削除ペアの `DELETE` のみを実行する。
5. **正本と派生データの分離**: FTS5 索引、`object_links`、`excerpt` / `word_count`、縮小画像キャッシュ、GC/ジョブ表は端末ローカル派生データと定義し、同期対象から除外する。

### 8.2 事前定義するコンフリクト（競合）解決ルール

| 対象データ | 競合解決ルール（データ消失ゼロ・モーダル中断ゼロ） |
| --- | --- |
| **ファイル実体 (`blobs`)** | 実体は不変（Immutable）のため競合しない（和集合で両方保持）。スマホ側はメタデータのみ先行同期し、実体は閲覧・保存時にチャンク単位でオンデマンド取得可能とする。表示名変更は `hlc` 後勝ち（LWW）。 |
| **タグ・コレクション紐付け** | ペア単位の `hlc` 管理（Add-Wins）。PC とスマホで別々のタグを付けた場合は両方が保持される。 |
| **オブジェクト属性・プロパティ** | カラムおよび `properties_json` の各キー単位での `hlc` 後勝ち（Field-level LWW）。別々のプロパティ変更は自動マージし、同一キー衝突時のみ最新 `hlc` を採用する。 |
| **ノート本文 (`blocks`)** | ①**異なるブロックの編集・挿入**: `block_id` と `sort_key` により完全自動マージ。<br/>②**同一ブロック ID の同時書き換え**: モーダル確認で作業を止めず、最新 `hlc` を現行本文としつつ、もう一方の版を `object_revisions` に削除保護フラグ（`is_conflict_backup = 1`）付きで自動退避し、ノート上部の非モーダルバナーから 1 クリックで比較・復元できるようにする。 |
| **削除 vs 編集** | **編集勝ち（Edit-Wins）**。片方で削除操作があっても、もう片方で新しい編集が行われていた場合は生存側を優先する。 |

---

## 9. 起動・応答性能予算と受け入れ基準

- **起動時の不変条件**: プロセス開始から編集可能画面の表示まで、`blobs/`・`thumbs/` のディレクトリ走査、容量全件集計、`PRAGMA quick_check`（DB サイズ比例走査）、デコーダ子プロセス起動、ネットワーク通信を **0 回** とする。自動スナップショットは起動直後の固定タイマーではなく、アイドルかつ前回以降に変更がある時のみ非排他実行する。
- **資源上限**: 1 原本最大 `4 GiB`（`1 MiB` チャンク処理、ワーカー転送バッファ上限 `8 MiB`）。空き容量は予約分＋暗号化増分に加え DB ボリュームに最低 `512 MiB` の余地を確保する。
- **出荷判定試験**:
  1. **原本往復・境界値**: `0 B`、`1 MiB - 1`、`1 MiB`、`1 MiB + 1`、上限・上限超過、PDF/ZIP/EXE/TXT/MD/JSON/PNG/JPEG の保存→書き出しで 100% バイト一致すること。添付ファイル本文にのみ存在する固有語が FTS5 検索結果・抜粋に一切現れないこと。
  2. **CDR・表示安全性**: EXIF 付き画像が正立回転かつ全メタデータ除去済みのクリーン画像へ再構成されること。アニメ GIF が先頭フレーム静止画になること。Markdown/HTML/CSV 内のスクリプト・外部画像・数式で通信やコード実行が 0 回であること。
  3. **権限・ロック失効・Windows 境界**: 他スペースや機密ロック中の参照取得拒否、ロック操作による進行中ジョブとキャッシュの即時失効、Reparse Point／予約名／ADS／ボールト内パスの拒否、NTFS 出力時の `:Zone.Identifier` 付与が確認できること。
  4. **履歴・GC・バックアップ往復**: ゴミ箱・履歴・テンプレート・スナップショットのみが参照する実体が GC から保護されること。`.gcap` v6 の別環境復元で通常・機密の全オブジェクト・添付原本・履歴が完全一致すること。
  5. **差分同期基盤**: 更新・削除操作で `hlc`・`sync_change_log`・`blocks.sort_key` が正しく記録され、1 ブロック挿入時に他ブロックの不要更新が発生しないこと。
