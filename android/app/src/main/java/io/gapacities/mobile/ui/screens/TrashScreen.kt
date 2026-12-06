package io.gapacities.mobile.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Refresh
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import io.gapacities.mobile.data.ObjectSummaryUi
import io.gapacities.mobile.ui.StudioUiState
import io.gapacities.mobile.ui.components.StudioHeader
import io.gapacities.mobile.ui.components.StudioHeaderButton
import io.gapacities.mobile.ui.components.WorkspaceBadge
import io.gapacities.mobile.ui.currentTrash
import io.gapacities.mobile.ui.theme.LocalCapacitiesColors
import io.gapacities.mobile.ui.trashScope
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter

@Composable
internal fun TrashScreen(
    state: StudioUiState,
    onBack: () -> Unit,
    onLoadPage: (Boolean) -> Unit,
    onRestore: (String) -> Unit,
    onUnlockConfidential: () -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    val trash = state.currentTrash
    val scope = state.trashScope

    LaunchedEffect(scope, state.homeActivityRevision) {
        if (scope != null) onLoadPage(false)
    }

    Scaffold(
        containerColor = cap.bgCanvas,
        contentWindowInsets = WindowInsets(0, 0, 0, 0),
        topBar = {
            StudioHeader(
                onBack = onBack,
                center = {
                    Column(horizontalAlignment = Alignment.CenterHorizontally) {
                        Text("ゴミ箱", modifier = Modifier.semantics { heading() },
                            style = MaterialTheme.typography.titleMedium, color = cap.textPrimary)
                        state.activeSpace?.let { space ->
                            Text(space.name, style = MaterialTheme.typography.labelSmall, color = cap.textSecondary)
                        }
                    }
                },
                end = { StudioHeaderButton(Icons.Outlined.Refresh, "ゴミ箱を再読み込み", { onLoadPage(false) }) },
            )
        },
    ) { innerPadding ->
        LazyColumn(
            modifier = Modifier.fillMaxWidth().padding(innerPadding),
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            if (trash == null) {
                item { TrashStatus("読み込み中…") }
                return@LazyColumn
            }
            val restoring = trash.restoreRequest
            val loading = trash.pageRequest != null
            trash.restoreError?.let { message ->
                item { TrashStatus(message, isError = true) }
            }
            items(trash.rows, key = { it.id }) { row ->
                val locked = row.isConfidential && trash.scope.confidentialLocked
                TrashRow(
                    row = row,
                    locked = locked,
                    restoring = restoring?.objectId == row.id,
                    enabled = restoring == null && !loading,
                    onAction = if (locked) onUnlockConfidential else { { onRestore(row.id) } },
                )
            }
            val failed = trash.failedPage
            when {
                failed != null -> item {
                    TrashStatus("ゴミ箱を読み込めませんでした。", isError = true)
                    TextButton(onClick = { onLoadPage(failed.more) }) { Text("再試行") }
                }
                loading -> item { TrashStatus("読み込み中…") }
                trash.rows.isEmpty() -> item { TrashStatus("ゴミ箱は空です") }
                trash.hasMore -> item {
                    TextButton(enabled = restoring == null, onClick = { onLoadPage(true) }) { Text("さらに表示") }
                }
            }
        }
    }
}

@Composable
private fun TrashRow(
    row: ObjectSummaryUi,
    locked: Boolean,
    restoring: Boolean,
    enabled: Boolean,
    onAction: () -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    val shape = RoundedCornerShape(12.dp)
    val deletedAt = remember(row.deletedAt) { row.deletedAt?.let(::formatTrashDate) }
    Row(
        modifier = Modifier.fillMaxWidth().clip(shape).background(cap.bgSurface)
            .border(0.8.dp, cap.borderSubtle, shape).padding(horizontal = 10.dp, vertical = 6.dp),
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        WorkspaceBadge(if (locked) "lock" else row.icon ?: row.typeIcon, row.typeColor)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(
                if (locked) "機密オブジェクト" else row.title.ifBlank { "無題" },
                style = MaterialTheme.typography.bodyLarge,
                color = cap.textPrimary,
            )
            if (!locked) Text(row.typeName, style = MaterialTheme.typography.bodySmall, color = cap.textSecondary)
            deletedAt?.let { timestamp ->
                Text("削除 $timestamp", style = MaterialTheme.typography.bodySmall, color = cap.textSecondary)
            }
        }
        TextButton(enabled = enabled, onClick = onAction) {
            Text(when {
                restoring -> "復元中…"
                locked -> "機密を解錠"
                else -> "復元"
            })
        }
    }
}

@Composable
private fun TrashStatus(message: String, isError: Boolean = false) {
    val cap = LocalCapacitiesColors.current
    Text(
        message,
        modifier = Modifier.fillMaxWidth().padding(vertical = 8.dp).semantics { liveRegion = LiveRegionMode.Polite },
        style = MaterialTheme.typography.bodyMedium,
        color = if (isError) cap.dangerRed else cap.textSecondary,
    )
}

private fun formatTrashDate(raw: String): String = runCatching {
    Instant.parse(raw).atZone(ZoneId.systemDefault()).format(DateTimeFormatter.ofPattern("yyyy/MM/dd HH:mm"))
}.getOrDefault(raw)
