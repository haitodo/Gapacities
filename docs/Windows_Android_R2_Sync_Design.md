# Windows・Android 間の暗号化同期および Android セキュリティ最終設計仕様（v3 凍結版）

2026年12月2日改訂 / 後方互換制約なし・新規ボールト専用 v3 最終仕様

## 設計判断の結論

既存ユーザーが 0 人である前提を最大限に活かし、現行 Windows 実装が持つ強み（SQLite3MC ページ暗号化、`PRAGMA secure_delete = ON` と `VACUUM` による物理ゼロ消去、`GCBLOB` チャンク AAD による空間・保護区分の完全隔離、隔離プロセスでの純 Safe Rust 画像 CDR、最小差分更新）を 1 つも損なわず、同期・耐量子暗号・Android OS セキュリティのすべてで妥協のない構成を採用する。

| 設計軸 | 比較候補と棄却理由 | v3 最終採用仕様 |
| --- | --- | --- |
| **共通コアと Android UI** | Tauri Android（システム WebView 共有）は 150 MB 超の Chromium/V8 JIT 攻撃面・二重ヒープ平文残存・日本語フリック IME の不安定さを抱える。一方、TS 側にシリアライザを残したまま UI だけ別実装すると往復編集で AST が破損する。 | **Canonical Block AST と Markdown/テーブル変換を純 Rust 共通クレート（`crates/gapacities-core`）へ単一正本化**し、Windows は React + ProseMirror、**Android は WebView ゼロの Kotlin + Jetpack Compose ネイティブ UI** とする。 |
| **ブロック順序と移動** | ① 現行 `db/objects.rs` はフロントエンドの LIS 結果を旧 `sort_key` で上書きする欠陥と、単一 `hlc` による移動・本文編集の干渉があった。<br/>② Loro `MovableList` は内部 `PeerID` 偽装検査の困難性、カラムナ展開攻撃面、ページ間移動の非対応、二重バックアップ負担（旧 §8.3）を伴う。 | **純 Safe Rust（`#![forbid(unsafe_code)]`）の「Rust 側 LIS ＋ 一意接尾辞 Fractional Indexing（`<mid>0<非ゼロBase61(writer_ord, seq)>`）＋ `placement_hlc` / `content_hlc` 分離」** を採用。同時挿入・間への再挿入・同時移動・別ページ移動・移動と本文修正の並行がすべて重複ゼロ・外部 CRDT 依存ゼロで一意収束する。 |
| **削除の物理消去と Edit-Wins** | 正本テーブルを論理削除化すると、完全削除後も DB とバックアップに機密平文が残り続け、GC トリガーも壊れる。逆に単純な物理削除のみでは圏外の並行編集時に未編集ブロックが失われる。 | **Causal-Frontier Purge ＋ Editing-Peer Rescue**。完全削除時は即座に SQL 物理 `DELETE`（`secure_delete = ON` ゼロ消去）＋ 平文を含まない `PurgeOp(id, observed_frontier)` を記録。並行編集していた端末は必ず削除前の全ブロックを保持しているため、未観測編集検知時に `RescueRestoreOp` で欠損なく自動救出する。 |
| **インラインタグと機密鍵分離** | 現行はインラインタグが生文字列 `#name` のため、タグ名変更で全ブロック＋機密ノートまで復号書き換えが必要となり、機密鍵の独立ロックを阻害していた。 | インラインタグを `@メンション` と同様の **安定 ID 参照（`#[[tag_id\|label]]` / AST `tagId`）** に刷新。タグ名変更を O(1) にし、**機密領域の独立セッション（`ConfidentialSession`）ロック** と通常同期の継続を完全両立させる。 |
| **ローカル＆同期暗号** | 手書き HMAC/HKDF と 96-bit 乱数ナンス `AES-256-GCM` の混在はナンス枯渇境界とモバイル速度で不利。また古典 `X25519` のみのクラウド鍵束は Harvest-Now, Decrypt-Later（将来の量子解読）に脆弱。さらに Android StrongBox は AOSP 仕様上 Curve25519 非対応。 | ローカル・同期の対称暗号・KDF・MAC を **`BLAKE3` ＋ `XChaCha20-Poly1305`（192-bit ナンス）** に統一。ハードウェア端末認証・管理署名は **Android StrongBox と Windows TPM 2.0 が共通対応する `ECDSA P-256`**（Merkle Root バッチ署名）、同期世代鍵配送と 2-of-3 復旧キット公開鍵は **耐量子ハイブリッド KEM `X-Wing`（`ML-KEM-768` + `X25519`）** を採用。 |
| **クラウド境界と移植性** | Worker に `stream_id` や保護区分を見せるとノート数・編集頻度・機密有無が漏洩する。Durable Objects 依存は他クラウド移行を阻害する。 | **ステートレス Worker ＋ 非公開 R2（S3 互換 3 操作のみ: `put_immutable` / `get_range` / `cas_head`）**。`stream_id` と通常/機密区分は **PADME パディング済み `Op-Pack` 暗号文の内側へ完全秘匿**し、添付は `GCBLOB03` 16 MiB Multipart で転送する。 |

