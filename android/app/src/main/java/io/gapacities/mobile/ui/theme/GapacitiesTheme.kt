package io.gapacities.mobile.ui.theme

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.lerp

/**
 * Gapacities mobile appearance modes and workspace accent colors.
 */
enum class CapacitiesThemeMode(val label: String, val isDark: Boolean) {
    Light("ライト", false),
    LightDimmed("ライト (Dimmed)", false),
    DarkDimmed("ダーク (Dimmed)", true),
    Dark("ピュアダーク", true),
}

@Immutable
data class CapacitiesColors(
    val mode: CapacitiesThemeMode,
    val bgCanvas: Color,
    val bgSurface: Color,
    val bgElevated: Color,
    val bgChrome: Color,
    val borderSubtle: Color,
    val textPrimary: Color,
    val textSecondary: Color,
    val textMuted: Color,
    val accentPrimary: Color,
    val accentPrimarySoft: Color,
    val confidentialAmber: Color,
    val confidentialAmberSoft: Color,
    val dangerRed: Color,
    val successGreen: Color,
) {
    val chromeSelection: Color
        get() = lerp(bgElevated, textPrimary, if (mode.isDark) 0.09f else 0.07f)
}

@Immutable
data class AccentTonePair(
    val fg: Color,
    val softBg: Color,
)

val LocalCapacitiesColors = staticCompositionLocalOf {
    paletteForMode(CapacitiesThemeMode.DarkDimmed)
}

fun paletteForMode(mode: CapacitiesThemeMode): CapacitiesColors = when (mode) {
    CapacitiesThemeMode.Light -> CapacitiesColors(
        mode = mode,
        bgCanvas = Color(0xFFF8F8FA),
        bgSurface = Color(0xFFFFFFFF),
        bgElevated = Color(0xFFEEEEF2),
        bgChrome = Color(0xFFF2F2F6),
        borderSubtle = Color(0xFFDDDEE4),
        textPrimary = Color(0xFF1B1B21),
        textSecondary = Color(0xFF565660),
        textMuted = Color(0xFF686873),
        accentPrimary = Color(0xFF48598E),
        accentPrimarySoft = Color(0xFFE5EAF9),
        confidentialAmber = Color(0xFFB45309),
        confidentialAmberSoft = Color(0xFFFEF3C7),
        dangerRed = Color(0xFFDC2626),
        successGreen = Color(0xFF059669),
    )

    CapacitiesThemeMode.LightDimmed -> CapacitiesColors(
        mode = mode,
        bgCanvas = Color(0xFFF3F1EC),
        bgSurface = Color(0xFFFAF9F6),
        bgElevated = Color(0xFFEAE6DF),
        bgChrome = Color(0xFFEFECE8),
        borderSubtle = Color(0xFFDDD8CE),
        textPrimary = Color(0xFF1C1917),
        textSecondary = Color(0xFF57534E),
        textMuted = Color(0xFF6B655E),
        accentPrimary = Color(0xFF4C5986),
        accentPrimarySoft = Color(0xFFE2E6F3),
        confidentialAmber = Color(0xFFB45309),
        confidentialAmberSoft = Color(0xFFFDE68A),
        dangerRed = Color(0xFFDC2626),
        successGreen = Color(0xFF059669),
    )

    CapacitiesThemeMode.DarkDimmed -> CapacitiesColors(
        mode = mode,
        bgCanvas = Color(0xFF18181C),
        bgSurface = Color(0xFF212127),
        bgElevated = Color(0xFF2B2B32),
        bgChrome = Color(0xFF202026),
        borderSubtle = Color(0xFF383840),
        textPrimary = Color(0xFFF4F3F6),
        textSecondary = Color(0xFFB5B4BE),
        textMuted = Color(0xFF92919D),
        accentPrimary = Color(0xFFA9B8EE),
        accentPrimarySoft = Color(0xFF2F354C),
        confidentialAmber = Color(0xFFFBBF24),
        confidentialAmberSoft = Color(0xFF422C08),
        dangerRed = Color(0xFFF87171),
        successGreen = Color(0xFF34D399),
    )

    CapacitiesThemeMode.Dark -> CapacitiesColors(
        mode = mode,
        bgCanvas = Color(0xFF101013),
        bgSurface = Color(0xFF1A1A20),
        bgElevated = Color(0xFF24242B),
        bgChrome = Color(0xFF1A1A20),
        borderSubtle = Color(0xFF32323A),
        textPrimary = Color(0xFFF7F6F8),
        textSecondary = Color(0xFFB5B4BE),
        textMuted = Color(0xFF92919D),
        accentPrimary = Color(0xFFA9B8EE),
        accentPrimarySoft = Color(0xFF293147),
        confidentialAmber = Color(0xFFFBBF24),
        confidentialAmberSoft = Color(0xFF3B2506),
        dangerRed = Color(0xFFF87171),
        successGreen = Color(0xFF34D399),
    )
}

