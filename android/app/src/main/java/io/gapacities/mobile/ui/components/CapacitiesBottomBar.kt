package io.gapacities.mobile.ui.components

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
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

/**
 * Capacities Mobile 1.74.3 Floating 5-Item Bottom Glass Navigation Bar:
 * - `Home`: Tap -> Space Home | Long-Press -> Space Switcher Sheet
 * - `Calendar`: Tap -> Calendar & Daily Hub | Long-Press -> Open Today's Daily Note directly
 * - `+ Create`: Tap -> Quick Page | Long-Press -> Object Type Picker Sheet
 * - `Tasks`: Tap -> Tasks Hub (displays live open-task badge)
 * - `Search`: Tap -> Instant Offline Triple-FTS5 Search Sheet
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun CapacitiesFloatingBottomBar(
    currentTab: MobileTab,
    openTaskCount: Int,
    onSelectTab: (MobileTab) -> Unit,
    onLongPressHome: () -> Unit,
    onLongPressCalendar: () -> Unit,
    onTapCreate: () -> Unit,
    onLongPressCreate: () -> Unit,
    onTapSearch: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val cap = LocalCapacitiesColors.current
    val haptics = LocalHapticFeedback.current

    Box(
        modifier = modifier
            .fillMaxWidth()
            .navigationBarsPadding()
            .padding(horizontal = 18.dp, vertical = 10.dp),
        contentAlignment = Alignment.Center,
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .shadow(elevation = 16.dp, shape = RoundedCornerShape(28.dp))
                .clip(RoundedCornerShape(28.dp))
                .background(cap.bgGlassBar)
                .border(1.dp, cap.borderSubtle, RoundedCornerShape(28.dp))
                .padding(horizontal = 10.dp, vertical = 8.dp),
            horizontalArrangement = Arrangement.SpaceEvenly,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            BottomNavIconSlot(
                icon = Icons.Outlined.Home,
                label = "ホーム",
                selected = currentTab == MobileTab.Home,
                onClick = { onSelectTab(MobileTab.Home) },
                onLongClick = {
                    haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                    onLongPressHome()
                },
            )

            BottomNavIconSlot(
                icon = Icons.Outlined.CalendarMonth,
                label = "日誌",
                selected = currentTab == MobileTab.Calendar,
                onClick = { onSelectTab(MobileTab.Calendar) },
                onLongClick = {
                    haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                    onLongPressCalendar()
                },
            )

            // Center Capacities Accent Create Pill
            Box(
                modifier = Modifier
                    .size(46.dp)
                    .clip(CircleShape)
                    .background(cap.accentPrimary)
                    .combinedClickable(
                        onClick = onTapCreate,
                        onLongClick = {
                            haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                            onLongPressCreate()
                        },
                    ),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    imageVector = Icons.Outlined.Add,
                    contentDescription = "作成（長押しでタイプ選択）",
                    tint = if (cap.mode.isDark) Color(0xFF071326) else Color.White,
                    modifier = Modifier.size(26.dp),
                )
            }

            BottomNavIconSlot(
                icon = Icons.Outlined.CheckCircle,
                label = "タスク",
                badgeCount = openTaskCount,
                selected = currentTab == MobileTab.Tasks,
                onClick = { onSelectTab(MobileTab.Tasks) },
                onLongClick = null,
            )

            BottomNavIconSlot(
                icon = Icons.Outlined.Search,
                label = "検索",
                selected = false,
                onClick = onTapSearch,
                onLongClick = null,
            )
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun BottomNavIconSlot(
    icon: ImageVector,
    label: String,
    selected: Boolean,
    badgeCount: Int = 0,
    onClick: () -> Unit,
    onLongClick: (() -> Unit)?,
) {
    val cap = LocalCapacitiesColors.current
    val fg = if (selected) cap.accentPrimary else cap.textSecondary

    Column(
        modifier = Modifier
            .clip(RoundedCornerShape(16.dp))
            .background(if (selected) cap.accentPrimarySoft.copy(alpha = 0.55f) else Color.Transparent)
            .combinedClickable(
                onClick = onClick,
                onLongClick = onLongClick,
            )
            .padding(horizontal = 12.dp, vertical = 5.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Box {
            Icon(
                imageVector = icon,
                contentDescription = label,
                tint = fg,
                modifier = Modifier.size(22.dp),
            )
            if (badgeCount > 0) {
                Box(
                    modifier = Modifier
                        .align(Alignment.TopEnd)
                        .offset(x = 6.dp, y = (-3).dp)
                        .clip(CircleShape)
                        .background(cap.accentPrimary)
                        .padding(horizontal = 4.dp, vertical = 1.dp),
                ) {
                    Text(
                        text = if (badgeCount > 99) "99+" else badgeCount.toString(),
                        fontSize = 9.sp,
                        fontWeight = FontWeight.Bold,
                        color = if (cap.mode.isDark) Color(0xFF071326) else Color.White,
                    )
                }
            }
        }
        Text(
            text = label,
            fontSize = 10.sp,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
            color = fg,
        )
    }
}

/**
 * Capacities-style rounded-2xl Sheet Drag Handle (`w-8 h-[5px]`).
 */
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
                        Text(sp.icon, fontSize = 17.sp)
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
fun QuickCreateTypeBottomSheet(
    objectTypes: List<ObjectTypeUi>,
    onSelectType: (ObjectTypeUi) -> Unit,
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
                .padding(horizontal = 20.dp, vertical = 8.dp),
        ) {
            Text(
                text = "オブジェクトを作成",
                fontSize = 17.sp,
                fontWeight = FontWeight.Bold,
                color = cap.textPrimary,
            )
            Text(
                text = "Capacities オブジェクトタイプを選択",
                fontSize = 12.sp,
                color = cap.textSecondary,
                modifier = Modifier.padding(top = 2.dp, bottom = 12.dp),
            )

            LazyVerticalGrid(
                columns = GridCells.Fixed(2),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier.heightIn(max = 380.dp),
            ) {
                items(objectTypes, key = { it.id }) { ot ->
                    val ac = resolveCapacitiesAccent(ot.color, cap.mode.isDark)
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(14.dp))
                            .background(cap.bgElevated)
                            .border(1.dp, cap.borderSubtle, RoundedCornerShape(14.dp))
                            .clickable { onSelectType(ot) }
                            .padding(horizontal = 12.dp, vertical = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Box(
                            modifier = Modifier
                                .size(34.dp)
                                .clip(RoundedCornerShape(10.dp))
                                .background(ac.softBg),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(ot.icon, fontSize = 17.sp)
                        }
                        Spacer(Modifier.width(10.dp))
                        Column(Modifier.weight(1f)) {
                            Text(
                                text = ot.name,
                                fontSize = 14.sp,
                                fontWeight = FontWeight.SemiBold,
                                color = cap.textPrimary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                text = "${ot.objectCount}件",
                                fontSize = 11.sp,
                                color = cap.textMuted,
                            )
                        }
                    }
                }
            }
            Spacer(Modifier.height(16.dp))
        }
    }
}