---

## 1. 利用者への約束と画面表示状態

対象は、所有者が Windows と Android で同一ボールトをオフライン編集・E2EE 同期する構成。添付原本は R2 に全件暗号化保存し、Windows は既定で全件保持、Android はメタデータ即時同期＋原本オンデマンド検証取得（1 MiB チャンク単位）に対応する。

| 画面で示す状態 | その瞬間に成立する厳密条件 | 復旧できる範囲 |
| --- | --- | --- |
| **入力中** | 未確定 IME 入力またはデバウンス中のメモリ編集 | プロセス強制終了・電池切れで失われ得る |
| **この端末に保存済み** | 正本更新・不変 `sync_outbox`・連番（添付がある場合は `GCBLOB03` 原子的公開も）が同一暗号化 SQLite トランザクション（`WAL` + `synchronous=FULL`）で耐久コミット済み | アプリ強制終了・OS 再起動・長期圏外を越えて保持・自動再送可能 |
| **R2 に保存済み** | `Op-Pack` と参照 `GCBLOB03` が R2 に存在し、署名・ハッシュ連鎖検証済みの `head` コミットから到達可能 | 他の登録端末、または **2-of-3 復旧キット**と健全な R2 から完全復元可能 |
| **相手端末に反映済み** | 相手端末が検証・DB コミットを完了し、連続適用位置に対するハードウェア `ECDSA P-256` 署名付き `Receipt` を返却済み | 相手が圏外の場合は最終確認時刻を表示。Android の添付は「原本取得済み／オンデマンド取得可能」を明示 |

---

## 2. 全体アーキテクチャとモノレポ構成

```text
Gapacities/
 ├─ crates/
 │   ├─ gapacities-core/        # OS非依存 共通Rustコア（SQLite3MC, BLAKE3/XChaCha20/X-Wing/P-256,
 │   │                          #   Canonical Block AST, Rust LIS + Unique PosKey, GCBLOB03, CDRコア, E2EE同期）
 │   └─ gapacities-android/     # Android向け cdylib JNI ブリッジ（Tauri非依存・16KBページ・PAC/BTI適用）
 ├─ apps/
 │   ├─ windows/
 │   │   ├─ src-tauri/          # Windows Tauri殻（TPM 2.0 + DPAPI, Win32ハンドルFS, JobObject CDR, Clipper Pipe）
 │   │   └─ ui/                 # Windows UI（React + ProseMirror）
 │   ├─ browser-extension/      # Chrome・Edge 向け拡張機能
 │   └─ android/                # Android ネイティブアプリ（Kotlin + Jetpack Compose, StrongBox, isolatedProcess CDR）
 ├─ contracts/fixtures/        # Windows と Android の互換性テストデータ
 ├─ assets/logo/               # ロゴと共通アイコン
 └─ services/
     └─ r2-sync-gate/           # Cloudflare Worker（ステートレス P-256 PoP認可・Quota・R2 CAS/Multipart中継）
```

### 信頼境界の原則
1. **Cloudflare Worker / R2 は一切信頼しない（Untrusted Storage & Coordinator）**:
   - 復号鍵を一切持たず、平文のタイトル・本文・タグ・ファイル名・平文ハッシュ・ノート総数・どの操作が同一ノートか・機密ノートの有無すら知り得ない。
   - 悪意ある Worker による古い `head` の提示（Rollback 攻撃）や端末ごとの別履歴提示（Split-View / Equivocation 攻撃）は、端末内に耐久保存した `last_verified_head` とのハッシュ連鎖検証および `Receipt` 相互照合で即座に検知し、自動アップロードと破壊的操作を凍結（Quarantine）する。
