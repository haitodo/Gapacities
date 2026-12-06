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
