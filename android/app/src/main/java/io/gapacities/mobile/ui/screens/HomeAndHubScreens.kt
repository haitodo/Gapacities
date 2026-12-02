package io.gapacities.mobile.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.gapacities.mobile.data.*
import io.gapacities.mobile.ui.StudioUiState
import io.gapacities.mobile.ui.components.CapacitiesSheetDragHandle
import io.gapacities.mobile.ui.components.HardenedIncognitoEditText
import io.gapacities.mobile.ui.theme.LocalCapacitiesColors
import io.gapacities.mobile.ui.theme.resolveCapacitiesAccent
import java.time.LocalDate

@Composable
fun CapacitiesHomeScreen(
    state: StudioUiState,
    onOpenSpaceSwitcher: () -> Unit,
    onOpenSecurityAndSync: () -> Unit,
    onRequestBiometricStepUp: () -> Unit,
    onLockConfidential: () -> Unit,
    onSelectTypeFilter: (String?) -> Unit,
    onOpenObject: (String) -> Unit,
    onOpenTodayDailyNote: () -> Unit,
    onRunQuickSync: () -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    val space = state.activeSpace
    val sec = state.security
    val sync = state.syncStatus
    val tagMap = remember(state.tags) { state.tags.associateBy { it.id } }

    LazyColumn(
        modifier = Modifier
            .fillMaxSize()
            .background(cap.bgCanvas),
        contentPadding = PaddingValues(start = 18.dp, end = 18.dp, top = 12.dp, bottom = 104.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        // 1. Top Space Header + Confidential Shield + Sync & Security Pills
        item {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .statusBarsPadding(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Row(
                    modifier = Modifier
                        .clip(RoundedCornerShape(14.dp))
                        .background(cap.bgSurface)
                        .border(1.dp, cap.borderSubtle, RoundedCornerShape(14.dp))
                        .clickable { onOpenSpaceSwitcher() }
                        .padding(horizontal = 12.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(space?.icon ?: "🌌", fontSize = 18.sp)
                    Spacer(Modifier.width(8.dp))
                    Text(
                        text = space?.name ?: "Workspace",
                        fontSize = 15.sp,
                        fontWeight = FontWeight.Bold,
                        color = cap.textPrimary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Spacer(Modifier.width(4.dp))
                    Icon(
                        imageVector = Icons.Outlined.UnfoldMore,
                        contentDescription = null,
                        tint = cap.textMuted,
                        modifier = Modifier.size(16.dp),
                    )
                }

                Row(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    val confLocked = sec?.confidentialLocked != false
                    Row(
                        modifier = Modifier
                            .clip(RoundedCornerShape(20.dp))
                            .background(if (confLocked) cap.bgSurface else cap.confidentialAmberSoft)
                            .border(
                                1.dp,
                                if (confLocked) cap.borderSubtle else cap.confidentialAmber,
                                RoundedCornerShape(20.dp),
                            )
                            .clickable {
                                if (confLocked) onRequestBiometricStepUp() else onLockConfidential()
                            }
                            .padding(horizontal = 10.dp, vertical = 7.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Icon(
                            imageVector = if (confLocked) Icons.Outlined.Shield else Icons.Outlined.VerifiedUser,
                            contentDescription = "機密セッション",
                            tint = if (confLocked) cap.textSecondary else cap.confidentialAmber,
                            modifier = Modifier.size(16.dp),
                        )
                        Spacer(Modifier.width(4.dp))
                        Text(
                            text = if (confLocked) "機密ロック" else "機密解錠中",
                            fontSize = 11.sp,
                            fontWeight = FontWeight.SemiBold,
                            color = if (confLocked) cap.textSecondary else cap.confidentialAmber,
                        )
                    }

                    if (sync?.initialized == true) {
                        IconButton(
                            onClick = onRunQuickSync,
                            modifier = Modifier
                                .size(36.dp)
                                .clip(CircleShape)
                                .background(cap.bgSurface)
                                .border(1.dp, cap.borderSubtle, CircleShape),
                        ) {
                            Icon(
                                imageVector = Icons.Outlined.CloudSync,
                                contentDescription = "R2同期",
                                tint = if (sync.quarantinedReason != null) cap.dangerRed else cap.accentPrimary,
                                modifier = Modifier.size(18.dp),
                            )
                        }
                    }

                    IconButton(
                        onClick = onOpenSecurityAndSync,
                        modifier = Modifier
                            .size(36.dp)
                            .clip(CircleShape)
                            .background(cap.bgSurface)
                            .border(1.dp, cap.borderSubtle, CircleShape),
                    ) {
                        Icon(
                            imageVector = Icons.Outlined.Security,
                            contentDescription = "セキュリティ・R2同期設定",
                            tint = cap.textPrimary,
                            modifier = Modifier.size(18.dp),
                        )
                    }
                }
            }
        }

        // 2. Quick Today's Daily Note Card (Capacities Mobile Hero Entry)
        item {
            val today = remember { LocalDate.now().toString() }
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(18.dp))
                    .background(cap.bgSurface)
                    .border(1.dp, cap.borderSubtle, RoundedCornerShape(18.dp))
                    .clickable { onOpenTodayDailyNote() }
                    .padding(horizontal = 16.dp, vertical = 14.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    modifier = Modifier
                        .size(42.dp)
                        .clip(RoundedCornerShape(12.dp))
                        .background(cap.accentPrimarySoft),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        imageVector = Icons.Outlined.Today,
                        contentDescription = null,
                        tint = cap.accentPrimary,
                    )
                }
                Spacer(Modifier.width(14.dp))
                Column(Modifier.weight(1f)) {
                    Text(
                        text = "今日のデイリーノート",
                        fontSize = 15.sp,
                        fontWeight = FontWeight.SemiBold,
                        color = cap.textPrimary,
                    )
                    Text(
                        text = "$today ・ タップして思考・タスクを記録",
                        fontSize = 12.sp,
                        color = cap.textSecondary,
                    )
                }
                Icon(
                    imageVector = Icons.Outlined.ChevronRight,
                    contentDescription = null,
                    tint = cap.textMuted,
                )
            }
        }

        // 3. Deferred Confidential Sync Inbox Notice (when locked & confidential packs arrived)
        if ((sync?.pendingConfidentialInboxPacks ?: 0L) > 0L && sec?.confidentialLocked != false) {
            item {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(14.dp))
                        .background(cap.confidentialAmberSoft)
                        .border(1.dp, cap.confidentialAmber, RoundedCornerShape(14.dp))
                        .clickable { onRequestBiometricStepUp() }
                        .padding(12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(
                        imageVector = Icons.Outlined.LockClock,
                        contentDescription = null,
                        tint = cap.confidentialAmber,
                    )
                    Spacer(Modifier.width(10.dp))
                    Text(
                        text = "保留中の機密E2EEパックが ${sync?.pendingConfidentialInboxPacks} 件あります。タップして生体認証で復号反映します。",
                        fontSize = 12.sp,
                        color = cap.confidentialAmber,
                        modifier = Modifier.weight(1f),
                    )
                }
            }
        }

        // 4. Capacities Object Type Horizontal Filter Pills
        item {
            LazyRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                item {
                    val selected = state.selectedTypeFilterId == null
                    FilterChipPill(
                        icon = "📚",
                        label = "すべて",
                        count = null,
                        selected = selected,
                        accentColor = "blue",
                        onClick = { onSelectTypeFilter(null) },
                    )
                }
                items(state.objectTypes, key = { it.id }) { ot ->
                    FilterChipPill(
                        icon = ot.icon,
                        label = ot.name,
                        count = ot.objectCount,
                        selected = state.selectedTypeFilterId == ot.id,
                        accentColor = ot.color,
                        onClick = { onSelectTypeFilter(ot.id) },
                    )
                }
            }
        }

        // 5. Pinned Objects Carousel
        if (state.pinnedObjects.isNotEmpty() && state.selectedTypeFilterId == null) {
            item {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Icon(
                            imageVector = Icons.Outlined.PushPin,
                            contentDescription = null,
                            tint = cap.accentPrimary,
                            modifier = Modifier.size(15.dp),
                        )
                        Spacer(Modifier.width(6.dp))
                        Text(
                            text = "ピン留め",
                            fontSize = 13.sp,
                            fontWeight = FontWeight.SemiBold,
                            color = cap.textSecondary,
                        )
                    }
                    LazyRow(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                        items(state.pinnedObjects, key = { "pin_${it.id}" }) { obj ->
                            val ac = resolveCapacitiesAccent(obj.typeColor, cap.mode.isDark)
                            Column(
                                modifier = Modifier
                                    .width(190.dp)
                                    .clip(RoundedCornerShape(16.dp))
                                    .background(cap.bgSurface)
                                    .border(1.dp, cap.borderSubtle, RoundedCornerShape(16.dp))
                                    .clickable { onOpenObject(obj.id) }
                                    .padding(13.dp),
                                verticalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    Box(
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(6.dp))
                                            .background(ac.softBg)
                                            .padding(horizontal = 6.dp, vertical = 2.dp),
                                    ) {
                                        Text(
                                            text = "${obj.typeIcon} ${obj.typeName}",
                                            fontSize = 10.sp,
                                            color = ac.fg,
                                            fontWeight = FontWeight.Medium,
                                        )
                                    }
                                    if (obj.isConfidential) {
                                        Spacer(Modifier.width(6.dp))
                                        Icon(
                                            imageVector = Icons.Outlined.Lock,
                                            contentDescription = "機密",
                                            tint = cap.confidentialAmber,
                                            modifier = Modifier.size(13.dp),
                                        )
                                    }
                                }
                                Text(
                                    text = obj.title.ifBlank { "無題" },
                                    fontSize = 14.sp,
                                    fontWeight = FontWeight.SemiBold,
                                    color = cap.textPrimary,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Text(
                                    text = obj.excerpt.ifBlank { "内容なし" },
                                    fontSize = 12.sp,
                                    color = cap.textSecondary,
                                    maxLines = 2,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }
                    }
                }
            }
        }

        // 6. Object Stream (Recent or Filtered by ObjectType)
        item {
            val headerLabel = state.objectTypes
                .firstOrNull { it.id == state.selectedTypeFilterId }
                ?.pluralName
                ?: "最近のオブジェクト"
            Text(
                text = headerLabel,
                fontSize = 13.sp,
                fontWeight = FontWeight.SemiBold,
                color = cap.textSecondary,
            )
        }

        if (state.filteredObjects.isEmpty()) {
            item {
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(16.dp))
                        .background(cap.bgSurface)
                        .border(1.dp, cap.borderSubtle, RoundedCornerShape(16.dp))
                        .padding(28.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = "オブジェクトがまだありません。画面下の「＋」ボタン（長押しでタイプ選択）から作成できます。",
                        fontSize = 13.sp,
                        color = cap.textMuted,
                    )
                }
            }
        } else {
            items(state.filteredObjects, key = { it.id }) { obj ->
                CapacitiesObjectCard(
                    obj = obj,
                    tagMap = tagMap,
                    onClick = { onOpenObject(obj.id) },
                )
            }
        }
    }
}