2. **受信データは署名検証後も「信頼できない入力」として扱う**:
   - 外側の `ECDSA P-256` コミット署名、Merkle 包含証明、`XChaCha20-Poly1305` タグ、`op_commitment` 照合を通過した後も、Rust コアで AST スキーマ・深さ・文字数上限・参照整合性・保護区分を検証し、画像は必ず隔離サンドボックス（Windows JobObject / Android `isolatedProcess`）の純 Safe Rust CDR を通してから描画する。

---

## 3. データモデル・順序解決・競合解決規則（v3 スキーマ）

### 3.1 ブロック順序（Rust LIS ＋ 一意接尾辞 `PosKey` ＋ 二系統 HLC）
1. **一意順序キー `pos_key`**:
   - ASCII Base-62（`'0'..'9'`, `'A'..'Z'`, `'a'..'z'`、末尾 `'0'` 禁止）の中間値プレフィックスに対し、`'<mid>0' || encode_base61_nonzero(writer_ord, op_seq)` を付与する（上限 `512 B`）。
   - `(writer_ord, op_seq)` がボールト内で厳密一意であるため、圏外 2 端末の同一隙間への同時挿入でもキー衝突確率は **0%** であり、その間へのさらなる再挿入も常に辞書順で厳密成立する。複数ブロック貼り付け時は共通バッチ接頭辞の下に平衡生成し、同時ペーストの交互混入（インターリーブ）を防ぐ。
2. **Rust 側 LIS による最小移動差分**:
   - 保存要求を受けた Rust コアが既存 `sort_key` 列に対する最長増加部分列（LIS, $O(m \log m)$）を直接算出し、移動していないブロックの `sort_key` を 100% 維持する。1,000 ブロックの末尾を先頭へ移動しても更新は移動した **1 ブロックのみ** となる。
3. **`placement_hlc` と `content_hlc` の独立マージ**:
   - `blocks` テーブルは配置属性 `(object_id, sort_key, indent)` を統治する `placement_hlc` と、内容属性 `(block_type, content, props_json)` を統治する `content_hlc` を分離保持する。
   - これにより「片端末でブロック移動（別ページ移動を含む）」「他端末で同一ブロックの本文編集」が並行しても、競合退避なしで双方の変更がそのまま統合される。

### 3.2 エンティティ別の競合解決マトリクス

| 対象データ | 同期単位と決定論的マージ規則 |
| --- | --- |
| **オブジェクト属性・カスタムプロパティ** | 各基本カラム（`title_hlc`, `subtitle_hlc` 等）および `properties_json` の各キー単位（`prop_hlcs_json`）での HLC 後勝ち（同値時は `op_id` 辞書順）。並行して異なる値が書かれた場合は `object_revisions (is_conflict_backup = 1)` に保護退避する。 |
| **同一ブロックの並行本文書き換え** | 相手の版を未観測のまま同一 `block_id` の本文/型を変更した場合、`content_hlc` 最大の版を現行表示としつつ、負けた版（および参照添付 `revision_asset_refs`）を `is_conflict_backup = 1` ＋ `conflict_block_ids_json` 付きで保護保存し、非モーダルバナーから 1 タップで差分比較・復元可能にする。 |
| **ObjectType と `properties_schema`** | 型定義内の各プロパティ（安定 `prop_id`）とセレクト選択肢（安定 `option_id`）ごとに `schema_hlcs_json` を保持し、圏外での別プロパティ追加・選択肢追加を消失なく和集合マージする。カスタム型の `slug` 衝突は HLC 劣後側に決定的接尾辞を付与する。 |
| **Daily Note・Tag の圏外同時作成** | Daily Note は `BLAKE3("gapacities.daily.v3" \|\| space_id \|\| daily_date)` から決定的 UUID を導出し、両端末のオフライン作成を同一ノートへ自然合流させる。新規 Tag も `NFKC + Casefold` 正規化名から決定的 ID を導出し、インライン `#[[tag_id\|name]]` によりリネームを O(1) 化する。 |
| **タグ・コレクション所属** | ペア単位の因果 OR-Set（`add_hlc` 記録）。解除操作は作成時に観測していた `add_hlc` 以下の追加のみを打ち消し、並行追加を生かす。コレクション内順序は `sort_key` で独立統合する。 |
| **削除（ゴミ箱 / 完全削除）対 編集** | ゴミ箱（`deleted_at`）中の並行編集は Edit-Wins で復帰。完全削除（Purge）は物理 `DELETE`（`secure_delete = ON`）＋ `PurgeOp(observed_frontier)` とし、未観測の並行編集を持つ生存端末が `RescueRestoreOp` でオブジェクト全体を自動救出する。 |
| **機密化（`is_confidential`）と並行編集** | 保護区分は強い側（`Confidential = 1`）が優先。通常→機密への昇格時は添付を新 `blob_id`・新 `DEK`（`protection = 1` チャンク AAD）へ再暗号化クローンした上で、機密チャネルに全状態を、通常チャネルに `MaskAsConfidential(object_id, hlc)` を配信する。これにより機密未解錠の相手端末でも旧通常平文と FTS5 が即座に消去される。機密解除は本人確認を伴う明示操作（`declassify_epoch` 更新）のみ許可し、端末ロック設定の変更で自動解除しない。 |
| **添付原本（`GCBLOB03`）** | 不変・追記専用。`BLAKE3_keyed`（同一 `(space_id, protection)` 内のみ重複排除）と `XChaCha20-Poly1305` 1 MiB チャンク AEAD（`header \|\| attachment_vault_id \|\| space_id \|\| protection \|\| chunk_index \|\| is_final` AAD）を用いる。Android のローカルキャッシュ解放は `blobs.local_state` を `'ready' -> 'remote_only'` に変えるのみでクラウド原本には一切影響しない。 |

