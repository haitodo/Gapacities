package io.gapacities.mobile.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.ChevronRight
import androidx.compose.material.icons.outlined.LockClock
import androidx.compose.material3.Checkbox
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.gapacities.mobile.data.HomeDashboard
import io.gapacities.mobile.data.TaskItemUi
import io.gapacities.mobile.ui.StudioUiState
import io.gapacities.mobile.ui.components.ActivityHeatmapCard
import io.gapacities.mobile.ui.components.WorkspaceBadge
import io.gapacities.mobile.ui.theme.LocalCapacitiesColors
import java.text.NumberFormat
import java.time.LocalDate
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlinx.coroutines.CancellationException

private val homeDateLabel = DateTimeFormatter.ofPattern("M月d日（E）", Locale.JAPANESE)

@Composable
internal fun WorkspaceHomeDashboard(
    state: StudioUiState,
    loadDashboard: suspend (String, LocalDate) -> HomeDashboard,
    onOpenTodayDailyNote: () -> Unit,
    onOpenActivityDay: (LocalDate, Boolean) -> Unit,
    onOpenCreate: () -> Unit,
    onOpenObject: (String) -> Unit,
    onOpenTasks: () -> Unit,
    onToggleTask: (TaskItemUi) -> Unit,
    onRequestBiometricStepUp: () -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    val spaceId = state.activeSpace?.id
    val confidentialUnlocked = state.security?.confidentialLocked == false
    val today = LocalDate.now()
    val pendingConfidential = state.syncStatus?.pendingConfidentialInboxPacks ?: 0L
    var dashboard by remember(spaceId, confidentialUnlocked, today) { mutableStateOf<HomeDashboard?>(null) }
    var loadFailed by remember(spaceId, confidentialUnlocked, today) { mutableStateOf(false) }
    var retry by remember { mutableIntStateOf(0) }
    var showCreated by rememberSaveable { mutableStateOf(false) }

    LaunchedEffect(spaceId, confidentialUnlocked, today, state.homeActivityRevision, retry) {
        if (spaceId == null) return@LaunchedEffect
        loadFailed = false
        try {
            dashboard = loadDashboard(spaceId, today)
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            loadFailed = true
        }
    }

    val data = dashboard
    LazyColumn(
        contentPadding = PaddingValues(start = 14.dp, end = 14.dp, top = 7.dp, bottom = 20.dp),
    ) {
        item {
            val shape = RoundedCornerShape(14.dp)
            Row(
                modifier = Modifier.fillMaxWidth().clip(shape).background(cap.bgSurface)
                    .border(0.8.dp, cap.borderSubtle, shape)
                    .clickable(role = Role.Button, onClick = onOpenTodayDailyNote)
                    .padding(horizontal = 12.dp, vertical = 10.dp),
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                WorkspaceBadge("calendar", "slate")
                Column(Modifier.weight(1f)) {
                    Text(
                        if (data?.todayDailyHasContent == true) "今日の日誌の続きを書く" else "今日の日誌",
                        style = MaterialTheme.typography.titleMedium,
                        color = cap.textPrimary,
                    )
                    Text(today.format(homeDateLabel), style = MaterialTheme.typography.bodySmall, color = cap.textSecondary)
                }
                Icon(Icons.Outlined.ChevronRight, null, tint = cap.textSecondary, modifier = Modifier.size(20.dp))
            }
            TextButton(onClick = onOpenCreate) {
                Icon(Icons.Outlined.Add, null, modifier = Modifier.size(18.dp))
                Text("オブジェクトを作成", modifier = Modifier.padding(start = 6.dp))
            }
        }
        if (pendingConfidential > 0L && !confidentialUnlocked) {
            item {
                TextButton(onClick = onRequestBiometricStepUp) {
                    Icon(Icons.Outlined.LockClock, null, tint = cap.confidentialAmber)
                    Text(
                        "保留中の機密データ ${pendingConfidential}件を反映",
                        modifier = Modifier.padding(start = 8.dp),
                        color = cap.confidentialAmber,
                    )
                }
            }
        }
        if (spaceId != null) {
            item(key = "activity_$spaceId") {
                ActivityHeatmapCard(
                    activity = data?.activity,
                    loadFailed = loadFailed,
                    onRetry = { retry++ },
                    onOpenDay = onOpenActivityDay,
                )
            }
        }
        if (data != null) {
            item { HomeStatistics(data, onOpenTasks) }
            item {
                WorkspaceHeading("最近のオブジェクト")
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    FilterChip(selected = !showCreated, onClick = { showCreated = false }, label = { Text("最近更新") })
                    FilterChip(selected = showCreated, onClick = { showCreated = true }, label = { Text("最近作成") })
                }
            }
            val recent = if (showCreated) data.recentCreated else data.recentUpdated
            if (recent.isEmpty()) {
                item { WorkspaceMessage("表示するオブジェクトはありません") }
            }
            items(recent.take(6), key = { "recent_${it.id}" }) { obj ->
                WorkspaceObjectRow(obj, compact = true) { onOpenObject(obj.id) }
            }
            if (data.openTasks.isNotEmpty()) {
                item { WorkspaceHeading("未完了のタスク") }
                items(data.openTasks, key = { "task_${it.id}" }) { task ->
                    Row(
                        modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp)
                            .clip(RoundedCornerShape(8.dp))
                            .clickable(role = Role.Button) { onOpenObject(task.objectId) }
                            .padding(horizontal = 12.dp, vertical = 5.dp),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Checkbox(checked = task.completed, onCheckedChange = { onToggleTask(task) })
                        Column(Modifier.weight(1f)) {
                            Text(
                                task.text.ifBlank { task.objectTitle.ifBlank { "無題" } },
                                color = cap.textPrimary,
                                style = MaterialTheme.typography.bodyMedium,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                            task.dueDate?.let { date ->
                                Text("期限 $date", color = cap.textSecondary, style = MaterialTheme.typography.bodySmall)
                            }
                        }
                        Icon(Icons.Outlined.ChevronRight, null, tint = cap.textSecondary, modifier = Modifier.size(16.dp))
                    }
                }
            }
            if (data.onThisDay.isNotEmpty()) {
                item { WorkspaceHeading("過去のこの日") }
                items(data.onThisDay, key = { "memory_${it.objectSummary.id}" }) { memory ->
                    Text(
                        memory.label,
                        modifier = Modifier.padding(start = 12.dp, top = 5.dp),
                        style = MaterialTheme.typography.labelMedium,
                        color = cap.textSecondary,
                    )
                    WorkspaceObjectRow(memory.objectSummary, compact = true) { onOpenObject(memory.objectSummary.id) }
                }
            }
            data.rediscover?.let { obj ->
                item {
                    WorkspaceHeading("再発見")
                    WorkspaceObjectRow(obj) { onOpenObject(obj.id) }
                }
            }
        }
    }
}

