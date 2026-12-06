package io.gapacities.mobile.ui.screens

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.Backspace
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.gapacities.mobile.data.*
import io.gapacities.mobile.ui.CalendarPanel
import io.gapacities.mobile.ui.StudioUiState
import io.gapacities.mobile.ui.TypeListLoadStatus
import io.gapacities.mobile.ui.currentCalendarRead
import io.gapacities.mobile.ui.currentTypeListRead
import io.gapacities.mobile.ui.components.ActivityHeatmapCard
import io.gapacities.mobile.ui.components.HardenedIncognitoEditText
import io.gapacities.mobile.ui.components.StudioHeader
import io.gapacities.mobile.ui.components.StudioHeaderButton
import io.gapacities.mobile.ui.components.StudioIcons
import io.gapacities.mobile.ui.components.StudioMode
import io.gapacities.mobile.ui.components.StudioModePicker
import io.gapacities.mobile.ui.components.studioChrome
import io.gapacities.mobile.ui.components.WorkspaceBadge
import io.gapacities.mobile.ui.components.WorkspaceGlyph
import io.gapacities.mobile.ui.theme.LocalCapacitiesColors
import io.gapacities.mobile.ui.theme.resolveCapacitiesAccent
import java.time.LocalDate
import java.time.YearMonth
import java.time.format.DateTimeFormatter
import java.time.temporal.IsoFields
import java.util.Locale
import kotlinx.coroutines.CancellationException

private val dayLabel = DateTimeFormatter.ofPattern("M月d日（E）", Locale.JAPANESE)
private val weekdayLabel = DateTimeFormatter.ofPattern("E", Locale.JAPANESE)