---

## 4. 鍵階層・耐量子配送・端末登録・2-of-3 復旧キット

### 4.1 鍵の役割分離

1. **ローカル保管鍵（端末外非送信）**:
   - `VMK`（256-bit `LockedKey`）を頂点とし、SQLite3MC 世代鍵・ローカルスナップショット鍵・端末内の同期秘密鍵ラップを保護する。
   - **Windows**: ① 自動保護（TPM 2.0 / DPAPI）、② パスフレーズ単体（Argon2id）、③ **最強ハードウェア 2 要素（`TPM 2.0 NCrypt 非抽出鍵 + DPAPI × Argon2id`）**。
   - **Android**: ① 生体認証／端末認証（StrongBox `BIOMETRIC_STRONG | DEVICE_CREDENTIAL` — 指紋追加で鍵が永久失効しない構成）、② **最強ハードウェア 2 要素（`StrongBox AES-256-GCM 非抽出鍵 × Argon2id`）**。StrongBox 非搭載機は TEE フォールバックを画面に明示する。
   - **機密セッション分離（`ConfidentialSession`）**: `conf_dek`・`conf_att_root`・機密同期受取鍵は独立ラップ可能とし、Android 等で「日常は生体認証で通常ノートのみ即時利用、機密ノート閲覧時のみステップアップ認証＋バックグラウンド移行/3分無操作で即時破棄」を選択できる。機密ロック中に届いた機密 `Op-Pack` は検証後 `sync_inbox` に暗号文のまま保全され、通常ノートの同期を一切妨げない。
2. **端末署名・管理認可鍵（ハードウェア非抽出 `ECDSA P-256`）**:
   - 各端末で通常同期署名用の `device_sign_key`（`ECDSA P-256`）と、端末追加・失効・鍵ローテーション時に本人確認を要求する `device_admin_key`（`ECDSA P-256`）を StrongBox / TPM 内に生成する。
3. **同期世代コンテンツ鍵（Epoch KEK）と耐量子 `X-Wing` カプセル化**:
   - ボールトの鍵世代 `key_epoch` ごとに独立した 256-bit 乱数の `normal_epoch_kek` と `conf_epoch_kek` を生成する。
   - 各 `Op-Pack` は使い捨てランダム `pack_dek` で `XChaCha20-Poly1305` 暗号化し、`pack_dek` を該当区分の `epoch_kek` でラップする。
   - `epoch_kek` は登録済み有効端末の受取公開鍵および復旧キット公開鍵に対し、**耐量子ハイブリッド KEM `X-Wing`（`ML-KEM-768` + `X25519`, SHA3-256 結合）** で封入して `registry/<epoch>` に格納する。
