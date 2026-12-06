package io.gapacities.mobile.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.ExpandLess
import androidx.compose.material.icons.outlined.ExpandMore
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import io.gapacities.mobile.data.BlockUi
import io.gapacities.mobile.data.ObjectSummaryUi
import io.gapacities.mobile.data.verifiedRichBody
import io.gapacities.mobile.ui.components.WorkspaceGlyph
import io.gapacities.mobile.ui.theme.LocalCapacitiesColors
import org.json.JSONArray
import org.json.JSONObject

private val previewShape = RoundedCornerShape(10.dp)
private const val TABLE_ROWS_PER_PAGE = 12

@Composable
internal fun StructuredBlockPreview(
    block: BlockUi,
    onOpenLinkedObject: (String) -> Unit,
    linkedObject: ObjectSummaryUi? = null,
) {
    val cap = LocalCapacitiesColors.current
    val props = remember(block.rawPropsJson) {
        runCatching { JSONObject(block.rawPropsJson) }.getOrElse { JSONObject() }
    }
    val indent = props.optInt("indent", 0).coerceIn(0, 4)
    Column(
        modifier = Modifier.fillMaxWidth().padding(start = (indent * 10).dp).clip(previewShape)
            .background(cap.bgSurface).border(0.8.dp, cap.borderSubtle, previewShape),
    ) {
        when (block.blockType) {
            "table" -> TablePreview(block, props)
            "toggle" -> TogglePreview(block, props, onOpenLinkedObject)
            "object_ref" -> ObjectReferencePreview(block, props, linkedObject, onOpenLinkedObject)
            else -> Column(
                modifier = Modifier.padding(12.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                val label = if (block.blockType == "group") {
                    (props.opt("label") as? String).orEmpty().ifBlank { "グループ" }
                } else {
                    "プレビュー"
                }
                Text(label, style = MaterialTheme.typography.labelMedium, color = cap.textSecondary)
                if (block.content.isNotEmpty()) PreviewText(block.content, props.optJSONArray("rich"), onOpenLinkedObject)
            }
        }
    }
}

@Composable
private fun TablePreview(block: BlockUi, props: JSONObject) {
    val cap = LocalCapacitiesColors.current
    val headers = props.optJSONArray("headers")
    if (headers == null || headers.length() == 0) {
        Text(
            block.content.ifBlank { "表" },
            modifier = Modifier.padding(12.dp),
            style = MaterialTheme.typography.bodySmall,
            color = cap.textPrimary,
        )
        return
    }

    val count = headers.length()
    val alignments = props.optJSONArray("alignments")
    val columnWidths = props.optJSONArray("colWidths")
    val rows = props.optJSONArray("rows")
    val widths = remember(columnWidths, count) {
        List(count) { index ->
            val width = columnWidths?.takeIf { it.length() == count }?.optDouble(index)
            if (width != null && width.isFinite() && width > 0) {
                width.coerceIn(88.0, 280.0).toFloat().dp
            } else {
                128.dp
            }
        }
    }
    val rowCount = rows?.length() ?: 0
    var visibleRows by remember(block.id) { mutableIntStateOf(TABLE_ROWS_PER_PAGE) }

    Column(Modifier.horizontalScroll(rememberScrollState())) {
        TablePreviewRow(headers, widths, alignments, header = true)
        for (index in 0 until minOf(visibleRows, rowCount)) {
            TablePreviewRow(rows?.optJSONArray(index), widths, alignments, shaded = index % 2 == 1)
        }
    }
    if (visibleRows < rowCount) {
        TextButton(onClick = { visibleRows += TABLE_ROWS_PER_PAGE }) {
            Text("残り${rowCount - visibleRows}行を表示")
        }
    }
}

@Composable
private fun TablePreviewRow(
    cells: JSONArray?,
    widths: List<Dp>,
    alignments: JSONArray?,
    header: Boolean = false,
    shaded: Boolean = false,
) {
    val cap = LocalCapacitiesColors.current
    val background = when {
        header -> Modifier.background(cap.bgElevated)
        shaded -> Modifier.background(cap.bgElevated.copy(alpha = 0.48f))
        else -> Modifier
    }
    Row(modifier = background) {
        widths.forEachIndexed { index, width ->
            val value = cells?.opt(index)
            val text = when (value) {
                is String, is Number, is Boolean -> value.toString()
                else -> ""
            }
            val textAlign = when (alignments?.optString(index)) {
                "center" -> TextAlign.Center
                "right" -> TextAlign.Right
                else -> TextAlign.Left
            }
            Text(
                text = text,
                modifier = Modifier.width(width).heightIn(min = 36.dp).padding(horizontal = 10.dp, vertical = 7.dp)
                    .then(if (header) Modifier.semantics { heading() } else Modifier),
                textAlign = textAlign,
                fontWeight = if (header) FontWeight.SemiBold else FontWeight.Normal,
                style = MaterialTheme.typography.bodySmall,
                color = cap.textPrimary,
            )
        }
    }
}

@Composable
private fun TogglePreview(block: BlockUi, props: JSONObject, onOpenLinkedObject: (String) -> Unit) {
    val cap = LocalCapacitiesColors.current
    val details = (props.opt("details") as? String).orEmpty()
    val collapsed = props.optBoolean("collapsed", false)
    var expanded by remember(block.id, collapsed) { mutableStateOf(!collapsed) }
    Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        if (block.content.isNotEmpty()) PreviewText(block.content, props.optJSONArray("rich"), onOpenLinkedObject)
        if (details.isNotEmpty()) {
            TextButton(onClick = { expanded = !expanded }) {
                Icon(if (expanded) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore, null)
                Text(if (expanded) "詳細を閉じる" else "詳細を表示")
            }
            if (expanded) PreviewText(details, props.optJSONArray("detailsRich"), onOpenLinkedObject)
        } else if (block.content.isEmpty()) {
            Text("折りたたみ", style = MaterialTheme.typography.labelMedium, color = cap.textSecondary)
        }
    }
}

@Composable
private fun ObjectReferencePreview(
    block: BlockUi,
    props: JSONObject,
    linkedObject: ObjectSummaryUi?,
    onOpenLinkedObject: (String) -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    val id = (props.opt("refObjectId") as? String)?.takeIf {
        it.isNotBlank() && it.length <= 64 && it.none { char -> char.isWhitespace() || char.isISOControl() }
    }
    val linked = linkedObject?.takeIf { it.id == id }
    val title = linked?.title?.takeIf(String::isNotBlank)
        ?: (props.opt("refObjectTitle") as? String)?.takeIf(String::isNotBlank)
        ?: block.content.ifBlank { if (id == null) "リンク先がありません" else "リンク先を開く" }
    Row(
        modifier = Modifier.fillMaxWidth()
            .then(if (id == null) Modifier else Modifier.clickable(role = Role.Button) { onOpenLinkedObject(id) })
            .padding(12.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        WorkspaceGlyph(linked?.icon ?: linked?.typeIcon ?: "link", cap.accentPrimary)
        Text(title, style = MaterialTheme.typography.bodyMedium, color = cap.textPrimary)
    }
}

@Composable
private fun PreviewText(content: String, rawRich: JSONArray?, onOpenLinkedObject: (String) -> Unit) {
    val cap = LocalCapacitiesColors.current
    val body = remember(content, rawRich) { rawRich?.let { verifiedRichBody(content, it) } }
    if (body != null) {
        RichBlockText(body, onOpenLinkedObject)
    } else {
        Text(content, style = MaterialTheme.typography.bodyMedium, color = cap.textPrimary)
    }
}
