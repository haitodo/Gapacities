package io.gapacities.mobile.ui.theme

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color

/**
 * Capacities Mobile 1.74.3 4-mode theme palette (`Light`, `Light Dimmed`, `Dark Dimmed`, `Dark`)
 * + 18 Capacities semantic tag/object-type accent colors.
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
    val bgGlassBar: Color,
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
)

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
        bgCanvas = Color(0xFFF8FAFC),
        bgSurface = Color(0xFFFFFFFF),
        bgElevated = Color(0xFFF1F5F9),
        bgGlassBar = Color(0xEBFFFFFF),
        borderSubtle = Color(0xFFE2E8F0),
        textPrimary = Color(0xFF0F172A),
        textSecondary = Color(0xFF475569),
        textMuted = Color(0xFF94A3B8),
        accentPrimary = Color(0xFF2563EB),
        accentPrimarySoft = Color(0xFFDBEAFE),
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
        bgGlassBar = Color(0xEBFAF9F6),
        borderSubtle = Color(0xFFDDD8CE),
        textPrimary = Color(0xFF1C1917),
        textSecondary = Color(0xFF57534E),
        textMuted = Color(0xFF8C867E),
        accentPrimary = Color(0xFF2563EB),
        accentPrimarySoft = Color(0xFFDCE7FE),
        confidentialAmber = Color(0xFFB45309),
        confidentialAmberSoft = Color(0xFFFDE68A),
        dangerRed = Color(0xFFDC2626),
        successGreen = Color(0xFF059669),
    )

    CapacitiesThemeMode.DarkDimmed -> CapacitiesColors(
        mode = mode,
        bgCanvas = Color(0xFF17191E),
        bgSurface = Color(0xFF1F2229),
        bgElevated = Color(0xFF282C35),
        bgGlassBar = Color(0xEB1F2229),
        borderSubtle = Color(0xFF303540),
        textPrimary = Color(0xFFF1F5F9),
        textSecondary = Color(0xFF94A3B8),
        textMuted = Color(0xFF64748B),
        accentPrimary = Color(0xFF60A5FA),
        accentPrimarySoft = Color(0xFF1E3A5F),
        confidentialAmber = Color(0xFFFBBF24),
        confidentialAmberSoft = Color(0xFF422C08),
        dangerRed = Color(0xFFF87171),
        successGreen = Color(0xFF34D399),
    )

    CapacitiesThemeMode.Dark -> CapacitiesColors(
        mode = mode,
        bgCanvas = Color(0xFF0B0D10),
        bgSurface = Color(0xFF13161B),
        bgElevated = Color(0xFF1C2027),
        bgGlassBar = Color(0xEE13161B),
        borderSubtle = Color(0xFF242933),
        textPrimary = Color(0xFFF8FAFC),
        textSecondary = Color(0xFF94A3B8),
        textMuted = Color(0xFF64748B),
        accentPrimary = Color(0xFF60A5FA),
        accentPrimarySoft = Color(0xFF172554),
        confidentialAmber = Color(0xFFFBBF24),
        confidentialAmberSoft = Color(0xFF3B2506),
        dangerRed = Color(0xFFF87171),
        successGreen = Color(0xFF34D399),
    )
}

/**
 * Resolves Capacities' 18 named accent colors (`blue`, `indigo`, `violet`, `emerald`, `amber`, `rose`, etc.)
 * or `#RRGGBB` hex strings into harmonious foreground & soft pill background pairs.
 */
fun resolveCapacitiesAccent(colorNameOrHex: String?, isDark: Boolean): AccentTonePair {
    val key = colorNameOrHex?.trim()?.lowercase().orEmpty()
    val base = when (key) {
        "red" -> Color(0xFFEF4444)
        "orange" -> Color(0xFFF97316)
        "amber" -> Color(0xFFF59E0B)
        "yellow" -> Color(0xFFEAB308)
        "lime" -> Color(0xFF84CC16)
        "green" -> Color(0xFF22C55E)
        "emerald" -> Color(0xFF10B981)
        "teal" -> Color(0xFF14B8A6)
        "cyan" -> Color(0xFF06B6D4)
        "sky" -> Color(0xFF0EA5E9)
        "blue" -> Color(0xFF3B82F6)
        "indigo" -> Color(0xFF6366F1)
        "violet" -> Color(0xFF8B5CF6)
        "purple" -> Color(0xFFA855F7)
        "fuchsia" -> Color(0xFFD946EF)
        "pink" -> Color(0xFFEC4899)
        "rose" -> Color(0xFFF43F5E)
        "stone", "gray", "slate" -> Color(0xFF64748B)
        else -> {
            if (key.startsWith("#") && key.length == 7) {
                runCatching { Color(android.graphics.Color.parseColor(key)) }
                    .getOrDefault(Color(0xFF3B82F6))
            } else {
                Color(0xFF3B82F6)
            }
        }
    }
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
