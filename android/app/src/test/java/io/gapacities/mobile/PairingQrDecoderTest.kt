package io.gapacities.mobile

import com.google.zxing.BarcodeFormat
import com.google.zxing.EncodeHintType
import com.google.zxing.qrcode.QRCodeWriter
import com.google.zxing.qrcode.decoder.ErrorCorrectionLevel
import io.gapacities.mobile.ui.components.PairingQrDecoder
import org.junit.Assert.*
import org.junit.Test

class PairingQrDecoderTest {

    private val sampleGapb3Invite =
        "GAPB3-AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyAhIiMkJSYnKCkqKywtLi8wMTIzNDU2Nzg5Ojs8PT4_QEFCQ0RFRkdISUpLTE1OT1BRUlNUVVZXWFlaW1xdXl9gYWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXp7fH1-f2h0dHBzOi8vc3luYy5leGFtcGxlLndvcmtlcnMuZGV2"

    @Test
    fun extractsValidGapb3Gap3AndJsonInvitePayloadsAndRejectsUnrelatedQr() {
        assertEquals(
            sampleGapb3Invite,
            PairingQrDecoder.extractValidInvitePayload("  $sampleGapb3Invite \n "),
        )
        // Lowercase prefix & wrapped whitespace are normalized
        assertEquals(
            sampleGapb3Invite,
            PairingQrDecoder.extractValidInvitePayload(
                sampleGapb3Invite.replaceFirst("GAPB3-", "gapb3-").chunked(40).joinToString("\n")
            ),
        )

        val validJson =
            """{"syncVaultIdHex":"${"a".repeat(64)}","pairingPskB64":"abc123"}"""
        assertEquals(validJson, PairingQrDecoder.extractValidInvitePayload(validJson))

        // Unrelated QR codes must be safely ignored
        assertNull(PairingQrDecoder.extractValidInvitePayload("https://example.com"))
        assertNull(PairingQrDecoder.extractValidInvitePayload("WIFI:T:WPA;S:MyNet;P:Secret;;"))
        assertNull(PairingQrDecoder.extractValidInvitePayload("GAPB3-tooShort"))
        assertNull(PairingQrDecoder.extractValidInvitePayload("{\"hello\":\"world\"}"))
        assertNull(PairingQrDecoder.extractValidInvitePayload(""))
        assertNull(PairingQrDecoder.extractValidInvitePayload(null))
    }

    @Test
    fun decodesHighDensityGapb3QrFromPaddedYuvLumaPlaneWithUnpaddedFinalRow() {
        val hints = mapOf(
            EncodeHintType.ERROR_CORRECTION to ErrorCorrectionLevel.L,
            EncodeHintType.MARGIN to 4,
        )
        val matrix = QRCodeWriter().encode(
            sampleGapb3Invite,
            BarcodeFormat.QR_CODE,
            420,
            420,
            hints,
        )
        val width = matrix.width
        val height = matrix.height
        // Simulate real Android CameraX HAL stride padding (rowStride > width, last row unpadded!)
        val rowStride = width + 32
        val rawSize = (height - 1) * rowStride + width
        val paddedY = ByteArray(rawSize) { 0x7F.toByte() }
        for (y in 0 until height) {
            val rowOff = y * rowStride
            for (x in 0 until width) {
                // Dark QR module -> low luma (16), light background -> high luma (240)
                paddedY[rowOff + x] = if (matrix.get(x, y)) 16.toByte() else 240.toByte()
            }
        }

        val packed = PairingQrDecoder.packLumaPlane(
            raw = paddedY,
            width = width,
            height = height,
            rowStride = rowStride,
            pixelStride = 1,
        )
        assertEquals(width * height, packed.size)

        val decoded = PairingQrDecoder.decodeQrFromLuma(
            packedLuma = packed,
            width = width,
            height = height,
            cropToCenter = false,
        )
        assertEquals(sampleGapb3Invite, decoded)
        assertEquals(sampleGapb3Invite, PairingQrDecoder.extractValidInvitePayload(decoded))
    }

