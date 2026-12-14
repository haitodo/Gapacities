package io.gapacities.mobile.ui

import io.gapacities.mobile.data.CalendarDayDetailUi
import io.gapacities.mobile.data.CalendarDaySummaryUi
import io.gapacities.mobile.data.GapacitiesParsers
import io.gapacities.mobile.data.SpaceUi
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Test
import java.time.LocalDate

class CalendarReadTest {
    private val date = LocalDate.of(2026, 12, 5)
    private val detail = CalendarDayDetailUi(date.toString(), null, emptyList(), emptyList())
    private val days = listOf(CalendarDaySummaryUi(date.toString(), "note-a", true, 1, 1, 1))
    private val state = StudioUiState(
        security = GapacitiesParsers.parseSecurityStatus(
            JSONObject().put("isLocked", false).put("confidentialLocked", false),
        ),
        activeSpace = SpaceUi("a", "A", "", "", "", ""),
    )

    @Test
    fun priorSpaceAndUnlockedResultsAreHiddenAndCleared() {
        val loading = state.startCalendarRead(date)
        val request = requireNotNull(loading.currentCalendarRead)
        val loaded = loading.finishCalendarRead(request, days, detail)
        assertEquals(detail, loaded.currentCalendarRead?.detail)

        val switched = loaded.copy(activeSpace = loaded.activeSpace?.copy(id = "b"))
        val confidentialLocked = loaded.copy(security = loaded.security?.copy(confidentialLocked = true))
        val vaultLocked = loaded.copy(security = loaded.security?.copy(isLocked = true))
        for (changed in listOf(switched, confidentialLocked, vaultLocked)) {
            assertNull(changed.currentCalendarRead)
            assertNull(changed.dropCalendarReadOutsideScope().calendarRead)
        }
        assertSame(switched, switched.finishCalendarRead(request, days, detail))
    }

    @Test
    fun supersededSameDateReadCannotRestoreDetailAfterFailedReload() {
        val loading = state.startCalendarRead(date)
        val request = requireNotNull(loading.currentCalendarRead)
        val loaded = loading.finishCalendarRead(request, days, detail)

        val reload = loaded.startCalendarRead(date)
        assertEquals(days, reload.currentCalendarRead?.days)
        assertNull(reload.currentCalendarRead?.detail)
        val reloadRequest = requireNotNull(reload.currentCalendarRead)
        assertSame(reload, reload.finishCalendarRead(request, days, detail))

        val failedDetail = reload.finishCalendarRead(reloadRequest, days, null)
        assertEquals(days, failedDetail.currentCalendarRead?.days)
        assertNull(failedDetail.currentCalendarRead?.detail)
    }

    @Test
    fun changingDatesKeepsOnlySameMonthSummaries() {
        val loading = state.startCalendarRead(date)
        val loaded = loading.finishCalendarRead(requireNotNull(loading.currentCalendarRead), days, detail)
        val differentDay = loaded.startCalendarRead(date.plusDays(1))
        assertEquals(days, differentDay.currentCalendarRead?.days)
        assertNull(differentDay.currentCalendarRead?.detail)
        assertEquals(emptyList<CalendarDaySummaryUi>(), loaded.startCalendarRead(date.plusMonths(1)).currentCalendarRead?.days)
    }
}
