package io.gapacities.mobile.ui

import io.gapacities.mobile.data.TaskItemUi
import org.junit.Assert.assertEquals
import org.junit.Test

class TaskFilterTest {
    private val today = "2026-12-06"

    @Test
    fun matchesWindowsFiltersForTaskObjectsAndInlineTasks() {
        val dueToday = task("due-today", dueDate = today)
        val highDueToday = task("high-due-today", dueDate = today, priority = "high", source = "block")
        val highNoDueDate = task("high-no-due-date", priority = "high")
        val overdue = task("overdue", dueDate = "2026-12-05")
        val tomorrow = task("tomorrow", dueDate = "2026-12-07")
        val completed = highDueToday.copy(id = "completed", completed = true)
        val tasks = listOf(dueToday, highDueToday, highNoDueDate, overdue, tomorrow, completed)

        fun matching(filter: TaskFilter) = tasks.filter { filter.matches(it, today) }

        assertEquals(tasks.dropLast(1), matching(TaskFilter.Open))
        assertEquals(listOf(dueToday, highDueToday), matching(TaskFilter.Today))
        assertEquals(listOf(highDueToday, highNoDueDate), matching(TaskFilter.HighPriority))
        assertEquals(listOf(completed), matching(TaskFilter.Completed))
        assertEquals(tasks, matching(TaskFilter.All))
    }

    private fun task(
        id: String,
        dueDate: String? = null,
        priority: String = "medium",
        source: String = "task_object",
    ) = TaskItemUi(
        id = id,
        source = source,
        objectId = id,
        objectTitle = id,
        objectTypeName = "",
        objectTypeIcon = "",
        objectTypeColor = "",
        dailyDate = null,
        blockId = null,
        text = id,
        completed = false,
        dueDate = dueDate,
        priority = priority,
    )
}