4. **決定論的 2-of-3 所有者復旧キット**:
   - 初回ボールト作成時、256-bit `recovery_master_seed` を生成し、**GF($2^8$) 上の検証付き 2-of-3 シャミア秘密分散**（各シェアに `sync_vault_id`・復旧世代・チェックサムを束縛）で 3 つの独立した復旧片に出力する。どの 1 片からも情報量は 0 bit であり、任意の 2 片で復元できる。
   - `recovery_master_seed` から `BLAKE3` / `SHAKE256` により、復旧管理署名鍵（`ECDSA P-256`）と復旧受取鍵ペア（`X-Wing`: FIPS 203 `ML-KEM-768.KeyGen_internal` 決定論的生成）を導出する。
   - 端末紛失による鍵世代更新時は、管理端末が既存の復旧 `X-Wing` 公開鍵へ新 `epoch_kek` を封入するだけで済むため、**保管済みの物理復旧片を作り直す必要がない**。復旧片自体が漏洩した疑いがある場合は、健全な管理端末から復旧世代を更新して旧復旧公開鍵・管理鍵を失効できる。

### 4.2 初回ペアリング・失効・全端末紛失時のフロー
- **QR ＋ 256-bit PSK 初回登録**: 既存管理端末が有効期限付き 1 回限り招待と **クラウド非送信の 256-bit `pairing_psk`** を QR 表示し、新端末が読み取って両画面の 6 桁 SAS 照合コードを確認する。新端末の `P-256` 公開鍵・`X-Wing` 受取公開鍵・`head` 基準点を `pairing_psk` 混合 AEAD と管理署名で結び付け、`head` CAS で確定する。
- **端末紛失と即時失効**: 残存管理端末（または復旧キット）が対象端末を失効リストへ入れ、新しい `key_epoch` の `normal_epoch_kek` / `conf_epoch_kek` を有効端末＋復旧公開鍵のみに封入して単一 `head` CAS で確定する。Worker は確定瞬間から失効端末の書込み・読取りトークンを拒否する。未送信だった有効端末のローカル操作は元の `op_commitment` と HLC を保ったまま新 `key_epoch` で再封印する。
- **全端末同時喪失からの復旧**: 新端末上で 3 片のうち 2 片を入力して復旧管理鍵と復旧 `X-Wing` 秘密鍵をメモリ上に再構成し、Worker の復旧チャレンジに署名して全旧端末失効＋新端末登録＋全過去世代 KEK の引き継ぎを単一 CAS で完了する（復元完了後、メモリ上の復旧秘密は即座に `Zeroize` 破棄）。

---

## 5. ローカル確定から R2 CAS 公開・受信適用までの不変契約

### 5.1 送信側パイプライン
1. **ローカル原子的確定**: SQLite の単一 `BEGIN IMMEDIATE` トランザクション内で、正本更新・`sync_outbox`（`(writer_id, op_seq)`、256-bit `op_secret_nonce`、`op_commitment = BLAKE3_keyed(op_secret_nonce, canonical_op_bytes)`、観測基準 HLC、依存 `blob_id`）・`next_op_seq` を確定する。添付がある場合は事前に `GCBLOB03` ステージング暗号化と原子的ファイル公開（Android では `fsync(file_fd)` → `renameat` → `fsync(dir_fd)`）を完了させる。
2. **バッチ封印と PADME パディング**: 数秒間の未送信操作を束ね、通常操作封筒と機密操作封筒をそれぞれ暗号化した上で **PADME 長さパディング（最小 4 KiB）** を施し `Op-Pack` を生成する。各操作の `op_commitment` から Merkle Tree を組み、コミットヘッダ `(protocol_ver, suite_id, sync_vault_id, commit_seq, parent_hash, key_epoch, writer_id, op_seq_range, merkle_root, pack_hashes, blob_manifests, min_checkpoint_seq, peer_receipts)` にハードウェア `ECDSA P-256` で **1 回だけ署名**し、封印済みバイト列をローカル送信テーブルへ耐久保存してから通信を開始する。
3. **不変オブジェクト先行配置 → 単一 `head` CAS**:
   - `blobs/<blob_id>`（大容量時は 16 MiB パート単位 Multipart Upload、各パート SHA-256 検証）→ `packs/<pack_id>` → `commits/<commit_seq>` をすべて `If-None-Match: *` で先行配置する。大容量添付の転送中も、添付に依存しない別ノートの小容量 `Op-Pack` は先行して別コミットで公開できる。
   - 最後に `head` を `If-Match: <parent_etag>` で CAS 更新する。
