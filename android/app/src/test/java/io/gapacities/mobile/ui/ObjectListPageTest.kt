package io.gapacities.mobile.ui

import io.gapacities.mobile.data.GapacitiesParsers
import io.gapacities.mobile.data.ObjectSummaryUi
import io.gapacities.mobile.data.SpaceUi
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Test

class ObjectListPageTest {
    private val rows = List(201) { index ->
        GapacitiesParsers.parseObjectSummary(JSONObject().put("id", "row-$index"))
    }
    private val state = StudioUiState(
        security = GapacitiesParsers.parseSecurityStatus(
            JSONObject().put("isLocked", false).put("confidentialLocked", false),
        ),
        activeSpace = SpaceUi("workspace", "Workspace", "", "", "", ""),
        objectListFilter = ObjectListFilter.Type("type-a"),
    )

    @Test
    fun usesLookaheadWithoutDisplayingTheExtraRowAtPageBoundaries() {
        assertEquals(100, OBJECT_PAGE_SIZE)
        for ((count, sizes) in listOf(
            0 to listOf(0),
            100 to listOf(100),
            101 to listOf(100, 1),
            200 to listOf(100, 100),
            201 to listOf(100, 100, 1),
        )) {
            val available = rows.take(count)
            val pages = sizes.indices.map { index -> loadObjectListPage(index) { load(available, it) } }

            assertEquals(sizes, pages.map { it.objects.size })
            assertEquals(sizes.indices.toList(), pages.map { it.index })
            assertEquals(sizes.indices.map { it < sizes.lastIndex }, pages.map { it.hasNext })
            assertEquals(available, pages.flatMap { it.objects })
        }
    }

    @Test
    fun vanishedPageClampsToTheLastAvailablePageAfterDeletionOrSync() {
        val remaining = rows.take(101)
        val page = loadObjectListPage(20) { load(remaining, it) }

        assertEquals(1, page.index)
        assertEquals(remaining.drop(100), page.objects)
        assertFalse(page.hasNext)
        assertEquals(ObjectListPage(0, emptyList(), false), loadObjectListPage(20) { emptyList() })
    }

    @Test
    fun pageControlsAndRefreshKeepCurrentRowsAndDiscardSupersededResponses() {
        val first = loadObjectListPage(0) { load(rows, it) }
        val firstRead = state.startObjectListRead(0)
        val loadedFirst = firstRead.finishObjectListRead(requireNotNull(firstRead.currentObjectListRead), first)
        assertSame(loadedFirst, loadedFirst.moveObjectListPage(-1))

        val next = loadedFirst.moveObjectListPage(1)
        assertEquals(1, next.currentObjectListRead?.requestedIndex)
        assertEquals(first, next.currentObjectListRead?.page)
        assertSame(next, next.moveObjectListPage(1))
        val second = loadObjectListPage(1) { load(rows.take(200), it) }
        val loadedSecond = next.finishObjectListRead(requireNotNull(next.currentObjectListRead), second)
        assertSame(loadedSecond, loadedSecond.moveObjectListPage(1))
        assertEquals(0, loadedSecond.moveObjectListPage(-1).currentObjectListRead?.requestedIndex)

        val refreshing = loadedSecond.startObjectListRead(1)
        val stale = requireNotNull(refreshing.currentObjectListRead)
        val retry = refreshing.startObjectListRead(1)
        assertSame(retry, retry.finishObjectListRead(stale, first))
        assertSame(retry, retry.failObjectListRead(stale))
        val failed = retry.failObjectListRead(requireNotNull(retry.currentObjectListRead))
        assertEquals(ObjectListLoadStatus.Failed, failed.currentObjectListRead?.status)
        assertEquals(second, failed.currentObjectListRead?.page)
        assertEquals(1, failed.currentObjectListRead?.requestedIndex)
    }

    @Test
    fun changingFilterKindSpaceOrLockStateHidesThePageAndRejectsItsResponse() {
        val page = ObjectListPage(1, rows.drop(100).take(100), true)
        val status = requireNotNull(state.security)
        val space = requireNotNull(state.activeSpace)
        val filters = listOf(
            ObjectListFilter.All,
            ObjectListFilter.Pinned,
            ObjectListFilter.Type("shared-id"),
            ObjectListFilter.Collection("shared-id"),
            ObjectListFilter.Collection("other-collection"),
        )
        for (filter in filters) {
            val loading = state.copy(objectListFilter = filter).startObjectListRead(1)
            val started = requireNotNull(loading.currentObjectListRead)
            val loaded = loading.finishObjectListRead(started, page)
            assertEquals(filter, loaded.currentObjectListRead?.filter)

            val otherFilters = (filters - filter) + listOf(null)
            val filterChanges: List<(StudioUiState) -> StudioUiState> = otherFilters.map { other ->
                { it.copy(objectListFilter = other) }
            }
            val changes: List<(StudioUiState) -> StudioUiState> = filterChanges + listOf(
                { it.copy(activeSpace = space.copy(id = "other-workspace")) },
                { it.copy(security = status.copy(confidentialLocked = true)) },
                { it.copy(security = status.copy(isLocked = true)) },
            )
            for (change in changes) {
                val changed = change(loaded)
                assertNull(changed.currentObjectListRead)
                assertNull(changed.dropObjectListReadOutsideScope().objectListRead)
                val switchedDuringRead = change(loading)
                assertSame(switchedDuringRead, switchedDuringRead.finishObjectListRead(started, page))
            }
        }
    }

    private fun load(available: List<ObjectSummaryUi>, index: Int): List<ObjectSummaryUi> =
        available.drop(index * 100).take(101)
}