private fun accentPresetHex(name: String): String? = when (name.lowercase()) {
    "red" -> "#EF4444"
    "orange" -> "#F97316"
    "amber" -> "#F59E0B"
    "yellow" -> "#EAB308"
    "lime" -> "#84CC16"
    "green" -> "#22C55E"
    "emerald" -> "#10B981"
    "teal" -> "#14B8A6"
    "cyan" -> "#06B6D4"
    "sky" -> "#0EA5E9"
    "blue" -> "#3B82F6"
    "indigo" -> "#6366F1"
    "violet" -> "#8B5CF6"
    "purple" -> "#A855F7"
    "fuchsia" -> "#D946EF"
    "pink" -> "#EC4899"
    "rose" -> "#F43F5E"
    "stone", "gray", "slate" -> "#64748B"
    else -> null
}

internal fun accentColorForStorage(color: String): String {
    val selected = color.trim().ifEmpty { "indigo" }
    return accentPresetHex(selected) ?: selected
}

/** Resolves named presets and #RRGGBB colors into theme-specific foreground and background tones. */
fun resolveCapacitiesAccent(colorNameOrHex: String?, isDark: Boolean): AccentTonePair {
    val key = colorNameOrHex?.trim().orEmpty()
    val hex = accentPresetHex(key) ?: key
    val rgb = hex.takeIf { it.startsWith("#") && it.length == 7 }?.substring(1)?.toLongOrNull(16)
    val base = Color(0xFF000000L or (rgb ?: 0x3B82F6L))
    return if (isDark) {
        AccentTonePair(
            fg = base.copy(
                red = (base.red * 0.78f + 0.22f).coerceIn(0f, 1f),
                green = (base.green * 0.78f + 0.22f).coerceIn(0f, 1f),
                blue = (base.blue * 0.78f + 0.22f).coerceIn(0f, 1f),
            ),
            softBg = base.copy(alpha = 0.18f),
        )
    } else {
        AccentTonePair(
            fg = base.copy(
                red = (base.red * 0.75f).coerceIn(0f, 1f),
                green = (base.green * 0.75f).coerceIn(0f, 1f),
                blue = (base.blue * 0.75f).coerceIn(0f, 1f),
            ),
            softBg = base.copy(alpha = 0.13f),
        )
    }
}

val CAPACITIES_ACCENT_NAMES = listOf(
    "blue", "indigo", "violet", "purple", "fuchsia", "pink",
    "rose", "red", "orange", "amber", "yellow", "lime",
    "green", "emerald", "teal", "cyan", "sky", "slate",
)

@Composable
fun GapacitiesTheme(
    mode: CapacitiesThemeMode = CapacitiesThemeMode.DarkDimmed,
    content: @Composable () -> Unit,
) {
    val cap = paletteForMode(mode)
    val materialScheme = if (mode.isDark) {
        darkColorScheme(
            primary = cap.accentPrimary,
            onPrimary = Color(0xFF061224),
            primaryContainer = cap.accentPrimarySoft,
            background = cap.bgCanvas,
            onBackground = cap.textPrimary,
            surface = cap.bgSurface,
            onSurface = cap.textPrimary,
            surfaceVariant = cap.bgElevated,
            onSurfaceVariant = cap.textSecondary,
            outline = cap.borderSubtle,
            error = cap.dangerRed,
        )
    } else {
        lightColorScheme(
            primary = cap.accentPrimary,
            onPrimary = Color.White,
            primaryContainer = cap.accentPrimarySoft,
            background = cap.bgCanvas,
            onBackground = cap.textPrimary,
            surface = cap.bgSurface,
            onSurface = cap.textPrimary,
            surfaceVariant = cap.bgElevated,
            onSurfaceVariant = cap.textSecondary,
            outline = cap.borderSubtle,
            error = cap.dangerRed,
        )
    }

    CompositionLocalProvider(LocalCapacitiesColors provides cap) {
        MaterialTheme(
            colorScheme = materialScheme,
            content = content,
        )
    }
}