4. **CAS 競合・応答消失時の冪等再開**:
   - タイムアウトや `412 Precondition Failed` 時は最新 `head` と祖先コミットを取得し、自端末の `(writer_id, op_seq, op_commitment)` が既に含まれていれば成功確定。未包摂なら新しい親ハッシュ（および鍵世代が変わっていれば新 `epoch_kek` 再封印）でコミットを再署名して CAS 再試行する。

### 5.2 受信側パイプライン
1. `head` から既知の `last_verified_head_hash` まで親ハッシュとコミット当時の有効メンバー `P-256` 署名を検証する（履歴分岐や巻き戻しを検知したら即座に Quarantine 停止）。
2. `Op-Pack` を取得して `sync_inbox` に保存。`Normal` 封筒は即時復号・Merkle 証明検証・AST 検証を経て単一トランザクションで正本へ適用し、競合があれば保護リビジョン（`is_conflict_backup = 1`）を自動生成する。`Confidential` 封筒は `ConfidentialSession` 解錠中なら同時適用し、ロック中なら `sync_inbox` に保持したまま `Normal` 側の適用位置のみを進める（`MaskAsConfidential` マーカーはロック中でも即時適用して旧平文を隠す）。
3. DB コミット完了後、連続適用位置に署名した `Receipt` を `receipts/<device_id>` へ送信する。

---

## 6. Android アプリの UI と OS レベルの保護

### 6.1 セキュリティ・OS 境界の必須要件
1. **メモリ保護**: `LockedKey` は `sysconf(_SC_PAGESIZE)`（**Android 15+ 16 KB ページサイズ必須対応**）でページ境界確保し、`mmap(MAP_PRIVATE | MAP_ANONYMOUS)` + `mlock()`（zram 圧縮スワップへの鍵流出阻止）+ `madvise(MADV_DONTDUMP)` + リリース時 `prctl(PR_SET_DUMPABLE, 0)` を適用する。
2. **隔離画像 CDR サービス（`android:isolatedProcess="true"`）**:
   - `<service android:name=".security.ImageCdrIsolatedService" android:isolatedProcess="true" android:useAppZygote="false" />` として宣言する。
   - Linux カーネルの一時 UID および `isolated_app` SELinux ドメインで動作するため、**自アプリの `vault.db`・Keystore・ネットワークソケットへのアクセス権が OS レベルで完全にゼロ**となる。
   - 本体プロセスは `SharedMemory`（`memfd` + `F_SEAL_WRITE`）で暗号復号後の未信頼画像バイト列のみを渡し、純 Safe Rust CDR で EXIF/GPS/未知チャンクを全除去・再エンコードした静止 PNG/WebP のみを受け取る（3 秒タイムアウト超過またはロック時は `unbindService` でカーネル即時 kill）。
3. **画面・AI 収集・キーボード・クリップボード防御**:
   - `WindowManager.LayoutParams.FLAG_SECURE` によるスクリーンショット・タスクスイッチャー縮小画像・画面録画の遮断（既定 ON、機密ノート・鍵画面は強制 ON）。
   - ルート View への `IMPORTANT_FOR_CONTENT_CAPTURE_NO_EXCLUDE_DESCENDANTS` および `IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS` 適用による **Android System Intelligence 画面テキスト収集の完全遮断**。
   - 入力欄は既定で `IME_FLAG_NO_PERSONALIZED_LEARNING` を付与し、キーボードに学習の抑止を求める。端末ごとの「キーボードの音声入力」を有効にすると、通常のオブジェクト編集と共有キャプチャではキーボードの学習・音声処理の設定に従う。機密オブジェクトや認証・同期入力では引き続き学習の抑止を求める。
   - 機密コピー時の `ClipDescription.EXTRA_IS_SENSITIVE` 付与と自動クリア。