@Composable
internal fun SpaceHomeScreen(
    state: StudioUiState,
    onOpenSpaceSwitcher: () -> Unit,
    onOpenSecurityAndSync: () -> Unit,
    onOpenTrash: () -> Unit,
    onRequestBiometricStepUp: () -> Unit,
    onLockConfidential: () -> Unit,
    onSelectTypeFilter: (String?) -> Unit,
    onMoveTypePage: (Int) -> Unit,
    onRetryTypePage: () -> Unit,
    onOpenObject: (String) -> Unit,
    onOpenTodayDailyNote: () -> Unit,
    loadActivity: suspend (String, LocalDate) -> HomeActivity,
    onOpenActivityDay: (LocalDate, Boolean) -> Unit,
    onRunQuickSync: () -> Unit,
    onOpenCreate: () -> Unit,
    onToggleTheme: () -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    val space = state.activeSpace
    val activeType = state.objectTypes.firstOrNull { it.id == state.selectedTypeFilterId }
    val homeListState = rememberLazyListState()
    val isConfidentialUnlocked = state.security?.confidentialLocked == false
    val today = LocalDate.now()
    val sync = state.syncStatus
    val pendingConfidential = sync?.pendingConfidentialInboxPacks ?: 0L
    var showSettingsMenu by remember { mutableStateOf(false) }
    var activity by remember(space?.id, isConfidentialUnlocked) { mutableStateOf<HomeActivity?>(null) }
    var activityLoadFailed by remember(space?.id, isConfidentialUnlocked) { mutableStateOf(false) }
    var activityRetry by remember { mutableIntStateOf(0) }

    LaunchedEffect(space?.id, activeType?.id, state.homeActivityRevision, isConfidentialUnlocked, today, activityRetry) {
        if (space == null || activeType != null) return@LaunchedEffect
        activityLoadFailed = false
        try {
            activity = loadActivity(space.id, today)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            activityLoadFailed = true
        }
    }

    BackHandler(enabled = activeType != null) { onSelectTypeFilter(null) }

    Column(Modifier.fillMaxSize().statusBarsPadding()) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(start = 12.dp, end = 12.dp, top = 10.dp, bottom = 6.dp)
                .heightIn(min = 48.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (activeType == null) {
                Box(Modifier.weight(1f)) {
                    Row(
                        modifier = Modifier
                            .heightIn(min = 48.dp)
                            .studioChrome()
                            .clickable(role = Role.Button, onClickLabel = "スペースを切り替え", onClick = onOpenSpaceSwitcher)
                            .padding(start = 7.dp, end = 10.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        space?.let { WorkspaceBadge(it.icon, it.color, size = 30.dp) }
                        Text(
                            space?.name ?: "Gapacities",
                            color = cap.textPrimary,
                            style = MaterialTheme.typography.labelLarge,
                            fontWeight = FontWeight.Bold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false),
                        )
                        Icon(Icons.Outlined.UnfoldMore, null, tint = cap.textSecondary, modifier = Modifier.size(17.dp))
                    }
                }
                Row(
                    modifier = Modifier.studioChrome(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    StudioHeaderButton(
                        if (cap.mode.isDark) StudioIcons.Sun else Icons.Outlined.DarkMode,
                        if (cap.mode.isDark) "ライトテーマに切り替え" else "ダークテーマに切り替え",
                        onClick = onToggleTheme,
                        framed = false,
                    )
                    VerticalDivider(Modifier.height(20.dp), color = cap.borderSubtle)
                    Box {
                        StudioHeaderButton(
                            Icons.Outlined.Settings, "設定メニュー",
                            onClick = { showSettingsMenu = true },
                            tint = if (isConfidentialUnlocked) cap.confidentialAmber else cap.textPrimary,
                            framed = false,
                            iconSize = 21.dp,
                        )
                        DropdownMenu(expanded = showSettingsMenu, onDismissRequest = { showSettingsMenu = false }) {
                            DropdownMenuItem(
                                text = { Text("ゴミ箱") },
                                leadingIcon = { Icon(Icons.Outlined.DeleteOutline, null) },
                                onClick = {
                                    showSettingsMenu = false
                                    onOpenTrash()
                                },
                            )
                            DropdownMenuItem(
                                text = { Text("セキュリティ・R2同期設定") },
                                leadingIcon = { Icon(Icons.Outlined.Security, null) },
                                onClick = {
                                    showSettingsMenu = false
                                    onOpenSecurityAndSync()
                                },
                            )
                            DropdownMenuItem(
                                text = { Text(if (isConfidentialUnlocked) "機密セッションをロック" else "機密セッションを解錠") },
                                leadingIcon = { Icon(if (isConfidentialUnlocked) Icons.Outlined.LockOpen else Icons.Outlined.Lock, null) },
                                onClick = {
                                    showSettingsMenu = false
                                    if (isConfidentialUnlocked) onLockConfidential() else onRequestBiometricStepUp()
                                },
                            )
                            if (sync?.initialized == true) {
                                DropdownMenuItem(
                                    text = { Text("今すぐ同期") },
                                    leadingIcon = { Icon(Icons.Outlined.CloudSync, null) },
                                    onClick = {
                                        showSettingsMenu = false
                                        onRunQuickSync()
                                    },
                                )
                            }
                        }
                    }
                }
            } else {
                StudioHeaderButton(
                    StudioIcons.Back, "スペースに戻る",
                    onClick = { onSelectTypeFilter(null) }, iconSize = 24.dp,
                )
                WorkspaceBadge(activeType.icon, activeType.color)
                Text(
                    activeType.pluralName.ifBlank { activeType.name },
                    modifier = Modifier.weight(1f).padding(horizontal = 10.dp).semantics { heading() },
                    style = MaterialTheme.typography.titleMedium,
                    color = cap.textPrimary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        if (activeType != null) {
            val read = state.currentTypeListRead
            val page = read?.page
            val loading = read == null || read.status == TypeListLoadStatus.Loading
            if (page != null && page.objects.isNotEmpty()) {
                Row(
                    Modifier.fillMaxWidth().padding(horizontal = 16.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    TextButton(onClick = { onMoveTypePage(-1) }, enabled = !loading && page.index > 0) {
                        Text("前へ")
                    }
                    Text("${page.index.toLong() + 1}ページ", color = cap.textPrimary, style = MaterialTheme.typography.labelLarge)
                    TextButton(onClick = { onMoveTypePage(1) }, enabled = !loading && page.hasNext) {
                        Text("次へ")
                    }
                }
            }
            if (loading) LinearProgressIndicator(Modifier.fillMaxWidth())
            if (read?.status == TypeListLoadStatus.Failed) {
                Row(
                    Modifier.fillMaxWidth().padding(horizontal = 16.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text("一覧を読み込めませんでした", Modifier.weight(1f), color = cap.textSecondary)
                    TextButton(onClick = onRetryTypePage) { Text("再試行") }
                }
            }
            key(activeType.id, page?.index) {
                LazyColumn(contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp)) {
                    if (page != null && page.objects.isEmpty() && !loading) {
                        item { WorkspaceMessage("このタイプのオブジェクトはまだありません") }
                    }
                    items(page?.objects.orEmpty(), key = { it.id }) { obj ->
                        WorkspaceObjectRow(obj) { onOpenObject(obj.id) }
                    }
                }
            }
        } else {
            LazyColumn(
                state = homeListState,
                contentPadding = PaddingValues(start = 14.dp, end = 14.dp, top = 7.dp, bottom = 20.dp),
            ) {
                item {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(14.dp))
                            .background(cap.bgSurface)
                            .border(0.8.dp, cap.borderSubtle, RoundedCornerShape(14.dp))
                            .clickable(role = Role.Button, onClick = onOpenTodayDailyNote)
                            .padding(horizontal = 12.dp, vertical = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        WorkspaceBadge("calendar", "slate")
                        Column(Modifier.weight(1f)) {
                            Text("今日の日誌", style = MaterialTheme.typography.titleMedium, color = cap.textPrimary)
                            Text(today.format(dayLabel), style = MaterialTheme.typography.bodySmall, color = cap.textSecondary)
                        }
                        Icon(Icons.Outlined.ChevronRight, null, tint = cap.textSecondary, modifier = Modifier.size(20.dp))
                    }
                }
                if (pendingConfidential > 0L && !isConfidentialUnlocked) {
                    item {
                        TextButton(
                            onClick = onRequestBiometricStepUp,
                            modifier = Modifier.padding(top = 8.dp),
                        ) {
                            Icon(Icons.Outlined.LockClock, null, tint = cap.confidentialAmber)
                            Spacer(Modifier.width(8.dp))
                            Text("保留中の機密データ ${pendingConfidential}件を反映", color = cap.confidentialAmber)
                        }
                    }
                }
                if (space != null) {
                    item(key = "activity_${space.id}") {
                        ActivityHeatmapCard(
                            activity = activity,
                            loadFailed = activityLoadFailed,
                            onRetry = { activityRetry++ },
                            onOpenDay = onOpenActivityDay,
                        )
                    }
                }
                if (state.pinnedObjects.isNotEmpty()) {
                    item { WorkspaceHeading("ピン留め", count = state.pinnedObjects.size) }
                    items(state.pinnedObjects, key = { "pin_${it.id}" }) { obj ->
                        WorkspaceObjectRow(obj, compact = true) { onOpenObject(obj.id) }
                    }
                }
                if (state.objectTypes.isNotEmpty()) {
                    item { WorkspaceHeading("オブジェクトタイプ", count = state.objectTypes.size) }
                    items(state.objectTypes, key = { "type_${it.id}" }) { type ->
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .heightIn(min = 46.dp)
                                .clip(RoundedCornerShape(8.dp))
                                .clickable(role = Role.Button) { onSelectTypeFilter(type.id) }
                                .padding(horizontal = 12.dp, vertical = 5.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            WorkspaceBadge(type.icon, type.color, size = 24.dp)
                            Text(
                                type.pluralName.ifBlank { type.name },
                                modifier = Modifier.weight(1f),
                                style = MaterialTheme.typography.bodyLarge,
                                color = cap.textPrimary,
                            )
                            Text(type.objectCount.toString(), style = MaterialTheme.typography.bodySmall, color = cap.textSecondary)
                            Icon(Icons.Outlined.ChevronRight, null, tint = cap.textSecondary, modifier = Modifier.size(16.dp))
                        }
                    }
                }
                item { WorkspaceHeading("最近のオブジェクト") }
                if (state.recentObjects.isEmpty()) {
                    item { TextButton(onClick = onOpenCreate) { Text("オブジェクトを作成") } }
                }
                items(state.recentObjects, key = { "recent_${it.id}" }) { obj ->
                    WorkspaceObjectRow(obj, compact = true) { onOpenObject(obj.id) }
                }
            }
        }
    }
}

@Composable
private fun WorkspaceHeading(title: String, count: Int? = null) {
    val cap = LocalCapacitiesColors.current
    Row(
        modifier = Modifier.fillMaxWidth().padding(top = 22.dp, bottom = 7.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            title,
            modifier = Modifier.weight(1f).semantics { heading() },
            color = cap.textPrimary,
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
        )
        if (count != null) {
            Text(count.toString(), style = MaterialTheme.typography.bodySmall, color = cap.textSecondary)
        }
    }
}

@Composable
private fun WorkspaceMessage(message: String) {
    Text(
        message,
        modifier = Modifier.padding(horizontal = 8.dp, vertical = 18.dp),
        color = LocalCapacitiesColors.current.textSecondary,
        style = MaterialTheme.typography.bodyMedium,
    )
}

@Composable
private fun WorkspaceObjectRow(obj: ObjectSummaryUi, compact: Boolean = false, onClick: () -> Unit) {
    WorkspaceResultRow(
        title = obj.title,
        icon = obj.icon ?: obj.typeIcon,
        typeName = obj.typeName,
        typeColor = obj.typeColor,
        preview = obj.excerpt,
        onClick = onClick,
        compact = compact,
        isConfidential = obj.isConfidential,
    )
}

@Composable
private fun WorkspaceResultRow(
    title: String,
    icon: String,
    typeName: String,
    typeColor: String,
    preview: String,
    onClick: () -> Unit,
    compact: Boolean = false,
    isConfidential: Boolean = false,
) {
    val cap = LocalCapacitiesColors.current

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = if (compact) 46.dp else 60.dp)
            .clip(RoundedCornerShape(8.dp))
            .clickable(role = Role.Button, onClick = onClick)
            .padding(horizontal = if (compact) 12.dp else 8.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        WorkspaceBadge(icon, typeColor, size = if (compact) 24.dp else 32.dp)
        Column(Modifier.weight(1f)) {
            Text(
                title.ifBlank { "無題" }, color = cap.textPrimary,
                style = if (compact) MaterialTheme.typography.bodyLarge else MaterialTheme.typography.titleSmall,
                maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            if (!compact) Text(
                if (preview.isBlank()) typeName else "$typeName · $preview",
                color = cap.textSecondary, style = MaterialTheme.typography.bodySmall,
                maxLines = 2, overflow = TextOverflow.Ellipsis,
            )
        }
        if (isConfidential) {
            Icon(Icons.Outlined.Lock, "機密", tint = cap.confidentialAmber, modifier = Modifier.size(16.dp))
        }
        Icon(Icons.Outlined.ChevronRight, null, tint = cap.textSecondary, modifier = Modifier.size(16.dp))
    }
    if (!compact) HorizontalDivider(color = cap.borderSubtle)
}

private val dailyPanelModes = listOf(
    StudioMode("日誌", StudioIcons.DailyNote),
    StudioMode("タイムライン", StudioIcons.Fields),
    StudioMode("作成済み", Icons.Outlined.AddCircleOutline),
)

@Composable
fun CalendarAndDailyScreen(
    state: StudioUiState,
    onSelectPanel: (CalendarPanel) -> Unit,
    onSelectDate: (String) -> Unit,
    onShiftMonth: (Long) -> Unit,
    onOpenOrCreateDailyNote: (String) -> Unit,
    onOpenObject: (String) -> Unit,
    onBack: () -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    val selectedDate = LocalDate.parse(state.selectedDate)
    val month = YearMonth.from(selectedDate)
    val today = LocalDate.now()
    val calendar = state.currentCalendarRead
    val daySummaries = remember(calendar?.days) { calendar?.days.orEmpty().associateBy { it.date } }
    val detail = calendar?.detail
    var isMonthExpanded by rememberSaveable { mutableStateOf(false) }
    var showCalendarMenu by remember { mutableStateOf(false) }

    LaunchedEffect(state.activeSpace?.id, state.security?.confidentialLocked) {
        if (calendar == null) onSelectDate(state.selectedDate)
    }

    Scaffold(
        containerColor = cap.bgCanvas,
        contentWindowInsets = WindowInsets(0, 0, 0, 0),
        topBar = {
            StudioHeader(
                onBack = onBack,
                center = {
                    StudioModePicker(dailyPanelModes, state.calendarPanel.ordinal) {
                        onSelectPanel(CalendarPanel.entries[it])
                    }
                },
                end = {
                    Box {
                        StudioHeaderButton(
                            StudioIcons.Menu, "日誌の操作",
                            onClick = { showCalendarMenu = true },
                        )
                        DropdownMenu(expanded = showCalendarMenu, onDismissRequest = { showCalendarMenu = false }) {
                            DropdownMenuItem(
                                text = { Text("今日へ移動") },
                                leadingIcon = { Icon(Icons.Outlined.Today, null) },
                                onClick = {
                                    showCalendarMenu = false
                                    onSelectDate(today.toString())
                                },
                            )
                            DropdownMenuItem(
                                text = { Text(if (detail?.dailyNote == null) "この日の日誌を書く" else "この日の日誌を開く") },
                                leadingIcon = { Icon(Icons.Outlined.EditNote, null) },
                                onClick = {
                                    showCalendarMenu = false
                                    onOpenOrCreateDailyNote(selectedDate.toString())
                                },
                            )
                        }
                    }
                },
            )
        },
    ) { innerPadding ->
        LazyColumn(
            modifier = Modifier.fillMaxSize().padding(innerPadding),
            contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 7.dp, bottom = 18.dp),
        ) {
            val firstDate = if (isMonthExpanded) month.atDay(1) else selectedDate
            val firstMonday = firstDate.minusDays((firstDate.dayOfWeek.value - 1).toLong())
            val weekCount = if (isMonthExpanded) (month.lengthOfMonth() + firstDate.dayOfWeek.value + 5) / 7 else 1
            items(weekCount) { weekIndex ->
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(3.dp)) {
                    repeat(7) { dayIndex ->
                        val day = firstMonday.plusDays(weekIndex * 7L + dayIndex)
                        val summary = daySummaries[day.toString()]
                        val selected = day == selectedDate
                        Column(
                            modifier = Modifier
                                .weight(1f)
                                .heightIn(min = 47.dp)
                                .clip(RoundedCornerShape(12.dp))
                                .background(if (selected) cap.bgSurface else Color.Transparent)
                                .border(
                                    0.8.dp, if (selected) cap.borderSubtle else Color.Transparent,
                                    RoundedCornerShape(12.dp),
                                )
                                .selectable(selected = selected, role = Role.Button) { onSelectDate(day.toString()) }
                                .semantics { contentDescription = day.format(dayLabel) }
                                .padding(vertical = 3.dp),
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.Center,
                        ) {
                            Text(
                                day.dayOfMonth.toString(),
                                fontSize = 16.sp,
                                lineHeight = 18.sp,
                                fontWeight = if (selected) FontWeight.Bold else FontWeight.Normal,
                                color = when {
                                    day == today -> cap.accentPrimary
                                    selected -> cap.textPrimary
                                    YearMonth.from(day) == month -> cap.textPrimary
                                    else -> cap.textSecondary
                                },
                            )
                            if (weekIndex == 0) {
                                Text(
                                    day.format(weekdayLabel), color = cap.textSecondary,
                                    fontSize = 10.sp, lineHeight = 13.sp,
                                )
                            }
                            Spacer(Modifier.height(2.dp))
                            Box(
                                Modifier.size(3.dp).clip(CircleShape).background(
                                    when {
                                        summary?.hasDailyContent == true -> cap.accentPrimary
                                        (summary?.openTaskCount ?: 0L) > 0 -> cap.confidentialAmber
                                        else -> Color.Transparent
                                    },
                                ),
                            )
                        }
                    }
                }
            }
            item {
                Row(
                    modifier = Modifier.fillMaxWidth().height(35.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    IconButton(
                        modifier = Modifier.size(width = 48.dp, height = 35.dp),
                        onClick = {
                            if (isMonthExpanded) onShiftMonth(-1) else onSelectDate(selectedDate.minusWeeks(1).toString())
                        },
                    ) {
                        Icon(Icons.Outlined.ChevronLeft, if (isMonthExpanded) "前月" else "前の週", tint = cap.textSecondary)
                    }
                    TextButton(
                        onClick = { isMonthExpanded = !isMonthExpanded },
                        modifier = Modifier.height(35.dp).semantics {
                            contentDescription = if (isMonthExpanded) "週表示" else "月表示"
                        },
                    ) {
                        Icon(
                            if (isMonthExpanded) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore,
                            contentDescription = null,
                            tint = cap.textSecondary,
                            modifier = Modifier.size(20.dp),
                        )
                        Spacer(Modifier.width(4.dp))
                        Text(
                            if (isMonthExpanded) "週表示" else "${month.monthValue}月",
                            color = cap.textSecondary,
                            style = MaterialTheme.typography.labelMedium,
                        )
                    }
                    IconButton(
                        modifier = Modifier.size(width = 48.dp, height = 35.dp),
                        onClick = {
                            if (isMonthExpanded) onShiftMonth(1) else onSelectDate(selectedDate.plusWeeks(1).toString())
                        },
                    ) {
                        Icon(Icons.Outlined.ChevronRight, if (isMonthExpanded) "翌月" else "次の週", tint = cap.textSecondary)
                    }
                }
            }
            item {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(top = 2.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(selectedDate.format(weekdayLabel) + "曜日", color = cap.textSecondary)
                    if (selectedDate == today) {
                        Spacer(Modifier.width(8.dp))
                        Text(
                            "今日",
                            modifier = Modifier
                                .clip(RoundedCornerShape(6.dp))
                                .background(cap.accentPrimarySoft)
                                .padding(horizontal = 7.dp, vertical = 2.dp),
                            color = cap.accentPrimary,
                            style = MaterialTheme.typography.labelMedium,
                        )
                    }
                    Spacer(Modifier.weight(1f))
                    Text(
                        "第${selectedDate.get(IsoFields.WEEK_OF_WEEK_BASED_YEAR)}週",
                        color = cap.textSecondary,
                        style = MaterialTheme.typography.labelMedium,
                    )
                }
                Text(
                    "${selectedDate.year}年${selectedDate.monthValue}月${selectedDate.dayOfMonth}日",
                    modifier = Modifier.padding(top = 2.dp, bottom = 12.dp).semantics { heading() },
                    style = MaterialTheme.typography.headlineLarge,
                    fontSize = 30.sp,
                    lineHeight = 36.sp,
                    fontWeight = FontWeight.Bold,
                    color = cap.textPrimary,
                )
            }
            when (state.calendarPanel) {
                CalendarPanel.Note -> item {
                    val daily = detail?.dailyNote
                    val preview = daily?.blocks.orEmpty().filter { it.content.isNotBlank() }.take(3)

                    OutlinedButton(
                        onClick = { onOpenOrCreateDailyNote(selectedDate.toString()) },
                        modifier = Modifier.fillMaxWidth().heightIn(min = 44.dp),
                        shape = RoundedCornerShape(12.dp),
                        border = BorderStroke(0.8.dp, cap.borderSubtle),
                        colors = ButtonDefaults.outlinedButtonColors(
                            containerColor = cap.bgSurface,
                            contentColor = cap.textPrimary,
                        ),
                    ) {
                        Icon(if (daily == null) Icons.Outlined.Add else Icons.Outlined.EditNote, null)
                        Spacer(Modifier.width(8.dp))
                        Text(if (daily == null) "日誌を書く" else "日誌を開く")
                    }
                    preview.forEach { block ->
                        Text(
                            block.content,
                            modifier = Modifier.padding(top = 12.dp),
                            style = MaterialTheme.typography.bodyMedium,
                            color = cap.textSecondary,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
                CalendarPanel.Timeline -> {
                    val references = detail?.dateReferences.orEmpty().distinctBy { it.id }
                    if (references.isEmpty()) item { WorkspaceMessage("この日へのリンクはありません") }
                    items(references, key = { it.id }) { obj -> WorkspaceObjectRow(obj) { onOpenObject(obj.id) } }
                }
                CalendarPanel.Created -> {
                    val createdObjects = detail?.createdToday.orEmpty().distinctBy { it.id }
                    if (createdObjects.isEmpty()) item { WorkspaceMessage("この日に作成されたオブジェクトはありません") }
                    items(createdObjects, key = { it.id }) { obj -> WorkspaceObjectRow(obj) { onOpenObject(obj.id) } }
                }
            }
        }
    }
}

@Composable
fun TasksHubScreen(
    state: StudioUiState,
    onBack: () -> Unit,
    onCreateTask: (() -> Unit)?,
    onToggleFilterOnlyOpen: (Boolean) -> Unit,
    onToggleTask: (TaskItemUi) -> Unit,
    onOpenSourceObject: (String) -> Unit,
) {
    val cap = LocalCapacitiesColors.current

    Scaffold(
        containerColor = cap.bgCanvas,
        contentWindowInsets = WindowInsets(0, 0, 0, 0),
        topBar = {
            StudioHeader(
                onBack = onBack,
                center = {
                    Text(
                        "タスク管理", color = cap.textPrimary,
                        style = MaterialTheme.typography.titleMedium,
                    )
                },
                end = {
                    if (onCreateTask != null) {
                        StudioHeaderButton(Icons.Outlined.Add, "新しいタスク", onCreateTask)
                    } else {
                        Spacer(Modifier.width(48.dp))
                    }
                },
            )
        },
    ) { innerPadding ->
        LazyColumn(
            modifier = Modifier
                .fillMaxSize()
                .padding(innerPadding),
            contentPadding = PaddingValues(start = 18.dp, end = 18.dp, top = 12.dp, bottom = 18.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            item {
                Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.CenterEnd) {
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
                                WorkspaceGlyph(task.objectTypeIcon, ac.fg)
                                Text(
                                    text = task.objectTitle.ifBlank { "無題" },
                                    modifier = Modifier.weight(1f, fill = false),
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

@Composable
fun WorkspaceSearchScreen(
    state: StudioUiState,
    onQueryChange: (String) -> Unit,
    onSelectObject: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    val keyboard = LocalSoftwareKeyboardController.current
    val closeSearch = {
        keyboard?.hide()
        onDismiss()
    }
    BackHandler(onBack = closeSearch)

    Column(Modifier.fillMaxSize().statusBarsPadding().navigationBarsPadding().imePadding()) {
        LazyColumn(
            modifier = Modifier.weight(1f),
            contentPadding = PaddingValues(start = 16.dp, end = 16.dp, bottom = 12.dp),
        ) {
            if (state.searchQuery.isBlank()) {
                item { WorkspaceHeading("最近のオブジェクト") }
                if (state.recentObjects.isEmpty()) item { WorkspaceMessage("最近のオブジェクトはありません") }
                items(state.recentObjects, key = { it.id }) { obj ->
                    WorkspaceObjectRow(obj) {
                        keyboard?.hide()
                        onSelectObject(obj.id)
                    }
                }
            } else {
                item { WorkspaceHeading("検索結果") }
                if (state.isSearching) {
                    item { LinearProgressIndicator(Modifier.fillMaxWidth(), color = cap.accentPrimary) }
                } else if (state.searchHits.isEmpty()) {
                    item { WorkspaceMessage("一致するオブジェクトがありません") }
                }
                items(state.searchHits, key = { it.objectId }) { hit ->
                    WorkspaceResultRow(
                        title = hit.title,
                        icon = hit.typeIcon,
                        typeName = hit.typeName,
                        typeColor = hit.typeColor,
                        preview = hit.snippet.replace("<b>", "").replace("</b>", ""),
                        onClick = {
                            keyboard?.hide()
                            onSelectObject(hit.objectId)
                        },
                    )
                }
            }
        }
        HorizontalDivider(color = cap.borderSubtle)
        Row(
            modifier = Modifier.fillMaxWidth().background(cap.bgSurface).padding(horizontal = 12.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Row(
                modifier = Modifier
                    .weight(1f)
                    .heightIn(min = 48.dp)
                    .clip(RoundedCornerShape(10.dp))
                    .background(cap.bgElevated)
                    .padding(start = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(Icons.Outlined.Search, null, tint = cap.accentPrimary)
                Spacer(Modifier.width(8.dp))
                HardenedIncognitoEditText(
                    value = state.searchQuery,
                    onValueChange = onQueryChange,
                    modifier = Modifier.weight(1f),
                    hint = "スペース内を検索",
                    textColor = cap.textPrimary,
                    hintColor = cap.textSecondary,
                    singleLine = true,
                    focusOnAttach = true,
                )
                if (state.searchQuery.isNotEmpty()) {
                    IconButton(onClick = { onQueryChange("") }) {
                        Icon(Icons.AutoMirrored.Outlined.Backspace, "検索語を消去", tint = cap.textSecondary)
                    }
                }
            }
            IconButton(onClick = closeSearch) {
                Icon(Icons.Outlined.Close, "検索を閉じる", tint = cap.textPrimary)
            }
        }
    }
}
