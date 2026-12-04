package io.gapacities.mobile.ui.components

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.Settings
import android.util.Size
import android.view.MotionEvent
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.core.Camera
import androidx.camera.core.CameraSelector
import androidx.camera.core.FocusMeteringAction
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import androidx.camera.core.Preview
import androidx.camera.core.resolutionselector.ResolutionSelector
import androidx.camera.core.resolutionselector.ResolutionStrategy
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.CameraAlt
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.FlashOff
import androidx.compose.material.icons.outlined.FlashOn
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.graphics.ClipOp
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.SecureFlagPolicy
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.NotFoundException
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.common.GlobalHistogramBinarizer
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import io.gapacities.mobile.ui.theme.LocalCapacitiesColors
import org.json.JSONObject
import java.util.EnumMap
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

/**
 * Pure local in-memory QR decoder for Gapacities v3 pairing invites (`GAPB3-...`, `GAP3-...`, JSON).
 *
 * Security Invariants:
 * - Zero Google Play Services / ML Kit external binaries, zero network traffic, zero clipboard writes.
 * - Scanned 256-bit `pairing_psk` stays strictly inside app process RAM and is never logged.
 */
object PairingQrDecoder {

    private val base64UrlRegex = Regex("^[A-Za-z0-9_-]+$")

    private val qrDecodeHints: Map<DecodeHintType, Any> = EnumMap<DecodeHintType, Any>(DecodeHintType::class.java).apply {
        put(DecodeHintType.POSSIBLE_FORMATS, listOf(BarcodeFormat.QR_CODE))
        put(DecodeHintType.CHARACTER_SET, "UTF-8")
        put(DecodeHintType.TRY_HARDER, true)
    }

    /**
     * Validate that a decoded QR text looks like a Gapacities v3 pairing invite payload before
     * handing it off to Rust (`decode_compact_invite_code`), filtering out unrelated QR codes on desk.
     */
    fun extractValidInvitePayload(rawText: String?): String? {
        val trimmed = rawText?.trim().orEmpty()
        if (trimmed.isEmpty()) return null

        val lower = trimmed.lowercase()
        if (lower.startsWith("gapb3-")) {
            val body = trimmed.substring(6).filterNot { it.isWhitespace() }
            // Binary v3 layout >= 139 bytes -> >= 186 base64url chars (keep safe floor of 120)
            return if (body.length >= 120 && base64UrlRegex.matches(body)) {
                "GAPB3-$body"
            } else {
                null
            }
        }
        if (lower.startsWith("gap3-")) {
            val body = trimmed.substring(5).filterNot { it.isWhitespace() }
            return if (body.length >= 60 && base64UrlRegex.matches(body)) {
                "GAP3-$body"
            } else {
                null
            }
        }
        if (trimmed.startsWith("{") && trimmed.endsWith("}")) {
            val parsed = runCatching { JSONObject(trimmed) }.getOrNull() ?: return null
            val hasVid = parsed.optString("syncVaultIdHex").length == 64
            val hasPsk = parsed.optString("pairingPskB64").isNotBlank()
            return if (hasVid && hasPsk) trimmed else null
        }
        return null
    }

    /**
     * Pack an Android `YUV_420_888` Y-plane (which may have `rowStride > width`, `pixelStride > 1`,
     * or an unpadded final row) into a contiguous `width * height` luminance array.
     */
    fun packLumaPlane(
        raw: ByteArray,
        width: Int,
        height: Int,
        rowStride: Int,
        pixelStride: Int,
    ): ByteArray {
        val expected = width * height
        if (pixelStride == 1 && rowStride == width && raw.size >= expected) {
            return raw
        }
        val packed = ByteArray(expected)
        if (pixelStride == 1) {
            for (row in 0 until height) {
                val srcOff = row * rowStride
                val avail = raw.size - srcOff
                if (avail <= 0) break
                val copyLen = minOf(width, avail)
                System.arraycopy(raw, srcOff, packed, row * width, copyLen)
            }
        } else {
            var dst = 0
            for (row in 0 until height) {
                val rowBase = row * rowStride
                for (col in 0 until width) {
                    val srcIdx = rowBase + col * pixelStride
                    packed[dst++] = if (srcIdx in raw.indices) raw[srcIdx] else 0
                }
            }
        }
        return packed
    }

