package io.gapacities.mobile.ui.screens

import android.os.Build
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.gapacities.mobile.data.CloudflareQuotaMetricUi
import io.gapacities.mobile.data.MemberPublicUi
import io.gapacities.mobile.security.SensitiveClipboardHelper
import io.gapacities.mobile.ui.StudioUiState
import io.gapacities.mobile.ui.components.HardenedIncognitoEditText
import io.gapacities.mobile.ui.components.PairingQrScannerDialog
import io.gapacities.mobile.ui.components.formatCloudflareBytesJa
import io.gapacities.mobile.ui.theme.StudioThemeMode
import io.gapacities.mobile.ui.theme.LocalStudioColors
import java.util.Locale

@Composable
fun VaultLockScreen(
    state: StudioUiState,
    onUnlockHardware: () -> Unit,
    onUnlockTwoFactor: (String) -> Unit,
) {
    val cap = LocalStudioColors.current
    val sec = state.security
    val isTwoFactor = sec?.protectionMode == "two_factor" || sec?.passphraseEnabled == true
    var passphrase by remember { mutableStateOf("") }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(cap.bgCanvas)
            .statusBarsPadding()
            .navigationBarsPadding()
            .imePadding()
            .padding(24.dp),
        contentAlignment = Alignment.Center,
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(24.dp))
                .background(cap.bgSurface)
                .border(1.dp, cap.borderSubtle, RoundedCornerShape(24.dp))
                .padding(24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Icon(
                imageVector = Icons.Outlined.Security,
                contentDescription = null,
                tint = cap.accentPrimary,
                modifier = Modifier.size(44.dp),
            )
            Text(
                text = "Gapacities Vault ロック中",
                fontSize = 20.sp,
                fontWeight = FontWeight.Bold,
                color = cap.textPrimary,
            )
            Text(
                text = if (isTwoFactor) {
                    "ハードウェア2要素保護（StrongBox × Argon2id）が有効です。パスフレーズを入力して解錠してください。"
                } else {
                    "SQLite3MC (ChaCha20-Poly1305) 鍵および機密セッションはメモリからゼロ消去されています。"
                },
                fontSize = 13.sp,
                color = cap.textSecondary,
            )

            if (isTwoFactor) {
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(12.dp))
                        .background(cap.bgElevated)
                        .border(1.dp, cap.borderSubtle, RoundedCornerShape(12.dp))
                        .padding(horizontal = 12.dp, vertical = 8.dp),
                ) {
                    HardenedIncognitoEditText(
                        value = passphrase,
                        onValueChange = { passphrase = it },
                        hint = "Argon2id マスターパスフレーズ...",
                        textColor = cap.textPrimary,
                        hintColor = cap.textMuted,
                        singleLine = true,
                        isPassword = true,
                    )
                }
                Button(
                    onClick = {
                        val p = passphrase
                        passphrase = ""
                        onUnlockTwoFactor(p)
                    },
                    enabled = passphrase.length >= 8 && !state.isBusy,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(if (state.isBusy) "鍵導出中..." else "StrongBox × Argon2id で解錠")
                }
            } else {
                Button(
                    onClick = onUnlockHardware,
                    enabled = !state.isBusy,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text("StrongBox ハードウェア鍵で解錠")
                }
            }
        }
    }
}

