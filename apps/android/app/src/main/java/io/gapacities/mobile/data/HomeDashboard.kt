package io.gapacities.mobile.data

import org.json.JSONObject

internal data class HomeMemory(
    val label: String,
    val objectSummary: ObjectSummaryUi,
)

internal data class HomeDashboard(
    val activity: HomeActivity,
    val totalObjects: Long,
    val createdThisWeek: Long,
    val createdThisMonth: Long,
    val currentStreak: Long,
    val longestStreak: Long,
    val activeDaysLastYear: Long,
    val totalWords: Long,
    val totalLinks: Long,
    val openTaskCount: Long,
    val dueTodayTaskCount: Long,
    val todayDailyHasContent: Boolean,
    val recentCreated: List<ObjectSummaryUi>,
    val recentUpdated: List<ObjectSummaryUi>,
    val openTasks: List<TaskItemUi>,
    val onThisDay: List<HomeMemory>,
    val rediscover: ObjectSummaryUi?,
) {
    companion object {
        fun parse(json: JSONObject): HomeDashboard {
            val memories = json.getJSONArray("onThisDay")
            return HomeDashboard(
                activity = HomeActivity.parse(json),
                totalObjects = json.getLong("totalObjects"),
                createdThisWeek = json.getLong("createdThisWeek"),
                createdThisMonth = json.getLong("createdThisMonth"),
                currentStreak = json.getLong("currentStreak"),
                longestStreak = json.getLong("longestStreak"),
                activeDaysLastYear = json.getLong("activeDaysLastYear"),
                totalWords = json.getLong("totalWords"),
                totalLinks = json.getLong("totalLinks"),
                openTaskCount = json.getLong("openTaskCount"),
                dueTodayTaskCount = json.getLong("dueTodayTaskCount"),
                todayDailyHasContent = json.getBoolean("todayDailyHasContent"),
                recentCreated = GapacitiesParsers.parseObjectSummaryList(json.getJSONArray("recentCreated")),
                recentUpdated = GapacitiesParsers.parseObjectSummaryList(json.getJSONArray("recentUpdated")),
                openTasks = GapacitiesParsers.parseTaskList(json.getJSONArray("openTasks")),
                onThisDay = List(memories.length()) { index ->
                    val memory = memories.getJSONObject(index)
                    val label = when (memory.getString("labelKind")) {
                        "years_ago" -> "${memory.getLong("yearsAgo")}年前"
                        "one_month_ago" -> "1か月前"
                        else -> "過去の記録"
                    }
                    HomeMemory(label, GapacitiesParsers.parseObjectSummary(memory.getJSONObject("object")))
                },
                rediscover = json.optJSONObject("rediscover")?.let(GapacitiesParsers::parseObjectSummary),
            )
        }
    }
}