@Composable
private fun FilterChipPill(
    icon: String,
    label: String,
    count: Long?,
    selected: Boolean,
    accentColor: String,
    onClick: () -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    val ac = resolveCapacitiesAccent(accentColor, cap.mode.isDark)
    Row(
        modifier = Modifier
            .clip(RoundedCornerShape(20.dp))
            .background(if (selected) ac.softBg else cap.bgSurface)
            .border(
                width = 1.dp,
                color = if (selected) ac.fg else cap.borderSubtle,
                shape = RoundedCornerShape(20.dp),
            )
            .clickable(onClick = onClick)
            .padding(horizontal = 12.dp, vertical = 7.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(icon, fontSize = 13.sp)
        Spacer(Modifier.width(5.dp))
        Text(
            text = label,
            fontSize = 12.sp,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
            color = if (selected) ac.fg else cap.textPrimary,
        )
        if (count != null) {
            Spacer(Modifier.width(5.dp))
            Text(
                text = count.toString(),
                fontSize = 11.sp,
                color = cap.textMuted,
            )
        }
    }
}

@Composable
fun CapacitiesObjectCard(
    obj: ObjectSummaryUi,
    tagMap: Map<String, TagUi>,
    onClick: () -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    val ac = resolveCapacitiesAccent(obj.typeColor, cap.mode.isDark)

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(16.dp))
            .background(cap.bgSurface)
            .border(1.dp, cap.borderSubtle, RoundedCornerShape(16.dp))
            .clickable(onClick = onClick)
            .padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(7.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    modifier = Modifier
                        .clip(RoundedCornerShape(7.dp))
                        .background(ac.softBg)
                        .padding(horizontal = 7.dp, vertical = 3.dp),
                ) {
                    Text(
                        text = "${obj.typeIcon} ${obj.typeName}",
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Medium,
                        color = ac.fg,
                    )
                }
                if (obj.isConfidential) {
                    Box(
                        modifier = Modifier
                            .clip(RoundedCornerShape(7.dp))
                            .background(cap.confidentialAmberSoft)
                            .padding(horizontal = 6.dp, vertical = 2.dp),
                    ) {
                        Text(
                            text = "🔒 機密",
                            fontSize = 10.sp,
                            fontWeight = FontWeight.SemiBold,
                            color = cap.confidentialAmber,
                        )
                    }
                }
            }
            if (obj.backlinkCount > 0L) {
                Text(
                    text = "⇄ ${obj.backlinkCount}",
                    fontSize = 11.sp,
                    color = cap.textMuted,
                )
            }
        }

        Text(
            text = "${obj.icon?.let { "$it " }.orEmpty()}${obj.title.ifBlank { "無題" }}",
            fontSize = 15.sp,
            fontWeight = FontWeight.SemiBold,
            color = cap.textPrimary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )

        if (obj.excerpt.isNotBlank()) {
            Text(
                text = obj.excerpt,
                fontSize = 13.sp,
                color = cap.textSecondary,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }

        if (obj.tagIds.isNotEmpty()) {
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                obj.tagIds.take(4).forEach { tid ->
                    val tag = tagMap[tid]
                    if (tag != null) {
                        val tac = resolveCapacitiesAccent(tag.color, cap.mode.isDark)
                        Box(
                            modifier = Modifier
                                .clip(RoundedCornerShape(6.dp))
                                .background(tac.softBg)
                                .padding(horizontal = 6.dp, vertical = 2.dp),
                        ) {
                            Text(
                                text = "#${tag.name}",
                                fontSize = 11.sp,
                                color = tac.fg,
                            )
                        }
                    }
                }
            }
        }
    }
}