    /**
     * Decode a QR code from luminance bytes using both `HybridBinarizer` and `GlobalHistogramBinarizer`
     * (the latter significantly improves reliability on backlit PC monitors in dim rooms).
     */
    fun decodeQrFromLuma(
        packedLuma: ByteArray,
        width: Int,
        height: Int,
        cropToCenter: Boolean,
        reader: QRCodeReader = QRCodeReader(),
    ): String? {
        if (width <= 0 || height <= 0 || packedLuma.size < width * height) return null
        val (left, top, cropW, cropH) = if (cropToCenter) {
            val side = (minOf(width, height) * 0.82f).toInt().coerceAtLeast(1)
            val l = ((width - side) / 2).coerceAtLeast(0)
            val t = ((height - side) / 2).coerceAtLeast(0)
            intArrayOf(l, t, minOf(side, width - l), minOf(side, height - t))
        } else {
            intArrayOf(0, 0, width, height)
        }

        val source = PlanarYUVLuminanceSource(
            packedLuma,
            width,
            height,
            left,
            top,
            cropW,
            cropH,
            false,
        )

        // 1. Try HybridBinarizer first (great for uneven lighting)
        val hybrid = tryDecodeWithBinarizer(reader, BinaryBitmap(HybridBinarizer(source)))
        if (hybrid != null) return hybrid

        // 2. Fallback to GlobalHistogramBinarizer (excels on glowing LCD/OLED PC screens)
        return tryDecodeWithBinarizer(reader, BinaryBitmap(GlobalHistogramBinarizer(source)))
    }

    private fun tryDecodeWithBinarizer(reader: QRCodeReader, bitmap: BinaryBitmap): String? {
        return try {
            reader.decode(bitmap, qrDecodeHints)?.text
        } catch (_: NotFoundException) {
            null
        } catch (_: Throwable) {
            null
        } finally {
            reader.reset()
        }
    }
}

/**
 * Full-screen hardened in-app QR scanner dialog (`SecureFlagPolicy.SecureOn`).
 * Automatically requests `CAMERA` permission, decodes `GAPB3-...` invite QR codes in RAM,
 * triggers haptic feedback, and immediately dismisses with the verified invite code.
 */