@Composable
fun SecurityAndSyncScreen(
    state: StudioUiState,
    keyboardVoiceTypingEnabled: Boolean,
    onSetKeyboardVoiceTyping: (Boolean) -> Unit,
    onSelectTheme: (StudioThemeMode) -> Unit,
    onRequestBiometricStepUp: () -> Unit,
    onLockConfidential: () -> Unit,
    onLockFullVault: () -> Unit,
    onEnableHardwareTwoFactor: (String, Int) -> Unit,
    onInitSyncGenesis: (String, String, String) -> Unit,
    onRunSyncNow: () -> Unit,
    onCreatePairingInvite: () -> Unit,
    onApprovePairingJoin: (String, String) -> Unit,
    onPrepareJoinFromInvite: (String, String) -> Unit,
    onCompleteJoin: () -> Unit,
    onCancelPendingJoin: () -> Unit,
    onRevokeMember: (String) -> Unit,
    onRecoverFromShamir: (String, String, String, String, String) -> Unit,
    onRefreshCloudflareUsage: (Boolean) -> Unit,
    onSaveCloudflareMonitorConfig: (String, String?, Boolean, Int, Boolean) -> Unit,
    onConsumedScrollToCloudflare: () -> Unit,
) {
    val cap = LocalStudioColors.current
    val context = LocalContext.current
    val sec = state.security
    val sync = state.syncStatus

    val defaultDeviceName = remember {
        Build.MODEL?.trim()?.takeIf { it.isNotBlank() } ?: "Android"
    }
    var twoFaPass by remember { mutableStateOf("") }
    var genesisDeviceName by remember { mutableStateOf(defaultDeviceName) }
    var bootstrapToken by remember { mutableStateOf("") }
    var workerUrl by remember(sync?.workerEndpoint) {
        mutableStateOf(sync?.workerEndpoint?.ifBlank { "https://gapacities-sync.example.workers.dev" } ?: "https://gapacities-sync.example.workers.dev")
    }

    var syncSubTab by remember(sync?.initialized) {
        mutableIntStateOf(if (sync?.initialized == true) 0 else 1) // 0: 招待(Admin), 1: 参加(Join), 2: Shamir災害復旧
    }
    var showQrScanner by remember { mutableStateOf(false) }
    var showManualInviteInput by remember { mutableStateOf(false) }
    var showGenesisForm by remember { mutableStateOf(false) }
    var showManualJoinFallback by remember { mutableStateOf(false) }
    var showRevokedMembers by remember(sync?.syncVaultIdHex) { mutableStateOf(false) }
    var incomingJoinJson by remember { mutableStateOf("") }
    var inviteCodeInput by remember { mutableStateOf("") }
    var shamirA by remember { mutableStateOf("") }
    var shamirB by remember { mutableStateOf("") }
    var shamirVaultId by remember { mutableStateOf("") }

    val cfCfg = state.cfMonitorConfig
    val cfRep = state.cfUsageReport
    var cfAccountId by remember(cfCfg?.accountId) { mutableStateOf(cfCfg?.accountId.orEmpty()) }
    var cfApiToken by remember { mutableStateOf("") }
    var cfHardBrakeEnabled by remember(cfCfg?.hardBrakeEnabled) {
        mutableStateOf(cfCfg?.hardBrakeEnabled ?: true)
    }
    val cfHardBrakePct = cfCfg?.hardBrakePct ?: 90
    val cfBillableEnabled = cfCfg?.billableEnabled ?: false
    var showCfConfigForm by remember(cfCfg?.hasApiToken) {
        mutableStateOf(cfCfg?.hasApiToken != true)
    }

    LaunchedEffect(cfCfg?.accountId, cfCfg?.hasApiToken) {
        if (cfCfg?.hasApiToken == true && cfCfg.accountId.isNotBlank()) {
            onRefreshCloudflareUsage(false)
        }
    }

    val listState = rememberLazyListState()
    LaunchedEffect(state.scrollToCloudflareNonce) {
        if (state.scrollToCloudflareNonce > 0) {
            listState.animateScrollToItem(CLOUDFLARE_MONITOR_ITEM_INDEX)
            onConsumedScrollToCloudflare()
        }
    }

    val sasToShow = state.pendingJoinSasCode ?: sync?.pendingJoinSas

    LazyColumn(
        state = listState,
        modifier = Modifier
            .fillMaxSize()
            .background(cap.bgCanvas),
        contentPadding = PaddingValues(start = 18.dp, end = 18.dp, top = 12.dp, bottom = 18.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        item {
            Column(modifier = Modifier.statusBarsPadding()) {
                Text(
                    text = "セキュリティ & R2 耐量子E2EE同期",
                    fontSize = 19.sp,
                    fontWeight = FontWeight.Bold,
                    color = cap.textPrimary,
                )
                Text(
                    text = "X-Wing (ML-KEM-768 + X25519) • ECDSA P-256 • SQLite3MC • Isolated CDR",
                    fontSize = 11.sp,
                    color = cap.textSecondary,
                )
            }
        }

        // 1. Hardware Attestation & OS Defense Card
        item {
            SectionCard(title = "🛡️ ハードウェア鍵 & OS防御ステータス") {
                KeyValueRow(
                    label = "ハードウェア鍵保護",
                    value = if (state.isStrongBoxBacked) "StrongBox KeyMint (耐タンパーSE)" else "Hardware TEE Keystore",
                    accent = cap.successGreen,
                )
                KeyValueRow(
                    label = "DB暗号化 / WAL",
                    value = "${sec?.dbEncryptionCipher ?: "chacha20"} / secure_delete=${sec?.secureDelete == true}",
                )
                KeyValueRow(
                    label = "画像無害化 (CDR)",
                    value = "isolatedProcess=true / SharedMemory(memfd) / 3s Watchdog",
                )
                KeyValueRow(
                    label = "画面・クリップボード",
                    value = "FLAG_SECURE / 45秒自動消去",
                )
                Row(
                    modifier = Modifier.fillMaxWidth().toggleable(
                        value = keyboardVoiceTypingEnabled,
                        role = Role.Switch,
                        onValueChange = onSetKeyboardVoiceTyping,
                    ),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(Modifier.weight(1f)) {
                        Text("キーボードの音声入力", color = cap.textPrimary, fontSize = 13.sp)
                        Text(
                            text = "通常のオブジェクト編集と共有キャプチャに適用します。音声の処理や入力内容の学習は、キーボードとその設定に従います。",
                            color = cap.textSecondary,
                            fontSize = 11.sp,
                        )
                    }
                    Switch(checked = keyboardVoiceTypingEnabled, onCheckedChange = null)
                }
                state.vaultHealth?.let { h ->
                    KeyValueRow(
                        label = "Vault整合性検証",
                        value = if (h.integrityOk && h.foreignKeysOk) "正常 (Objects:${h.totalObjects} / Blocks:${h.totalBlocks})" else "要確認: ${h.integrityDetails}",
                        accent = if (h.integrityOk) cap.successGreen else cap.dangerRed,
                    )
                }

                Row(
                    modifier = Modifier.fillMaxWidth().padding(top = 6.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    val confLocked = sec?.confidentialLocked != false
                    Button(
                        onClick = { if (confLocked) onRequestBiometricStepUp() else onLockConfidential() },
                        modifier = Modifier.weight(1f),
                    ) {
                        Text(if (confLocked) "機密を生体認証解錠" else "機密を即時ロック", fontSize = 12.sp)
                    }
                    OutlinedButton(
                        onClick = onLockFullVault,
                        modifier = Modifier.weight(1f),
                    ) {
                        Text("Vault全体ロック", fontSize = 12.sp)
                    }
                }
            }
        }

        // 2. Appearance
        item {
            SectionCard(title = "🎨 テーマと配色") {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    StudioThemeMode.entries.forEach { mode ->
                        val selected = state.themeMode == mode
                        Box(
                            modifier = Modifier
                                .weight(1f)
                                .clip(RoundedCornerShape(10.dp))
                                .background(if (selected) cap.accentPrimarySoft else cap.bgElevated)
                                .border(
                                    1.dp,
                                    if (selected) cap.accentPrimary else cap.borderSubtle,
                                    RoundedCornerShape(10.dp),
                                )
                                .clickable { onSelectTheme(mode) }
                                .padding(vertical = 8.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = mode.label.substringBefore(" "),
                                fontSize = 11.sp,
                                fontWeight = if (selected) FontWeight.Bold else FontWeight.Normal,
                                color = if (selected) cap.accentPrimary else cap.textSecondary,
                            )
                        }
                    }
                }
            }
        }

        // 3. Cloudflare R2 Post-Quantum E2EE Sync Section
        item {
            SectionCard(title = "☁️ Cloudflare R2 耐量子E2EE同期 (X-Wing)") {
                if (sync?.quarantinedReason != null) {
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(10.dp))
                            .background(cap.dangerRed.copy(alpha = 0.16f))
                            .border(1.dp, cap.dangerRed, RoundedCornerShape(10.dp))
                            .padding(10.dp),
                    ) {
                        Text(
                            text = "🚨 ロールバック/分岐攻撃を検知し自動隔離しました: ${sync.quarantinedReason}",
                            fontSize = 12.sp,
                            color = cap.dangerRed,
                            fontWeight = FontWeight.Bold,
                        )
                    }
                }

                if (sync?.quotaPausedReason != null) {
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(10.dp))
                            .background(cap.confidentialAmberSoft)
                            .border(1.dp, cap.confidentialAmber, RoundedCornerShape(10.dp))
                            .padding(10.dp),
                    ) {
                        Text(
                            text = "⏸️ ${sync.quotaPausedReason}",
                            fontSize = 12.sp,
                            color = cap.confidentialAmber,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                }

                if (sync?.initialized == true) {
                    KeyValueRow("Vault ID (自己証明)", sync.syncVaultIdHex?.take(20)?.plus("…").orEmpty())
                    KeyValueRow("HEAD Seq / 鍵世代", "#${sync.lastVerifiedHeadSeq} / Epoch #${sync.currentKeyEpoch}")
                    KeyValueRow("未送信Op / 機密保留Pack", "${sync.pendingOutboxOps} / ${sync.pendingConfidentialInboxPacks}")
                    KeyValueRow("R2オンデマンド待機添付", "${sync.remoteOnlyBlobCount} 件")

                    Button(
                        onClick = onRunSyncNow,
                        enabled = !state.isBusy,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Icon(Icons.Outlined.CloudSync, contentDescription = null, modifier = Modifier.size(18.dp))
                        Spacer(Modifier.width(6.dp))
                        Text(if (state.isBusy) "R2同期実行中..." else "今すぐR2と双方向E2EE同期")
                    }

                    if (sync.members.isNotEmpty()) {
                        val (activeMembers, revokedMembers) = sync.members.partition { it.status == "active" }
                        Text(
                            text = "有効な同期メンバー端末 (${activeMembers.size})",
                            fontSize = 12.sp,
                            fontWeight = FontWeight.SemiBold,
                            color = cap.textSecondary,
                            modifier = Modifier.padding(top = 6.dp),
                        )
                        activeMembers.forEach { member ->
                            SyncMemberRow(member, member.deviceId == sync.localDeviceId, onRevokeMember)
                        }
                        if (revokedMembers.isNotEmpty()) {
                            TextButton(
                                onClick = { showRevokedMembers = !showRevokedMembers },
                                modifier = Modifier.semantics {
                                    stateDescription = if (showRevokedMembers) "展開中" else "折りたたみ中"
                                },
                            ) {
                                Icon(
                                    imageVector = if (showRevokedMembers) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore,
                                    contentDescription = null,
                                    modifier = Modifier.size(16.dp),
                                )
                                Spacer(Modifier.width(4.dp))
                                Text("失効済みの端末 (${revokedMembers.size})", fontSize = 12.sp)
                            }
                            if (showRevokedMembers) {
                                revokedMembers.forEach { member ->
                                    SyncMemberRow(member, member.deviceId == sync.localDeviceId, onRevokeMember)
                                }
                            }
                        }
                    }
                } else {
                    if (!sasToShow.isNullOrBlank()) {
                        PendingJoinSasCard(
                            sasCode = sasToShow,
                            relaySubmitted = state.pendingJoinRelaySubmitted,
                            relayError = state.pendingJoinRelayError,
                            isBusy = state.isBusy,
                            onCompleteJoin = onCompleteJoin,
                            onRescanQr = {
                                syncSubTab = 1
                                showQrScanner = true
                            },
                            onCancelPendingJoin = onCancelPendingJoin,
                        )
                    } else {
                        Text(
                            text = "Windows パソコンと同期する場合は、Windows 側の「設定 → クラウド同期」で発行した QR コードをスキャンしてください。",
                            fontSize = 12.sp,
                            color = cap.textSecondary,
                        )
                        Button(
                            onClick = {
                                syncSubTab = 1
                                showQrScanner = true
                            },
                            enabled = !state.isBusy,
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Icon(Icons.Outlined.QrCodeScanner, contentDescription = null, modifier = Modifier.size(18.dp))
                            Spacer(Modifier.width(8.dp))
                            Text("Windows の QR コードをスキャンして同期")
                        }
                    }

                    TextButton(
                        onClick = { showGenesisForm = !showGenesisForm },
                        contentPadding = PaddingValues(horizontal = 4.dp, vertical = 2.dp),
                    ) {
                        Text(
                            text = if (showGenesisForm) "▲ 新規 Genesis Vault 初期化フォームを閉じる" else "▼ このスマホを最初の端末として新規 R2 同期を開始",
                            fontSize = 11.5.sp,
                            color = cap.textMuted,
                        )
                    }

                    if (showGenesisForm) {
                        HardenedFieldBox(
                            value = genesisDeviceName,
                            onValueChange = { genesisDeviceName = it },
                            hint = "この端末の表示名 (例: Pixel 9 Pro)",
                        )
                        HardenedFieldBox(
                            value = workerUrl,
                            onValueChange = { workerUrl = it },
                            hint = "Cloudflare Worker URL (https://...)",
                        )
                        HardenedFieldBox(
                            value = bootstrapToken,
                            onValueChange = { bootstrapToken = it },
                            hint = "Bootstrap トークン (Worker側で設定した場合のみ)",
                            isPassword = true,
                        )
                        OutlinedButton(
                            onClick = {
                                val tok = bootstrapToken
                                bootstrapToken = ""
                                onInitSyncGenesis(genesisDeviceName, workerUrl, tok)
                            },
                            enabled = !state.isBusy && workerUrl.startsWith("https://"),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Text("新規 Genesis Vault を初期化 (Shamir 2-of-3 発行)")
                        }
                    }
                }

                // Generated Shamir 2-of-3 Recovery Shares Display
                if (state.generatedShamirShares.isNotEmpty()) {
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(12.dp))
                            .background(cap.confidentialAmberSoft)
                            .border(1.dp, cap.confidentialAmber, RoundedCornerShape(12.dp))
                            .padding(12.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Text(
                            text = "🔑 2-of-3 Shamir 全端末喪失リカバリシェア（任意の2つで完全復旧）",
                            fontSize = 12.sp,
                            fontWeight = FontWeight.Bold,
                            color = cap.confidentialAmber,
                        )
                        state.generatedShamirShares.forEachIndexed { i, share ->
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Text(
                                    text = "Share #${i + 1}: ${share.take(26)}…",
                                    fontSize = 11.sp,
                                    fontFamily = FontFamily.Monospace,
                                    color = cap.textPrimary,
                                    modifier = Modifier.weight(1f),
                                )
                                TextButton(
                                    onClick = {
                                        SensitiveClipboardHelper.copySensitiveText(
                                            context = context,
                                            userVisibleLabel = "shamir_share_${i + 1}",
                                            text = share,
                                        )
                                    },
                                ) {
                                    Text("機密コピー", fontSize = 11.sp)
                                }
                            }
                        }
                    }
                }
            }
        }

        // 4. Pairing Invite / Join / Shamir Recovery Card
        item {
            SectionCard(title = "🔗 ペアリング (QR/トークン) & Shamir全端末復旧") {
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    listOf("端末を招待", "既存Vault参加", "Shamir復旧").forEachIndexed { idx, label ->
                        val sel = syncSubTab == idx
                        Box(
                            modifier = Modifier
                                .weight(1f)
                                .clip(RoundedCornerShape(9.dp))
                                .background(if (sel) cap.accentPrimarySoft else cap.bgElevated)
                                .clickable { syncSubTab = idx }
                                .padding(vertical = 7.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = label,
                                fontSize = 11.sp,
                                fontWeight = if (sel) FontWeight.Bold else FontWeight.Normal,
                                color = if (sel) cap.accentPrimary else cap.textSecondary,
                            )
                        }
                    }
                }

                when (syncSubTab) {
                    0 -> {
                        OutlinedButton(
                            onClick = onCreatePairingInvite,
                            enabled = sync?.initialized == true && !state.isBusy,
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Text("10分間有効なペアリング招待コードを発行")
                        }
                        val inviteCode = state.latestInviteCompactCode ?: state.latestPairingInviteJson
                        inviteCode?.let { code ->
                            Text(
                                text = code,
                                fontSize = 11.sp,
                                fontFamily = FontFamily.Monospace,
                                color = cap.textPrimary,
                                maxLines = 3,
                            )
                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                TextButton(
                                    onClick = {
                                        SensitiveClipboardHelper.copySensitiveText(context, "pairing_invite_code", code)
                                    },
                                ) { Text("招待コード (GAPB3) を機密コピー") }
                            }
                            if (state.polledJoinCandidate == null) {
                                Text(
                                    text = "⏳ 相手端末からの参加リクエストを自動待機中（2.5秒ごとに検知）...",
                                    fontSize = 11.sp,
                                    color = cap.textMuted,
                                )
                            }
                        }

                        // Auto-detected Join Candidate with 6-digit SAS verification!
                        state.polledJoinCandidate?.let { cand ->
                            Column(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(12.dp))
                                    .background(cap.accentPrimarySoft)
                                    .border(1.dp, cap.accentPrimary, RoundedCornerShape(12.dp))
                                    .padding(12.dp),
                                verticalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                Text(
                                    text = "📲 参加リクエスト受信: ${cand.displayName} (${cand.platform})",
                                    fontSize = 13.sp,
                                    fontWeight = FontWeight.Bold,
                                    color = cap.textPrimary,
                                )
                                Text(
                                    text = "相手画面の6桁照合コード (SAS) と一致することを確認してください:",
                                    fontSize = 11.sp,
                                    color = cap.textSecondary,
                                )
                                Text(
                                    text = cand.sasCode,
                                    fontSize = 24.sp,
                                    fontFamily = FontFamily.Monospace,
                                    fontWeight = FontWeight.Bold,
                                    color = cap.accentPrimary,
                                )
                                Button(
                                    onClick = { onApprovePairingJoin(cand.requestJson, "") },
                                    enabled = !state.isBusy,
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    Text("コード一致を確認して承認 (耐量子鍵を配送)")
                                }
                            }
                        }

                        TextButton(onClick = { showManualJoinFallback = !showManualJoinFallback }) {
                            Text(
                                text = if (showManualJoinFallback) "手動JSONフォールバックを閉じる" else "オフライン手動JSON承認（フォールバック）",
                                fontSize = 11.sp,
                                color = cap.textMuted,
                            )
                        }
                        if (showManualJoinFallback) {
                            HardenedFieldBox(
                                value = incomingJoinJson,
                                onValueChange = { incomingJoinJson = it },
                                hint = "参加要求JSONを貼り付け...",
                                singleLine = false,
                            )
                            Button(
                                onClick = {
                                    onApprovePairingJoin(
                                        incomingJoinJson,
                                        state.pendingJoinPskB64.orEmpty(),
                                    )
                                },
                                enabled = incomingJoinJson.isNotBlank() && !state.isBusy,
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Text("手動JSONでX-Wing公開鍵を検証して承認")
                            }
                        }
                    }

                    1 -> {
                        Text(
                            text = "Windows で表示された招待 QR コードをアプリ内カメラでスキャンするだけで、Worker URL や鍵が自動設定され参加リクエストが送信されます。",
                            fontSize = 11.5.sp,
                            color = cap.textSecondary,
                        )
                        HardenedFieldBox(
                            value = genesisDeviceName,
                            onValueChange = { genesisDeviceName = it },
                            hint = "このAndroid端末の表示名 (例: Pixel 9 Pro)",
                        )
                        Button(
                            onClick = { showQrScanner = true },
                            enabled = !state.isBusy,
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Icon(Icons.Outlined.QrCodeScanner, contentDescription = null, modifier = Modifier.size(18.dp))
                            Spacer(Modifier.width(8.dp))
                            Text(if (state.isBusy) "参加リクエスト送信中..." else "QR コードをスキャンして参加")
                        }

                        if (!sasToShow.isNullOrBlank()) {
                            PendingJoinSasCard(
                                sasCode = sasToShow,
                                relaySubmitted = state.pendingJoinRelaySubmitted,
                                relayError = state.pendingJoinRelayError,
                                isBusy = state.isBusy,
                                onCompleteJoin = onCompleteJoin,
                                onRescanQr = { showQrScanner = true },
                                onCancelPendingJoin = onCancelPendingJoin,
                            )
                        }

                        TextButton(
                            onClick = { showManualInviteInput = !showManualInviteInput },
                            contentPadding = PaddingValues(horizontal = 4.dp, vertical = 2.dp),
                        ) {
                            Text(
                                text = if (showManualInviteInput) "▲ 手動コード入力を閉じる" else "▼ カメラが使えない場合：招待コード (GAPB3-...) を手動貼り付け",
                                fontSize = 11.sp,
                                color = cap.textMuted,
                            )
                        }

                        if (showManualInviteInput) {
                            HardenedFieldBox(
                                value = inviteCodeInput,
                                onValueChange = { inviteCodeInput = it },
                                hint = "招待コード (GAPB3-...) を貼り付け...",
                                singleLine = false,
                            )
                            OutlinedButton(
                                onClick = {
                                    val code = inviteCodeInput
                                    inviteCodeInput = ""
                                    onPrepareJoinFromInvite(genesisDeviceName, code)
                                },
                                enabled = inviteCodeInput.isNotBlank() && !state.isBusy,
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Text("招待コードを検証して参加リクエストを送信")
                            }
                        }
                    }

                    2 -> {
                        Text(
                            text = "全端末を紛失した場合でも、GCRK3リカバリシェア3つのうち任意の2つからクラウド上の全E2EE資産を復元できます。",
                            fontSize = 12.sp,
                            color = cap.textSecondary,
                        )
                        HardenedFieldBox(value = shamirA, onValueChange = { shamirA = it }, hint = "Share A (GCRK3-...)")
                        HardenedFieldBox(value = shamirB, onValueChange = { shamirB = it }, hint = "Share B (GCRK3-...)")
                        HardenedFieldBox(value = shamirVaultId, onValueChange = { shamirVaultId = it }, hint = "Vault ID (64桁Hex)")
                        HardenedFieldBox(value = workerUrl, onValueChange = { workerUrl = it }, hint = "Cloudflare Worker URL")
                        Button(
                            onClick = {
                                onRecoverFromShamir(shamirA, shamirB, shamirVaultId, genesisDeviceName, workerUrl)
                            },
                            enabled = shamirA.startsWith("GCRK3-") && shamirB.startsWith("GCRK3-") && !state.isBusy,
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Text("2-of-3 Shamirシェアから完全復旧")
                        }
                    }
                }
            }
        }

        // 4b. Cloudflare R2 & Workers Free Tier Monitor Card
        item {
            SectionCard(title = "📊 Cloudflare 無料枠モニター & 課金防止ガード") {
                val overallTone = when (cfRep?.overallStatus) {
                    "critical" -> cap.dangerRed
                    "warning", "notice" -> cap.confidentialAmber
                    "ok" -> cap.successGreen
                    else -> cap.textMuted
                }
                val overallLabel = when (cfRep?.overallStatus) {
                    "critical" -> "緊急 (95%超)"
                    "warning" -> "警告 (85%超)"
                    "notice" -> "注意 (70%超)"
                    "ok" -> "正常 (無料枠内)"
                    else -> "推定台帳 / 未設定"
                }

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = overallLabel,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Bold,
                        color = overallTone,
                    )
                    if (cfCfg?.hasApiToken == true && cfCfg.accountId.isNotBlank()) {
                        OutlinedButton(
                            onClick = { onRefreshCloudflareUsage(true) },
                            enabled = !state.isRefreshingCfUsage,
                            contentPadding = PaddingValues(horizontal = 10.dp, vertical = 4.dp),
                        ) {
                            Text(
                                text = if (state.isRefreshingCfUsage) "更新中..." else "今すぐ更新",
                                fontSize = 11.5.sp,
                            )
                        }
                    }
                }

                Text(
                    text = cfRep?.overview?.message
                        ?: "同期済みの添付・履歴台帳から R2 容量を自動推定します。正確な操作回数は Analytics トークン設定で確認できます。",
                    fontSize = 11.5.sp,
                    color = cap.textSecondary,
                )

                cfRep?.metrics?.forEach { metric ->
                    MobileQuotaMetricBar(metric)
                }

                cfRep?.cpuSummaryText?.let { cpuText ->
                    KeyValueRow("Workers CPU (24h)", cpuText)
                }
                cfRep?.billableUsd?.let { usd ->
                    KeyValueRow(
                        "当月累積請求額",
                        String.format(Locale.US, "$%.3f USD", usd),
                        accent = if (usd > 0.0) cap.confidentialAmber else cap.successGreen,
                    )
                }
                if ((cfRep?.estimatedVaultR2Bytes ?: 0L) > 0L) {
                    KeyValueRow(
                        "Vault R2 内訳",
                        "添付 ${formatCloudflareBytesJa(cfRep?.vaultBlobsBytes ?: 0L)} (${cfRep?.vaultBlobCount ?: 0L}件) · ${cfRep?.vaultCommitCount ?: 0L} commits",
                    )
                }
                cfRep?.warnings?.forEach { w ->
                    Text("※ $w", fontSize = 11.sp, color = cap.textMuted)
                }

                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .toggleable(
                            value = cfHardBrakeEnabled,
                            role = Role.Switch,
                            onValueChange = { enabled ->
                                cfHardBrakeEnabled = enabled
                                onSaveCloudflareMonitorConfig(
                                    cfAccountId,
                                    null,
                                    enabled,
                                    cfHardBrakePct,
                                    cfBillableEnabled,
                                )
                            },
                        ),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(Modifier.weight(1f)) {
                        Text(
                            text = "R2 無料枠 ${cfHardBrakePct}% 自動アップロード保護",
                            color = cap.textPrimary,
                            fontSize = 12.5.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                        Text(
                            text = "容量 9.0 GB または月間 Class A 90万回に達する前にアップロードを自動保留します。",
                            color = cap.textSecondary,
                            fontSize = 11.sp,
                        )
                    }
                    Switch(checked = cfHardBrakeEnabled, onCheckedChange = null)
                }

                TextButton(
                    onClick = { showCfConfigForm = !showCfConfigForm },
                    contentPadding = PaddingValues(horizontal = 4.dp, vertical = 2.dp),
                ) {
                    Text(
                        text = if (showCfConfigForm) {
                            "▲ Cloudflare Analytics API 設定を閉じる"
                        } else if (cfCfg?.hasApiToken == true) {
                            "▼ Cloudflare Analytics API 設定 (VMK 暗号化保存済)"
                        } else {
                            "▼ Cloudflare Analytics API 設定 (任意・全端末の操作回数を確認)"
                        },
                        fontSize = 11.5.sp,
                        color = if (cfCfg?.hasApiToken == true) cap.successGreen else cap.textMuted,
                    )
                }

                if (showCfConfigForm) {
                    Text(
                        text = "Account Analytics: Read 権限のみの読み取り専用トークンを登録すると、R2 / Workers の無料枠を消費せずに全端末合算の使用量を確認できます（トークンはこの端末外へ送信されません）。",
                        fontSize = 11.sp,
                        color = cap.textSecondary,
                    )
                    HardenedFieldBox(
                        value = cfAccountId,
                        onValueChange = { cfAccountId = it },
                        hint = "Cloudflare Account ID (32文字 16進数)",
                    )
                    HardenedFieldBox(
                        value = cfApiToken,
                        onValueChange = { cfApiToken = it },
                        hint = if (cfCfg?.hasApiToken == true) {
                            "Analytics Read Token (保存済・変更時のみ入力)"
                        } else {
                            "Analytics Read API Token"
                        },
                        isPassword = true,
                    )
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Button(
                            onClick = {
                                val tok = cfApiToken.ifBlank { null }
                                cfApiToken = ""
                                onSaveCloudflareMonitorConfig(
                                    cfAccountId,
                                    tok,
                                    cfHardBrakeEnabled,
                                    cfHardBrakePct,
                                    cfBillableEnabled,
                                )
                            },
                            enabled = !state.isRefreshingCfUsage,
                            modifier = Modifier.weight(1f),
                        ) {
                            Text("保存して更新", fontSize = 12.sp)
                        }
                        if (cfCfg?.hasApiToken == true) {
                            OutlinedButton(
                                onClick = {
                                    cfApiToken = ""
                                    onSaveCloudflareMonitorConfig(
                                        cfAccountId,
                                        "__CLEAR__",
                                        cfHardBrakeEnabled,
                                        cfHardBrakePct,
                                        cfBillableEnabled,
                                    )
                                },
                                enabled = !state.isRefreshingCfUsage,
                            ) {
                                Text("トークン削除", fontSize = 12.sp, color = cap.dangerRed)
                            }
                        }
                    }
                }
            }
        }

        // 5. True Hardware 2FA (`StrongBox × Argon2id`) Upgrade Card
        item {
            SectionCard(title = "🔐 真のハードウェア2要素保護 (StrongBox × Argon2id)") {
                Text(
                    text = "StrongBoxハードウェア秘密とユーザパスフレーズの両方が揃わない限りVMKを復号できない最高強度モードへ昇格できます。",
                    fontSize = 12.sp,
                    color = cap.textSecondary,
                )
                HardenedFieldBox(
                    value = twoFaPass,
                    onValueChange = { twoFaPass = it },
                    hint = "新規マスターパスフレーズ (8文字以上)",
                    isPassword = true,
                )
                OutlinedButton(
                    onClick = {
                        val p = twoFaPass
                        twoFaPass = ""
                        onEnableHardwareTwoFactor(p, sec?.autoLockMinutes ?: 15)
                    },
                    enabled = twoFaPass.length >= 8 && !state.isBusy,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text("StrongBox × Argon2id 2要素保護を有効化")
                }
            }
        }
    }

    if (showQrScanner) {
        PairingQrScannerDialog(
            onScanned = { scannedCode ->
                showQrScanner = false
                syncSubTab = 1
                onPrepareJoinFromInvite(genesisDeviceName, scannedCode)
            },
            onDismiss = { showQrScanner = false },
            onUseManualFallback = {
                syncSubTab = 1
                showManualInviteInput = true
            },
        )
    }
}

