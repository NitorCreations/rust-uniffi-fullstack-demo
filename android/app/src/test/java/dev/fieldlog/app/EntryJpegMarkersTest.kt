package dev.fieldlog.app

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertThrows
import org.junit.Test
import java.io.IOException

class EntryJpegMarkersTest {
    @Test
    fun stripsEveryAppMarkerAndCommentWithoutRewritingImageSegments() {
        val metadata = (0xe0..0xef).map { segment(it, 0x41, 0xff, 0xd9) }
            .fold(byteArrayOf()) { bytes, app -> bytes + app }
        val comment = segment(0xfe, 0x42)
        val jpeg = soi + metadata + frame + scan + entropy + comment + eoi
        assertArrayEquals(soi + frame + scan + entropy + eoi, stripJpegEncoderMetadata(jpeg))
    }

    @Test
    fun stripsMetadataBetweenScansWithoutMistakingStuffedBytesOrRestartsForMarkers() {
        val tables = segment(0xc4, 0xff, 0xe2)
        val clean = soi + frame + scan + entropy + tables + scan + entropy + eoi
        val withMetadata = soi + frame + scan + entropy + bytes(0xff) + segment(0xe2, 0x43) +
            tables + scan + entropy + eoi
        assertArrayEquals(clean, stripJpegEncoderMetadata(withMetadata))
        assertArrayEquals(clean, stripJpegEncoderMetadata(clean))
    }

    @Test
    fun rejectsMalformedSegmentsIncompleteScansAndTrailingBytes() {
        val invalid = listOf(
            soi + bytes(0xff, 0xe1, 0, 1) + frame + scan + entropy + eoi,
            soi + bytes(0xff, 0xfe, 0, 10, 0x42),
            soi + frame + scan + eoi,
            soi + frame + scan + bytes(0x10, 0xff),
            soi + frame + scan + bytes(0x10, 0xff, 0xff, 0x00) + eoi,
            soi + frame + scan + entropy + eoi + segment(0xfe, 0x42),
            soi + scan + entropy + eoi,
        )
        invalid.forEach { jpeg -> assertThrows(IOException::class.java) { stripJpegEncoderMetadata(jpeg) } }
    }

    private companion object {
        // These fixtures exercise marker framing only.
        // Their tables and scan payloads are not decoded.
        val soi = bytes(0xff, 0xd8)
        val eoi = bytes(0xff, 0xd9)
        val frame = segment(0xc2, 8, 0, 1, 0, 1, 1, 1, 0x11, 0)
        val scan = segment(0xda, 1, 1, 0, 0, 0, 0)
        val entropy = bytes(0x11, 0xff, 0x00, 0xe1, 0xff, 0xff, 0xd3, 0x22)

        fun bytes(vararg values: Int): ByteArray = ByteArray(values.size) { values[it].toByte() }

        fun segment(marker: Int, vararg payload: Int): ByteArray = bytes(0xff, marker, 0, payload.size + 2, *payload)
    }
}