// ============================================================================
// Calendar & Daily Notes Hub Screen
// ============================================================================

@Composable
fun CalendarAndDailyScreen(
    state: StudioUiState,
    onSelectDate: (String) -> Unit,
    onShiftMonth: (Long) -> Unit,
    onOpenOrCreateDailyNote: (String) -> Unit,
    onOpenObject: (String) -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    val tagMap = remember(state.tags) { state.tags.associateBy { it.id } }

    LazyColumn(
        modifier = Modifier
            .fillMaxSize()
            .background(cap.bgCanvas),
        contentPadding = PaddingValues(start = 18.dp, end = 18.dp, top = 12.dp, bottom = 104.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        item {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .statusBarsPadding(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = "カレンダー & デイリーノート",
                    fontSize = 18.sp,
                    fontWeight = FontWeight.Bold,
                    color = cap.textPrimary,
                )
                TextButton(onClick = { onSelectDate(LocalDate.now().toString()) }) {
                    Text("今日へ", color = cap.accentPrimary)
                }
            }
        }

        item {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(16.dp))
                    .background(cap.bgSurface)
                    .border(1.dp, cap.borderSubtle, RoundedCornerShape(16.dp))
                    .padding(horizontal = 10.dp, vertical = 6.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                IconButton(onClick = { onShiftMonth(-1L) }) {
                    Icon(Icons.Outlined.ChevronLeft, contentDescription = "前月", tint = cap.textPrimary)
                }
                Text(
                    text = state.calendarYearMonth,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.SemiBold,
                    color = cap.textPrimary,
                )
                IconButton(onClick = { onShiftMonth(1L) }) {
                    Icon(Icons.Outlined.ChevronRight, contentDescription = "翌月", tint = cap.textPrimary)
                }
            }
        }

        item {
            LazyRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                items(state.calendarDays, key = { it.date }) { d ->
                    val isSelected = d.date == state.selectedDate
                    val dayNumber = d.date.takeLast(2).removePrefix("0")
                    Column(
                        modifier = Modifier
                            .width(52.dp)
                            .clip(RoundedCornerShape(14.dp))
                            .background(if (isSelected) cap.accentPrimary else cap.bgSurface)
                            .border(
                                1.dp,
                                if (isSelected) cap.accentPrimary else cap.borderSubtle,
                                RoundedCornerShape(14.dp),
                            )
                            .clickable { onSelectDate(d.date) }
                            .padding(vertical = 10.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        Text(
                            text = dayNumber,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.Bold,
                            color = if (isSelected) {
                                if (cap.mode.isDark) Color(0xFF071326) else Color.White
                            } else cap.textPrimary,
                        )
                        Row(horizontalArrangement = Arrangement.spacedBy(3.dp)) {
                            if (d.hasDailyContent) {
                                Box(
                                    modifier = Modifier
                                        .size(5.dp)
                                        .clip(CircleShape)
                                        .background(if (isSelected) Color.White else cap.accentPrimary),
                                )
                            }
                            if (d.openTaskCount > 0) {
                                Box(
                                    modifier = Modifier
                                        .size(5.dp)
                                        .clip(CircleShape)
                                        .background(cap.confidentialAmber),
                                )
                            }
                        }
                    }
                }
            }
        }

        // Daily Note Entry for Selected Date
        item {
            val daily = state.selectedDayDetail?.dailyNote
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(18.dp))
                    .background(cap.bgSurface)
                    .border(1.dp, cap.borderSubtle, RoundedCornerShape(18.dp))
                    .clickable { onOpenOrCreateDailyNote(state.selectedDate) }
                    .padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = "📅 ${state.selectedDate} のデイリーノート",
                        fontSize = 15.sp,
                        fontWeight = FontWeight.Bold,
                        color = cap.textPrimary,
                    )
                    Text(
                        text = if (daily == null) "新規作成" else "エディタで開く",
                        fontSize = 12.sp,
                        color = cap.accentPrimary,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
                if (daily != null && daily.blocks.isNotEmpty()) {
                    daily.blocks.take(4).forEach { blk ->
                        if (blk.content.isNotBlank()) {
                            Text(
                                text = "• ${blk.content}",
                                fontSize = 13.sp,
                                color = cap.textSecondary,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                } else {
                    Text(
                        text = "この日の記録はまだありません。タップして書き始めましょう。",
                        fontSize = 13.sp,
                        color = cap.textMuted,
                    )
                }
            }
        }

        val createdList = state.selectedDayDetail?.createdToday.orEmpty()
        if (createdList.isNotEmpty()) {
            item {
                Text(
                    text = "この日に作成されたオブジェクト (${createdList.size})",
                    fontSize = 13.sp,
                    fontWeight = FontWeight.SemiBold,
                    color = cap.textSecondary,
                )
            }
            items(createdList, key = { "cal_created_${it.id}" }) { obj ->
                CapacitiesObjectCard(obj = obj, tagMap = tagMap, onClick = { onOpenObject(obj.id) })
            }
        }
    }
}