    @Test
    fun decodesExactVersion11MatrixGeneratedByWindowsQrSvgTs() {
        // Exact 310-char GAPB3 invite & 61x61 (Version 11) matrix emitted by Windows `src/utils/qrSvg.ts`
        val expected =
            "GAPB3-AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyAhIiMkJSYnKCkqKywtLi8wMTIzNDU2Nzg5Ojs8PT4_QEFCQ0RFRkdISUpLTE1OT1BRUlNUVVZXWFlaW1xdXl9gYWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXp7fH1-f0FCQ0RFRkdISUpLTE1OT1BRUlNUVVZXWFlaW1xdXl9gYWJjZGVmZ2hpamtsbW5vcHFyaHR0cHM6Ly9nYXBhY2l0aWVzLXIyLXN5bmMtZ2F0ZS5leGFtcGxlLndvcmtlcnMuZGV2"
        val size = 61
        val bits = """
            1111111000001101011100111000011010000101111000010001101111111
            1000001011110000010011111010101100011010001000111101101000001
            1011101001101011011000110100011100001110100110000011101011101
            1011101010011101011000011100011000011000011001011110101011101
            1011101001100000010100111010111110010100011100001011001011101
            1000001011000000110111010101100011111000101101001110001000001
            1111111010101010101010101010101010101010101010101010101111111
            0000000001000111000101111011100011101001001000001101100000000
            1111101110000001110100010100111111011010000101111101110101010
            0011010011001110001001101011111000000100011100000100011100001
            1010011001110010010100000000110101001101001100001000011000011
            1111100111001001111001100110001110010101101111000000111110010
            1001111010101100111010001101010001101000011100011111001001011
            0000110110100001011101111100011100010100011100010100001100001
            0111011100011110011100011010110101101100001010000101110111011
            1000010001110010010000001011011101111011010111000100001110011
            1011101000110111001010001101010001111000001100111010001101101
            0111000101011000110100011010100010000101111100010000001001100
            1010101110110101111111100100001100011010011101001110010011011
            1000100000010010101000010110011000111111010001110011011100011
            0110111000111001111110001100001011011010001100001000000100001
            0011000011110100010100111101100000001100011000001100011001010
            0001011001000101101001100001001101100100111100010001101000001
            0001000101101110011011000110011101000000111001011100101000010
            0000011110001010101000011100100011111011011101111111111100011
            0110110101010110011110111011101011010101011000001101011100101
            1010111010100111111010111011111100110100011001101000001110111
            0000000010011100001110010100011000111010010000000001011000000
            0110111111011000011010010101111111011010010100111101111111111
            0101100011011100001100011010100010000001111000000001100010100
            1110101011100011011001110010101011100111011010001110101011111
            1000100010000010011001100010100011111000011100101001100010011
            0001111110001010011110000101111111011110001100011000111111100
            1001000011111111010101011100110100011100011110000101101101010
            1011111110110100001000010011000010011101001001000001011001101
            1010000010011001010100101101001100011101100101000001111011000
            0101001000100110111110011100111000011100001100111011011100101
            0001000000010000000000111101100110000101111000000100010101000
            0111101110000010010101000111100111000101001110001011011101011
            1011010110111110000011000100111101000100001101110000100100000
            0001011110100111010000000101011101011100010100101011110101000
            1110000100110110001001111110100000000100111000011101001101110
            0010111110011011000011100111110111101010101101101110111001101
            0001100010011001111001111011101101011000011100011000010010011
            1111101110010111011111000100001000011010001101111001000010101
            0000010111101100010100111000110010001101101000000101011000010
            1000001111100111111000010011000110001001010110111100011111011
            0010100110100100100010101011101100011010011100001101101001000
            1101011001101011011110000100111010111100011101011011110000111
            0100010000011000100100011001100100000101001100010101010101011
            0011111000101111101100001101010011010001110010011001011111011
            1110100111111110100111010111101100011101110000010011111000010
            1111001110111100111010000101111110111010000100001001111111101
            0000000010000101011101011001100010000100001000011101100011010
            1111111010010100101001000100101011011100010000100101101011111
            1000001000100110011110000000100010011111011110011100100011000
            1011101011011011001110011101111110011000011001011111111110110
            1011101010110000011001111010011010010100011100010100111011001
            1011101010100110100011010011101101011001010001001011000100101
            1000001010100101000101111111000110010101001001101000011001001
            1111111011000111011010001100011000101010011101111011101100111
        """.trimIndent().replace("\n", "")
        assertEquals(size * size, bits.length)

        val margin = 4
        val scale = 6
        val imgSide = (size + margin * 2) * scale
        val luma = ByteArray(imgSide * imgSide) { 245.toByte() }
        for (r in 0 until size) {
            for (c in 0 until size) {
                if (bits[r * size + c] == '1') {
                    val y0 = (r + margin) * scale
                    val x0 = (c + margin) * scale
                    for (dy in 0 until scale) {
                        val rowOff = (y0 + dy) * imgSide
                        for (dx in 0 until scale) {
                            luma[rowOff + x0 + dx] = 12.toByte()
                        }
                    }
                }
            }
        }

        val decoded = PairingQrDecoder.decodeQrFromLuma(
            packedLuma = luma,
            width = imgSide,
            height = imgSide,
            cropToCenter = false,
        )
        assertEquals(expected, decoded)
        assertEquals(expected, PairingQrDecoder.extractValidInvitePayload(decoded))
    }
}
