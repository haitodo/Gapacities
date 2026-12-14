package io.gapacities.mobile.data

import org.json.JSONObject
import java.time.DayOfWeek
import java.time.LocalDate
import java.time.temporal.ChronoUnit
import java.time.temporal.TemporalAdjusters.previousOrSame
import kotlin.math.ceil

internal enum class HeatmapMode(val scaleBaseline: Long) {
    All(8),
    Created(4),
    Updated(4),
}

internal data class ActivityDay(
    val date: LocalDate,
    val createdCount: Long,
    val updatedCount: Long,
    val hasDailyNote: Boolean,
    val dailyHasContent: Boolean,
    val totalScore: Long,
) {
    fun value(mode: HeatmapMode): Long = when (mode) {
        HeatmapMode.All -> totalScore
        HeatmapMode.Created -> createdCount
        HeatmapMode.Updated -> updatedCount
    }
}

internal data class HomeActivity(
    val today: LocalDate,
    val availableYears: List<Int>,
    val days: List<ActivityDay>,
) {
    companion object {
        fun parse(json: JSONObject): HomeActivity {
            val years = json.getJSONArray("availableYears")
            val days = json.getJSONArray("activityDays")
            return HomeActivity(
                today = LocalDate.parse(json.getString("today")),
                availableYears = List(years.length(), years::getInt),
                days = List(days.length()) { index ->
                    val day = days.getJSONObject(index)
                    ActivityDay(
                        date = LocalDate.parse(day.getString("date")),
                        createdCount = day.getLong("createdCount"),
                        updatedCount = day.getLong("updatedCount"),
                        hasDailyNote = day.getBoolean("hasDailyNote"),
                        dailyHasContent = day.getBoolean("dailyHasContent"),
                        totalScore = day.getLong("totalScore"),
                    )
                },
            )
        }
    }
}

internal data class ActivityHeatmapCell(
    val date: LocalDate,
    val activity: ActivityDay?,
    val value: Long,
    val level: Int,
    val isOutside: Boolean,
    val isFuture: Boolean,
) {
    val isInteractive: Boolean get() = !isOutside && !isFuture

    fun opensCreated(mode: HeatmapMode): Boolean = mode == HeatmapMode.Created ||
        (mode == HeatmapMode.All && activity != null && activity.createdCount > 0 && !activity.dailyHasContent)
}

internal data class ActivityHeatmapGrid(
    val weeks: List<List<ActivityHeatmapCell>>,
    val activeDayCount: Int,
    val totalValue: Long,
    val scaleMax: Long,
)

internal fun buildActivityHeatmap(
    days: List<ActivityDay>,
    today: LocalDate,
    mode: HeatmapMode,
    year: Int? = null,
): ActivityHeatmapGrid {
    val byDate = days.associateBy(ActivityDay::date)
    // Use the same scale across periods, without letting a bulk import flatten all other days.
    val values = days.asSequence()
        .filter { it.date <= today }
        .map { it.value(mode) }
        .filter { it > 0 }
        .sorted()
        .toList()
    val p95 = values.getOrNull(((values.size - 1) * 0.95).toInt()) ?: 0
    val scaleMax = maxOf(mode.scaleBaseline, p95)

    val firstDate = year?.let { LocalDate.of(it, 1, 1) }
        ?: today.with(previousOrSame(DayOfWeek.SUNDAY)).minusWeeks(52)
    val lastDate = year?.let { LocalDate.of(it, 12, 31) } ?: today
    val firstSunday = firstDate.with(previousOrSame(DayOfWeek.SUNDAY))
    val weekCount = (ChronoUnit.DAYS.between(firstSunday, lastDate) / 7).toInt() + 1

    var activeDayCount = 0
    var totalValue = 0L
    val weeks = List(weekCount) { week ->
        List(7) { dayOfWeek ->
            val date = firstSunday.plusDays(week * 7L + dayOfWeek)
            val isOutside = date < firstDate || date > lastDate
            val isFuture = date > today && (!isOutside || year == null)
            val activity = byDate[date].takeUnless { isOutside || isFuture }
            val value = activity?.value(mode) ?: 0
            if (value > 0) {
                activeDayCount++
                totalValue += value
            }
            ActivityHeatmapCell(
                date = date,
                activity = activity,
                value = value,
                level = ceil(value.toDouble() / scaleMax * 4).toInt().coerceIn(0, 4),
                isOutside = isOutside,
                isFuture = isFuture,
            )
        }
    }
    return ActivityHeatmapGrid(weeks, activeDayCount, totalValue, scaleMax)
}
