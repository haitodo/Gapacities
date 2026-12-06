package io.gapacities.mobile.ui

import io.gapacities.mobile.ui.theme.ACCENT_COLOR_NAMES
import io.gapacities.mobile.ui.theme.accentColorForStorage
import io.gapacities.mobile.ui.theme.resolveAccentColors
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class AccentColorStorageTest {
    @Test
    fun presetsUseUntintedHexColors() {
        assertEquals("#6366F1", accentColorForStorage(""))
        assertEquals("#6366F1", accentColorForStorage(" Indigo "))
        assertEquals("#EC4899", accentColorForStorage("pink"))
        val hexPattern = Regex("#[0-9A-F]{6}")
        assertTrue(ACCENT_COLOR_NAMES.all { accentColorForStorage(it).matches(hexPattern) })
    }

    @Test
    fun customHexColorsPassThrough() {
        assertEquals("#4b6584", accentColorForStorage(" #4b6584 "))
        assertEquals("#abc", accentColorForStorage("#abc"))
    }

    @Test
    fun presetsAndStoredColorsShareTheSameDisplayTones() {
        for (preset in ACCENT_COLOR_NAMES) {
            val stored = accentColorForStorage(preset)
            assertEquals(resolveAccentColors(preset, true), resolveAccentColors(stored, true))
            assertEquals(resolveAccentColors(preset, false), resolveAccentColors(stored, false))
        }
    }
}
