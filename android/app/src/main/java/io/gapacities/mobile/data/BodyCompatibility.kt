package io.gapacities.mobile.data

import org.json.JSONArray
import org.json.JSONObject
import java.net.URI

internal enum class BodyEditMode { Source, Rich, Protected, NonText }

private val inlineBlockTypes = setOf(
    "paragraph", "heading1", "heading2", "heading3", "heading4", "todo", "bullet", "numbered",
    "quote", "callout",
)
private val nonTextBlockTypes = setOf("divider", "image", "attachment")
private val markOrder = listOf("link", "bold", "italic", "underline", "strike", "highlight", "code")

internal data class BodyInlineMark(val type: String, val href: String? = null)

internal sealed interface BodyInlineNode {
    data class Text(val text: String, val marks: List<BodyInlineMark>) : BodyInlineNode
    data class Mention(val objectId: String, val label: String) : BodyInlineNode
    data class Tag(val tagId: String?, val name: String) : BodyInlineNode
    data object Break : BodyInlineNode
}

internal data class BodyRichText(val nodes: List<BodyInlineNode>)

private fun BlockUi.bodyProps(): JSONObject? = runCatching { JSONObject(rawPropsJson) }.getOrNull()

internal val BlockUi.bodyMode: BodyEditMode
    get() {
        if (blockType in nonTextBlockTypes) return BodyEditMode.NonText
        if (blockType !in inlineBlockTypes && blockType != "code") return BodyEditMode.Protected
        val props = bodyProps() ?: return BodyEditMode.Protected
        if (!props.has("rich")) return BodyEditMode.Source
        if (blockType in inlineBlockTypes && verifiedRichBody() != null) return BodyEditMode.Rich
        return BodyEditMode.Protected
    }

internal fun BlockUi.canConvertBodyTo(targetType: String): Boolean {
    if (targetType !in inlineBlockTypes && targetType != "code") return false
    if (bodyMode == BodyEditMode.Protected || bodyMode == BodyEditMode.NonText) return false
    if (blockType == "code" || targetType == "code") {
        return bodyMode == BodyEditMode.Source && content.none { it in "`*~_=#@[]<>\n\r" }
    }
    return true
}

private fun JSONObject.bodyIndent(): Int = optInt("indent").coerceIn(0, 4)

internal val BlockUi.bodyIndent: Int
    get() = bodyProps()?.bodyIndent() ?: 0

private fun BlockUi.outdent(props: JSONObject, indent: Int): BlockUi {
    if (indent == 1) props.remove("indent") else props.put("indent", indent - 1)
    return copy(rawPropsJson = props.toString())
}

private fun BlockUi.exitTodo(): BlockUi {
    val props = JSONObject(rawPropsJson)
    val indent = props.bodyIndent()
    if (indent > 0) return outdent(props, indent)
    props.remove("checked")
    props.remove("priority")
    props.remove("dueDate")
    return copy(blockType = "paragraph", checked = false, rawPropsJson = props.toString())
}

private fun BlockUi.matchesTodoInput(text: String): Boolean =
    blockType == "todo" && content == text && bodyMode == BodyEditMode.Source

internal fun BlockUi.backspaceAtTodoStart(text: String): BlockUi =
    if (matchesTodoInput(text)) exitTodo() else this

internal fun List<BlockUi>.enterInTodo(
    id: String,
    text: String,
    selectionStart: Int,
    selectionEnd: Int,
    newTodo: BlockUi,
): List<BlockUi> {
    val index = indexOfFirst { it.id == id }
    val todo = getOrNull(index) ?: return this
    if (!todo.matchesTodoInput(text) || selectionStart !in 0..selectionEnd || selectionEnd > text.length) return this

    return toMutableList().apply {
        if (text.isEmpty()) {
            this[index] = todo.exitTodo()
        } else {
            val props = JSONObject().put("checked", false).put("priority", "medium")
            val indent = todo.bodyIndent
            if (indent > 0) props.put("indent", indent)
            this[index] = todo.copy(content = text.substring(0, selectionStart))
            add(index + 1, newTodo.copy(content = text.substring(selectionEnd), rawPropsJson = props.toString()))
        }
    }
}

private fun BlockUi.isPlainParagraph(): Boolean =
    blockType == "paragraph" && bodyMode == BodyEditMode.Source && mediaId == null && assetId == null

internal fun BlockUi.canReceiveQuickNote(): Boolean = isPlainParagraph() && content.isBlank()

