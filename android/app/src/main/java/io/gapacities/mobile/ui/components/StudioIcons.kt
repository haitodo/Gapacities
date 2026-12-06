package io.gapacities.mobile.ui.components

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.PathBuilder
import androidx.compose.ui.graphics.vector.path
import androidx.compose.ui.unit.dp

internal object StudioIcons {
    val Objects = lineIcon("Objects", autoMirror = true) {
        for (y in listOf(6f, 12f, 18f)) {
            segment(4f, y, 6f, y)
            segment(10f, y, 20f, y)
        }
    }
    val Home = lineIcon("Home") {
        moveTo(3f, 11f)
        lineTo(12f, 3.5f)
        lineTo(21f, 11f)
        moveTo(5.75f, 9.25f)
        lineTo(5.75f, 20f)
        lineTo(10f, 20f)
        lineTo(10f, 14.5f)
        lineTo(14f, 14.5f)
        lineTo(14f, 20f)
        lineTo(18.25f, 20f)
        lineTo(18.25f, 9.25f)
    }
    val Calendar = lineIcon("Calendar") { calendarFrame() }
    val DailyNote = lineIcon("Daily note") {
        calendarFrame()
        moveTo(9f, 14f)
        lineTo(11f, 16f)
        lineTo(15.5f, 11.5f)
    }
    val Tasks = lineIcon("Tasks") {
        ring(12f, 12f, 8.5f)
        moveTo(8.3f, 12f)
        lineTo(10.8f, 14.5f)
        lineTo(16f, 9.3f)
    }
    val Create = lineIcon("Create") {
        segment(12f, 4.5f, 12f, 19.5f)
        segment(4.5f, 12f, 19.5f, 12f)
    }
    val Search = lineIcon("Search") {
        ring(10.5f, 10.5f, 6.5f)
        segment(15.2f, 15.2f, 21f, 21f)
    }
    val Back = lineIcon("Back", autoMirror = true) {
        moveTo(14.5f, 5.7f)
        lineTo(8.2f, 12f)
        lineTo(14.5f, 18.3f)
    }
    val Menu = lineIcon("Menu") {
        for (x in listOf(6f, 12f, 18f)) segment(x, 12f, x + 0.1f, 12f)
    }
    val Fields = lineIcon("Fields", autoMirror = true) {
        for (y in listOf(6f, 12f, 18f)) {
            segment(4f, y, 4.1f, y)
            segment(8f, y, 20f, y)
        }
    }
    val Content = lineIcon("Content", autoMirror = true) {
        segment(4f, 5.5f, 20f, 5.5f)
        segment(4f, 10f, 16f, 10f)
        segment(4f, 14.5f, 20f, 14.5f)
        segment(4f, 19f, 13f, 19f)
    }
    val Graph = lineIcon("Graph") {
        ring(12f, 12f, 2.4f)
        ring(7f, 4.7f, 1.7f)
        ring(19.5f, 10f, 1.7f)
        ring(6.3f, 18.8f, 1.7f)
        ring(17.4f, 19.2f, 1.7f)
        segment(8f, 6.1f, 10.5f, 10f)
        segment(14.4f, 11.4f, 17.8f, 10.4f)
        segment(10.5f, 13.8f, 7.4f, 17.5f)
        segment(13.4f, 13.9f, 16.3f, 17.8f)
    }
    val Sun = lineIcon("Sun") {
        ring(12f, 12f, 4f)
        segment(12f, 2f, 12f, 4.4f)
        segment(12f, 19.6f, 12f, 22f)
        segment(2f, 12f, 4.4f, 12f)
        segment(19.6f, 12f, 22f, 12f)
        segment(5f, 5f, 6.7f, 6.7f)
        segment(17.3f, 17.3f, 19f, 19f)
        segment(5f, 19f, 6.7f, 17.3f)
        segment(17.3f, 6.7f, 19f, 5f)
    }
}

private fun lineIcon(
    name: String,
    autoMirror: Boolean = false,
    draw: PathBuilder.() -> Unit,
): ImageVector = ImageVector.Builder(name, 24.dp, 24.dp, 24f, 24f, autoMirror = autoMirror)
    .apply {
        path(
            stroke = SolidColor(Color.Black),
            strokeLineWidth = 1.65f,
            strokeLineCap = StrokeCap.Round,
            strokeLineJoin = StrokeJoin.Round,
            pathBuilder = draw,
        )
    }
    .build()

private fun PathBuilder.segment(x: Float, y: Float, endX: Float, endY: Float) {
    moveTo(x, y)
    lineTo(endX, endY)
}

private fun PathBuilder.ring(x: Float, y: Float, radius: Float) {
    val curve = radius * 0.5523f
    moveTo(x + radius, y)
    curveTo(x + radius, y + curve, x + curve, y + radius, x, y + radius)
    curveTo(x - curve, y + radius, x - radius, y + curve, x - radius, y)
    curveTo(x - radius, y - curve, x - curve, y - radius, x, y - radius)
    curveTo(x + curve, y - radius, x + radius, y - curve, x + radius, y)
    close()
}

private fun PathBuilder.calendarFrame() {
    moveTo(6f, 5.3f)
    lineTo(18f, 5.3f)
    quadTo(20f, 5.3f, 20f, 7.3f)
    lineTo(20f, 18.5f)
    quadTo(20f, 20.5f, 18f, 20.5f)
    lineTo(6f, 20.5f)
    quadTo(4f, 20.5f, 4f, 18.5f)
    lineTo(4f, 7.3f)
    quadTo(4f, 5.3f, 6f, 5.3f)
    close()
    segment(8f, 3.2f, 8f, 6.7f)
    segment(16f, 3.2f, 16f, 6.7f)
    segment(4f, 9.4f, 20f, 9.4f)
}
