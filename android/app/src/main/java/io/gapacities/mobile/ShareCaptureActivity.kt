package io.gapacities.mobile

import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.lifecycleScope
import io.gapacities.mobile.bridge.GapacitiesNative
import io.gapacities.mobile.data.GapacitiesParsers
import io.gapacities.mobile.ui.components.HardenedIncognitoEditText
import io.gapacities.mobile.ui.theme.StudioThemeMode
import io.gapacities.mobile.ui.theme.GapacitiesTheme
import io.gapacities.mobile.ui.theme.LocalStudioColors
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

/**
 * Zero-Vault-Exposure Quick Capture Sheet (`ShareCaptureActivity`).
 *
 * Security Invariants:
 * - Receives `Intent.ACTION_SEND` (`text/plain` URLs/notes or image MIME streams) without ever displaying
 *   existing vault notes or unlocking `ConfidentialSession`!
 * - Shared images are sanitized inside `ImageCdrIsolatedService` (`android:isolatedProcess="true"`)
 *   before touching `GCBLOB02` encrypted storage.
 */
class ShareCaptureActivity : ComponentActivity() {

    override fun onCreate(savedInstanceState: Bundle?) {
        window.setFlags(
            WindowManager.LayoutParams.FLAG_SECURE,
            WindowManager.LayoutParams.FLAG_SECURE,
        )
        super.onCreate(savedInstanceState)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            runCatching { window.setHideOverlayWindows(true) }
        }