4. **ファイル TOCTOU 防御とバックアップ完全除外**:
   - 外部ファイル取り込み・書き出しは SAF `ParcelFileDescriptor` → `OwnedFd` のみとし、`fstat` で通常ファイル確認および **`st_uid != getuid()` 検査**（シンボリックリンクによるアプリ内部ファイルの自己取り込み攻撃阻止）を実施する。
   - ボールトは `noBackupFilesDir` に配置し、`allowBackup="false"` および `<data-extraction-rules>` で `<cloud-backup>` と **`<device-transfer>`（端末間ケーブル移行）の双方から全データを除外**する。
5. **NDK バイナリ防御**: `aarch64-linux-android` ビルドに `-Wl,-z,max-page-size=16384`、`-mbranch-protection=standard`（ARMv8.3 PAC/BTI）、`_FORTIFY_SOURCE=2`、TLS 1.3（`rustls`）を適用する。

### 6.2 片手で操作しやすい画面構成（Jetpack Compose）
下部に主要操作をまとめ、OKLCH の4テーマ（Light / Light Dimmed / Dark Dimmed / Pure Dark）と18色のパレットを用意する。
- **下部フローティング・グラスナビゲーションバー（タップ ＋ 300ms 長押しアクション）**:
  1. **オブジェクト一覧**: 全件、ピン留め、タイプ別、コレクション別の一覧（**長押し**: スペース切替）。
  2. **ホーム**: 今日の日誌、アクティビティのヒートマップ、活動統計、最近の作成・更新、未完了タスク、過去の同日、再発見。
  3. **Calendar / Daily**: 日付ストリップ＋当日の Daily Note 即時編集＋月間カレンダー（**長押し**: 今日のクイックメモ）。
  4. **Tasks**: Daily Note と全オブジェクト横断の ToDo ハブ・優先度/期限チップ。
  5. **Create (`+`)**: 作成メニュー（**長押し**: ページを作成）。
  6. **Search**: 3 系統 FTS5（Trigram / Unicode61 / Unigram）による日本語 1 文字〜長文のミリ秒検索＋型/タグ絞り込み。
- **モバイルブロックエディタ ＆ キーボード上部フローティングツールバー**:
  - 見出し（H1〜H4）・ToDo・箇条書き・番号リスト・引用・コールアウト・コード・区切り線・テーブル・画像（隔離 CDR プレビュー）・添付カード（オンデマンド取得進捗表示）・オブジェクト埋め込みに対応。
  - IME 直上にブロック種別変換・インデント増減・太字/斜体/取消線/ハイライト/インラインコード・`@メンション` 補完・`#タグ` 補完・ブロック上下移動・ファイル添付を備える。
- **OS Share Sheet クリッパー（`ACTION_SEND`）**: ブラウザ等から URL・選択文章（`Highlight` オブジェクト生成＋出典リンク）・画像をワンタップで暗号化ボールトへ保存する。

---

## 7. 出荷・凍結受け入れ基準（自動検証スイート）

1. **順序・競合収束検証**: 同一隙間への同時挿入、間への再挿入、同一ブロックの同時移動、別ページ移動、「移動 対 本文編集」、1,000 ブロック末尾→先頭移動時の 1 行差分保証、同日 Daily Note / 同名 Tag の圏外同時作成、カスタム型 `properties_schema` 並行列追加が、全配送順・重複配送で 100% 同一状態へ収束すること。
2. **削除消去と Edit-Wins 両立検証**: 通常完全削除で `freelist_count == 0` かつディスク上に削除文字列が残らないこと、および「片端末 Purge 対 他端末オフライン編集」で `RescueRestoreOp` により全ブロック欠損ゼロで救出されること。
3. **耐量子暗号・失効・復旧検証**: `X-Wing`（`ML-KEM-768 + X25519`）鍵束のラウンドトリップ、CAS 競合・応答消失からの冪等再開、端末失効直後の旧端末書込み拒否、機密ロック中の通常同期継続と `MaskAsConfidential` 即時平文消去、2-of-3 シャミア復旧片の任意 2 片復元と 1 片復元不能性を自動テストで実証すること。
4. **Windows / Android ビルド・実機境界検証**: Windows 全統合テスト通過、Cloudflare Worker 型・単体検証通過、Android `aarch64-linux-android` 16 KB アライメント `.so` および Jetpack Compose APK ビルド成功を確認すること。