@Composable
private fun SyncMemberRow(member: MemberPublicUi, isSelf: Boolean, onRevokeMember: (String) -> Unit) {
    val cap = LocalStudioColors.current
    val active = member.status == "active"
    val deviceIcon = if (member.platform == "windows") "💻" else "📱"
    val deviceName = if (isSelf) "${member.displayName} (この端末)" else member.displayName
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(10.dp))
            .background(cap.bgElevated)
            .padding(horizontal = 10.dp, vertical = 8.dp),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(
                text = "$deviceIcon $deviceName",
                fontSize = 13.sp,
                fontWeight = FontWeight.SemiBold,
                color = if (active) cap.textPrimary else cap.textSecondary,
            )
            Text(
                text = "ord=${member.writerOrd} • status=${member.status} • id=${member.deviceId.take(12)}…",
                fontSize = 10.sp,
                color = cap.textMuted,
            )
        }
        if (!isSelf && active) {
            TextButton(onClick = { onRevokeMember(member.deviceId) }) {
                Text("失効+鍵更新", color = cap.dangerRed, fontSize = 11.sp)
            }
        }
    }
}

@Composable
private fun PendingJoinSasCard(
    sasCode: String,
    relaySubmitted: Boolean?,
    relayError: String?,
    isBusy: Boolean,
    onCompleteJoin: () -> Unit,
    onRescanQr: () -> Unit,
    onCancelPendingJoin: () -> Unit,
) {
    val cap = LocalStudioColors.current
    val failedRelay = relaySubmitted == false
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(if (failedRelay) cap.confidentialAmberSoft else cap.accentPrimarySoft)
            .border(1.dp, if (failedRelay) cap.confidentialAmber else cap.accentPrimary, RoundedCornerShape(12.dp))
            .padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Text(
            text = "🔐 6桁 照合コード (SAS) — Windows 側の画面と一致確認",
            fontSize = 11.5.sp,
            fontWeight = FontWeight.SemiBold,
            color = cap.textSecondary,
        )
        Text(
            text = sasCode,
            fontSize = 26.sp,
            fontFamily = FontFamily.Monospace,
            fontWeight = FontWeight.Bold,
            color = if (failedRelay) cap.confidentialAmber else cap.accentPrimary,
        )
        if (failedRelay) {
            Text(
                text = relayError ?: "サーバーへの参加リクエスト送信に失敗しました。ネットワーク接続と Windows 側の QR 有効期限（10分）を確認し、もう一度スキャンしてください。",
                fontSize = 11.sp,
                color = cap.dangerRed,
            )
        } else {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                CircularProgressIndicator(
                    modifier = Modifier.size(14.dp),
                    strokeWidth = 2.dp,
                    color = cap.accentPrimary,
                )
                Text(
                    text = "Windows 側で「承認」を押すと自動で初期同期が完了します（別画面へ移動しても待機を継続します）。",
                    fontSize = 11.sp,
                    color = cap.textSecondary,
                )
            }
            OutlinedButton(
                onClick = onCompleteJoin,
                enabled = !isBusy,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(if (isBusy) "承認状態を確認中..." else "今すぐ承認状態を確認・同期")
            }
        }
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            OutlinedButton(
                onClick = onRescanQr,
                enabled = !isBusy,
                modifier = Modifier.weight(1f),
            ) {
                Icon(Icons.Outlined.QrCodeScanner, contentDescription = null, modifier = Modifier.size(15.dp))
                Spacer(Modifier.width(4.dp))
                Text("再スキャン", fontSize = 11.5.sp)
            }
            TextButton(
                onClick = onCancelPendingJoin,
                enabled = !isBusy,
                modifier = Modifier.weight(1f),
            ) {
                Text("キャンセル", color = cap.textMuted, fontSize = 11.5.sp)
            }
        }
    }
}

