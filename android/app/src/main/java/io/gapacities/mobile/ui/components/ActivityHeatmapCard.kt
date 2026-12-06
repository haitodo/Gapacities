package io.gapacities.mobile.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Check
import androidx.compose.material.icons.outlined.Palette
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import io.gapacities.mobile.data.ActivityHeatmapCell
import io.gapacities.mobile.data.ActivityHeatmapGrid
import io.gapacities.mobile.data.HeatmapMode
import io.gapacities.mobile.data.HomeActivity
import io.gapacities.mobile.data.buildActivityHeatmap
import io.gapacities.mobile.ui.theme.LocalCapacitiesColors
import io.gapacities.mobile.ui.theme.resolveCapacitiesAccent
import java.time.LocalDate
import java.time.format.DateTimeFormatter
import java.util.Locale

private val cellSize = 30.dp
private val weekdayWidth = 24.dp
private val monthLabelHeight = 18.dp
private val dayDescription = DateTimeFormatter.ofPattern("yyyy年M月d日（E）", Locale.JAPANESE)
private val cellShape = RoundedCornerShape(4.dp)
private val modeLabels = listOf("すべて", "新規作成", "更新")
private val heatmapColors = listOf(
    null to "テーマの色",
    "purple" to "紫",
    "blue" to "青",
    "teal" to "青緑",
    "green" to "緑",
    "amber" to "琥珀",
    "orange" to "オレンジ",
    "rose" to "ローズ",
)

@Composable
internal fun ActivityHeatmapCard(
    activity: HomeActivity?,
    loadFailed: Boolean,
    onRetry: () -> Unit,
    onOpenDay: (LocalDate, Boolean) -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    val shape = RoundedCornerShape(14.dp)
    var mode by rememberSaveable { mutableStateOf(HeatmapMode.All) }
    var selectedYear by rememberSaveable { mutableStateOf<Int?>(null) }
    var selectedColor by rememberSaveable { mutableStateOf<String?>(null) }
    var showYears by remember { mutableStateOf(false) }
    var showColors by remember { mutableStateOf(false) }
    val year = selectedYear?.takeIf { activity?.availableYears?.contains(it) == true }
    val accent = selectedColor?.let { resolveCapacitiesAccent(it, cap.mode.isDark).fg } ?: cap.accentPrimary

    Column(
        modifier = Modifier.fillMaxWidth().padding(top = 12.dp).clip(shape)
            .background(cap.bgSurface).border(0.8.dp, cap.borderSubtle, shape)
            .padding(12.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                "アクティビティ",
                modifier = Modifier.weight(1f).semantics { heading() },
                style = MaterialTheme.typography.titleMedium,
                color = cap.textPrimary,
            )
            if (activity != null) {
                Box {
                    TextButton(onClick = { showYears = true }) { Text(year?.let { "${it}年" } ?: "直近1年") }
                    DropdownMenu(expanded = showYears, onDismissRequest = { showYears = false }) {
                        DropdownMenuItem(
                            text = { Text("直近1年") },
                            onClick = {
                                selectedYear = null
                                showYears = false
                            },
                        )
                        activity.availableYears.forEach { availableYear ->
                            DropdownMenuItem(
                                text = { Text("${availableYear}年") },
                                onClick = {
                                    selectedYear = availableYear
                                    showYears = false
                                },
                            )
                        }
                    }
                }
                Box {
                    IconButton(onClick = { showColors = true }) {
                        Icon(Icons.Outlined.Palette, "ヒートマップの色を選択", tint = accent)
                    }
                    DropdownMenu(expanded = showColors, onDismissRequest = { showColors = false }) {
                        heatmapColors.forEach { (color, label) ->
                            val swatch = color?.let { resolveCapacitiesAccent(it, cap.mode.isDark).fg } ?: cap.accentPrimary
                            DropdownMenuItem(
                                text = { Text(label) },
                                leadingIcon = { Box(Modifier.size(16.dp).background(swatch, CircleShape)) },
                                trailingIcon = {
                                    if (selectedColor == color) Icon(Icons.Outlined.Check, "選択中")
                                },
                                onClick = {
                                    selectedColor = color
                                    showColors = false
                                },
                            )
                        }
                    }
                }
            }
        }
        if (activity != null) {
            val grid = remember(activity, mode, year) {
                buildActivityHeatmap(activity.days, activity.today, mode, year)
            }
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                HeatmapMode.entries.forEach { filter ->
                    FilterChip(
                        selected = mode == filter,
                        onClick = { mode = filter },
                        label = { Text(modeLabels[filter.ordinal]) },
                    )
                }
            }
            val summary = when (mode) {
                HeatmapMode.All -> "${grid.activeDayCount}日アクティブ"
                HeatmapMode.Created -> "${grid.activeDayCount}日間に${grid.totalValue}件を作成"
                HeatmapMode.Updated -> "${grid.activeDayCount}日間に${grid.totalValue}回の更新"
            }
            Text(summary, style = MaterialTheme.typography.bodySmall, color = cap.textSecondary)
            Spacer(Modifier.height(8.dp))
            key(year, activity.today) {
                ActivityGrid(grid, activity.today, year, mode, accent, onOpenDay)
            }
            Row(
                modifier = Modifier.fillMaxWidth().padding(top = 8.dp),
                horizontalArrangement = Arrangement.spacedBy(4.dp, Alignment.End),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("少", style = MaterialTheme.typography.labelSmall, color = cap.textSecondary)
                for (level in 0..4) {
                    Box(Modifier.size(10.dp).background(activityColor(level, accent), cellShape))
                }
                Text("多", style = MaterialTheme.typography.labelSmall, color = cap.textSecondary)
            }
        } else if (!loadFailed) {
            Text("アクティビティを読み込み中", style = MaterialTheme.typography.bodySmall, color = cap.textSecondary)
        }
        if (loadFailed) {
            TextButton(onClick = onRetry) { Text("アクティビティを再読み込み") }
        }
    }
}

