package io.gapacities.mobile.ui

import io.gapacities.mobile.data.ObjectSummaryUi

data class TrashScope(val spaceId: String, val confidentialLocked: Boolean)

class TrashPageRequest(val more: Boolean)

class TrashRestoreRequest(val objectId: String)

data class TrashState(
    val scope: TrashScope,
    val rows: List<ObjectSummaryUi> = emptyList(),
    val nextOffset: Int = 0,
    val hasMore: Boolean = false,
    val pageRequest: TrashPageRequest? = null,
    val failedPage: TrashPageRequest? = null,
    val restoreRequest: TrashRestoreRequest? = null,
    val restoreError: String? = null,
)

internal val StudioUiState.trashScope: TrashScope?
    get() {
        val spaceId = activeSpace?.id ?: return null
        val status = security?.takeUnless { it.isLocked } ?: return null
        return TrashScope(spaceId, status.confidentialLocked)
    }

internal val StudioUiState.currentTrash: TrashState?
    get() = trash?.takeIf { it.scope == trashScope }

internal fun StudioUiState.dropTrashOutsideScope(): StudioUiState =
    if (trash != null && currentTrash == null) copy(trash = null) else this