// ============================================================================
// Tasks Hub Screen
// ============================================================================

@Composable
fun TasksHubScreen(
    state: StudioUiState,
    onToggleFilterOnlyOpen: (Boolean) -> Unit,
    onToggleTask: (TaskItemUi) -> Unit,
    onOpenSourceObject: (String) -> Unit,
) {
    val cap = LocalCapacitiesColors.current

    LazyColumn(
        modifier = Modifier
            .fillMaxSize()
            .background(cap.bgCanvas),
        contentPadding = PaddingValues(start = 18.dp, end = 18.dp, top = 12.dp, bottom = 104.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        item {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .statusBarsPadding(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = "タスク管理",
                    fontSize = 18.sp,
                    fontWeight = FontWeight.Bold,
                    color = cap.textPrimary,
                )
                Row(
                    modifier = Modifier
                        .clip(RoundedCornerShape(12.dp))
                        .background(cap.bgSurface)
                        .border(1.dp, cap.borderSubtle, RoundedCornerShape(12.dp))
                        .padding(3.dp),
                ) {
                    FilterTabSmall(
                        text = "未完了",
                        selected = state.tasksOnlyOpen,
                        onClick = { onToggleFilterOnlyOpen(true) },
                    )
                    FilterTabSmall(
                        text = "すべて",
                        selected = !state.tasksOnlyOpen,
                        onClick = { onToggleFilterOnlyOpen(false) },
                    )
                }
            }
        }

        if (state.tasks.isEmpty()) {
            item {
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(16.dp))
                        .background(cap.bgSurface)
                        .border(1.dp, cap.borderSubtle, RoundedCornerShape(16.dp))
                        .padding(28.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = if (state.tasksOnlyOpen) "未完了のタスクはありません 🎉" else "タスクがまだ登録されていません。",
                        fontSize = 13.sp,
                        color = cap.textMuted,
                    )
                }
            }
        } else {
            items(state.tasks, key = { it.id }) { task ->
                val ac = resolveCapacitiesAccent(task.objectTypeColor, cap.mode.isDark)
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(14.dp))
                        .background(cap.bgSurface)
                        .border(1.dp, cap.borderSubtle, RoundedCornerShape(14.dp))
                        .padding(horizontal = 12.dp, vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Checkbox(
                        checked = task.completed,
                        onCheckedChange = { onToggleTask(task) },
                    )
                    Spacer(Modifier.width(8.dp))
                    Column(
                        modifier = Modifier
                            .weight(1f)
                            .clickable { onOpenSourceObject(task.objectId) },
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        Text(
                            text = task.text.ifBlank { task.objectTitle },
                            fontSize = 14.sp,
                            color = if (task.completed) cap.textMuted else cap.textPrimary,
                            textDecoration = if (task.completed) TextDecoration.LineThrough else TextDecoration.None,
                        )
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(
                                text = "${task.objectTypeIcon} ${task.objectTitle.ifBlank { "無題" }}",
                                fontSize = 11.sp,
                                color = ac.fg,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            task.dueDate?.let { due ->
                                Text(
                                    text = "期限: $due",
                                    fontSize = 11.sp,
                                    color = cap.confidentialAmber,
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun FilterTabSmall(text: String, selected: Boolean, onClick: () -> Unit) {
    val cap = LocalCapacitiesColors.current
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(9.dp))
            .background(if (selected) cap.accentPrimarySoft else Color.Transparent)
            .clickable(onClick = onClick)
            .padding(horizontal = 12.dp, vertical = 6.dp),
    ) {
        Text(
            text = text,
            fontSize = 12.sp,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
            color = if (selected) cap.accentPrimary else cap.textSecondary,
        )
    }
}

// ============================================================================
// Offline Triple-FTS5 Search Sheet
// ============================================================================

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SearchPaletteBottomSheet(
    query: String,
    hits: List<SearchHitUi>,
    onQueryChange: (String) -> Unit,
    onSelectObject: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    val cap = LocalCapacitiesColors.current

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        containerColor = cap.bgSurface,
        dragHandle = { CapacitiesSheetDragHandle() },
        shape = RoundedCornerShape(topStart = 24.dp, topEnd = 24.dp),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .navigationBarsPadding()
                .imePadding()
                .padding(horizontal = 18.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(14.dp))
                    .background(cap.bgElevated)
                    .border(1.dp, cap.borderSubtle, RoundedCornerShape(14.dp))
                    .padding(horizontal = 12.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(
                    imageVector = Icons.Outlined.Search,
                    contentDescription = null,
                    tint = cap.accentPrimary,
                )
                Spacer(Modifier.width(8.dp))
                Box(Modifier.weight(1f)) {
                    HardenedIncognitoEditText(
                        value = query,
                        onValueChange = onQueryChange,
                        hint = "オフライン暗号化FTS5検索（タイトル・ブロック・タグ）...",
                        textColor = cap.textPrimary,
                        hintColor = cap.textMuted,
                        singleLine = true,
                    )
                }
            }

            LazyColumn(
                modifier = Modifier.heightIn(max = 380.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (query.isNotBlank() && hits.isEmpty()) {
                    item {
                        Text(
                            text = "一致するオブジェクトが見つかりませんでした。",
                            fontSize = 13.sp,
                            color = cap.textMuted,
                            modifier = Modifier.padding(vertical = 18.dp),
                        )
                    }
                }
                items(hits, key = { it.objectId }) { hit ->
                    val ac = resolveCapacitiesAccent(hit.typeColor, cap.mode.isDark)
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(12.dp))
                            .background(cap.bgElevated)
                            .clickable { onSelectObject(hit.objectId) }
                            .padding(12.dp),
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(
                                text = "${hit.typeIcon} ${hit.typeName}",
                                fontSize = 11.sp,
                                color = ac.fg,
                                fontWeight = FontWeight.Medium,
                            )
                        }
                        Text(
                            text = hit.title.ifBlank { "無題" },
                            fontSize = 14.sp,
                            fontWeight = FontWeight.SemiBold,
                            color = cap.textPrimary,
                        )
                        if (hit.snippet.isNotBlank()) {
                            Text(
                                text = hit.snippet.replace("<b>", "").replace("</b>", ""),
                                fontSize = 12.sp,
                                color = cap.textSecondary,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                }
            }
            Spacer(Modifier.height(10.dp))
        }
    }
}
