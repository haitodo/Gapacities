package io.gapacities.mobile.ui.components

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.KeyboardArrowRight
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.gapacities.mobile.data.ObjectTypeUi
import io.gapacities.mobile.data.SpaceUi
import io.gapacities.mobile.ui.MobileTab
import io.gapacities.mobile.ui.theme.CAPACITIES_ACCENT_NAMES
import io.gapacities.mobile.ui.theme.LocalCapacitiesColors
import io.gapacities.mobile.ui.theme.resolveCapacitiesAccent

@Composable
fun StudioBottomBar(
    currentTab: MobileTab?,
    openTaskCount: Int,
    onOpenObjects: () -> Unit,
    objectsReturnToPage: Boolean,
    onSelectTab: (MobileTab) -> Unit,
    onOpenSpaceSwitcher: () -> Unit,
    onQuickNote: () -> Unit,
    onOpenCreate: () -> Unit,
    onCreatePage: () -> Unit,
    onOpenSearch: () -> Unit,
) {
    Box(
        modifier = Modifier
            .fillMaxWidth()
            .navigationBarsPadding()
            .padding(start = 10.dp, end = 10.dp, bottom = 5.dp),
        contentAlignment = Alignment.Center,
    ) {
        Row(
            modifier = Modifier
                .widthIn(max = 560.dp)
                .fillMaxWidth()
                .studioChrome(RoundedCornerShape(23.dp))
                .padding(horizontal = 5.dp, vertical = 3.dp),
        ) {
            StudioNavItem(
                StudioIcons.Objects, "オブジェクト一覧", Modifier.weight(1f),
                selected = currentTab == MobileTab.Objects,
                returnIndicator = objectsReturnToPage,
                onClickLabel = if (objectsReturnToPage) "開いていたページに戻る" else "オブジェクト一覧を開く",
                onClick = onOpenObjects,
                onLongClick = onOpenSpaceSwitcher,
                longClickLabel = "スペースを切り替え",
            )
            StudioNavItem(
                StudioIcons.Home, "ホーム", Modifier.weight(1f),
                selected = currentTab == MobileTab.Home,
                onClickLabel = "ホームを開く",
                onClick = { onSelectTab(MobileTab.Home) },
            )
            StudioNavItem(
                StudioIcons.Calendar, "日誌", Modifier.weight(1f),
                selected = currentTab == MobileTab.Calendar,
                onClick = { onSelectTab(MobileTab.Calendar) },
                onLongClick = onQuickNote,
                longClickLabel = "今日のクイックメモ",
            )
            StudioNavItem(
                StudioIcons.Tasks, "タスク", Modifier.weight(1f),
                selected = currentTab == MobileTab.Tasks,
                badgeCount = openTaskCount,
                onClick = { onSelectTab(MobileTab.Tasks) },
            )
            StudioNavItem(
                StudioIcons.Create, "作成", Modifier.weight(1f),
                onClick = onOpenCreate,
                onLongClick = onCreatePage,
                longClickLabel = "ページを作成",
            )
            StudioNavItem(
                StudioIcons.Search, "検索", Modifier.weight(1f),
                onClick = onOpenSearch,
            )
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun StudioNavItem(
    icon: ImageVector,
    label: String,
    modifier: Modifier,
    selected: Boolean = false,
    returnIndicator: Boolean = false,
    badgeCount: Int = 0,
    onClick: () -> Unit,
    onClickLabel: String? = null,
    onLongClick: (() -> Unit)? = null,
    longClickLabel: String? = null,
) {
    val cap = LocalCapacitiesColors.current
    val haptics = LocalHapticFeedback.current
    val foreground = if (selected) cap.textPrimary else cap.textSecondary
    val countLabel = if (badgeCount > 99) "99+" else badgeCount.toString()

    Box(
        modifier = modifier
            .heightIn(min = 50.dp)
            .clip(RoundedCornerShape(18.dp))
            .semantics {
                contentDescription = label
                if (selected) this.selected = true
                if (badgeCount > 0) stateDescription = "未完了 ${badgeCount}件"
            }
            .combinedClickable(
                role = Role.Button,
                onClick = onClick,
                onClickLabel = onClickLabel,
                onLongClickLabel = longClickLabel,
                onLongClick = onLongClick?.let { action ->
                    {
                        haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                        action()
                    }
                },
            )
            .padding(vertical = 3.dp),
        contentAlignment = Alignment.Center,
    ) {
        Box(
            modifier = Modifier.size(width = 52.dp, height = 44.dp),
            contentAlignment = Alignment.Center,
        ) {
            if (selected) {
                Box(
                    Modifier.matchParentSize().background(cap.chromeSelection, RoundedCornerShape(19.dp)),
                )
            }
            Icon(icon, null, tint = foreground, modifier = Modifier.size(26.dp))
            if (returnIndicator) {
                Icon(
                    Icons.AutoMirrored.Outlined.KeyboardArrowRight, null,
                    modifier = Modifier.align(Alignment.CenterEnd).size(13.dp),
                    tint = cap.textSecondary,
                )
            }
            if (badgeCount > 0) {
                Text(
                    countLabel,
                    modifier = Modifier
                        .align(Alignment.TopEnd)
                        .clip(CircleShape)
                        .background(cap.chromeSelection)
                        .clearAndSetSemantics { }
                        .padding(horizontal = 4.dp),
                    style = MaterialTheme.typography.labelSmall,
                    color = cap.textPrimary,
                    maxLines = 1,
                )
            }
        }
    }
}

@Composable
fun CapacitiesSheetDragHandle() {
    val cap = LocalCapacitiesColors.current
    Box(
        modifier = Modifier
            .fillMaxWidth()
            .padding(top = 10.dp, bottom = 8.dp),
        contentAlignment = Alignment.Center,
    ) {
        Box(
            modifier = Modifier
                .width(32.dp)
                .height(5.dp)
                .clip(CircleShape)
                .background(cap.borderSubtle),
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SpaceSwitcherBottomSheet(
    spaces: List<SpaceUi>,
    activeSpaceId: String?,
    onSelectSpace: (String) -> Unit,
    onCreateSpace: (name: String, icon: String, color: String) -> Unit,
    onLockVault: () -> Unit,
    onDismiss: () -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    var showCreate by remember { mutableStateOf(false) }
    var newName by remember { mutableStateOf("") }
    var newColor by remember { mutableStateOf("indigo") }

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
                .padding(horizontal = 20.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = "スペース切替",
                    fontSize = 17.sp,
                    fontWeight = FontWeight.Bold,
                    color = cap.textPrimary,
                )
                TextButton(onClick = onLockVault) {
                    Icon(
                        imageVector = Icons.Outlined.Lock,
                        contentDescription = null,
                        modifier = Modifier.size(16.dp),
                        tint = cap.confidentialAmber,
                    )
                    Spacer(Modifier.width(4.dp))
                    Text("Vaultをロック", color = cap.confidentialAmber, fontSize = 13.sp)
                }
            }

            spaces.forEach { sp ->
                val isSelected = sp.id == activeSpaceId
                val accent = resolveCapacitiesAccent(sp.color, cap.mode.isDark)
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(14.dp))
                        .background(if (isSelected) cap.accentPrimarySoft else cap.bgElevated)
                        .border(
                            width = 1.dp,
                            color = if (isSelected) cap.accentPrimary else cap.borderSubtle,
                            shape = RoundedCornerShape(14.dp),
                        )
                        .clickable { onSelectSpace(sp.id) }
                        .padding(horizontal = 14.dp, vertical = 12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Box(
                        modifier = Modifier
                            .size(34.dp)
                            .clip(RoundedCornerShape(10.dp))
                            .background(accent.softBg),
                        contentAlignment = Alignment.Center,
                    ) {
                        WorkspaceGlyph(sp.icon, accent.fg)
                    }
                    Spacer(Modifier.width(12.dp))
                    Column(Modifier.weight(1f)) {
                        Text(
                            text = sp.name,
                            fontSize = 15.sp,
                            fontWeight = FontWeight.SemiBold,
                            color = cap.textPrimary,
                        )
                        if (sp.description.isNotBlank()) {
                            Text(
                                text = sp.description,
                                fontSize = 12.sp,
                                color = cap.textSecondary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                    if (isSelected) {
                        Icon(
                            imageVector = Icons.Outlined.CheckCircle,
                            contentDescription = null,
                            tint = cap.accentPrimary,
                        )
                    }
                }
            }

            if (!showCreate) {
                OutlinedButton(
                    onClick = { showCreate = true },
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(12.dp),
                ) {
                    Icon(Icons.Outlined.Add, contentDescription = null, modifier = Modifier.size(18.dp))
                    Spacer(Modifier.width(6.dp))
                    Text("新しいスペースを作成")
                }
            } else {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(14.dp))
                        .background(cap.bgElevated)
                        .padding(12.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text("新規スペース名（シークレットIME保護）", fontSize = 12.sp, color = cap.textSecondary)
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(10.dp))
                            .background(cap.bgSurface)
                            .border(1.dp, cap.borderSubtle, RoundedCornerShape(10.dp))
                            .padding(horizontal = 10.dp, vertical = 6.dp),
                    ) {
                        HardenedIncognitoEditText(
                            value = newName,
                            onValueChange = { newName = it },
                            hint = "例: 研究ノート / プライベート",
                            textColor = cap.textPrimary,
                            hintColor = cap.textMuted,
                            singleLine = true,
                        )
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        CAPACITIES_ACCENT_NAMES.take(6).forEach { col ->
                            val ac = resolveCapacitiesAccent(col, cap.mode.isDark)
                            Box(
                                modifier = Modifier
                                    .size(26.dp)
                                    .clip(CircleShape)
                                    .background(ac.fg)
                                    .border(
                                        width = if (newColor == col) 2.dp else 0.dp,
                                        color = cap.textPrimary,
                                        shape = CircleShape,
                                    )
                                    .clickable { newColor = col },
                            )
                        }
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.End,
                    ) {
                        TextButton(onClick = { showCreate = false }) { Text("キャンセル") }
                        Button(
                            onClick = { onCreateSpace(newName, "✨", newColor) },
                            enabled = newName.isNotBlank(),
                        ) {
                            Text("作成")
                        }
                    }
                }
            }
            Spacer(Modifier.height(10.dp))
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CreateObjectBottomSheet(
    objectTypes: List<ObjectTypeUi>,
    onQuickNote: () -> Unit,
    onSelectType: (ObjectTypeUi) -> Unit,
    onDismiss: () -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    var filter by remember { mutableStateOf("") }
    val term = filter.trim()
    val pageType = objectTypes.firstOrNull { it.slug == "page" }
    val availableTypes = objectTypes.filter {
        it.slug != "daily_note" &&
            (term.isNotBlank() || it.id != pageType?.id) &&
            (it.name.contains(term, ignoreCase = true) || it.slug.contains(term, ignoreCase = true))
    }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        containerColor = cap.bgSurface,
        dragHandle = { CapacitiesSheetDragHandle() },
    ) {
        LazyColumn(
            modifier = Modifier.fillMaxWidth().imePadding(),
            contentPadding = PaddingValues(start = 20.dp, end = 20.dp, bottom = 16.dp),
        ) {
            item {
                Text("新規作成", style = MaterialTheme.typography.headlineSmall, color = cap.textPrimary)
                Column(Modifier.padding(vertical = 8.dp)) {
                    if (pageType != null) {
                        TextButton(onClick = { onSelectType(pageType) }) {
                            Icon(Icons.Outlined.Description, contentDescription = null)
                            Spacer(Modifier.width(8.dp))
                            Text("ページ")
                        }
                    }
                    TextButton(onClick = onQuickNote) {
                        Icon(Icons.Outlined.EditNote, contentDescription = null)
                        Spacer(Modifier.width(8.dp))
                        Text("今日の日誌にクイックメモ")
                    }
                }
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .background(cap.bgElevated)
                        .padding(horizontal = 12.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(Icons.Outlined.Search, contentDescription = null, tint = cap.textSecondary)
                    Spacer(Modifier.width(10.dp))
                    HardenedIncognitoEditText(
                        value = filter,
                        onValueChange = { filter = it },
                        modifier = Modifier.weight(1f),
                        hint = "オブジェクトタイプを絞り込む",
                        textColor = cap.textPrimary,
                        hintColor = cap.textSecondary,
                        singleLine = true,
                    )
                }
                Spacer(Modifier.height(8.dp))
            }
            if (availableTypes.isEmpty()) {
                item {
                    Text(
                    if (term.isBlank()) "ほかに作成できるタイプがありません" else "一致するタイプがありません",
                        color = cap.textSecondary,
                        modifier = Modifier.padding(vertical = 16.dp),
                    )
                }
            }
            items(availableTypes, key = { it.id }) { type ->
                val accent = resolveCapacitiesAccent(type.color, cap.mode.isDark)
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = 52.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .clickable(role = Role.Button) { onSelectType(type) }
                        .padding(horizontal = 8.dp, vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    WorkspaceBadge(type.icon, type.color)
                    Text(type.name, Modifier.weight(1f), color = cap.textPrimary)
                    Icon(Icons.Outlined.Add, contentDescription = null, tint = accent.fg)
                }
            }
        }
    }
}