@Composable
private fun SectionCard(
    title: String,
    content: @Composable ColumnScope.() -> Unit,
) {
    val cap = LocalStudioColors.current
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(18.dp))
            .background(cap.bgSurface)
            .border(1.dp, cap.borderSubtle, RoundedCornerShape(18.dp))
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text(
            text = title,
            fontSize = 14.sp,
            fontWeight = FontWeight.Bold,
            color = cap.textPrimary,
        )
        content()
    }
}

@Composable
private fun KeyValueRow(
    label: String,
    value: String,
    accent: Color? = null,
) {
    val cap = LocalStudioColors.current
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(label, fontSize = 12.sp, color = cap.textSecondary)
        Text(
            text = value,
            fontSize = 12.sp,
            fontWeight = FontWeight.SemiBold,
            color = accent ?: cap.textPrimary,
        )
    }
}

private const val CLOUDFLARE_MONITOR_ITEM_INDEX = 5

@Composable
private fun MobileQuotaMetricBar(metric: CloudflareQuotaMetricUi) {
    val cap = LocalStudioColors.current
    val barColor = when (metric.status) {
        "critical" -> cap.dangerRed
        "warning", "notice" -> cap.confidentialAmber
        else -> cap.accentPrimary
    }
    val usedLabel = if (metric.unit == "bytes") {
        "${formatCloudflareBytesJa(metric.used)} / ${formatCloudflareBytesJa(metric.freeLimit)}"
    } else {
        String.format(Locale.JAPAN, "%,d / %,d", metric.used, metric.freeLimit)
    }
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(10.dp))
            .background(cap.bgElevated)
            .padding(horizontal = 10.dp, vertical = 8.dp),
        verticalArrangement = Arrangement.spacedBy(5.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = metric.label,
                fontSize = 12.sp,
                fontWeight = FontWeight.Medium,
                color = cap.textPrimary,
                modifier = Modifier.weight(1f),
            )
            Text(
                text = String.format(Locale.US, "%s (%.1f%%)", usedLabel, metric.usagePct),
                fontSize = 11.sp,
                fontFamily = FontFamily.Monospace,
                fontWeight = FontWeight.SemiBold,
                color = if (metric.status == "ok") cap.textSecondary else barColor,
            )
        }
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(6.dp)
                .clip(RoundedCornerShape(3.dp))
                .background(cap.bgSurface),
        ) {
            val ratio = (metric.usagePct.toFloat() / 100f).coerceIn(0f, 1f)
            Box(
                modifier = Modifier
                    .fillMaxHeight()
                    .fillMaxWidth(ratio)
                    .clip(RoundedCornerShape(3.dp))
                    .background(barColor),
            )
        }
    }
}

@Composable
private fun HardenedFieldBox(
    value: String,
    onValueChange: (String) -> Unit,
    hint: String,
    singleLine: Boolean = true,
    isPassword: Boolean = false,
) {
    val cap = LocalStudioColors.current
    Box(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(10.dp))
            .background(cap.bgElevated)
            .border(1.dp, cap.borderSubtle, RoundedCornerShape(10.dp))
            .padding(horizontal = 10.dp, vertical = 6.dp),
    ) {
        HardenedIncognitoEditText(
            value = value,
            onValueChange = onValueChange,
            hint = hint,
            textColor = cap.textPrimary,
            hintColor = cap.textMuted,
            textSizeSp = 13f,
            singleLine = singleLine,
            isPassword = isPassword,
        )
    }
}
