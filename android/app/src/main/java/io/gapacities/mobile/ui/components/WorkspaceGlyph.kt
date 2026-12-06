package io.gapacities.mobile.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.MenuBook
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.gapacities.mobile.ui.theme.LocalCapacitiesColors
import io.gapacities.mobile.ui.theme.resolveCapacitiesAccent

@Composable
fun WorkspaceBadge(icon: String, color: String, size: Dp = 32.dp) {
    val accent = resolveCapacitiesAccent(color, LocalCapacitiesColors.current.mode.isDark)
    Box(
        modifier = Modifier.size(size).clip(RoundedCornerShape(7.dp)).background(accent.softBg),
        contentAlignment = Alignment.Center,
    ) {
        WorkspaceGlyph(icon, accent.fg, size = minOf(18.dp, size * 0.69f))
    }
}

@Composable
fun WorkspaceGlyph(icon: String, tint: Color, size: Dp = 18.dp) {
    val vector = when (icon.trim().lowercase()) {
        "book", "book-open" -> Icons.AutoMirrored.Outlined.MenuBook
        "calendar", "calendar-days" -> Icons.Outlined.CalendarMonth
        "check", "check-square", "list-todo" -> Icons.Outlined.CheckCircle
        "file", "file-text", "page" -> Icons.Outlined.Description
        "folder", "folders" -> Icons.Outlined.FolderOpen
        "globe", "link", "link-2" -> Icons.Outlined.Language
        "image", "images" -> Icons.Outlined.Image
        "layers" -> Icons.Outlined.Layers
        "lightbulb" -> Icons.Outlined.Lightbulb
        "objects" -> StudioIcons.Objects
        "paperclip" -> Icons.Outlined.AttachFile
        "pin" -> Icons.Outlined.PushPin
        "quote" -> Icons.Outlined.FormatQuote
        "rocket" -> Icons.Outlined.RocketLaunch
        "search" -> Icons.Outlined.Search
        "sparkles" -> Icons.Outlined.AutoAwesome
        "tag", "tags" -> Icons.Outlined.LocalOffer
        "user", "person" -> Icons.Outlined.Person
        "users", "people" -> Icons.Outlined.Groups
        else -> null
    }
    if (vector == null && icon.codePoints().anyMatch { it > 127 }) {
        Text(icon, color = tint, fontSize = (size.value - 2f).sp, maxLines = 1)
    } else {
        Icon(vector ?: Icons.Outlined.Category, contentDescription = null, tint = tint, modifier = Modifier.size(size))
    }
}
