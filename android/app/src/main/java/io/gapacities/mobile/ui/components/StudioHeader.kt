package io.gapacities.mobile.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.sp
import io.gapacities.mobile.ui.theme.LocalCapacitiesColors

internal val StudioControlShape = RoundedCornerShape(18.dp)

internal data class StudioMode(val label: String, val icon: ImageVector)

@Composable
internal fun Modifier.studioChrome(shape: Shape = StudioControlShape): Modifier {
    val colors = LocalCapacitiesColors.current
    return this
        .shadow(2.dp, shape, clip = false)
        .clip(shape)
        .background(Brush.verticalGradient(listOf(colors.bgElevated, colors.bgChrome)))
        .border(0.8.dp, colors.borderSubtle, shape)
}

@Composable
internal fun StudioHeader(
    onBack: () -> Unit,
    center: @Composable () -> Unit,
    end: @Composable () -> Unit,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .statusBarsPadding()
            .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal))
            .padding(start = 12.dp, end = 12.dp, top = 10.dp, bottom = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        StudioHeaderButton(StudioIcons.Back, "戻る", onBack, iconSize = 24.dp)
        Box(Modifier.weight(1f), contentAlignment = Alignment.Center) { center() }
        end()
    }
}

@Composable
internal fun StudioHeaderButton(
    icon: ImageVector,
    label: String,
    onClick: () -> Unit,
    tint: Color = LocalCapacitiesColors.current.textPrimary,
    framed: Boolean = true,
    iconSize: Dp = 22.dp,
) {
    val frame = if (framed) Modifier.studioChrome() else Modifier
    IconButton(
        onClick = onClick,
        modifier = Modifier.size(48.dp).then(frame),
    ) {
        Icon(icon, label, tint = tint, modifier = Modifier.size(iconSize))
    }
}

@Composable
internal fun StudioModePicker(modes: List<StudioMode>, selectedIndex: Int, onSelect: (Int) -> Unit) {
    val colors = LocalCapacitiesColors.current
    Row(
        modifier = Modifier
            .widthIn(max = 204.dp)
            .fillMaxWidth()
            .studioChrome()
            .selectableGroup()
            .padding(2.dp),
    ) {
        modes.forEachIndexed { index, mode ->
            val isSelected = selectedIndex == index
            val foreground = if (isSelected) colors.textPrimary else colors.textSecondary
            Column(
                modifier = Modifier
                    .weight(1f)
                    .heightIn(min = 44.dp)
                    .clip(RoundedCornerShape(16.dp))
                    .background(if (isSelected) colors.chromeSelection else Color.Transparent)
                    .selectable(isSelected, role = Role.Tab) { onSelect(index) }
                    .padding(horizontal = 1.dp, vertical = 4.dp),
                verticalArrangement = Arrangement.spacedBy(2.dp, Alignment.CenterVertically),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Icon(mode.icon, null, tint = foreground, modifier = Modifier.size(16.dp))
                Text(
                    mode.label,
                    color = foreground,
                    fontSize = 11.sp,
                    lineHeight = 13.sp,
                    textAlign = TextAlign.Center,
                    fontWeight = if (isSelected) FontWeight.SemiBold else FontWeight.Normal,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}
