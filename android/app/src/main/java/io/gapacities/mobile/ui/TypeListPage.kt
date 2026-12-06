package io.gapacities.mobile.ui

import io.gapacities.mobile.data.ObjectSummaryUi
import io.gapacities.mobile.data.SecurityStatusUi

internal const val TYPE_PAGE_SIZE = 100

data class TypeListPage(val index: Int, val objects: List<ObjectSummaryUi>, val hasNext: Boolean)

enum class TypeListLoadStatus { Loading, Loaded, Failed }

// Reads have distinct identities even if the user returns to the same page and scope.
class TypeListRead(
    val spaceId: String,
    val typeId: String,
    val confidentialLocked: Boolean,
    val requestedIndex: Int,
    val page: TypeListPage? = null,
    val status: TypeListLoadStatus = TypeListLoadStatus.Loading,
) {
    fun matchesScope(spaceId: String?, typeId: String?, security: SecurityStatusUi?): Boolean =
        this.spaceId == spaceId && this.typeId == typeId && security?.isLocked == false &&
            confidentialLocked == security.confidentialLocked
}

internal val StudioUiState.currentTypeListRead: TypeListRead?
    get() = typeListRead?.takeIf { it.matchesScope(activeSpace?.id, selectedTypeFilterId, security) }

internal fun StudioUiState.dropTypeListReadOutsideScope(): StudioUiState =
    if (typeListRead != null && currentTypeListRead == null) copy(typeListRead = null) else this

internal fun StudioUiState.startTypeListRead(index: Int): StudioUiState {
    val spaceId = activeSpace?.id ?: return dropTypeListReadOutsideScope()
    val typeId = selectedTypeFilterId ?: return dropTypeListReadOutsideScope()
    val status = security?.takeUnless { it.isLocked } ?: return dropTypeListReadOutsideScope()
    return copy(typeListRead = TypeListRead(spaceId, typeId, status.confidentialLocked, index.coerceAtLeast(0), currentTypeListRead?.page))
}

internal fun StudioUiState.finishTypeListRead(started: TypeListRead, page: TypeListPage): StudioUiState {
    if (currentTypeListRead !== started) return this
    return copy(typeListRead = TypeListRead(
        started.spaceId, started.typeId, started.confidentialLocked, page.index, page, TypeListLoadStatus.Loaded,
    ))
}

internal fun StudioUiState.failTypeListRead(started: TypeListRead): StudioUiState {
    if (currentTypeListRead !== started) return this
    return copy(typeListRead = TypeListRead(
        started.spaceId, started.typeId, started.confidentialLocked, started.requestedIndex, started.page,
        TypeListLoadStatus.Failed,
    ))
}

internal fun StudioUiState.moveTypeListPage(direction: Int): StudioUiState {
    val read = currentTypeListRead ?: return this
    val page = read.page ?: return this
    if (read.status == TypeListLoadStatus.Loading) return this
    val target = when {
        direction == -1 && page.index > 0 -> page.index - 1
        direction == 1 && page.hasNext && page.index < Int.MAX_VALUE -> page.index + 1
        else -> return this
    }
    return startTypeListRead(target)
}

internal fun loadTypeListPage(
    requestedIndex: Int,
    loadRows: (pageIndex: Int) -> List<ObjectSummaryUi>,
): TypeListPage {
    fun readPage(index: Int): TypeListPage {
        val rows = loadRows(index)
        return TypeListPage(index, rows.take(TYPE_PAGE_SIZE), rows.size > TYPE_PAGE_SIZE)
    }

    val requested = readPage(requestedIndex.coerceAtLeast(0))
    if (requested.index == 0 || requested.objects.isNotEmpty()) return requested

    // The current page can disappear after deleting objects or pulling sync changes.
    var lower = 0
    var upper = requested.index - 1
    var lastVisible = TypeListPage(0, emptyList(), hasNext = false)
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