        val sharedText = intent?.getStringExtra(Intent.EXTRA_TEXT).orEmpty()
        val sharedSubject = intent?.getStringExtra(Intent.EXTRA_SUBJECT).orEmpty()
        val sharedImageUri: Uri? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent?.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java)
        } else {
            @Suppress("DEPRECATION")
            intent?.getParcelableExtra(Intent.EXTRA_STREAM)
        }

        setContent {
            val keyboardVoiceTypingEnabled by (application as GapacitiesApp).keyboardVoiceTypingEnabled.collectAsState()
            GapacitiesTheme(mode = StudioThemeMode.DarkDimmed) {
                val cap = LocalStudioColors.current
                var title by remember {
                    mutableStateOf(
                        sharedSubject.ifBlank {
                            if (sharedText.startsWith("http")) "共有Webリンク" else "クイックキャプチャ"
                        }
                    )
                }
                var noteBody by remember { mutableStateOf(sharedText) }
                var isSaving by remember { mutableStateOf(false) }
                var errorMsg by remember { mutableStateOf<String?>(null) }

                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(16.dp)
                        .clip(RoundedCornerShape(22.dp))
                        .background(cap.bgSurface)
                        .border(1.dp, cap.borderSubtle, RoundedCornerShape(22.dp))
                        .padding(20.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Text(
                        text = "⚡ Gapacities ゼロ露出キャプチャ",
                        fontSize = 16.sp,
                        fontWeight = FontWeight.Bold,
                        color = cap.textPrimary,
                    )
                    Text(
                        text = "既存のVault一覧を表示せず、通常ドメインへ暗号化追記します（画像は隔離CDRで自動無害化）。",
                        fontSize = 12.sp,
                        color = cap.textSecondary,
                    )

                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(10.dp))
                            .background(cap.bgElevated)
                            .padding(horizontal = 10.dp, vertical = 6.dp),
                    ) {
                        HardenedIncognitoEditText(
                            value = title,
                            onValueChange = { title = it },
                            hint = "タイトル...",
                            textColor = cap.textPrimary,
                            hintColor = cap.textMuted,
                            singleLine = true,
                            voiceTypingAllowed = keyboardVoiceTypingEnabled,
                        )
                    }

                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(10.dp))
                            .background(cap.bgElevated)
                            .padding(horizontal = 10.dp, vertical = 6.dp),
                    ) {
                        HardenedIncognitoEditText(
                            value = noteBody,
                            onValueChange = { noteBody = it },
                            hint = "メモまたはURL...",
                            textColor = cap.textPrimary,
                            hintColor = cap.textMuted,
                            voiceTypingAllowed = keyboardVoiceTypingEnabled,
                        )
                    }

                    if (sharedImageUri != null) {
                        Text(
                            text = "🖼 添付画像あり（保存時に isolatedProcess CDR を通過させます）",
                            fontSize = 12.sp,
                            color = cap.accentPrimary,
                        )
                    }

                    errorMsg?.let { err ->
                        Text(text = err, fontSize = 12.sp, color = cap.dangerRed)
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        OutlinedButton(
                            onClick = { finish() },
                            modifier = Modifier.weight(1f),
                        ) {
                            Text("キャンセル")
                        }
                        Button(
                            onClick = {
                                isSaving = true
                                lifecycleScope.launch {
                                    runCatching {
                                        saveQuickCapture(title, noteBody, sharedImageUri)
                                    }.onSuccess {
                                        finish()
                                    }.onFailure { e ->
                                        isSaving = false
                                        errorMsg = e.message ?: "保存に失敗しました"
                                    }
                                }
                            },
                            enabled = !isSaving,
                            modifier = Modifier.weight(1f),
                        ) {
                            Text(if (isSaving) "暗号化保存中..." else "Vaultへ保存")
                        }
                    }
                }
            }
        }
    }

    private suspend fun saveQuickCapture(title: String, body: String, imageUri: Uri?) {
        val app = application as GapacitiesApp
        val sanitizedImg = if (imageUri != null) {
            val raw = withContext(Dispatchers.IO) {
                contentResolver.openInputStream(imageUri)?.use { it.readBytes() }
            } ?: error("共有画像を読み取れません")
            app.isolatedCdrClient.sanitizeUntrustedImage(raw, maxEdge = 2048, decodeBitmap = false)
        } else null

        withContext(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                // Ensure hardware vault is open (with ConfidentialSession kept strictly LOCKED)
                val secCheck = runCatching {
                    GapacitiesParsers.parseSecurityStatus(GapacitiesNative.rpcObject("getSecurityStatus"))
                }.getOrNull()

                if (secCheck == null || secCheck.isLocked) {
                    val unsealed = app.strongBoxKeyManager.getOrMintVaultHardwareSecret()
                    try {
                        val vdir = File(app.noBackupFilesDir, "vault-v2").apply { mkdirs() }.absolutePath
                        GapacitiesNative.parseEnvelopeObject(
                            GapacitiesNative.nativeOpenOrCreateHardwareVault(
                                vaultDir = vdir,
                                hardwareSecret = unsealed.secret32,
                                wrappedHwBlobB64 = unsealed.wrappedBlobB64,
                                unlockConfidentialInitially = false,
                            )
                        )
                    } finally {
                        unsealed.zeroize()
                    }
                }

                val bootJson = GapacitiesNative.rpcObject("bootWorkspace").optJSONObject("bootstrap")
                    ?: error("2要素保護でロック中のため、先に本体アプリで解錠してください。")
                val boot = GapacitiesParsers.parseSpaceBootstrap(bootJson)
                val isUrl = body.trim().startsWith("https://") || body.trim().startsWith("http://")
                val targetType = boot.objectTypes.firstOrNull {
                    it.slug == if (isUrl) "weblink" else "page"
                } ?: boot.objectTypes.first()

                val blocks = JSONArray()
                if (body.isNotBlank()) {
                    blocks.put(
                        JSONObject()
                            .put("blockType", "paragraph")
                            .put("content", body.trim())
                            .put("props", JSONObject())
                    )
                }
                if (sanitizedImg != null) {
                    val assetObj = GapacitiesNative.parseEnvelopeObject(
                        GapacitiesNative.nativeStoreSanitizedImageBytes(
                            spaceId = boot.activeSpace.id,
                            displayName = "shared_capture.png",
                            isConfidential = false,
                            sanitizedBytes = sanitizedImg.cleanPngBytes,
                        )
                    )
                    val assetId = assetObj.getString("id")
                    blocks.put(
                        JSONObject()
                            .put("blockType", "image")
                            .put("content", "shared_capture.png")
                            .put("props", JSONObject().put("mediaId", assetId))
                    )
                }

                GapacitiesNative.rpcObject(
                    "createObject",
                    JSONObject()
                        .put("spaceId", boot.activeSpace.id)
                        .put("typeId", targetType.id)
                        .put("title", title.trim().ifBlank { "クイックキャプチャ" })
                        .put("initialBlocks", blocks)
                )
            }
        }
    }
}
