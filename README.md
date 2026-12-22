# Gapacities — Local-First Object-Based PKM Studio for Windows and Android

**Gapacities** は、Windows・Android 向けのオブジェクトベースのノートアプリです。データは端末内の暗号化されたデータベースに保存されます。2台で同じデータを使う場合は、自分の Cloudflare アカウントに R2 と Worker を設定して、エンドツーエンド暗号化同期を有効にできます。

---

## Windows と Android で使い始める

以下は、Windows のデータを起点に同期を開始し、Android を追加する手順です。

### 1. アプリをインストールする

- **Windows 10 / 11（x64）** — `Gapacities_<version>_x64-setup.exe` または `Gapacities_<version>_x64_en-US.msi` を実行します。インストーラーを作る場合は、[Windows のビルド手順](#windows-のビルド)を参照してください。
- **Android 12 以降（ARM64）** — `app-release.apk` をスマートフォンの `Download` フォルダーにコピーし、ファイルアプリで開きます。求められたら **この提供元のアプリを許可** をオンにしてインストールします。 [Android APK のビルド](#android-apk-のビルド) · [Android のインストール手順](https://support.google.com/pixelphone/answer/7391672)

### 2. Cloudflare で R2 バケットを作成する

1. [Cloudflare ダッシュボード](https://dash.cloudflare.com/) にログインし、**Storage & databases → R2 → Overview** を開きます。R2 を初めて使う場合は、画面に従って利用登録を完了します。 [R2 の利用開始](https://developers.cloudflare.com/r2/get-started/)
2. **Create bucket** を押して、名前を **`gapacities-sync`**、ストレージクラスを **Standard** にして作成します。Standard には無料枠があり、超過分は従量課金です。 [R2 の料金](https://developers.cloudflare.com/r2/pricing/)
3. バケットは非公開のまま使います。既存の非公開バケットを使う場合は、[wrangler.toml](services/r2-sync-gate/wrangler.toml) の `bucket_name` を実際の名前に合わせます。バケットと Worker は同じ Cloudflare アカウントに置きます。

### 3. 同期用 Worker を公開する

1. [Cloudflare の Workers & Pages 一覧](https://dash.cloudflare.com/?to=/:account/workers-and-pages) で、アカウントの **Your subdomain** を確認します。初回は、たとえば `my-gapacities` と入力して `my-gapacities.workers.dev` を登録します。個別の Worker を開くと表示される **カスタムドメイン** は、手持ちのドメインを接続するための項目です。 [workers.dev の登録場所](https://developers.cloudflare.com/workers/configuration/routing/workers-dev/#configure-workersdev)
2. リポジトリのルートで PowerShell を開き、次を実行します。`login` でブラウザーが開いたら、R2 バケットを作成したアカウントで Wrangler を許可します。

   ```powershell
   pnpm install --frozen-lockfile
   pnpm --dir services/r2-sync-gate exec wrangler login
   pnpm --dir services/r2-sync-gate exec wrangler deploy
   ```

3. デプロイ中に `Would you like to register a workers.dev subdomain now?` と表示された場合は、`y`、使いたい名前、確認の `y` を順に入力して登録できます。
4. デプロイ結果に表示される Worker URL を控えます。形式は `https://gapacities-r2-sync-gate.<アカウントのサブドメイン>.workers.dev` です。Worker と R2 の紐付けは、デプロイ時に `VAULT_BUCKET` として作成されます。

### 4. 初回作成用のシークレットを設定する

Worker の URL は公開されます。既存の同期データを取得するには端末認証が必要です。さらに、新規同期 Vault の作成を保護するには、最初の端末を初期化する前に次の設定を行います。

1. **Workers & Pages → gapacities-r2-sync-gate → Settings → Variables and Secrets → Add** を開きます。
2. 種類を **Secret**、名前を **`BOOTSTRAP_TOKEN`** にします。**Value** 欄には、パスワードマネージャーで生成した長いランダム文字列を貼り付けます。たとえば、英大文字・小文字・数字を使った32文字か、これらと記号を混ぜた24文字です。生成した値は Windows での初期化に使うので、パスワードマネージャーに保存します。
3. **Deploy** を押します。控えておいた Worker URL の末尾に `/v1/ping` を付けてブラウザーで開き、`"ok": true`、`"version": 3`、`"bootstrapProtected": true` が表示されることを確認します。 [Cloudflare のシークレット設定手順](https://developers.cloudflare.com/workers/configuration/secrets/#via-the-dashboard)

### 5. Windows で同期を開始する

1. Windows に既存データがある場合は、**設定 → バックアップと入出力 → .gcap 書き出し** で手元にバックアップを保存します。
2. **設定 → クラウド同期 (R2 E2EE) → このPCから同期を開始 (新規)** を開きます。**Cloudflare Worker URL** にデプロイ結果の URL をそのまま貼り付け、端末の表示名を入力して **接続テスト** を押します。`/v1/ping` はブラウザーでの確認に使うパスです。
3. **接続OK** が出たら、**Worker Bootstrap トークン** 欄に Cloudflare の **Value** と同じ文字列を貼り付け、**暗号化同期 Vault を初期化** を押します。
4. 表示された **Vault ID と3つの復旧シェア**を控えます。シェアは別々の安全な場所に保管します。全端末を失ったときの復旧には Vault ID と任意の2片を使います。その後、**今すぐ同期** を押して、既存データを送信します。

### 6. Android をペアリングする

1. Windows の同期設定で **10分間有効なペアリング招待を発行 → 招待コードをコピー** を押します。`GAPB3-` で始まるコードを Android に渡し、Windows の同期設定画面は開いておきます。
2. Android の Gapacities で **ホーム右上の歯車 → セキュリティ・R2同期設定 → 既存Vault参加** を開きます。端末の表示名と招待コードを入力し、**1. 招待コードを検証して参加リクエストを送信** を押します。Android は招待コードから Worker URL を取得します。
3. 両端末に表示された**6桁の照合コード**を見比べ、一致したら Windows で **コード一致を確認して承認** を押します。Android が待機したままなら、**2. 承認後に初期E2EE同期を完了** を押します。

### 7. 双方向の同期を確認する

1. Windows の同期設定の **登録済みの同期メンバー端末** に Android が表示されることを確認します。
2. Windows でテスト用ノートを作成し、**今すぐ同期** を押します。Android で **今すぐR2と双方向E2EE同期** を押し、同じノートが表示されることを確認します。
3. Android でそのノートに1行追記し、Android、Windows の順に同期します。追記が Windows に反映されれば、双方向の確認は完了です。普段は Windows の **バックグラウンド自動同期** をオンにして使えます。

### 設定や同期が止まったとき

| 表示 | 確認すること |
| --- | --- |
| `ERR_PNPM_IGNORED_BUILDS` | ルートの [`pnpm-workspace.yaml`](pnpm-workspace.yaml) と `pnpm-lock.yaml` を同じコミットから取得して `pnpm install --frozen-lockfile` を実行します。Worker の依存関係に必要なビルドはバージョンを指定して許可しています。 |
| `R2 bucket … not found`（`10085`） | R2 を作成したアカウントで Wrangler にログインし、`wrangler.toml` の `bucket_name` が R2 一覧の名前と一致することを確認します。 |
| `You need to register a workers.dev subdomain` | 個別 Worker の設定画面から **Workers & Pages** の一覧に戻り、アカウントの `workers.dev` を登録します。登録後に `wrangler deploy` を再実行します。 |
| `INVALID_BOOTSTRAP_TOKEN` | 対象 Worker にシークレット名 `BOOTSTRAP_TOKEN` を設定して **Deploy** を押したことを確認し、入力した **Value** と同じ文字列を Windows に貼り付けます。 |
| 招待コードが期限切れ | Windows で新しい招待を発行して、10分以内に Android から参加を開始します。 |
| 添付ファイルが端末にも同期先にもない | 送信を中止し、変更を送信待ちのまま保持します。エラーに表示された `.gblob` ファイルをバックアップから元の場所に復元し、再度同期してください。端末側の保存先は Vault 内の `blobs/ファイル名の先頭2文字/` です。 |

送信待ちの添付ファイルは、送信が完了するまで自動整理の対象から外れます。

---

## 主な特徴

### 1. オブジェクトベースの情報整理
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
  - Windows 版で同じ日付のノートが別の画面で先に作成された場合は、警告を表示して既存のノートを読み込みます。手元の下書きで既存の本文を上書きすることはありません。
- **Tasks Hub**: 全 Daily Notes・各オブジェクト内の `todo` ブロックと独立 `Task` オブジェクトを一元集約＆双方向同期（優先度チップ・期限クイック選択対応）。
- **インタラクティブ Graph View**: HTML5 Canvas 60fps 物理シミュレーションによる Global / Local グラフ、Object Type フィルタ、時系列成長再生 (`Time-lapse`)。
- **デスクトップ生産性UI**: Windows フレームレス統合マルチタブ、ドラッグリサイズ可能な左サイドバー＆右サイドパネル（クリックでジャンプする Outline / インタラクティブ To-do 付きサイド表示）、25分タイマー付フォーカスモード、複数テーマ（Light / Dark Dimmed / Dark）。

Windows 版の起動時にワークスペースを読み込めない場合は、エラーの内容を確認し、画面の「再試行」を押してください。終了時に保存が失敗した場合や、3秒経っても保存が完了しない場合は、警告を表示してウィンドウを開いたままにします。もう一度閉じると、保存を再試行します。

### 2. パフォーマンスと検索エンジン
- **Rust + SQLite3 Multiple Ciphers (ChaCha20-Poly1305) + WebView2 (Tauri v2)**: Chromium 同梱不要のネイティブ軽量バイナリ。
- **三重 FTS5 全文検索エンジン（すべて暗号化 DB 内で完結）**:
  - `objects_fts_trigram` (`tokenize='trigram'`) による複数語 AND・日本語/CJK部分一致の超高速検索
  - `objects_fts_unicode` (`unicode61`) による英単語プレフィックス検索
  - `objects_fts_unigram`（NFKC 正規化済み 16進コードポイント・ユニグラム FTS5）による 1〜2文字の日本語検索および全角/半角 NFKC 揺れ吸収
  - すべての FTS5 同期を本文/メタデータ更新と**同一トランザクション内**で原子的に実行。
- 機密ノートの内容は全文検索インデックスに保存しません。ロック解除中の全体検索では、現在のスペース内の機密ノートを更新日時の新しい順にメモリ上で検索し、結果の上限に達した時点で終了します。一致する結果が少ない場合は全件を確認するため、ノート数に応じて時間がかかります。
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

### フォルダ構成

| ディレクトリ | 内容 |
| --- | --- |
| [apps/windows/ui/](apps/windows/ui/) | Windows 版の UI とエディタ（React、Vite、ProseMirror） |
| [apps/windows/src-tauri/](apps/windows/src-tauri/) | Windows 版の Tauri ホストとブラウザ連携 |
| [apps/android/](apps/android/) | Android アプリと Gradle プロジェクト |
| [apps/browser-extension/](apps/browser-extension/) | Chrome・Edge 向け拡張機能 |
| [crates/](crates/) | Windows・Android 共通の Rust コアと Android 用 JNI ライブラリ |
| [services/r2-sync-gate/](services/r2-sync-gate/) | Cloudflare Workers 上の同期サービス |
| [contracts/fixtures/](contracts/fixtures/) | Windows と Android のノート互換性テストで使う共通データ |
| [assets/logo/](assets/logo/) | ロゴの元画像と Windows・拡張機能で共用するアイコン |

Windows UI、拡張機能、同期サービスの依存関係はルートの pnpm ワークスペースで管理します。フォルダ構成の変更を取り込んだ場合も、ルートで `pnpm install --frozen-lockfile` を実行してください。

### Windows のビルド

前提環境は Windows 10 / 11（x64）です。

- Rust (`stable-x86_64-pc-windows-msvc` / Rust 1.90+) & Visual Studio C++ Build Tools (MSVC)
- Node.js + `pnpm`
- Microsoft Edge WebView2 Runtime (Windows 10/11 標準搭載)

リポジトリのルートで実行します。

```powershell
# 依存関係のインストール
pnpm install

# 開発モードで起動
pnpm tauri:dev

# Windows UI・拡張機能・同期サービスの型チェック
pnpm typecheck

# Windows UI と同期サービスの Vitest、Rust ワークスペースのテストを一括実行
pnpm test:all

# フロントエンド型チェック & 本番バンドルビルド
pnpm build

# Windows リリースビルド (実行ファイル / NSIS / MSI インストーラー)
pnpm tauri:build
```

インストーラーの出力先は `target/release/bundle/nsis/` または `target/release/bundle/msi/` です。`CARGO_TARGET_DIR` を設定している場合は、そのディレクトリ配下の `release/bundle/` に出力されます。

### ブラウザ拡張機能のビルド

既存の拡張機能 ID を引き継ぐ場合は、ビルド前に以前の `browser-extension/keys/gapacities-clipper.pem` を `apps/browser-extension/keys/` に移してください。署名鍵は Git 管理外です。

ルートで `pnpm build:extension` を実行し、Chrome または Edge の拡張機能画面から `apps/browser-extension/dist/` を読み込みます。以前の場所から読み込んでいた場合は、フォルダを指定し直してください。ZIP・CRX は `apps/browser-extension/package.bat` で作成できます。

### Android APK のビルド

#### GitHub Actions でビルド

GitHub の **Actions → Build Android APK → Run workflow** で対象ブランチと **APK build type** を選んで実行します。このワークフローは手動でのみ起動します。

- **`debug`** は実行結果の **Artifacts → gapacities-android-debug** にデバッグ署名済みの `app-debug.apk` を格納します。
- **`release`** は GitHub の **Releases** に `android-v<バージョン名>` タグで公開します。**Assets** の `gapacities-android-v<バージョン名>.apk` は配布用の鍵で署名済みです。ダウンロードした APK を端末で開いてインストールできます。既存のデバッグ版には署名が異なるため上書きできません。 [リリース一覧](https://github.com/haitodo/Gapacities/releases)

リリース APK のバージョン名は `3.0.<ワークフローの実行番号>`、内部バージョン番号（`versionCode`）は実行番号に 1 を足した値です。実行番号はデバッグビルドでも進み、同じ実行を再実行すると同じ番号を使います。

配布用の鍵は GitHub Actions のシークレットで管理します。`ANDROID_RELEASE_KEYSTORE_BASE64` はエイリアス `gapacities-release` を含む PKCS#12 キーストアの Base64 表現、`ANDROID_RELEASE_KEYSTORE_PASSWORD` はキーストアと鍵に共通のパスワードです。リリース版を上書き更新できるよう、同じ鍵を使い続けます。

#### Windows でビルド

Windows 上でビルドするには、Rust 1.90 以降、JDK 17、Android SDK Platform 35、Android SDK Build-Tools、Android NDK `28.2.13676358` を用意します。Android Studio の SDK Manager で SDK と NDK をインストールし、`ANDROID_HOME` に Android SDK のパス、`JAVA_HOME` に JDK 17 のパスを設定します。

リポジトリのルートで、Rust のネイティブライブラリを作成してから Gradle で APK を組み立てます。

```powershell
rustup target add aarch64-linux-android

$ndkBin = Join-Path $env:ANDROID_HOME 'ndk/28.2.13676358/toolchains/llvm/prebuilt/windows-x86_64/bin'
$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = Join-Path $ndkBin 'aarch64-linux-android31-clang.cmd'
$env:CC_aarch64_linux_android = $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER
$env:AR_aarch64_linux_android = Join-Path $ndkBin 'llvm-ar.exe'
cargo build --locked --release -p gapacities-android --target aarch64-linux-android
if ($LASTEXITCODE -ne 0) { throw 'Android のネイティブライブラリのビルドに失敗しました。' }

$cargoTarget = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
$jniDir = 'apps/android/app/src/main/jniLibs/arm64-v8a'
New-Item -ItemType Directory -Force -Path $jniDir | Out-Null
Copy-Item (Join-Path $cargoTarget 'aarch64-linux-android/release/libgapacities_android.so') -Destination $jniDir -ErrorAction Stop

Push-Location apps/android
try {
    .\gradlew.bat :app:testDebugUnitTest :app:assembleDebug
} finally {
    Pop-Location
}
```

APK の出力先は `apps/android/app/build/outputs/apk/debug/app-debug.apk` です。

---

## データ保存場所

Windows のローカルデータはユーザープロファイル配下に保存されます。

`%LOCALAPPDATA%\io.gapacities.desktop\vault\`

- `vault.key.json` — ハイブリッド鍵エンベロープ（DPAPI / Argon2id / 2要素 DPAPI×Argon2id）
- `CURRENT` — 現在アクティブな暗号化世代への原子的ポインタ
- `vaults/<kind>-<timestamp>-<nonce>/` — ChaCha20-Poly1305 全DB暗号化ファイル（画像 BLOB 同梱）＋ VMK ラップ済み世代鍵 (`key.gkey`) ＋ SHA-256 検証ファイル
- `webview/` — 隔離された WebView2 ランタイムデータディレクトリ

## Git に含めるファイル

`.private/` は、個人のメモ、スクリーンショット、端末情報などを手元に置くためのフォルダーです。Vault のバックアップ、APK、署名鍵、Wrangler のローカル設定なども `.gitignore` で除外しています。Cloudflare のシークレットはダッシュボードの **Variables and Secrets** で管理します。

クローンした作業フォルダーでは、最初に次のコマンドでリポジトリの Git フックを有効にします。

```powershell
git config --local core.hooksPath .githooks
```

フックはコミット前にステージ済みの内容を、プッシュ前に送信するコミットを確認します。除外対象のファイルや、認証情報・復旧シェア・招待コードなどの形式に該当する内容を検出すると、処理を止めて該当ファイル名またはコミット ID を表示します。README や設定例には、アカウント ID、端末のパス、Worker URL を記載するときに汎用の例を使ってください。
