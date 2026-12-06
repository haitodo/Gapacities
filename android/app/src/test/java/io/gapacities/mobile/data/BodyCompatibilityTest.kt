package io.gapacities.mobile.data

import java.io.File
import java.net.URI
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class BodyCompatibilityTest {
    private val fixture = javaClass.getResourceAsStream("/windows-note-body-round-trip.json")!!
        .bufferedReader(Charsets.UTF_8).use { JSONObject(it.readText()) }
    private val windowsBlocks = fixture.getJSONArray("windowsBlocks")
    private val paragraph = GapacitiesParsers.parseBlock(windowsBlocks.getJSONObject(0))
    private val mention = InlineAstSegment.InlineObjectMention("other-object", "関連メモ")

    @Test
    fun savesAnEditedWindowsBodyWithRichRunsAndStructuredBlocksIntact() {
        val blocks = List(windowsBlocks.length()) { GapacitiesParsers.parseBlock(windowsBlocks.getJSONObject(it)) }
        val edit = fixture.getJSONObject("edit")
        assertEquals(edit.getString("blockId"), blocks.first().id)
        assertEquals(BodyEditMode.Rich, blocks.first().bodyMode)

        val edited = requireNotNull(blocks.first().editRichBodyRun(
            edit.getInt("nodeIndex"), edit.getString("expectedText"), edit.getString("replacementText"),
        ))
        val saved = JSONArray((listOf(edited) + blocks.drop(1)).map(BlockUi::toBlockInputJson))
        val expected = JSONArray().put(fixture.getJSONObject("expectedAndroidBlock"))
        for (index in 1 until windowsBlocks.length()) expected.put(windowsBlocks.getJSONObject(index))

        assertTrue(saved.toString(2), expected.similar(saved))
        assertEquals(BodyEditMode.Rich, GapacitiesParsers.parseBlock(saved.getJSONObject(0)).bodyMode)
        System.getenv("GAPACITIES_ANDROID_BODY_OUTPUT")?.let { File(it).writeText(saved.toString(2)) }
    }

    @Test
    fun preservesUnicodeLiteralMarkdownAndBreaksEnteredInARichTextRun() {
        val before = requireNotNull(paragraph.verifiedRichBody()).nodes
        val originalRun = before.last() as BodyInlineNode.Text
        val firstLine = "更新 **literal** #not-a-tag 👩🏽‍💻"
        val secondLine = "次の行 🚀"
        val edited = requireNotNull(paragraph.editRichBodyRun(
            before.lastIndex, originalRun.text, "$firstLine\r\n$secondLine",
        ))
        val after = requireNotNull(edited.verifiedRichBody()).nodes

        assertEquals(before.dropLast(1), after.dropLast(3))
        assertEquals(listOf(
            BodyInlineNode.Text(firstLine, emptyList()),
            BodyInlineNode.Break,
            BodyInlineNode.Text(secondLine, emptyList()),
        ), after.takeLast(3))
        assertTrue(edited.content.endsWith("$firstLine\n$secondLine"))
    }

    @Test
    fun clearingTheLastRichRunLeavesAnEditableEmptyParagraph() {
        val original = paragraph.copy(
            content = "**Word**",
            rawPropsJson = """{"width":"wide","rich":[{"type":"text","text":"Word","marks":[{"type":"bold"}]}]}""",
        )
        val cleared = requireNotNull(original.editRichBodyRun(0, "Word", ""))

        assertEquals("", cleared.content)
        assertEquals(BodyEditMode.Source, cleared.bodyMode)
        assertEquals("wide", cleared.toBlockInputJson().getJSONObject("props").getString("width"))
    }

    @Test
    fun backspaceTurnsTheEmptyMiddleTodoIntoAnEmptyParagraph() {
        val first = paragraph.copy(id = "first", blockType = "todo", content = "First", rawPropsJson = "{}")
        val middle = first.copy(
            id = "middle", content = "", checked = true,
            rawPropsJson = """{"width":"wide","checked":true,"priority":"high","dueDate":"2026-12-08"}""",
        )
        val last = first.copy(id = "last", content = "Last")
        val converted = middle.copy(blockType = "paragraph", checked = false, rawPropsJson = """{"width":"wide"}""")

        assertEquals(listOf(first, converted, last), listOf(first, middle.backspaceAtTodoStart(""), last))
        assertEquals(first, first.backspaceAtTodoStart(""))
    }

    @Test
    fun secondBackspaceRemovesTheEmptyParagraphBetweenTodos() {
        val first = paragraph.copy(
            id = "first", blockType = "todo", content = "First", checked = true,
            rawPropsJson = """{"checked":true,"priority":"high"}""",
        )
        val middle = first.copy(id = "middle", content = "").backspaceAtTodoStart("")
        val last = first.copy(id = "last", content = "Last", checked = false)
        assertEquals(listOf(first, last), listOf(first, middle, last).backspaceAtEmptyParagraph(1))
    }

    @Test
    fun backspaceKeepsTheFirstParagraphAndPreservesContentAndIndentation() {
        val empty = paragraph.copy(content = "", rawPropsJson = "{}")
        val previous = empty.copy(id = "previous", content = "Previous")
        val spaces = listOf(previous, empty.copy(content = " "))
        val protected = listOf(previous, empty.copy(rawPropsJson = """{"rich":null}"""))
        val afterImage = listOf(previous.copy(blockType = "image"), empty)
        val indented = listOf(previous, empty.copy(rawPropsJson = """{"indent":1}"""))

        assertEquals(listOf(empty), listOf(empty).backspaceAtEmptyParagraph(0))
        assertEquals(spaces, spaces.backspaceAtEmptyParagraph(1))
        assertEquals(protected, protected.backspaceAtEmptyParagraph(1))
        assertEquals(afterImage, afterImage.backspaceAtEmptyParagraph(1))
        assertEquals(listOf(previous, empty), indented.backspaceAtEmptyParagraph(1))
    }

    @Test
    fun backspacePreservesTaskTextAndOutdentsBeforeConverting() {
        val todo = paragraph.copy(
            blockType = "todo", checked = true, content = "Keep this text",
            rawPropsJson = """{"width":"wide","checked":true,"indent":1}""",
        )
        val outdented = todo.backspaceAtTodoStart(todo.content)
        assertEquals(todo.copy(rawPropsJson = """{"width":"wide","checked":true}"""), outdented)
        assertEquals(
            todo.copy(blockType = "paragraph", checked = false, rawPropsJson = """{"width":"wide"}"""),
            outdented.backspaceAtTodoStart(todo.content),
        )

        val protected = todo.copy(rawPropsJson = """{"rich":null}""")
        assertEquals(protected, protected.backspaceAtTodoStart(protected.content))
    }

    @Test
    fun enterInsertsAnUncheckedTodoBetweenRowsAndSplitsTheTextAtTheSelection() {
        val current = paragraph.copy(
            blockType = "todo", checked = true, content = "見積もり📋を送る",
            rawPropsJson = """{"checked":true,"priority":"high","dueDate":"2026-12-08","indent":2,"width":"wide"}""",
        )
        val newTodo = current.copy(id = "new-todo", sortKey = "", content = "", checked = false, rawPropsJson = "{}")
        val later = current.copy(id = "later-todo", content = "次のタスク")
        val blocks = listOf(current, later)
        val expectedProps = JSONObject("""{"checked":false,"priority":"medium","indent":2}""")
        val end = current.content.length

        val inserted = blocks.enterInTodo(current.id, current.content, end, end, newTodo)
        assertTrue(expectedProps.similar(JSONObject(inserted[1].rawPropsJson)))
        assertEquals(listOf(current, newTodo.copy(rawPropsJson = inserted[1].rawPropsJson), later), inserted)

        val split = blocks.enterInTodo(current.id, current.content, 4, 6, newTodo)
        assertTrue(expectedProps.similar(JSONObject(split[1].rawPropsJson)))
        assertEquals(
            listOf(current.copy(content = "見積もり"), newTodo.copy(content = "を送る", rawPropsJson = split[1].rawPropsJson), later),
            split,
        )
        assertEquals(blocks, blocks.enterInTodo(current.id, current.content, 4, end + 1, newTodo))
    }

    @Test
    fun enterOnAnEmptyTodoOutdentsAndThenReturnsToAParagraph() {
        val empty = paragraph.copy(blockType = "todo", content = "", rawPropsJson = """{"indent":1}""")
        val newTodo = empty.copy(id = "new-todo")
        val outdented = empty.copy(rawPropsJson = "{}")

        assertEquals(listOf(outdented), listOf(empty).enterInTodo(empty.id, "", 0, 0, newTodo))
        assertEquals(
            listOf(outdented.copy(blockType = "paragraph", checked = false)),
            listOf(outdented).enterInTodo(outdented.id, "", 0, 0, newTodo),
        )
    }

    @Test
    fun editsLinkLabelsWithoutChangingTheirDestinationAndRejectsStaleOrAtomicRuns() {
        val nodes = requireNotNull(paragraph.verifiedRichBody()).nodes
        val linkIndex = nodes.indexOfFirst { it is BodyInlineNode.Text && it.marks.any { mark -> mark.type == "link" } }
        val link = nodes[linkIndex] as BodyInlineNode.Text
        val mentionIndex = nodes.indexOfFirst { it is BodyInlineNode.Mention }
        val edited = requireNotNull(paragraph.editRichBodyRun(linkIndex, link.text, "新しいリンク"))
        val reloaded = requireNotNull(edited.verifiedRichBody()).nodes

        assertEquals(link.copy(text = "新しいリンク"), reloaded[linkIndex])
        assertNull(edited.editRichBodyRun(linkIndex, link.text, "Stale text"))
        assertNull(paragraph.editRichBodyRun(mentionIndex, "参照メモ", "Cannot replace the object ID"))
    }

    @Test
    fun insertsIdBoundReferencesIntoBothVerifiedRichAndLegacyMarkdownBodies() {
        val original = requireNotNull(paragraph.verifiedRichBody()).nodes
        val tag = InlineAstSegment.InlineTagRef("other-tag", "#研究")
        val withMention = requireNotNull(paragraph.appendBodyReference(mention))
        val withTag = requireNotNull(withMention.appendBodyReference(tag))
        val nodes = requireNotNull(withTag.verifiedRichBody()).nodes

        assertEquals(original, nodes.take(original.size))
        assertEquals(BodyInlineNode.Mention("other-object", "関連メモ"), nodes[original.size + 1])
        assertEquals(BodyInlineNode.Tag("other-tag", "研究"), nodes.last())
        assertTrue(withTag.content.endsWith("@[[other-object|関連メモ]] #[[other-tag|研究]]"))

        val legacy = paragraph.copy(content = "Legacy **source**", rawPropsJson = """{"legacyFlag":true}""")
        val appended = requireNotNull(legacy.appendBodyReference(tag))
        assertEquals(BodyEditMode.Source, appended.bodyMode)
        assertEquals("Legacy **source** #[[other-tag|研究]]", appended.content)
        assertTrue(appended.toBlockInputJson().getJSONObject("props").getBoolean("legacyFlag"))
    }

    @Test
    fun refusesEditsToInvalidStaleOrUnsupportedRichBodies() {
        fun propsWith(change: (JSONArray) -> Unit): String {
            val props = JSONObject(paragraph.rawPropsJson)
            change(props.getJSONArray("rich"))
            return props.toString()
        }
        val unknownNode = propsWith { it.getJSONObject(0).put("type", "future_inline") }
        val unknownMark = propsWith {
            it.getJSONObject(1).getJSONArray("marks").getJSONObject(0).put("type", "future_mark")
        }
        val malformedBreak = propsWith {
            it.getJSONObject(it.length() - 2).put("marks", "invalid")
        }
        val unsafeLink = paragraph.copy(
            content = "[Click](javascript:alert(1))",
            rawPropsJson = """{"rich":[{"type":"text","text":"Click","marks":[{"type":"link","attrs":{"href":"javascript:alert(1)"}}]}]}""",
        )
        val invalid = listOf(
            paragraph.copy(content = paragraph.content + " Stale projection"),
            paragraph.copy(rawPropsJson = """{"rich":null}"""),
            paragraph.copy(rawPropsJson = """{"rich":[null]}"""),
            paragraph.copy(rawPropsJson = unknownNode),
            paragraph.copy(rawPropsJson = unknownMark),
            paragraph.copy(rawPropsJson = malformedBreak),
            unsafeLink,
        )
        for (block in invalid) {
            assertEquals(BodyEditMode.Protected, block.bodyMode)
            assertNull(block.verifiedRichBody())
            assertNull(block.editRichBodyRun(1, "「重要」", "Local replacement"))
            assertNull(block.appendBodyReference(mention))
            assertFalse(block.canConvertBodyTo("quote"))
            assertTrue(JSONObject(block.rawPropsJson).similar(block.toBlockInputJson().getJSONObject("props")))
        }
    }

    @Test
    fun protectsLiteralSiblingRunsWhenWindowsWouldNormalizeTheLink() {
        val examples = fixture.getJSONArray("nonCanonicalLinks")
        for (index in 0 until examples.length()) {
            val example = examples.getJSONObject(index)
            val href = example.getString("href")
            val canonicalHref = example.getString("canonicalHref")
            val input = example.getJSONObject("block")
            val block = GapacitiesParsers.parseBlock(input)
            val literal = input.getJSONObject("props").getJSONArray("rich").getJSONObject(1).getString("text")

            assertTrue(URI(href).host.isNotEmpty())
            assertTrue(isSafeBodyLink(canonicalHref))
            assertEquals(href, BodyEditMode.Protected, block.bodyMode)
            assertNull(href, block.editRichBodyRun(1, literal, "Attempted change"))
            assertNull(href, block.appendBodyReference(mention))
            assertTrue(href, input.similar(block.toBlockInputJson()))
        }
    }

    @Test
    fun protectsStructuredAndUnknownBlocksFromTextReplacementOrConversion() {
        val table = GapacitiesParsers.parseBlock(windowsBlocks.getJSONObject(1))
        val toggle = GapacitiesParsers.parseBlock(windowsBlocks.getJSONObject(2))
        for (block in listOf(table, toggle, paragraph.copy(blockType = "future_structure"))) {
            assertEquals(BodyEditMode.Protected, block.bodyMode)
            assertNull(block.editRichBodyRun(1, "「重要」", "Local replacement"))
            assertNull(block.appendBodyReference(mention))
            assertFalse(block.canConvertBodyTo("paragraph"))
        }
        assertFalse(paragraph.canConvertBodyTo("code"))
        val sourceCode = paragraph.copy(blockType = "code", content = "return value", rawPropsJson = "{}")
        assertEquals(BodyEditMode.Source, sourceCode.bodyMode)
        assertNull(sourceCode.appendBodyReference(mention))
        assertTrue(sourceCode.canConvertBodyTo("paragraph"))
        assertFalse(sourceCode.canConvertBodyTo("table"))
    }
}
