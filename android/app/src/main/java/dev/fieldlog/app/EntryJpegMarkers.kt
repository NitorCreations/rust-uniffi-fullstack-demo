package dev.fieldlog.app

import java.io.ByteArrayOutputStream
import java.io.IOException

private const val MARKER_PREFIX = 0xff
private const val START_OF_IMAGE = 0xd8
private const val END_OF_IMAGE = 0xd9
private const val START_OF_SCAN = 0xda
private const val MAX_SCANS = 32

/** Drops all APP segments (including optional JFIF) and comments from encoder output, without touching scan data. */
internal fun stripJpegEncoderMetadata(jpeg: ByteArray): ByteArray {
    if (jpeg.size < 2 || jpeg.unsigned(0) != MARKER_PREFIX || jpeg.unsigned(1) != START_OF_IMAGE) invalidEncoderJpeg()

    var offset = 2
    var copyStart = 0
    var clean: ByteArrayOutputStream? = null
    var hasFrame = false
    var scans = 0
    while (offset < jpeg.size) {
        val markerStart = offset
        if (jpeg.unsigned(offset) != MARKER_PREFIX) invalidEncoderJpeg()
        offset = jpeg.skipMarkerFill(offset + 1)
        if (offset == jpeg.size) invalidEncoderJpeg()
        val marker = jpeg.unsigned(offset++)
        if (marker == END_OF_IMAGE) {
            if (scans == 0 || offset != jpeg.size) invalidEncoderJpeg()
            return clean?.let {
                it.write(jpeg, copyStart, offset - copyStart)
                it.toByteArray()
            } ?: jpeg
        }

        if (jpeg.size - offset < 2) invalidEncoderJpeg()
        val length = (jpeg.unsigned(offset) shl 8) or jpeg.unsigned(offset + 1)
        if (length < 2 || length > jpeg.size - offset) invalidEncoderJpeg()
        val end = offset + length
        when (marker) {
            in 0xe0..0xef, 0xfe -> {
                val output = clean ?: ByteArrayOutputStream(jpeg.size).also { clean = it }
                output.write(jpeg, copyStart, markerStart - copyStart)
                copyStart = end
            }

            in 0xc0..0xc2 -> {
                if (hasFrame) invalidEncoderJpeg()
                hasFrame = true
            }

            0xc4, 0xdb, 0xdd -> Unit

            // Huffman tables, quantization tables and restart interval.
            START_OF_SCAN -> {
                if (!hasFrame || ++scans > MAX_SCANS) invalidEncoderJpeg()
                offset = jpeg.scanEnd(end)
                if (offset == end) invalidEncoderJpeg()
                continue
            }

            else -> invalidEncoderJpeg()
        }
        offset = end
    }
    invalidEncoderJpeg()
}

private fun ByteArray.scanEnd(start: Int): Int {
    var offset = start
    while (offset < size) {
        val prefix = offset++
        if (unsigned(prefix) != MARKER_PREFIX) continue
        if (offset < size && unsigned(offset) == 0) {
            // FF 00 encodes an entropy byte rather than a marker.
            offset++
            continue
        }
        offset = skipMarkerFill(offset)
        if (offset == size) invalidEncoderJpeg()
        if (unsigned(offset) !in 0xd0..0xd7) return prefix
        // Restart markers remain in the scan, including any preceding fill bytes.
        offset++
    }
    invalidEncoderJpeg()
}

private fun ByteArray.skipMarkerFill(start: Int): Int {
    var offset = start
    while (offset < size && unsigned(offset) == MARKER_PREFIX) offset++
    return offset
}

private fun ByteArray.unsigned(index: Int): Int = this[index].toInt() and 0xff

private fun invalidEncoderJpeg(): Nothing =
    throw IOException("JPEG encoder returned an incomplete or unsupported image")