@Composable
private fun HomeStatistics(data: HomeDashboard, onOpenTasks: () -> Unit) {
    val numbers = remember { NumberFormat.getIntegerInstance(Locale.JAPAN) }
    WorkspaceHeading("活動の概要")
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            HomeStatCard(
                "連続活動", "${numbers.format(data.currentStreak)}日",
                "最長 ${numbers.format(data.longestStreak)}日\n直近1年に ${numbers.format(data.activeDaysLastYear)}日",
                Modifier.weight(1f),
            )
            HomeStatCard(
                "オブジェクト", numbers.format(data.totalObjects),
                "今週 +${numbers.format(data.createdThisWeek)}件\n今月 +${numbers.format(data.createdThisMonth)}件",
                Modifier.weight(1f),
            )
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            HomeStatCard(
                "執筆量", "${numbers.format(data.totalWords)}語", "リンク ${numbers.format(data.totalLinks)}件",
                Modifier.weight(1f),
            )
            HomeStatCard(
                "未完了タスク", "${numbers.format(data.openTaskCount)}件",
                "期限が今日まで ${numbers.format(data.dueTodayTaskCount)}件",
                Modifier.weight(1f),
                onClick = onOpenTasks,
            )
        }
    }
}

@Composable
private fun HomeStatCard(label: String, value: String, detail: String, modifier: Modifier, onClick: (() -> Unit)? = null) {
    val cap = LocalCapacitiesColors.current
    val shape = RoundedCornerShape(12.dp)
    val action = if (onClick != null) Modifier.clickable(role = Role.Button, onClick = onClick) else Modifier
    Column(
        modifier.clip(shape).background(cap.bgSurface).border(0.8.dp, cap.borderSubtle, shape)
            .then(action).padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(label, Modifier.weight(1f), style = MaterialTheme.typography.labelMedium, color = cap.textSecondary)
            if (onClick != null) Icon(Icons.Outlined.ChevronRight, null, Modifier.size(16.dp), tint = cap.textSecondary)
        }
        Text(value, style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.Bold, color = cap.textPrimary)
        Text(detail, style = MaterialTheme.typography.bodySmall, color = cap.textSecondary)
    }
}
