package io.gapacities.mobile.data

import java.time.DayOfWeek
import java.time.LocalDate
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ActivityHeatmapDataTest {
    @Test
    fun rollingRangeIsSundayAlignedAndStopsAtLocalToday() {
        val today = LocalDate.parse("2026-12-02")
        val start = LocalDate.parse("2025-11-30")
        val days = listOf(
            activity(start.minusDays(1), created = 10),
            activity(start, created = 1),
            activity(today, created = 2),
            activity(today.plusDays(1), created = 10),
        )

        val grid = buildActivityHeatmap(days, today, HeatmapMode.Created)

        assertEquals(53, grid.weeks.size)
        assertTrue(grid.weeks.all { it.size == 7 && it.first().date.dayOfWeek == DayOfWeek.SUNDAY })
        assertEquals(start, grid.weeks.first().first().date)
        assertEquals(LocalDate.parse("2026-12-05"), grid.weeks.last().last().date)
        assertEquals(2, grid.activeDayCount)
        assertEquals(3L, grid.totalValue)
        assertTrue(grid.cell(today).isInteractive)
        val future = grid.cell(today.plusDays(1))
        assertTrue(future.isOutside)
        assertTrue(future.isFuture)
        assertFalse(future.isInteractive)
        assertEquals(0, future.level)
        assertNull(future.activity)
    }

    @Test
    fun calendarYearDistinguishesLeapDayFutureDaysAndOutsidePadding() {
        val today = LocalDate.parse("2000-02-29")
        val first = LocalDate.parse("2000-01-01")
        val days = listOf(
            activity(first.minusDays(1), updated = 10),
            activity(first, updated = 1),
            activity(today, updated = 2),
            activity(today.plusDays(1), updated = 10),
        )

        val grid = buildActivityHeatmap(days, today, HeatmapMode.Updated, year = 2000)

        assertEquals(54, grid.weeks.size)
        assertEquals(LocalDate.parse("1999-12-26"), grid.weeks.first().first().date)
        assertEquals(LocalDate.parse("2001-01-06"), grid.weeks.last().last().date)
        assertEquals(2, grid.activeDayCount)
        assertEquals(3L, grid.totalValue)
        assertEquals(2L, grid.cell(today).value)
        assertTrue(grid.cell(today).isInteractive)

        val padding = grid.cell(first.minusDays(1))
        assertTrue(padding.isOutside)
        assertFalse(padding.isFuture)
        assertFalse(padding.isInteractive)
        assertEquals(0L, padding.value)

        val future = grid.cell(today.plusDays(1))
        assertFalse(future.isOutside)
        assertTrue(future.isFuture)
        assertFalse(future.isInteractive)
        assertEquals(0L, future.value)
    }

    @Test
    fun heatmapModesCountActivityAndRouteDaysLikeDesktop() {
        val today = LocalDate.parse("2026-05-08")
        val createdDate = today.minusDays(4)
        val editedDate = today.minusDays(3)
        val writtenDate = today.minusDays(2)
        val mixedDate = today.minusDays(1)
        val days = listOf(
            activity(createdDate, created = 3, hasDailyNote = true),
            activity(editedDate, updated = 2),
            activity(writtenDate, hasDailyNote = true, dailyHasContent = true),
            activity(mixedDate, created = 1, hasDailyNote = true, dailyHasContent = true),
            activity(today, hasDailyNote = true),
        )

        val all = buildActivityHeatmap(days, today, HeatmapMode.All)
        val created = buildActivityHeatmap(days, today, HeatmapMode.Created)
        val updated = buildActivityHeatmap(days, today, HeatmapMode.Updated)

        assertEquals(4, all.activeDayCount)
        assertEquals(8L, all.totalValue)
        assertEquals(2, created.activeDayCount)
        assertEquals(4L, created.totalValue)
        assertEquals(1, updated.activeDayCount)
        assertEquals(2L, updated.totalValue)
        assertEquals(0L, created.cell(writtenDate).value)
        assertEquals(1L, all.cell(writtenDate).value)
        assertEquals(0, all.cell(today).level)
        assertTrue(all.cell(today).activity?.hasDailyNote == true)

        assertTrue(all.cell(createdDate).opensCreated(HeatmapMode.All))
        assertFalse(all.cell(mixedDate).opensCreated(HeatmapMode.All))
        assertFalse(all.cell(today).opensCreated(HeatmapMode.All))
        assertTrue(created.cell(today).opensCreated(HeatmapMode.Created))
        assertFalse(updated.cell(editedDate).opensCreated(HeatmapMode.Updated))
    }

    @Test
    fun intensityUsesHistoricalPercentileAcrossRangesAndIgnoresFutureOutliers() {
        val today = LocalDate.parse("2026-05-08")
        val days = listOf(
            activity(today.minusYears(2), created = 11),
            activity(today.minusYears(3), created = 12),
            activity(today.minusDays(1), created = 7),
            activity(today, created = 30),
            activity(today.plusDays(1), created = 900),
        )

        val rolling = buildActivityHeatmap(days, today, HeatmapMode.Created)
        val year = buildActivityHeatmap(days, today, HeatmapMode.Created, year = today.year)

        assertEquals(12L, rolling.scaleMax)
        assertEquals(rolling.scaleMax, year.scaleMax)
        assertEquals(3, rolling.cell(today.minusDays(1)).level)
        assertEquals(4, year.cell(today).level)
        assertEquals(37L, rolling.totalValue)
    }

    @Test
    fun emptyActivityKeepsAnInteractiveGridAndBaselineIntensity() {
        val today = LocalDate.parse("2026-12-02")

        for (mode in HeatmapMode.entries) {
            val grid = buildActivityHeatmap(emptyList(), today, mode)

            assertEquals(0, grid.activeDayCount)
            assertEquals(0L, grid.totalValue)
            assertEquals(if (mode == HeatmapMode.All) 8L else 4L, grid.scaleMax)
            assertTrue(grid.cell(today).isInteractive)
            assertNull(grid.cell(today).activity)
        }
    }

    @Test
    fun parsesNativeActivityWithLocalDatesAndAvailableYears() {
        val result = HomeActivity.parse(JSONObject("""
            {
                "today": "2024-02-29",
                "availableYears": [2024, 2023],
                "activityDays": [
                    {
                        "date": "2024-02-29", "createdCount": 2, "updatedCount": 3,
                        "hasDailyNote": true, "dailyHasContent": true, "totalScore": 6
                    }
                ]
            }
        """.trimIndent()))

        val date = LocalDate.parse("2024-02-29")
        assertEquals(date, result.today)
        assertEquals(listOf(2024, 2023), result.availableYears)
        assertEquals(listOf(activity(date, 2, 3, true, true)), result.days)
    }

    private fun ActivityHeatmapGrid.cell(date: LocalDate): ActivityHeatmapCell =
        weeks.flatten().single { it.date == date }

    private fun activity(
        date: LocalDate,
        created: Long = 0,
        updated: Long = 0,
        hasDailyNote: Boolean = false,
        dailyHasContent: Boolean = false,
    ) = ActivityDay(
        date = date,
        createdCount = created,
        updatedCount = updated,
        hasDailyNote = hasDailyNote,
        dailyHasContent = dailyHasContent,
        totalScore = created + updated + if (dailyHasContent) 1 else 0,
    )
}