internal fun List<BlockUi>.backspaceAtEmptyParagraph(index: Int): List<BlockUi> {
    val paragraph = getOrNull(index) ?: return this
    if (paragraph.content.isNotEmpty() || !paragraph.isPlainParagraph()) return this
    val props = JSONObject(paragraph.rawPropsJson)
    val indent = props.bodyIndent()
    return when {
        indent > 0 -> toMutableList().apply { this[index] = paragraph.outdent(props, indent) }
        getOrNull(index - 1)?.blockType in inlineBlockTypes -> toMutableList().apply { removeAt(index) }
        else -> this
    }
}

internal fun BlockUi.verifiedRichBody(): BodyRichText? =
    bodyProps()?.optJSONArray("rich")?.let { verifiedRichBody(content, it) }

internal fun verifiedRichBody(content: String, rawRich: JSONArray): BodyRichText? {
    if (rawRich.length() > 4096) return null
    val nodes = List(rawRich.length()) { index ->
        readInlineNode(rawRich.optJSONObject(index) ?: return null) ?: return null
    }
    // Windows accepts cached rich JSON only when the authored Markdown agrees with its projection.
    return BodyRichText(nodes).takeIf { serializeInlineNodes(it.nodes) == content }
}

private fun readInlineNode(raw: JSONObject): BodyInlineNode? {
    val type = raw.opt("type")
    if (raw.has("content")) return null
    if (type != "text" && raw.has("marks") && raw.optJSONArray("marks")?.length() != 0) return null
    return when (type) {
        "text" -> readTextNode(raw)
        "mention" -> raw.optJSONObject("attrs")?.let { attrs ->
            val id = attrs.opt("objectId") as? String ?: return null
            val label = attrs.opt("label") as? String ?: return null
            BodyInlineNode.Mention(id, label)
        }
        "tag" -> raw.optJSONObject("attrs")?.let { attrs ->
            val tagId = when (val value = attrs.opt("tagId")) {
                null, JSONObject.NULL -> null
                is String -> value.takeUnless(String::isEmpty)
                else -> return null
            }
            val name = attrs.opt("name") as? String ?: return null
            BodyInlineNode.Tag(tagId, name.removePrefix("#"))
        }
        "hard_break" -> BodyInlineNode.Break
        else -> null
    }
}

private fun readTextNode(raw: JSONObject): BodyInlineNode.Text? {
    val text = (raw.opt("text") as? String)?.takeUnless(String::isEmpty) ?: return null
    val marks = if (raw.has("marks")) raw.optJSONArray("marks") ?: return null else JSONArray()
    if (marks.length() > 8) return null
    val parsed = List(marks.length()) { index ->
        val mark = marks.optJSONObject(index) ?: return null
        val type = mark.opt("type") as? String ?: return null
        if (type !in markOrder) return null
        val href = if (type == "link") {
            val value = mark.optJSONObject("attrs")?.opt("href") as? String ?: return null
            value.takeIf(::isSafeBodyLink) ?: return null
        } else null
        BodyInlineMark(type, href)
    }
    if (parsed.map(BodyInlineMark::type).toSet().size != parsed.size) return null
    return BodyInlineNode.Text(text, parsed.sortedBy { markOrder.indexOf(it.type) })
}

internal fun isSafeBodyLink(href: String): Boolean {
    if (href.length > 2048 || href.any { it !in '!'..'~' }) return false
    val parsed = runCatching { URI(href) }.getOrNull() ?: return false
    return when (parsed.scheme) {
        "https", "http" -> parsed.isWindowsCanonicalWebUrl()
        "mailto" -> !parsed.rawSchemeSpecificPart.isNullOrEmpty()
        else -> false
    }
}

private fun URI.isWindowsCanonicalWebUrl(): Boolean {
    // Windows verifies saved rich JSON after URL.href canonicalization. Unknown URL forms stay read-only.
    val host = host ?: return false
    if (host != host.lowercase() || host.startsWith('[') || rawUserInfo != null) return false
    if (port == 80 && scheme == "http" || port == 443 && scheme == "https" || port > 65535) return false
    val authority = if (port == -1) host else "$host:$port"
    if (rawAuthority != authority || rawPath.isNullOrEmpty() || normalize().rawPath != rawPath) return false
    if (rawPath.split('/').any {
            val decoded = it.replace("%2e", ".", ignoreCase = true)
            decoded == "." || decoded == ".."
        } || rawQuery?.contains('\'') == true
    ) return false

    val labels = host.trimEnd('.').split('.')
    val last = labels.last()
    val numericHost = last.all(Char::isDigit) || last.startsWith("0x")
    return !numericHost || host == labels.joinToString(".") && labels.size == 4 && labels.all { label ->
        val number = label.toIntOrNull()
        number != null && number in 0..255 && label == number.toString()
    }
}

