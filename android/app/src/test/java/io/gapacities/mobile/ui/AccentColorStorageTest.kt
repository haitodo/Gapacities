package io.gapacities.mobile.ui

import io.gapacities.mobile.ui.theme.CAPACITIES_ACCENT_NAMES
import io.gapacities.mobile.ui.theme.accentColorForStorage
import io.gapacities.mobile.ui.theme.resolveCapacitiesAccent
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
        assertTrue(CAPACITIES_ACCENT_NAMES.all { accentColorForStorage(it).matches(hexPattern) })
    }

    @Test
    fun customHexColorsPassThrough() {
        assertEquals("#4b6584", accentColorForStorage(" #4b6584 "))
        assertEquals("#abc", accentColorForStorage("#abc"))
    }

    @Test
    fun presetsAndStoredColorsShareTheSameDisplayTones() {
        for (preset in CAPACITIES_ACCENT_NAMES) {
            val stored = accentColorForStorage(preset)
            assertEquals(resolveCapacitiesAccent(preset, true), resolveCapacitiesAccent(stored, true))
            assertEquals(resolveCapacitiesAccent(preset, false), resolveCapacitiesAccent(stored, false))
        }
    }
}
