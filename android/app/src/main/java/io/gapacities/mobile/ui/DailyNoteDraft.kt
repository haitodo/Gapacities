package io.gapacities.mobile.ui

import io.gapacities.mobile.data.BlockUi
import io.gapacities.mobile.data.ObjectSummaryUi

internal fun ObjectSummaryUi.editorStateKey(): String =
    dailyDate?.let { "daily/$spaceId/$it" } ?: "object/$id"

private fun BlockUi.hasDailyNoteContent(): Boolean =
    content.isNotBlank() || blockType == "todo" || mediaId != null || assetId != null

private fun BlockUi.editableContent(): BlockUi =
    copy(id = "", objectId = "", sortKey = "", position = 0L)

internal fun dailyNoteDraftBlocksChanged(original: List<BlockUi>, current: List<BlockUi>): Boolean =
    original.filter(BlockUi::hasDailyNoteContent).map(BlockUi::editableContent) !=
        current.filter(BlockUi::hasDailyNoteContent).map(BlockUi::editableContent)

internal fun mergeDailyNoteDraftBlocks(
    existing: List<BlockUi>,
    original: List<BlockUi>,
    current: List<BlockUi>,
    previousDraftBlockIds: Set<String> = emptySet(),
): List<BlockUi> {
    val originalById = original.associateBy(BlockUi::id)
    val changes = current.filter { block ->
        block.hasDailyNoteContent() &&
            block.editableContent() != originalById[block.id]?.editableContent()
    }
    val changesById = changes.associateBy(BlockUi::id)
    val existingIds = existing.mapTo(mutableSetOf(), BlockUi::id)
    // Preview IDs are unique to this draft. Matching IDs are blocks already written by a save attempt.
    val kept = existing.mapNotNull { block ->
        if (block.id in previousDraftBlockIds) changesById[block.id] else changesById[block.id] ?: block
    }
    return kept + changes.filter { it.id.isBlank() || it.id !in existingIds }
}

internal fun dailyNoteDraftHasBlockConflict(
    previous: List<BlockUi>,
    persisted: List<BlockUi>,
    proposed: List<BlockUi>,
): Boolean {
    val before = previous.associate { it.id to it.editableContent() }
    val remote = persisted.associate { it.id to it.editableContent() }
    val after = proposed.associate { it.id to it.editableContent() }
    val contentConflict = (before.keys + remote.keys).any { id ->
        before[id] != remote[id] && after[id] != remote[id]
    }
    if (contentConflict) return true

    val sharedIds = before.keys intersect remote.keys intersect after.keys
    val remoteOrder = persisted.map(BlockUi::id).filter(sharedIds::contains)
    val previousOrder = previous.map(BlockUi::id).filter(sharedIds::contains)
    val proposedOrder = proposed.map(BlockUi::id).filter(sharedIds::contains)
    return remoteOrder != previousOrder && proposedOrder != remoteOrder
}