private fun serializeInlineNodes(nodes: List<BodyInlineNode>, outer: List<BodyInlineMark> = emptyList()): String =
    buildString {
        var index = 0
        while (index < nodes.size) {
            when (val node = nodes[index]) {
                is BodyInlineNode.Text -> {
                    val mark = node.marks.firstOrNull { it !in outer }
                    if (mark == null) {
                        append(node.text)
                    } else {
                        var end = index + 1
                        while (end < nodes.size && (nodes[end] as? BodyInlineNode.Text)?.marks?.contains(mark) == true) end++
                        val inner = serializeInlineNodes(nodes.subList(index, end), outer + mark)
                        append(wrapInlineMark(mark, inner))
                        index = end - 1
                    }
                }
                is BodyInlineNode.Mention -> append(
                    if (node.objectId.isNotEmpty()) "@[[${node.objectId}|${node.label}]]" else "@${node.label}",
                )
                is BodyInlineNode.Tag -> if (node.name.isNotEmpty()) append(
                    node.tagId?.let { "#[[$it|${node.name}]]" } ?: "#${node.name}",
                ) else Unit
                BodyInlineNode.Break -> append('\n')
            }
            index++
        }
    }

private fun wrapInlineMark(mark: BodyInlineMark, inner: String): String {
    if (inner.isEmpty()) return inner
    return when (mark.type) {
        "link" -> if (inner == mark.href) inner else "[$inner](${mark.href})"
        "bold" -> "**$inner**"
        "italic" -> "*$inner*"
        "underline" -> "<u>$inner</u>"
        "strike" -> "~~$inner~~"
        "highlight" -> "==$inner=="
        "code" -> if ('`' in inner) "`` $inner ``" else "`$inner`"
        else -> inner
    }
}

internal fun BlockUi.editRichBodyRun(index: Int, expectedText: String, newText: String): BlockUi? {
    if (blockType !in inlineBlockTypes) return null
    val props = bodyProps() ?: return null
    val raw = props.optJSONArray("rich") ?: return null
    val body = verifiedRichBody(content, raw) ?: return null
    val run = body.nodes.getOrNull(index) as? BodyInlineNode.Text ?: return null
    if (run.text != expectedText) return null
    if (run.text == newText) return this

    val next = JSONArray()
    for (i in 0 until raw.length()) {
        val existing = raw.getJSONObject(i)
        if (i != index) {
            next.put(existing)
            continue
        }
        newText.replace("\r\n", "\n").replace('\r', '\n').split('\n').forEachIndexed { lineIndex, line ->
            if (lineIndex > 0) next.put(JSONObject().put("type", "hard_break"))
            if (line.isNotEmpty()) next.put(JSONObject(existing.toString()).put("text", line))
        }
    }
    return withRichBody(props, next)
}

internal fun BlockUi.appendBodyReference(reference: InlineAstSegment): BlockUi? {
    if (blockType !in inlineBlockTypes) return null
    val props = bodyProps() ?: return null
    val (type, attrs, token) = when (reference) {
        is InlineAstSegment.InlineObjectMention -> {
            val label = reference.label.replace("]", "").trim().ifEmpty { "無題" }
            val id = reference.objectId.trim().takeIf { it.isNotEmpty() && '|' !in it && ']' !in it } ?: return null
            Triple("mention", JSONObject().put("objectId", id).put("label", label), GapacitiesParsers.formatInlineObjectMention(id, label))
        }
        is InlineAstSegment.InlineTagRef -> {
            val name = reference.displayName.replace("]", "").trim().removePrefix("#").ifEmpty { return null }
            val id = reference.tagId.trim().takeIf { it.isNotEmpty() && '|' !in it && ']' !in it } ?: return null
            Triple("tag", JSONObject().put("tagId", id).put("name", name), GapacitiesParsers.formatInlineTagToken(id, name))
        }
        is InlineAstSegment.PlainText -> return null
    }
    if (!props.has("rich")) return copy(content = content + bodyReferenceSeparator() + token)
    val raw = props.optJSONArray("rich") ?: return null
    if (verifiedRichBody(content, raw) == null) return null
    val space = bodyReferenceSeparator()
    if (space.isNotEmpty()) raw.put(JSONObject().put("type", "text").put("text", space))
    raw.put(JSONObject().put("type", type).put("attrs", attrs))
    return withRichBody(props, raw)
}

private fun BlockUi.bodyReferenceSeparator(): String =
    if (content.isEmpty() || content.last().isWhitespace()) "" else " "

private fun BlockUi.withRichBody(props: JSONObject, raw: JSONArray): BlockUi? {
    if (raw.length() > 4096) return null
    if (raw.length() == 0) {
        props.remove("rich")
        return copy(content = "", rawPropsJson = props.toString())
    }
    val nodes = List(raw.length()) { index -> readInlineNode(raw.getJSONObject(index)) ?: return null }
    return copy(content = serializeInlineNodes(nodes), rawPropsJson = props.put("rich", raw).toString())
}
