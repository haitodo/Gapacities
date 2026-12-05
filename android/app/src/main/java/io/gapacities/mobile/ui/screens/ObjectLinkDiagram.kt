package io.gapacities.mobile.ui.screens

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.gapacities.mobile.data.ObjectDetailUi
import io.gapacities.mobile.ui.components.WorkspaceGlyph
import io.gapacities.mobile.ui.theme.LocalCapacitiesColors
import io.gapacities.mobile.ui.theme.resolveCapacitiesAccent

private data class LinkNode(val id: String, val title: String, val icon: String, val color: String)

private val nodeSlots = listOf(
    Offset(0.5f, 0.02f), Offset(0.88f, 0.25f), Offset(0.88f, 0.75f),
    Offset(0.5f, 0.98f), Offset(0.12f, 0.75f), Offset(0.12f, 0.25f),
)

@Composable
internal fun ObjectLinkDiagram(detail: ObjectDetailUi, onOpenObject: (String) -> Unit) {
    val cap = LocalCapacitiesColors.current
    val obj = detail.objectSummary
    val neighbors = (
        detail.outgoingLinks.map { LinkNode(it.id, it.title, it.icon ?: it.typeIcon, it.typeColor) } +
            detail.backlinks.map { LinkNode(it.sourceObjectId, it.sourceTitle, it.sourceTypeIcon, it.sourceTypeColor) }
        ).distinctBy { it.id }.filterNot { it.id == obj.id }
    val displayed = neighbors.take(nodeSlots.size)
    val root = Offset(0.5f, 0.5f)
    val nodeSize = 48.dp
    val nodeShape = RoundedCornerShape(12.dp)

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(18.dp))
            .background(cap.bgSurface)
            .padding(12.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        BoxWithConstraints(Modifier.fillMaxWidth().height(if (displayed.isEmpty()) 62.dp else 176.dp)) {
            val travelX = (maxWidth - nodeSize).coerceAtLeast(0.dp)
            val travelY = maxHeight - nodeSize
            Canvas(Modifier.matchParentSize()) {
                val halfNode = nodeSize.toPx() / 2
                fun centerAt(slot: Offset) = Offset(
                    (size.width - 2 * halfNode) * slot.x + halfNode,
                    (size.height - 2 * halfNode) * slot.y + halfNode,
                )
                for (slot in nodeSlots.take(displayed.size)) {
                    drawLine(cap.accentPrimary.copy(alpha = 0.48f), centerAt(root), centerAt(slot), 1.5.dp.toPx())
                }
            }
            Box(
                modifier = Modifier
                    .offset(x = travelX * root.x, y = travelY * root.y)
                    .size(nodeSize)
                    .clip(nodeShape)
                    .background(cap.accentPrimarySoft)
                    .border(1.dp, cap.accentPrimary, nodeShape),
                contentAlignment = Alignment.Center,
            ) {
                WorkspaceGlyph(obj.icon ?: obj.typeIcon, cap.accentPrimary)
            }
            displayed.forEachIndexed { index, node ->
                val slot = nodeSlots[index]
                val accent = resolveCapacitiesAccent(node.color, cap.mode.isDark)
                Box(
                    modifier = Modifier
                        .offset(x = travelX * slot.x, y = travelY * slot.y)
                        .size(nodeSize)
                        .clip(nodeShape)
                        .background(cap.bgElevated)
                        .border(1.dp, cap.borderSubtle, nodeShape)
                        .semantics { contentDescription = node.title.ifBlank { "無題" } }
                        .clickable(role = Role.Button) { onOpenObject(node.id) },
                    contentAlignment = Alignment.Center,
                ) {
                    WorkspaceGlyph(node.icon, accent.fg)
                }
            }
        }
        Text(
            obj.title.ifBlank { "無題" },
            modifier = Modifier.padding(top = 6.dp),
            style = MaterialTheme.typography.titleSmall,
            color = cap.textPrimary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        if (neighbors.size > displayed.size) {
            Text(
                "リンク一覧に全${neighbors.size}件",
                style = MaterialTheme.typography.labelSmall,
                color = cap.textSecondary,
            )
        }
    }
}
