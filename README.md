# Gapacities — Local-First Object-Based PKM Studio for Windows

**Gapacities** は、Capacities の思想・デザイン・UI/UX・操作性を徹底的に踏襲しつつ、**完全ローカル動作・全DB暗号化（SQLite3MC ChaCha20-Poly1305）・ハイブリッド鍵管理（DPAPI / Argon2id / 2要素）・高速レスポンス・データ破損耐性**を最優先に設計された Windows 専用デスクトップアプリケーションです。

---

## 主な特徴

### 1. Capacities 忠実再現のオブジェクトベース PKM 体験
- **Object Types & Schema Studio**: `Page`, `Daily Note`, `Project`, `Concept`, `Book`, `Person`, `Meeting`, `Weblink`, `Task` を標準搭載し、カスタム Object Type と型付きプロパティ・テンプレートを自由に定義・編集可能。
- **ワンクリック作成 & Add Weblink 解析**:
  - 左サイドバーの `+ New` ポップオーバーや各 Object Type 行のホバー `+` ボタンから 1 クリックで即座に作成・タイトルフォーカス。
  - **Add Weblink ダイアログ**: SSRF 保護・Shift_JIS/EUC-JP/UTF-8 自動判定付きでページのタイトル・概要・サイトアイコン・OGP サムネイルを取得可能（プライバシー優先のため自動取得はデフォルト OFF、手動実行または設定からオプトイン可能）。取得した画像は暗号化 SQLite BLOB として保存。
