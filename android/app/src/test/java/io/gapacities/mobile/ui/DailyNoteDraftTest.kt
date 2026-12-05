package io.gapacities.mobile.ui

import io.gapacities.mobile.data.BlockUi
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class DailyNoteDraftTest {
    @Test
    fun untamperedTemplateAndWhitespaceKeepTheDailyNoteUnsaved() {
        val prompt = block("prompt", "What did you learn today?")
        val blank = block("blank")
        val original = listOf(prompt, blank)
        val current = listOf(
            prompt.copy(id = "editor-prompt", sortKey = "a1", position = 1),
            blank.copy(content = "  \t\n\u3000"),
            block("trailing-newline"),
        )

        assertFalse(dailyNoteDraftBlocksChanged(original, original))
        assertFalse(dailyNoteDraftBlocksChanged(original, current))
        assertFalse(dailyNoteDraftBlocksChanged(emptyList(), listOf(blank.copy(content = "  "))))
    }

    @Test
    fun firstTextTaskAndAttachmentAreMeaningfulDraftChanges() {
        val block = block("draft-block")
        val original = listOf(block)

        assertTrue(dailyNoteDraftBlocksChanged(original, listOf(block.copy(content = "First edit"))))
        assertTrue(dailyNoteDraftBlocksChanged(original, listOf(block.copy(blockType = "todo"))))
        assertTrue(dailyNoteDraftBlocksChanged(original, listOf(block.copy(assetId = "attachment"))))
        assertTrue(dailyNoteDraftBlocksChanged(listOf(block.copy(content = "Prompt")), original))
    }

    @Test
    fun materializationCollisionKeepsTheConcurrentNoteAndOnlyAddsEditedDraftBlocks() {
        val persisted = block("other-editor", "Saved elsewhere")
        val untouched = block("template", "Template prompt")
        val edited = block("placeholder").copy(content = "My entry")
        val newTask = block("new-task").copy(blockType = "todo")
        val original = listOf(untouched, block("placeholder"))
        val current = listOf(untouched, edited, newTask, block("blank", "   "))

        val merged = mergeDailyNoteDraftBlocks(listOf(persisted), original, current)

        assertEquals(listOf(persisted, edited, newTask), merged)
    }

    @Test
    fun retryReplacesOrRemovesPreviouslyMergedDraftBlocksWithoutDuplicatingThem() {
        val latestRemote = block("other-editor", "Latest shared text")
        val earlierDraft = block("draft-entry", "Original local edit")
        val clearedDraft = block("draft-removed", "Local edit since cleared")
        val latestDraft = earlierDraft.copy(content = "Latest local edit")
        val current = listOf(latestDraft, clearedDraft.copy(content = "  "))
        val previousDraftIds = setOf(earlierDraft.id, clearedDraft.id)

        val merged = mergeDailyNoteDraftBlocks(
            existing = listOf(latestRemote, earlierDraft, clearedDraft),
            original = emptyList(),
            current = current,
            previousDraftBlockIds = previousDraftIds,
        )
        val retried = mergeDailyNoteDraftBlocks(merged, emptyList(), current, previousDraftIds)

        assertEquals(listOf(latestRemote, latestDraft), merged)
        assertEquals(merged, retried)
    }

    @Test
    fun retryRejectsOverwritingAnEditedDeletedOrOmittedPersistedBlock() {
        val original = block("draft-entry", "Original saved text")
        val remoteEdit = original.copy(content = "Concurrent change")
        val localEdit = original.copy(content = "Local change")
        val remoteNewBlock = block("new-remote-entry", "New shared text")
        val previous = listOf(original)
        val proposed = listOf(localEdit)

        assertTrue(dailyNoteDraftHasBlockConflict(previous, listOf(remoteEdit), proposed))
        assertTrue(dailyNoteDraftHasBlockConflict(previous, emptyList(), proposed))
        assertTrue(dailyNoteDraftHasBlockConflict(previous, listOf(original, remoteNewBlock), proposed))
    }

    @Test
    fun retryAcceptsAlreadySavedTextAndPreservesIndependentChanges() {
        val original = block("draft-entry", "Original saved text")
        val localEdit = original.copy(content = "Local change")
        val savedLocalEdit = localEdit.copy(objectId = "persisted-note", position = 1, sortKey = "a1")
        val remoteNewBlock = block("new-remote-entry", "New shared text")
        val previous = listOf(original)

        assertFalse(dailyNoteDraftHasBlockConflict(previous, previous, listOf(localEdit)))
        val persisted = listOf(savedLocalEdit, remoteNewBlock)
        val proposed = mergeDailyNoteDraftBlocks(
            existing = persisted,
            original = emptyList(),
            current = listOf(localEdit),
            previousDraftBlockIds = setOf(original.id),
        )
        assertEquals(listOf(localEdit, remoteNewBlock), proposed)
        assertFalse(dailyNoteDraftHasBlockConflict(previous, persisted, proposed))
    }

    @Test
    fun retryPreservesTheRemoteOrderOfSurvivingBlocks() {
        val first = block("first", "First original block")
        val second = block("second", "Second original block")
        val removable = block("third", "Removed by the local edit")
        val previous = listOf(first, second, removable)
        val remoteFirst = first.copy(position = 1, sortKey = "a2")
        val remoteSecond = second.copy(position = 0, sortKey = "a1")
        val remote = listOf(remoteSecond, remoteFirst, removable)
        val edited = first.copy(content = "Local edit")
        val added = block("new-local", "New local block")

        assertTrue(dailyNoteDraftHasBlockConflict(previous, remote, listOf(edited, second)))
        assertFalse(dailyNoteDraftHasBlockConflict(previous, remote, listOf(second, added, edited)))

        val reindexed = previous.mapIndexed { index, item ->
            item.copy(position = index.toLong(), sortKey = "a$index")
        }
        assertFalse(dailyNoteDraftHasBlockConflict(previous, reindexed, listOf(second, edited)))
    }

    private fun block(id: String, content: String = "") = BlockUi(
        id = id,
        objectId = "",
        position = 0,
        sortKey = "",
        blockType = "paragraph",
        content = content,
        checked = false,
        mediaId = null,
        assetId = null,
        calloutIcon = null,
        codeLanguage = null,
        rawPropsJson = "{}",
    )
}
