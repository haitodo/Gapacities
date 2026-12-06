package io.gapacities.mobile.ui

import io.gapacities.mobile.data.CollectionUi
import io.gapacities.mobile.data.ObjectSummaryUi
import io.gapacities.mobile.data.ObjectTypeUi
import io.gapacities.mobile.data.SecurityStatusUi

internal const val OBJECT_PAGE_SIZE = 100

sealed interface ObjectListFilter {
    data object All : ObjectListFilter
    data object Pinned : ObjectListFilter
    data class Type(val id: String) : ObjectListFilter
    data class Collection(val id: String) : ObjectListFilter
}

internal fun ObjectListFilter.isAvailable(
    types: List<ObjectTypeUi>,
    collections: List<CollectionUi>,
): Boolean = when (this) {
    ObjectListFilter.All, ObjectListFilter.Pinned -> true
    is ObjectListFilter.Type -> types.any { it.id == id }
    is ObjectListFilter.Collection -> collections.any { it.id == id }
}

data class ObjectListPage(val index: Int, val objects: List<ObjectSummaryUi>, val hasNext: Boolean)

enum class ObjectListLoadStatus { Loading, Loaded, Failed }

// Reads have distinct identities even if the user returns to the same page and scope.
class ObjectListRead(
    val spaceId: String,
    val filter: ObjectListFilter,
    val confidentialLocked: Boolean,
    val requestedIndex: Int,
    val page: ObjectListPage? = null,
    val status: ObjectListLoadStatus = ObjectListLoadStatus.Loading,
) {
    fun matchesScope(spaceId: String?, filter: ObjectListFilter?, security: SecurityStatusUi?): Boolean =
        this.spaceId == spaceId && this.filter == filter && security?.isLocked == false &&
            confidentialLocked == security.confidentialLocked
}

internal val StudioUiState.currentObjectListRead: ObjectListRead?
    get() = objectListRead?.takeIf { it.matchesScope(activeSpace?.id, objectListFilter, security) }

internal fun StudioUiState.dropObjectListReadOutsideScope(): StudioUiState =
    if (objectListRead != null && currentObjectListRead == null) copy(objectListRead = null) else this

internal fun StudioUiState.startObjectListRead(index: Int): StudioUiState {
    val spaceId = activeSpace?.id ?: return dropObjectListReadOutsideScope()
    val filter = objectListFilter ?: return dropObjectListReadOutsideScope()
    val status = security?.takeUnless { it.isLocked } ?: return dropObjectListReadOutsideScope()
    return copy(objectListRead = ObjectListRead(
        spaceId, filter, status.confidentialLocked, index.coerceAtLeast(0), currentObjectListRead?.page,
    ))
}

internal fun StudioUiState.finishObjectListRead(started: ObjectListRead, page: ObjectListPage): StudioUiState {
    if (currentObjectListRead !== started) return this
    return copy(objectListRead = ObjectListRead(
        started.spaceId, started.filter, started.confidentialLocked, page.index, page, ObjectListLoadStatus.Loaded,
    ))
}

internal fun StudioUiState.failObjectListRead(started: ObjectListRead): StudioUiState {
    if (currentObjectListRead !== started) return this
    return copy(objectListRead = ObjectListRead(
        started.spaceId, started.filter, started.confidentialLocked, started.requestedIndex, started.page,
        ObjectListLoadStatus.Failed,
    ))
}

internal fun StudioUiState.moveObjectListPage(direction: Int): StudioUiState {
    val read = currentObjectListRead ?: return this
    val page = read.page ?: return this
    if (read.status == ObjectListLoadStatus.Loading) return this
    val target = when {
        direction == -1 && page.index > 0 -> page.index - 1
        direction == 1 && page.hasNext && page.index < Int.MAX_VALUE -> page.index + 1
        else -> return this
    }
    return startObjectListRead(target)
}

internal fun loadObjectListPage(
    requestedIndex: Int,
    loadRows: (pageIndex: Int) -> List<ObjectSummaryUi>,
): ObjectListPage {
    fun readPage(index: Int): ObjectListPage {
        val rows = loadRows(index)
        return ObjectListPage(index, rows.take(OBJECT_PAGE_SIZE), rows.size > OBJECT_PAGE_SIZE)
    }

    val requested = readPage(requestedIndex.coerceAtLeast(0))
    if (requested.index == 0 || requested.objects.isNotEmpty()) return requested

    // The current page can disappear after deleting objects or pulling sync changes.
    var lower = 0
    var upper = requested.index - 1
    var lastVisible = ObjectListPage(0, emptyList(), hasNext = false)
    while (lower <= upper) {
        val page = readPage(lower + (upper - lower) / 2)
        if (page.objects.isEmpty()) {
            upper = page.index - 1
        } else if (!page.hasNext) {
            return page
        } else {
            lastVisible = page
            lower = page.index + 1
        }
    }
    return lastVisible
}
