package io.gapacities.mobile.ui

import io.gapacities.mobile.data.TaskItemUi

enum class TaskFilter(val label: String) {
    Open("未完了"),
    Today("今日"),
    HighPriority("高優先度"),
    Completed("完了済み"),
    All("すべて");

    internal fun matches(task: TaskItemUi, today: String): Boolean = when (this) {
        Open -> !task.completed
        Today -> !task.completed && task.dueDate == today
        HighPriority -> !task.completed && task.priority == "high"
        Completed -> task.completed
        All -> true
    }
}