- **4種のページレイアウト**: `Standard` (+ Wide Mode / カバー画像), `Index Card` (Zettelkastenカード), `Profile` (2カラム人物プロフィール), `Encyclopedia` (高密度リファレンス＋自動目次)。
- **5種のデータビュー**: `List`, `Gallery`, `Wall` (メーソンリー壁面レイアウト), `Table` (プロパティ比較テーブル), `Kanban` (ステータス/セレクト軸ボード・ドラッグ＆ドロップ移動)。Weblink ステータス切替・外部ブラウザ起動・Task 完了切替を一覧から直接操作可能。
- **ブロックエディタ（日本語IME完全対応・Undo/Redo対応）**:
  - `/` スラッシュコマンド、`@` / `[[` オブジェクト双方向リンク（未存在オブジェクトはその場で新規作成）、`#` インラインタグ選択・新規作成、`+` その場で新規オブジェクト作成＆埋込
  - ブロック跨ぎ Undo / Redo (`Ctrl+Z` / `Ctrl+Shift+Z` / `Ctrl+Y`)、オブジェクト毎の30世代履歴スナップショット（復元前チェックポイント自動保存）＆テンプレート保存
  - **URL 貼付時の Weblink カード自動変換バー**、**クリップボード画像貼付 (`Ctrl+V`) & ドラッグ＆ドロップ取り込み**
  - インラインリッチ表示（クリック可能な `@メンション` チップ・URL・コード・太字・斜体）、`Tab`/`Shift+Tab` インデント、ブロック間の自然な上下カーソル移動・分割・結合
  - Markdown プレフィックス自動変換 (`# `, `- `, `1. `, `[] `, `> `, `---`, ```` ``` ````)
  - 6ドットハンドルによるドラッグ＆ドロップ並べ替え・幅切替 (`Std` / `Wide` / `Full`)・複製・種別変換
- **カレンダー & Daily Notes**: `Day` / `3 Days` / `Week` / `Month` ビュー（ローカルタイムゾーン基準の `created_day` 集計）。当日の Daily Note は自動準備され、他日付も書き始めた瞬間に自動生成。
- **Tasks Hub**: 全 Daily Notes・各オブジェクト内の `todo` ブロックと独立 `Task` オブジェクトを一元集約＆双方向同期（優先度チップ・期限クイック選択対応）。
- **インタラクティブ Graph View**: HTML5 Canvas 60fps 物理シミュレーションによる Global / Local グラフ、Object Type フィルタ、時系列成長再生 (`Time-lapse`)。
- **デスクトップ生産性UI**: Windows フレームレス統合マルチタブ、ドラッグリサイズ可能な左サイドバー＆右サイドパネル（クリックでジャンプする Outline / インタラクティブ To-do 付きサイド表示）、25分タイマー付フォーカスモード、複数テーマ（Light / Dark Dimmed / Dark）。

### 2. パフォーマンスと検索エンジン
- **Rust + SQLite3 Multiple Ciphers (ChaCha20-Poly1305) + WebView2 (Tauri v2)**: Chromium 同梱不要のネイティブ軽量バイナリ。
- **三重 FTS5 全文検索エンジン（すべて暗号化 DB 内で完結）**:
  - `objects_fts_trigram` (`tokenize='trigram'`) による複数語 AND・日本語/CJK部分一致の超高速検索
  - `objects_fts_unicode` (`unicode61`) による英単語プレフィックス検索
  - `objects_fts_unigram`（NFKC 正規化済み 16進コードポイント・ユニグラム FTS5）による 1〜2文字の日本語検索および全角/半角 NFKC 揺れ吸収
  - すべての FTS5 同期を本文/メタデータ更新と**同一トランザクション内**で原子的に実行。
- **UUIDv7 主キー** と複合インデックス、64 MiB キャッシュ、オブジェクト単位のシリアライズ保存キュー（楽観的ロック競合防止）により高速かつ安全に動作。

### 3. Security by Design（最強クラスのローカル暗号化・ハードニング）
- **常時 全DB ページ単位認証付き暗号化 (SQLite3MC ChaCha20-Poly1305)**:
  - 既定状態（パスフレーズ未設定時）でも、全テーブル・FTS5 インデックス・WAL・履歴・画像 BLOB に至るまで DB 全ページを **ChaCha20-Poly1305** で常時暗号化（ディスク上の平文ファイルゼロ）。
- **3段階ハイブリッド鍵管理 (`vault.key.json`)**:
  1. **Windows DPAPI (自動)**: 起動即利用しつつ OS 保護された 256-bit VMK で全 DB を暗号化（アプリ固有エントロピー付与）。
  2. **Argon2id パスフレーズ単体**: OWASP 準拠 Argon2id (`m=64MiB, t=3, p=4`) + AES-256-GCM で VMK を保護（同一ユーザー権限マルウェア対策）。
  3. **最強 2要素保護 (`Windows DPAPI × Argon2id`)**: DPAPI 保護シークレットと Argon2id 導出鍵を **HKDF-SHA256** で結合（パスフレーズ単体ハッシュを保存しない真の2要素検証）。Windows ログイン権限とマスターパスフレーズの**両方**が揃わない限り復号不可能。
- **RAM 保護とロック時 DB 即時切断**:
  - すべての暗号鍵を `VirtualLock`（ページファイルへのスワップ抑制）＋ `Zeroize` で管理。
  - パスフレーズ文字列は `Zeroizing<String>` で即時消去。ロック時は `rusqlite::Connection` を即座にクローズ (`db = None`) してメモリキャッシュからも残存データを排除。
  - 個別の機密オブジェクトは全 DB 暗号化に加えて **AES-256-GCM + オブジェクト ID AAD** で二重暗号化（平文 FTS 除外・履歴サマリーマスク・複製時も生成時点から暗号化）。
- **バイナリ & WebView2 & IPC ハードニング**:
  - MSVC **Control Flow Guard (`/guard:cf`, `-C control-flow-guard=yes`)** 有効化。
  - SQLite ハードニング: `SQLITE_TEMP_STORE=3` (メモリのみ)、`SQLITE_OMIT_LOAD_EXTENSION=1`、`SQLITE_TRUSTED_SCHEMA=0`、`SQLITE_DQS=0`、`SQLITE_DBCONFIG_DEFENSIVE=true`、`SQLITE_LIMIT_ATTACHED=0`、`SQLITE_LIMIT_LENGTH=70MiB`。
  - WebView2 をボールト配下にプロファイル隔離し、ブラウザ拡張機能・バックグラウンド通信・自動入力・翻訳などを無効化。厳格 CSP + `withGlobalTauri: false` + `freezePrototype: true`。
  - 外部保存/復元パスは `GetDriveTypeW` による UNC/ネットワークドライブ拒否・ボールト内部書き出し拒否・サイズ上限チェック・ファイルダイアログのウィンドウ親付け (`.set_parent`) を実施。
  - 画像はマジックバイト検査により安全なラスター形式 (PNG / JPEG / GIF / WEBP) のみ許可し、SQLite Incremental Blob I/O で暗号化 DB 内へ格納。

### 4. データの安全性と復旧性
- **SQLite WAL + `PRAGMA synchronous = FULL` + `PRAGMA foreign_keys = ON` + `PRAGMA secure_delete = ON`**: OS クラッシュ・電源断時にもトランザクション整合性を維持（サブプロセス強制終了 `exit(65)` による実クラッシュ復旧テストで検証済み）。
- **不変暗号化世代スナップショット (`vaults/<kind>-<ms>-<nonce>/` + `CURRENT` 原子的切替)**:
  - 各世代ごとに新鮮な 256-bit DB 鍵をローテーション生成し、VMK で AES-256-GCM ラップして保存。
  - SQLite Online Backup API + `FlushFileBuffers` (`sync_all`) + `PRAGMA integrity_check` + SHA-256 検証。復元前には自動で `pre_restore` 世代を退避。
- **起動時リカバリモード UI**: アクティブ世代の破損・改ざんを検知した場合、自動上書きを行わず専用の Recovery Mode 画面へ遷移し、検証済みスナップショット世代や `.gcap` バックアップからの安全な復旧を提供。
- **ポータブル暗号化バックアップ (`.gcap`) & Markdown / JSON 往復入出力**:
  - `.gcap` (`GCAP0003`): Argon2id（ヘッダ自己記述＋AAD認証）+ AES-256-GCM で内部 ChaCha20-Poly1305 DB（全画像 BLOB 同梱）を二重暗号化。書き出し・復元ともに一時平文ファイルゼロ。
  - Markdown + JSON + 画像フォルダへのエクスポートおよびインポートに対応し、ベンダーロックインを排除。

---

## 開発・ビルド方法

### 前提環境 (Windows 10 / 11)
- Rust (`stable-x86_64-pc-windows-msvc` / Rust 1.90+) & Visual Studio C++ Build Tools (MSVC)
- Node.js + `pnpm`
- Microsoft Edge WebView2 Runtime (Windows 10/11 標準搭載)

### コマンド
```powershell
# 依存関係のインストール
pnpm install

# 開発モードで起動
pnpm tauri:dev

# フロントエンド (Vitest) & Rust バックエンド統合テストの一括実行
pnpm test:all

# フロントエンド型チェック & 本番バンドルビルド
pnpm build

# Windows リリースビルド (実行ファイル / NSIS / MSI インストーラー)
pnpm tauri:build
```

---

## データ保存場所
ローカルデータはすべて Windows ユーザープロファイル配下に保存されます:
`%LOCALAPPDATA%\io.gapacities.desktop\vault\`
- `vault.key.json` — ハイブリッド鍵エンベロープ（DPAPI / Argon2id / 2要素 DPAPI×Argon2id）
- `CURRENT` — 現在アクティブな暗号化世代への原子的ポインタ
- `vaults/<kind>-<timestamp>-<nonce>/` — ChaCha20-Poly1305 全DB暗号化ファイル（画像 BLOB 同梱）＋ VMK ラップ済み世代鍵 (`key.gkey`) ＋ SHA-256 検証ファイル
- `webview/` — 隔離された WebView2 ランタイムデータディレクトリ
