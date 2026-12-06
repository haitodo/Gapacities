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

class TypeListPageTest {
    private val rows = List(201) { index ->
        GapacitiesParsers.parseObjectSummary(JSONObject().put("id", "row-$index"))
    }
    private val state = StudioUiState(
        security = GapacitiesParsers.parseSecurityStatus(
            JSONObject().put("isLocked", false).put("confidentialLocked", false),
        ),
        activeSpace = SpaceUi("workspace", "Workspace", "", "", "", ""),
        selectedTypeFilterId = "type-a",
    )

    @Test
    fun usesLookaheadWithoutDisplayingTheExtraRowAtPageBoundaries() {
        assertEquals(100, TYPE_PAGE_SIZE)
        for ((count, sizes) in listOf(
            0 to listOf(0),
            100 to listOf(100),
            101 to listOf(100, 1),
            200 to listOf(100, 100),
            201 to listOf(100, 100, 1),
        )) {
            val available = rows.take(count)
            val pages = sizes.indices.map { index -> loadTypeListPage(index) { load(available, it) } }

            assertEquals(sizes, pages.map { it.objects.size })
            assertEquals(sizes.indices.toList(), pages.map { it.index })
            assertEquals(sizes.indices.map { it < sizes.lastIndex }, pages.map { it.hasNext })
            assertEquals(available, pages.flatMap { it.objects })
        }
    }

    @Test
    fun vanishedPageClampsToTheLastAvailablePageAfterDeletionOrSync() {
        val remaining = rows.take(101)
        val page = loadTypeListPage(20) { load(remaining, it) }

        assertEquals(1, page.index)
        assertEquals(remaining.drop(100), page.objects)
        assertFalse(page.hasNext)
        assertEquals(TypeListPage(0, emptyList(), false), loadTypeListPage(20) { emptyList() })
    }

    @Test
    fun pageControlsAndRefreshKeepCurrentRowsAndDiscardSupersededResponses() {
        val first = loadTypeListPage(0) { load(rows, it) }
        val firstRead = state.startTypeListRead(0)
        val loadedFirst = firstRead.finishTypeListRead(requireNotNull(firstRead.currentTypeListRead), first)
        assertSame(loadedFirst, loadedFirst.moveTypeListPage(-1))

        val next = loadedFirst.moveTypeListPage(1)
        assertEquals(1, next.currentTypeListRead?.requestedIndex)
        assertEquals(first, next.currentTypeListRead?.page)
        assertSame(next, next.moveTypeListPage(1))
        val second = loadTypeListPage(1) { load(rows.take(200), it) }
        val loadedSecond = next.finishTypeListRead(requireNotNull(next.currentTypeListRead), second)
        assertSame(loadedSecond, loadedSecond.moveTypeListPage(1))
        assertEquals(0, loadedSecond.moveTypeListPage(-1).currentTypeListRead?.requestedIndex)

        val refreshing = loadedSecond.startTypeListRead(1)
        val stale = requireNotNull(refreshing.currentTypeListRead)
        val retry = refreshing.startTypeListRead(1)
        assertSame(retry, retry.finishTypeListRead(stale, first))
        assertSame(retry, retry.failTypeListRead(stale))
        val failed = retry.failTypeListRead(requireNotNull(retry.currentTypeListRead))
        assertEquals(TypeListLoadStatus.Failed, failed.currentTypeListRead?.status)
        assertEquals(second, failed.currentTypeListRead?.page)
        assertEquals(1, failed.currentTypeListRead?.requestedIndex)
    }

    @Test
    fun changingTypeSpaceOrLockStateHidesThePageAndRejectsItsResponse() {
        val loading = state.startTypeListRead(1)
        val started = requireNotNull(loading.currentTypeListRead)
        val page = TypeListPage(1, rows.drop(100).take(100), true)
        val loaded = loading.finishTypeListRead(started, page)
        val status = requireNotNull(state.security)
        val space = requireNotNull(state.activeSpace)
        val changes: List<(StudioUiState) -> StudioUiState> = listOf(
            { it.copy(selectedTypeFilterId = "type-b") },
            { it.copy(activeSpace = space.copy(id = "other-workspace")) },
            { it.copy(security = status.copy(confidentialLocked = true)) },
            { it.copy(security = status.copy(isLocked = true)) },
        )
        for (change in changes) {
            val changed = change(loaded)
            assertNull(changed.currentTypeListRead)
            assertNull(changed.dropTypeListReadOutsideScope().typeListRead)
            val switchedDuringRead = change(loading)
            assertSame(switchedDuringRead, switchedDuringRead.finishTypeListRead(started, page))
        }
    }

    private fun load(available: List<ObjectSummaryUi>, index: Int): List<ObjectSummaryUi> =
        available.drop(index * 100).take(101)
}