@Composable
fun PairingQrScannerDialog(
    onScanned: (String) -> Unit,
    onDismiss: () -> Unit,
    onUseManualFallback: () -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val haptic = LocalHapticFeedback.current

    var hasCameraPermission by remember {
        mutableStateOf(
            ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) ==
                PackageManager.PERMISSION_GRANTED
        )
    }
    var permissionRequestedOnce by remember { mutableStateOf(false) }
    var torchEnabled by remember { mutableStateOf(false) }
    var hasTorch by remember { mutableStateOf(false) }
    var cameraError by remember { mutableStateOf<String?>(null) }
    var nonInviteHintVisible by remember { mutableStateOf(false) }

    val permissionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
    ) { granted ->
        permissionRequestedOnce = true
        hasCameraPermission = granted
    }

    // Re-check permission if the user returns from Android App Settings
    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) {
                hasCameraPermission =
                    ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) ==
                        PackageManager.PERMISSION_GRANTED
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }

    LaunchedEffect(hasCameraPermission) {
        if (!hasCameraPermission && !permissionRequestedOnce) {
            permissionLauncher.launch(Manifest.permission.CAMERA)
        }
    }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(
            usePlatformDefaultWidth = false,
            dismissOnBackPress = true,
            dismissOnClickOutside = false,
            securePolicy = SecureFlagPolicy.SecureOn,
        ),
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(Color.Black),
        ) {
            if (hasCameraPermission) {
                var boundCamera by remember { mutableStateOf<Camera?>(null) }
                var cameraProviderRef by remember { mutableStateOf<ProcessCameraProvider?>(null) }
                val delivered = remember { AtomicBoolean(false) }
                val frameCounter = remember { AtomicInteger(0) }
                val analysisExecutor = remember { Executors.newSingleThreadExecutor() }
                val qrReader = remember { QRCodeReader() }

                DisposableEffect(Unit) {
                    onDispose {
                        runCatching { cameraProviderRef?.unbindAll() }
                        analysisExecutor.shutdown()
                    }
                }

                LaunchedEffect(torchEnabled, boundCamera) {
                    runCatching {
                        boundCamera?.cameraControl?.enableTorch(torchEnabled)
                    }
                }

                AndroidView(
                    modifier = Modifier.fillMaxSize(),
                    factory = { ctx ->
                        val previewView = PreviewView(ctx).apply {
                            // COMPATIBLE (TextureView) integrates reliably inside FLAG_SECURE Compose Dialogs
                            implementationMode = PreviewView.ImplementationMode.COMPATIBLE
                            scaleType = PreviewView.ScaleType.FILL_CENTER
                        }

                        val providerFuture = ProcessCameraProvider.getInstance(ctx)
                        providerFuture.addListener(
                            {
                                runCatching {
                                    val cameraProvider = providerFuture.get()
                                    cameraProviderRef = cameraProvider
                                    val preview = Preview.Builder().build().also {
                                        it.surfaceProvider = previewView.surfaceProvider
                                    }

                                    // High-resolution Y-plane analysis (~1280x720) ensures crisp instant
                                    // decoding of high-density Version 11 GAPB3 pairing QR codes!
                                    val resolutionSelector = ResolutionSelector.Builder()
                                        .setResolutionStrategy(
                                            ResolutionStrategy(
                                                Size(1280, 720),
                                                ResolutionStrategy.FALLBACK_RULE_CLOSEST_HIGHER_THEN_LOWER,
                                            )
                                        )
                                        .build()

                                    val imageAnalysis = ImageAnalysis.Builder()
                                        .setResolutionSelector(resolutionSelector)
                                        .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
                                        .build()

                                    val mainExecutor = ContextCompat.getMainExecutor(ctx)
                                    var reusableRaw = ByteArray(0)

                                    imageAnalysis.setAnalyzer(analysisExecutor) { imageProxy: ImageProxy ->
                                        try {
                                            if (delivered.get()) return@setAnalyzer
                                            val plane = imageProxy.planes[0]
                                            val buf = plane.buffer
                                            val rem = buf.remaining()
                                            if (reusableRaw.size < rem) {
                                                reusableRaw = ByteArray(rem)
                                            }
                                            buf.get(reusableRaw, 0, rem)

                                            val rawSlice = if (reusableRaw.size == rem) {
                                                reusableRaw
                                            } else {
                                                reusableRaw.copyOf(rem)
                                            }
                                            val packed = PairingQrDecoder.packLumaPlane(
                                                raw = rawSlice,
                                                width = imageProxy.width,
                                                height = imageProxy.height,
                                                rowStride = plane.rowStride,
                                                pixelStride = plane.pixelStride,
                                            )
                                            // Alternate center-crop and full-frame for both speed and wide framing tolerance
                                            val cropCenter = (frameCounter.getAndIncrement() % 2) == 0
                                            val decoded = PairingQrDecoder.decodeQrFromLuma(
                                                packedLuma = packed,
                                                width = imageProxy.width,
                                                height = imageProxy.height,
                                                cropToCenter = cropCenter,
                                                reader = qrReader,
                                            )
                                            if (decoded != null) {
                                                val validInvite = PairingQrDecoder.extractValidInvitePayload(decoded)
                                                if (validInvite != null) {
                                                    if (delivered.compareAndSet(false, true)) {
                                                        mainExecutor.execute {
                                                            haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                                                            onScanned(validInvite)
                                                        }
                                                    }
                                                } else {
                                                    mainExecutor.execute {
                                                        nonInviteHintVisible = true
                                                    }
                                                }
                                            }
                                        } finally {
                                            imageProxy.close()
                                        }
                                    }

                                    cameraProvider.unbindAll()
                                    val camera = cameraProvider.bindToLifecycle(
                                        lifecycleOwner,
                                        CameraSelector.DEFAULT_BACK_CAMERA,
                                        preview,
                                        imageAnalysis,
                                    )
                                    boundCamera = camera
                                    hasTorch = camera.cameraInfo.hasFlashUnit()

                                    // Tap-to-focus on preview surface
                                    previewView.setOnTouchListener { v, event ->
                                        if (event.action == MotionEvent.ACTION_UP) {
                                            val point = previewView.meteringPointFactory.createPoint(
                                                event.x,
                                                event.y,
                                            )
                                            val action = FocusMeteringAction.Builder(point)
                                                .setAutoCancelDuration(3, TimeUnit.SECONDS)
                                                .build()
                                            camera.cameraControl.startFocusAndMetering(action)
                                            v.performClick()
                                        }
                                        true
                                    }
                                }.onFailure { err ->
                                    cameraError = err.message ?: "カメラの初期化に失敗しました。"
                                }
                            },
                            ContextCompat.getMainExecutor(ctx),
                        )

                        previewView
                    },
                )

                // Viewfinder scrim & accent reticle overlay
                ScannerViewfinderOverlay(
                    accentColor = cap.accentPrimary,
                    modifier = Modifier.fillMaxSize(),
                )

                // Top controls (Title, Torch toggle, Close button)
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .statusBarsPadding()
                        .padding(horizontal = 16.dp, vertical = 14.dp)
                        .align(Alignment.TopCenter),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = "ペアリング QR をスキャン",
                        color = Color.White,
                        fontSize = 16.sp,
                        fontWeight = FontWeight.Bold,
                    )
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        if (hasTorch) {
                            IconButton(
                                onClick = { torchEnabled = !torchEnabled },
                                modifier = Modifier
                                    .size(40.dp)
                                    .clip(CircleShape)
                                    .background(Color.Black.copy(alpha = 0.55f)),
                            ) {
                                Icon(
                                    imageVector = if (torchEnabled) Icons.Outlined.FlashOn else Icons.Outlined.FlashOff,
                                    contentDescription = "ライト切替",
                                    tint = if (torchEnabled) cap.accentPrimary else Color.White,
                                )
                            }
                        }
                        IconButton(
                            onClick = onDismiss,
                            modifier = Modifier
                                .size(40.dp)
                                .clip(CircleShape)
                                .background(Color.Black.copy(alpha = 0.55f)),
                        ) {
                            Icon(
                                imageVector = Icons.Outlined.Close,
                                contentDescription = "閉じる",
                                tint = Color.White,
                            )
                        }
                    }
                }

                // Bottom guidance & fallback action
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .navigationBarsPadding()
                        .padding(horizontal = 24.dp, vertical = 22.dp)
                        .align(Alignment.BottomCenter),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    if (cameraError != null) {
                        Text(
                            text = "カメラエラー: $cameraError",
                            color = cap.dangerRed,
                            fontSize = 12.sp,
                            textAlign = TextAlign.Center,
                            modifier = Modifier
                                .clip(RoundedCornerShape(10.dp))
                                .background(Color.Black.copy(alpha = 0.72f))
                                .padding(horizontal = 12.dp, vertical = 8.dp),
                        )
                    } else if (nonInviteHintVisible) {
                        Text(
                            text = "Gapacities のペアリング QR コードをかざしてください",
                            color = cap.confidentialAmber,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.SemiBold,
                            textAlign = TextAlign.Center,
                            modifier = Modifier
                                .clip(RoundedCornerShape(10.dp))
                                .background(Color.Black.copy(alpha = 0.72f))
                                .padding(horizontal = 12.dp, vertical = 8.dp),
                        )
                    }

                    Text(
                        text = "Windows の「クラウド同期」に表示された QR コードを枠内に合わせると自動で参加リクエストを送信します（タップでピント調整）",
                        color = Color.White.copy(alpha = 0.92f),
                        fontSize = 12.sp,
                        textAlign = TextAlign.Center,
                        modifier = Modifier
                            .clip(RoundedCornerShape(12.dp))
                            .background(Color.Black.copy(alpha = 0.62f))
                            .padding(horizontal = 14.dp, vertical = 10.dp),
                    )

                    TextButton(
                        onClick = {
                            onDismiss()
                            onUseManualFallback()
                        },
                    ) {
                        Text(
                            text = "招待コードを手動で貼り付ける",
                            color = Color.White.copy(alpha = 0.85f),
                            fontSize = 12.sp,
                        )
                    }
                }
            } else {
                // Camera permission required / denied fallback card
                Column(
                    modifier = Modifier
                        .align(Alignment.Center)
                        .padding(24.dp)
                        .clip(RoundedCornerShape(20.dp))
                        .background(cap.bgSurface)
                        .border(1.dp, cap.borderSubtle, RoundedCornerShape(20.dp))
                        .padding(22.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Icon(
                        imageVector = Icons.Outlined.CameraAlt,
                        contentDescription = null,
                        tint = cap.accentPrimary,
                        modifier = Modifier.size(40.dp),
                    )
                    Text(
                        text = "カメラ権限が必要です",
                        fontSize = 17.sp,
                        fontWeight = FontWeight.Bold,
                        color = cap.textPrimary,
                    )
                    Text(
                        text = "Windows のペアリング QR コードをアプリ内で安全に読み取るため、カメラへのアクセスを許可してください（映像や鍵は端末外へ一切送信されません）。",
                        fontSize = 12.5.sp,
                        color = cap.textSecondary,
                        textAlign = TextAlign.Center,
                    )
                    Button(
                        onClick = { permissionLauncher.launch(Manifest.permission.CAMERA) },
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text("カメラを許可してスキャン")
                    }
                    OutlinedButton(
                        onClick = {
                            val intent = Intent(
                                Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                                Uri.fromParts("package", context.packageName, null),
                            )
                            context.startActivity(intent)
                        },
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text("アプリ設定を開く")
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        TextButton(
                            onClick = {
                                onDismiss()
                                onUseManualFallback()
                            },
                        ) {
                            Text("手動貼り付けを使う")
                        }
                        TextButton(onClick = onDismiss) {
                            Text("キャンセル")
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun ScannerViewfinderOverlay(
    accentColor: Color,
    modifier: Modifier = Modifier,
) {
    Canvas(modifier = modifier) {
        val boxSide = (minOf(size.width, size.height) * 0.70f).coerceIn(220.dp.toPx(), 320.dp.toPx())
        val left = (size.width - boxSide) / 2f
        val top = (size.height - boxSide) / 2f
        val cornerRadius = 20.dp.toPx()

        val cutoutPath = Path().apply {
            addRoundRect(
                RoundRect(
                    rect = Rect(left, top, left + boxSide, top + boxSide),
                    cornerRadius = CornerRadius(cornerRadius, cornerRadius),
                )
            )
        }
        clipPath(cutoutPath, clipOp = ClipOp.Difference) {
            drawRect(color = Color.Black.copy(alpha = 0.58f))
        }

        val strokeWidth = 4.dp.toPx()
        val arm = 28.dp.toPx()

        // Top-left bracket
        drawLine(accentColor, Offset(left, top + arm), Offset(left, top + 6f), strokeWidth, StrokeCap.Round)
        drawLine(accentColor, Offset(left + 6f, top), Offset(left + arm, top), strokeWidth, StrokeCap.Round)
        // Top-right bracket
        drawLine(accentColor, Offset(left + boxSide - arm, top), Offset(left + boxSide - 6f, top), strokeWidth, StrokeCap.Round)
        drawLine(accentColor, Offset(left + boxSide, top + 6f), Offset(left + boxSide, top + arm), strokeWidth, StrokeCap.Round)
        // Bottom-left bracket
        drawLine(accentColor, Offset(left, top + boxSide - arm), Offset(left, top + boxSide - 6f), strokeWidth, StrokeCap.Round)
        drawLine(accentColor, Offset(left + 6f, top + boxSide), Offset(left + arm, top + boxSide), strokeWidth, StrokeCap.Round)
        // Bottom-right bracket
        drawLine(accentColor, Offset(left + boxSide - arm, top + boxSide), Offset(left + boxSide - 6f, top + boxSide), strokeWidth, StrokeCap.Round)
        drawLine(accentColor, Offset(left + boxSide, top + boxSide - arm), Offset(left + boxSide, top + boxSide - 6f), strokeWidth, StrokeCap.Round)
    }
}
