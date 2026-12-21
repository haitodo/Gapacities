package io.gapacities.mobile.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.indication
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.CloudQueue
import androidx.compose.material.icons.outlined.WarningAmber
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.material3.ripple
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.gapacities.mobile.data.QuotaOverviewUi
import io.gapacities.mobile.ui.theme.LocalStudioColors
import kotlinx.coroutines.delay
import java.util.Locale

internal fun formatCloudflareBytesJa(bytes: Long): String = when {
    bytes < 1_000L -> "$bytes B"
    bytes < 1_000_000L -> String.format(Locale.JAPAN, "%.1f KB", bytes / 1e3)
    bytes < 1_000_000_000L -> String.format(Locale.JAPAN, "%.1f MB", bytes / 1e6)
    else -> String.format(Locale.JAPAN, "%.2f GB", bytes / 1e9)
}

internal fun formatQuotaPillLabel(compact: String?, isAlert: Boolean): String? {
    val trimmed = compact?.trim().orEmpty()
    if (trimmed.isEmpty() || trimmed == "—" || trimmed == "R2 —") return null
    if (!isAlert && trimmed.startsWith("R2 ")) {
        return trimmed.removePrefix("R2 ").trim().takeIf { it.isNotEmpty() && it != "—" }
    }
    return trimmed
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun QuotaIndicatorBadge(
    overview: QuotaOverviewUi?,
    onRequestRefresh: () -> Unit,
    onOpenSyncSettings: () -> Unit,
) {
    val cap = LocalStudioColors.current
    var open by remember { mutableStateOf(false) }

    LaunchedEffect(open) {
        if (open) {
            onRequestRefresh()
        }
    }

    // Re-evaluate once when snapshot expires or crosses UTC reset (zero background polling)
    LaunchedEffect(overview?.expiresAt) {
        val exp = overview?.expiresAt ?: 0L
        if (exp > 0L) {
            delay((exp - System.currentTimeMillis()).coerceAtLeast(1_000L))
            if (open) onRequestRefresh()
        }
    }

    val level = overview?.level ?: "unknown"
    val isAlert = level == "critical" || level == "warning" || level == "notice"
    val tone = when (level) {
        "critical" -> cap.dangerRed
        "warning", "notice" -> cap.confidentialAmber
        "ok" -> cap.successGreen
        else -> cap.textMuted
    }
    val compact = overview?.compact?.ifBlank { "R2 —" } ?: "R2 —"
    val message = overview?.message?.ifBlank { "使用量を確認できます" } ?: "使用量を確認できます"
    val pillLabel = formatQuotaPillLabel(overview?.compact, isAlert)
    val pillBackground = if (isAlert) tone.copy(alpha = 0.14f) else cap.bgSurface
    val pillBorderColor = if (isAlert) tone else cap.borderSubtle
    val pillBorderWidth = if (isAlert) 1.dp else 0.8.dp
    val pillContentColor = when {
        isAlert -> tone
        level == "unknown" -> cap.textMuted
        else -> cap.textSecondary
    }
    val interactionSource = remember { MutableInteractionSource() }

    Box(
        modifier = Modifier
            .sizeIn(minWidth = 48.dp, minHeight = 48.dp)
            .semantics { contentDescription = "Cloudflare 無料枠 $compact。$message" }
            .clickable(
                interactionSource = interactionSource,
                indication = null,
                role = Role.Button,
                onClickLabel = "無料枠の詳細を表示",
            ) { open = true },
        contentAlignment = Alignment.Center,
    ) {
        Row(
            modifier = Modifier
                .heightIn(min = 28.dp)
                .clip(CircleShape)
                .background(pillBackground)
                .border(pillBorderWidth, pillBorderColor, CircleShape)
                .indication(interactionSource, ripple())
                .padding(horizontal = if (pillLabel != null) 9.dp else 7.dp, vertical = 4.dp),
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                imageVector = if (isAlert) Icons.Outlined.WarningAmber else Icons.Outlined.CloudQueue,
                contentDescription = null,
                tint = pillContentColor,
                modifier = Modifier.size(14.dp),
            )
            if (pillLabel != null) {
                Text(
                    text = pillLabel,
                    style = MaterialTheme.typography.labelSmall.copy(
                        fontSize = 11.5.sp,
                        lineHeight = 14.sp,
                        fontWeight = if (isAlert) FontWeight.SemiBold else FontWeight.Medium,
                        fontFeatureSettings = "tnum",
                    ),
                    color = pillContentColor,
                    maxLines = 1,
                    softWrap = false,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }

    if (!open) return

    ModalBottomSheet(
        onDismissRequest = { open = false },
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = cap.bgSurface,
        contentColor = cap.textPrimary,
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(start = 18.dp, end = 18.dp, bottom = 28.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = "Cloudflare 無料枠",
                    modifier = Modifier.weight(1f),
                    fontSize = 16.sp,
                    fontWeight = FontWeight.Bold,
                    color = cap.textPrimary,
                )
                TextButton(
                    onClick = {
                        open = false
                        onOpenSyncSettings()
                    },
                ) {
                    Text("全項目・設定 ›", fontSize = 12.5.sp, color = cap.accentPrimary)
                }
            }

            Text(
                text = message,
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(10.dp))
                    .background(tone.copy(alpha = 0.12f))
                    .padding(10.dp),
                fontSize = 12.5.sp,
                lineHeight = 18.sp,
                color = if (level == "critical") cap.dangerRed else cap.textPrimary,
            )

            val r2Bytes = overview?.r2StorageBytes
            val r2Limit = overview?.r2StorageLimitBytes ?: 10_000_000_000L
            SheetQuotaMeter(
                label = if (overview?.isEstimatedStorage == true) "R2 容量 (推定)" else "R2 容量",
                used = r2Bytes,
                limit = r2Limit,
                valueText = if (r2Bytes != null) "${formatCloudflareBytesJa(r2Bytes)} / 10 GB" else "未取得",
                barColor = if (isAlert) tone else cap.accentPrimary,
            )

            val classA = overview?.r2ClassAOps
            val classALimit = overview?.r2ClassALimitOps ?: 1_000_000L
            SheetQuotaMeter(
                label = "今月の Class A (書込)",
                used = classA,
                limit = classALimit,
                valueText = if (classA != null) {
                    String.format(Locale.JAPAN, "%,d / %,d 回", classA, classALimit)
                } else {
                    "未取得"
                },
                barColor = cap.accentPrimary,
            )

            val workers = overview?.workersRequestsToday
            val workersLimit = overview?.workersRequestsLimit ?: 100_000L
            SheetQuotaMeter(
                label = "本日の Workers",
                used = workers,
                limit = workersLimit,
                valueText = if (workers != null) {
                    String.format(Locale.JAPAN, "%,d / %,d 回", workers, workersLimit)
                } else {
                    "未取得"
                },
                barColor = cap.accentPrimary,
            )

            Text(
                text = "日次 09:00 JST · 月次 1日 09:00 JST リセット",
                fontSize = 11.sp,
                color = cap.textMuted,
            )

            val details = overview?.details.orEmpty()
            if (details.isNotEmpty()) {
                HorizontalDivider(color = cap.borderSubtle)
                details.forEach { (k, v) ->
                    SheetDetailRow(k, v)
                }
            }
        }
    }
}

@Composable
private fun SheetDetailRow(label: String, value: String) {
    val cap = LocalStudioColors.current
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(
            text = label,
            modifier = Modifier.weight(1f),
            fontSize = 12.sp,
            color = cap.textSecondary,
        )
        Text(
            text = value,
            modifier = Modifier.weight(1.3f),
            fontFamily = FontFamily.Monospace,
            fontSize = 11.5.sp,
            textAlign = TextAlign.End,
            color = cap.textPrimary,
        )
    }
}

@Composable
private fun SheetQuotaMeter(
    label: String,
    used: Long?,
    limit: Long,
    valueText: String,
    barColor: Color,
) {
    val cap = LocalStudioColors.current
    SheetDetailRow(label, valueText)
    if (used != null && limit > 0L) {
        val ratio = (used.toFloat() / limit.toFloat()).coerceIn(0f, 1f)
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(6.dp)
                .clip(RoundedCornerShape(3.dp))
                .background(cap.bgElevated),
        ) {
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
