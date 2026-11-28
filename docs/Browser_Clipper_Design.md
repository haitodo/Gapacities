# Gapacities ブラウザ拡張（Browser Clipper）設計仕様

Windows 上の Chrome / Edge で閲覧中の Web ページ・選択した文章・画像を、同一 PC 上の Gapacities（暗号化ローカル Vault）へ低負荷・高セキュリティに保存するための設計仕様です。

## 1. 設計方針とスコープ

- **オンデマンド実行・通常ブラウジング時の負荷ゼロ**
  - 常駐 Content Script・全サイトホスト権限・常時タブ監視は行いません。
  - 拡張アイコンのクリックまたは右クリックメニュー実行時のみ `activeTab` + `scripting` で現在タブから必要な情報を取得し、Native Messaging 経由で起動中の Gapacities と短時間通信して切断します。
  - ページ上への蛍光ペン描画やフローティングバー、記事本文丸ごと保存はスコープ外とし、「Weblink」「選択文（Highlight）」「画像 / スクショ（File）」に特化します。
- **Raindrop.io ベース × Gapacities OKLCH デザイン**
  - 幅 400 px・1 画面完結・左ラベル＋右コントロールの 2 カラム構成を採用し、本体の 4 テーマ（Light / Light Dimmed / Dark Dimmed / Pure Dark）と OKLCH カラー・18 色タグバッジを同期します。
  - 保存済みページで開いた場合は自動的に編集モードへ切り替わり、タグ・コレクション・読書状態・ピン留め・カバー画像・関連ノートをその場で更新でき、このページの既存ハイライトも確認できます。
- **本文非破壊・競合ゼロの知識モデル**
  - 選択文は独立した新ビルトインオブジェクト **`Highlight`** として保存し、出典 `Weblink` と `object_links (link_kind = 'source')` で結びつけます。
  - 既存ノート（Project / Concept / Daily Note 等）との接続も、相手ノートの本文を直接書き換えず **`Link to`（`link_kind = 'related'`）** で双方向リンクを張ることで、本体で編集中（IME 変換中を含む）の競合を構造的に排除します。

---

## 2. 本体アプリの設計変更と新オブジェクト

### 2.1 新ビルトインオブジェクト型 `Highlight`（ハイライト）

新規 Space 作成時（`seed.rs`）および既存 Vault のスキーママイグレーション（v3 → v4）で全 Space へ自動追加します。

| 項目 | 仕様 |
| --- | --- |
| `slug` / 名称 | `highlight` / EN: `Highlight` (`Highlights`), JA: `ハイライト` |
| アイコン / 色 / レイアウト | `quote` / `#EAB308`（Yellow） / `index_card` |
| 公開プロパティ | `sourceUrl` (`url`), `sourceTitle` (`text`), `highlightColor` (`select`: `Yellow`, `Green`, `Blue`, `Pink`, `Gray`) |
| 内部プロパティ | `sourceObjectId`（出典 `Weblink` 等のオブジェクト ID）, `relatedObjectIds`（関連ノート ID 配列）, `faviconDataUrl` |
| タイトル | 選択文の先頭（〜48 文字）を自動生成（編集可）。コマンドパレットや `@` 補完で内容が一目で判別可能 |
| 本文ブロック | ① 選択した原文を `quote` ブロックとして格納（`props.rich` にプレーンテキストノードとして格納し、Markdown 記号や `#語句` の誤変換を防止）<br>② 自分のメモを入力した場合は直後に `paragraph` ブロックを追加（通常の `@メンション`・`#タグ` 解釈が有効） |
| 検索・グラフ連携 | 通常の FTS5（Trigram / Unicode61 / Unigram）に自動登録。Graph View には `Highlight` の表示/非表示フィルタを追加し、全体グラフの視認性を維持 |

### 2.2 構造化リンク（`object_links`）の拡張

ブロック本文由来の `mention` / `embed` に加え、オブジェクトプロパティ由来の 2 種別を `sync_object_links_conn` で一貫同期します（作成・メタ更新・ブロック保存のいずれでも保持されます）。

- **`link_kind = "source"`**：`properties.sourceObjectId` が指す出典オブジェクト（`Highlight → Weblink`、`クリップ File → Weblink`、将来的に `Highlight → Book / File`）。
- **`link_kind = "related"`**：`properties.relatedObjectIds` が指す任意ノート（`Weblink / Highlight / File → Project / Concept / Daily Note` 等）。相手側のバックリンク欄へ自動集約されます。

### 2.3 `Weblink` の強化と URL 重複照合インデックス

