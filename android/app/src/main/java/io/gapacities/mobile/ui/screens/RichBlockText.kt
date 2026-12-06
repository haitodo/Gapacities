package io.gapacities.mobile.ui.screens

import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.TextUnit
import io.gapacities.mobile.data.BodyInlineNode
import io.gapacities.mobile.data.BodyRichText
import io.gapacities.mobile.ui.theme.LocalCapacitiesColors

@Composable
internal fun RichBlockText(
    body: BodyRichText,
    onOpenLinkedObject: (String) -> Unit,
    onEditRun: ((Int, String) -> Unit)? = null,
    modifier: Modifier = Modifier,
    fontSize: TextUnit = TextUnit.Unspecified,
) {
    val cap = LocalCapacitiesColors.current
    val linkStyle = TextLinkStyles(style = SpanStyle(color = cap.accentPrimary, textDecoration = TextDecoration.Underline))
    val text = buildAnnotatedString {
        body.nodes.forEachIndexed { index, node ->
            when (node) {
                is BodyInlineNode.Text -> {
                    val marks = node.marks.map { it.type }.toSet()
                    val decoration = buildList {
                        if ("underline" in marks) add(TextDecoration.Underline)
                        if ("strike" in marks) add(TextDecoration.LineThrough)
                    }.takeIf { it.isNotEmpty() }?.let(TextDecoration::combine)
                    val span = SpanStyle(
                        fontWeight = FontWeight.Bold.takeIf { "bold" in marks },
                        fontStyle = FontStyle.Italic.takeIf { "italic" in marks },
                        textDecoration = decoration,
                        background = if ("highlight" in marks) cap.confidentialAmberSoft else androidx.compose.ui.graphics.Color.Unspecified,
                        fontFamily = FontFamily.Monospace.takeIf { "code" in marks },
                    )
                    val href = node.marks.firstNotNullOfOrNull { it.href }
                    when {
                        href != null -> withLink(LinkAnnotation.Url(href, linkStyle)) {
                            withStyle(span) { append(node.text) }
                        }
                        onEditRun != null -> withLink(LinkAnnotation.Clickable("text-$index") { onEditRun(index, node.text) }) {
                            withStyle(span) { append(node.text) }
                        }
                        else -> withStyle(span) { append(node.text) }
                    }
                }
                is BodyInlineNode.Mention -> {
                    if (node.objectId.isEmpty()) {
                        append("@${node.label}")
                    } else {
                        withLink(LinkAnnotation.Clickable("mention-$index", linkStyle) { onOpenLinkedObject(node.objectId) }) {
                            append("@${node.label}")
                        }
                    }
                }
                is BodyInlineNode.Tag -> withStyle(SpanStyle(color = cap.accentPrimary)) { append("#${node.name}") }
                BodyInlineNode.Break -> append('\n')
            }
        }
    }
    Text(text, modifier = modifier, color = cap.textPrimary, fontSize = fontSize)
}
