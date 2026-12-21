package io.gapacities.mobile.ui.components

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class QuotaIndicatorBadgeTest {
    @Test
    fun normalStateStripsTechnicalR2Prefix() {
        assertEquals("<1%", formatQuotaPillLabel("R2 <1%", isAlert = false))
        assertEquals("0%", formatQuotaPillLabel("R2 0%", isAlert = false))
        assertEquals("12%", formatQuotaPillLabel("R2 12%", isAlert = false))
    }

    @Test
    fun unknownOrBlankCompactRendersIconOnly() {
        assertNull(formatQuotaPillLabel(null, isAlert = false))
        assertNull(formatQuotaPillLabel("", isAlert = false))
        assertNull(formatQuotaPillLabel("R2 —", isAlert = false))
        assertNull(formatQuotaPillLabel("—", isAlert = false))
    }

    @Test
    fun alertStateKeepsSpecificQuotaSourceLabel() {
        assertEquals("R2 85%", formatQuotaPillLabel("R2 85%", isAlert = true))
        assertEquals("Class A 80%", formatQuotaPillLabel("Class A 80%", isAlert = true))
        assertEquals("Workers 90%", formatQuotaPillLabel("Workers 90%", isAlert = true))
        assertEquals("送信保護中", formatQuotaPillLabel("送信保護中", isAlert = true))
    }
}