@Composable
private fun ActivityGrid(
    grid: ActivityHeatmapGrid,
    today: LocalDate,
    year: Int?,
    mode: HeatmapMode,
    accent: Color,
    onOpenDay: (LocalDate, Boolean) -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val visibleWeeks = ((maxWidth - weekdayWidth).value / cellSize.value).toInt().coerceAtLeast(1)
        val todayWeek = grid.weeks.indexOfFirst { week -> week.any { it.date == today && it.isInteractive } }
        val firstWeek = if (year == null || year == today.year) {
            (todayWeek - visibleWeeks + 1).coerceAtLeast(0)
        } else {
            0
        }
        val scrollState = rememberLazyListState(initialFirstVisibleItemIndex = firstWeek)
        Row {
            Column(Modifier.width(weekdayWidth)) {
                Spacer(Modifier.height(monthLabelHeight))
                listOf("日", "月", "火", "水", "木", "金", "土").forEach { label ->
                    Box(Modifier.height(cellSize), contentAlignment = Alignment.CenterStart) {
                        Text(label, style = MaterialTheme.typography.labelSmall, color = cap.textSecondary)
                    }
                }
            }
            LazyRow(state = scrollState, modifier = Modifier.weight(1f)) {
                itemsIndexed(grid.weeks) { index, week ->
                    val firstInMonth = week.firstOrNull { !it.isOutside && it.date.dayOfMonth == 1 }
                        ?: if (index == 0) week.firstOrNull { !it.isOutside } else null
                    Column(Modifier.width(cellSize), horizontalAlignment = Alignment.CenterHorizontally) {
                        Box(Modifier.height(monthLabelHeight), contentAlignment = Alignment.Center) {
                            firstInMonth?.let {
                                Text(
                                    "${it.date.monthValue}月",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = cap.textSecondary,
                                    maxLines = 1,
                                )
                            }
                        }
                        week.forEach { cell ->
                            ActivityCell(cell, today, mode, accent, onOpenDay)
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun ActivityCell(
    cell: ActivityHeatmapCell,
    today: LocalDate,
    mode: HeatmapMode,
    accent: Color,
    onOpenDay: (LocalDate, Boolean) -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    val tap = if (cell.isInteractive) {
        val description = buildList {
            add(cell.date.format(dayDescription))
            val activity = cell.activity
            if (activity != null) {
                if (activity.createdCount > 0) add("新規作成${activity.createdCount}件")
                if (activity.updatedCount > 0) add("更新${activity.updatedCount}回")
                if (activity.dailyHasContent) add("日誌あり")
                else if (activity.hasDailyNote) add("空の日誌あり")
            } else {
                add("記録なし")
            }
        }.joinToString("、")
        Modifier.semantics { contentDescription = description }
            .clickable(role = Role.Button, onClickLabel = "この日をカレンダーで開く") {
                onOpenDay(cell.date, cell.opensCreated(mode))
            }
    } else {
        Modifier
    }
    Box(Modifier.size(cellSize).then(tap), contentAlignment = Alignment.Center) {
        if (!cell.isOutside) {
            val fill = if (cell.isFuture) cap.bgElevated.copy(alpha = 0.45f) else activityColor(cell.level, accent)
            val edge = if (cell.date == today) accent else cap.borderSubtle
            Box(Modifier.size(18.dp).background(fill, cellShape).border(0.8.dp, edge, cellShape))
        }
    }
}

@Composable
private fun activityColor(level: Int, accent: Color): Color {
    val cap = LocalCapacitiesColors.current
    val fraction = when (level) {
        1 -> 0.22f
        2 -> 0.42f
        3 -> 0.68f
        4 -> 1f
        else -> 0f
    }
    return lerp(cap.bgElevated, accent, fraction)
}
