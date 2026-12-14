package io.gapacities.mobile.ui

import io.gapacities.mobile.data.CalendarDayDetailUi
import io.gapacities.mobile.data.CalendarDaySummaryUi
import io.gapacities.mobile.data.SecurityStatusUi
import java.time.LocalDate
import java.time.YearMonth

// Each read has a distinct identity, including reads for the same scope and date.
class CalendarRead(
    val spaceId: String,
    val confidentialLocked: Boolean,
    val date: LocalDate,
    val days: List<CalendarDaySummaryUi>,
    val detail: CalendarDayDetailUi? = null,
) {
    fun matchesScope(spaceId: String?, security: SecurityStatusUi?): Boolean =
        this.spaceId == spaceId && security?.isLocked == false &&
            confidentialLocked == security.confidentialLocked
}

internal val StudioUiState.currentCalendarRead: CalendarRead?
    get() = calendarRead?.takeIf {
        it.matchesScope(activeSpace?.id, security) && it.date.toString() == selectedDate
    }

internal fun StudioUiState.dropCalendarReadOutsideScope(): StudioUiState =
    if (calendarRead?.matchesScope(activeSpace?.id, security) == false) copy(calendarRead = null) else this

internal fun StudioUiState.startCalendarRead(date: LocalDate): StudioUiState {
    val spaceId = activeSpace?.id ?: return dropCalendarReadOutsideScope()
    val status = security?.takeUnless { it.isLocked } ?: return dropCalendarReadOutsideScope()
    val month = YearMonth.from(date)
    val monthDays = calendarRead?.takeIf {
        it.matchesScope(spaceId, status) && YearMonth.from(it.date) == month
    }?.days.orEmpty()
    return copy(
        selectedDate = date.toString(),
        calendarYearMonth = month.toString(),
        calendarRead = CalendarRead(spaceId, status.confidentialLocked, date, monthDays),
    )
}

internal fun StudioUiState.finishCalendarRead(
    started: CalendarRead,
    days: List<CalendarDaySummaryUi>,
    detail: CalendarDayDetailUi?,
): StudioUiState {
    if (currentCalendarRead !== started) return this
    return copy(calendarRead = CalendarRead(
        spaceId = started.spaceId,
        confidentialLocked = started.confidentialLocked,
        date = started.date,
        days = days,
        detail = detail?.takeIf { it.date == selectedDate },
    ))
}
