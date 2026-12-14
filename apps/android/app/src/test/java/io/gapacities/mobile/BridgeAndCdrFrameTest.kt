package io.gapacities.mobile

import io.gapacities.mobile.bridge.GapacitiesNative
import io.gapacities.mobile.data.GapacitiesParsers
import io.gapacities.mobile.data.InlineAstSegment
import io.gapacities.mobile.security.IsolatedCdrClient
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class BridgeAndCdrFrameTest {

    @Test
    fun parsesIsolatedCdrFrameHeaderAndCleanPngBytes() {
        val fakePng = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A)
        // Header: [width=1280 (0x00000500)][height=720 (0x000002D0)][anim=1][mime=0][png...]
        val header = byteArrayOf(
            0x00, 0x00, 0x05, 0x00,
            0x00, 0x00, 0x02, 0xD0.toByte(),
            0x01,
            0x00,
        )
        val framed = header + fakePng
        val res = IsolatedCdrClient.parseFramedSanitizedOutput(framed, decodeBitmap = false)

        assertEquals(1280, res.width)
        assertEquals(720, res.height)
        assertTrue(res.isAnimatedSource)
        assertArrayEquals(fakePng, res.cleanPngBytes)
        assertNull(res.bitmap)
    }

    @Test
    fun parsesCanonicalInlineTagsAndObjectMentions() {
        val text = "調査メモ: @[[obj_991|量子耐性設計v3]] と #[[tag_sec|Security]] を確認完了!"
        val segments = GapacitiesParsers.parseInlineAstSegments(text)

        assertEquals(5, segments.size)
        assertEquals(InlineAstSegment.PlainText("調査メモ: "), segments[0])
        assertEquals(InlineAstSegment.InlineObjectMention("obj_991", "量子耐性設計v3"), segments[1])
        assertEquals(InlineAstSegment.PlainText(" と "), segments[2])
        assertEquals(InlineAstSegment.InlineTagRef("tag_sec", "Security"), segments[3])
        assertEquals(InlineAstSegment.PlainText(" を確認完了!"), segments[4])
    }

    @Test
    fun parsesRpcErrorEnvelopeIntoTypedNativeException() {
        val errJson = JSONObject()
            .put("ok", false)
            .put("code", "CONFIDENTIAL_LOCKED")
            .put("message", "機密セッションはロックされています。")
            .toString()

        try {
            GapacitiesNative.parseEnvelopeObject(errJson)
            fail("Expected NativeException")
        } catch (e: GapacitiesNative.NativeException) {
            assertEquals("CONFIDENTIAL_LOCKED", e.code)
            assertEquals("機密セッションはロックされています。", e.message)
        }
    }
}