- **スキーマ v4**：`objects` テーブルに `canonical_url TEXT` 列と部分インデックス `idx_objects_space_canonical_url ON objects(space_id, canonical_url) WHERE canonical_url IS NOT NULL AND deleted_at IS NULL` を追加し、既存 Weblink を自動バックフィルします。
- **URL 正規化規則**：HTTP(S) URL に対し、ホスト名小文字化・既定ポート除去・末尾スラッシュ正規化（ルート以外）・Text Fragment（`:~:text=`）除去を適用（パス大小文字・クエリ・通常フラグメントは保持）。機密オブジェクトおよびゴミ箱は照合対象外とします。
- **Weblink 詳細画面の強化**：`ObjectView` に **「このページのハイライト（N件）」** セクションを新設し、`link_kind = "source"` のハイライトをカラーアクセント・抜粋付きで集約表示します。
- **Highlight 詳細画面の強化**：`ObjectView` 上部に出典バー（Favicon + 記事タイトル → クリックで出典 Weblink へ移動 / 外部リンクボタンで元ページを開く）と左アクセントラインを表示します。

### 2.4 画像・スクリーンショットの保存設計

1. **Weblink カバー画像（Raindrop 風サムネイル切替）**
   - 拡張がページ DOM から OGP 画像・ページ内候補画像を抽出し、さらに「現在表示領域のスクリーンショット（`captureVisibleTab`）」または「カバーなし」を選択可能とします。
   - 選択された画像データ（または公開 URL を本体側 SSRF 防御付きクライアントで取得）は、既存の **CDR 画像無害化サンドボックスワーカー** を通して暗号化 Blob ストアへ保存し、`Weblink.coverMediaId` へ設定します。
2. **単独画像・スクリーンショットのクリップ**
   - 右クリック「画像を Gapacities に保存」またはポップアップのスクリーンショット保存は、既存の暗号化 Blob ストア＋CDR 無害化を通してビルトイン **`File` オブジェクト** として作成します。
   - `properties.sourceObjectId` / `sourceUrl` で出典 `Weblink` へ `link_kind = "source"` リンクを張り、必要に応じて `Link to` で関連ノートへも接続します。

---

## 3. ブラウザ拡張の操作フローと UI

| きっかけ | ポップアップの初期モード | 主な操作 |
| --- | --- | --- |
| ツールバーアイコンをクリック（テキスト未選択） | **Weblink モード**（未保存なら新規、保存済みなら編集） | カバー画像切替（OGP / 候補 / 画面スクショ / なし）、タイトル・概要、Collection、Tags（クリック候補＆新規作成）、`Link to`、読書状態、ピン留め、URL 編集。保存済み時は既存ハイライト一覧・本体で開く・削除が可能 |
| テキスト選択 → 右クリック「選択文を保存」またはアイコンクリック | **Highlight モード** | 出典 Weblink の状態表示（未保存なら同時作成）、原文プレビュー、自分のメモ、ハイライト色（5色）、Collection、Tags、`Link to`。上部から Weblink モードへ切替可 |
| 画像右クリック「画像を Gapacities に保存」またはポップアップで「スクショを保存」 | **Image モード** | 画像プレビュー、タイトル、メモ、Collection、Tags、`Link to` を設定し、`File` オブジェクトとして保存＋出典 Weblink へ自動リンク |

- ショートカット：`Ctrl + Enter` で保存。
- Space 初期値は本体で現在表示中の Space とし、切り替え時は入力中のメモ・選択文を維持したまま対象 Space の Collection / Tags / 保存済み状態を再照会します。

---

## 4. ローカル専用アーキテクチャとセキュリティ

```text
Chrome / Edge 拡張（MV3・オンデマンド）
  ⇄ Native Messaging（stdin/stdout 長さ付き JSON）
  ⇄ Native Host（gapacities.exe --native-host）
  ⇄ Windows Named Pipe（\\.\pipe\gapacities.clipper.v1.<user_hash>、現ユーザー SID 限定 DACL）
  ⇄ 起動中の Gapacities（Rust バックエンド）
  ⇄ 暗号化 Vault（SQLite3MC + CDR サンドボックス + 暗号化 Blob ストア）
```

- **単一バイナリのサブモード**：既存の `--image-worker` と同様に、`gapacities.exe --native-host` として起動します。別バイナリの配布・管理が不要です。
- **現ユーザー限定セキュリティ**：Named Pipe は作成時に Win32 Security Descriptor（現ユーザー SID のみ `GENERIC_READ | GENERIC_WRITE` 許可）を付与し、同一 Windows ユーザー以外のアクセスを OS レベルで遮断します。外部ポート（TCP/HTTP）は一切開きません。
- **未起動時・ロック時の挙動**：
  - 本体未起動時：ポップアップに「Gapacities を起動して保存」を提示し、クリックすると Native Host が `gapacities.exe` を起動 → パイプ接続確立まで待機 → そのまま保存を完了します。
  - パスフレーズロック中：本体ウィンドウを前面表示してロック解除を案内します。ポップアップを閉じても入力中フォームは `chrome.storage.session` へ一時保持（10分）され、ロック解除後に開き直してそのまま再試行できます。
- **本体設定画面からのワンクリック登録**：
  - Gapacities の設定画面に **「ブラウザ拡張（Browser Clipper）」** セクションを追加し、Chrome / Edge 向けの Native Messaging Host マニフェスト（JSON）生成と `HKCU\Software\...\NativeMessagingHosts\io.gapacities.clipper` の登録・解除をワンクリックで行えます（管理者権限不要、アンパック開発用の拡張 ID 入力にも対応）。
