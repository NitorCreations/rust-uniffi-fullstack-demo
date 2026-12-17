package dev.fieldlog.app

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import androidx.exifinterface.media.ExifInterface
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.fieldlog_core.entryPhotoLimits
import java.io.DataInputStream

class EntryPhotoImagesTest {
    @Test
    fun cameraJpegIsRotatedResizedAndHasNoAppOrCommentMarkers() = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val camera = EntryCameraPhotos(context)
        val file = camera.create()
        try {
            val source = Bitmap.createBitmap(640, 320, Bitmap.Config.ARGB_8888)
            try {
                Canvas(source).apply {
                    drawColor(Color.RED)
                    drawRect(320f, 0f, 640f, 320f, Paint().apply { color = Color.BLUE })
                }
                file.outputStream().use { assertTrue(source.compress(Bitmap.CompressFormat.JPEG, 95, it)) }
            } finally {
                source.recycle()
            }
            ExifInterface(file).apply {
                setAttribute(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_ROTATE_90.toString())
                setAttribute(ExifInterface.TAG_IMAGE_DESCRIPTION, "Source-only metadata")
                setLatLong(60.17, 24.94)
                saveAttributes()
            }

            val jpeg = normalizeEntryPhoto(context.contentResolver, camera.uri(file), 4096u, 160u)
            assertTrue(jpeg.size <= 4096)
            assertCleanJpegMarkers(jpeg)
            val exif = ExifInterface(jpeg.inputStream())
            assertNull(exif.latLong)
            assertNull(exif.getAttribute(ExifInterface.TAG_IMAGE_DESCRIPTION))
            val decoded = checkNotNull(BitmapFactory.decodeByteArray(jpeg, 0, jpeg.size))
            try {
                assertEquals(80, decoded.width)
                assertEquals(160, decoded.height)
                assertTrue(Color.red(decoded.getPixel(40, 30)) > 200)
                assertTrue(Color.blue(decoded.getPixel(40, 130)) > 200)
            } finally {
                decoded.recycle()
            }
        } finally {
            camera.discard(file)
        }
        assertTrue(!file.exists())
    }

    @Test
    fun twelveMegapixelPhotoReachesTheSharedUploadDimension() = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val camera = EntryCameraPhotos(context)
        val file = camera.create()
        try {
            val source = Bitmap.createBitmap(4000, 3000, Bitmap.Config.ARGB_8888)
            try {
                source.eraseColor(Color.BLUE)
                file.outputStream().use { assertTrue(source.compress(Bitmap.CompressFormat.JPEG, 95, it)) }
            } finally {
                source.recycle()
            }
            val limits = entryPhotoLimits()
            val jpeg =
                normalizeEntryPhoto(context.contentResolver, camera.uri(file), limits.maxBytes, limits.maxDimension)
            val dimensions = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            BitmapFactory.decodeByteArray(jpeg, 0, jpeg.size, dimensions)
            assertEquals(2560, dimensions.outWidth)
            assertEquals(1920, dimensions.outHeight)
            assertTrue(jpeg.size <= 3_000_000)
        } finally {
            camera.discard(file)
        }
    }

    private fun assertCleanJpegMarkers(jpeg: ByteArray) {
        val input = DataInputStream(jpeg.inputStream())
        assertEquals(0xffd8, input.readUnsignedShort())
        var inScan = false
        var sawScan = false
        while (true) {
            if (inScan) {
                while (input.readUnsignedByte() != 0xff) { /* Seek the next marker prefix. */ }
            } else {
                assertEquals(0xff, input.readUnsignedByte())
            }
            var marker = input.readUnsignedByte()
            var hadFill = false
            while (marker == 0xff) {
                hadFill = true
                marker = input.readUnsignedByte()
            }
            if (inScan && ((!hadFill && marker == 0) || marker in 0xd0..0xd7)) continue
            if (marker == 0xd9) {
                assertTrue(sawScan)
                assertEquals(-1, input.read())
                return
            }
            assertTrue(
                "Unexpected JPEG marker 0x${marker.toString(16)}",
                marker in 0xc0..0xc2 || marker in setOf(0xc4, 0xdb, 0xdd, 0xda),
            )
            val payloadSize = input.readUnsignedShort() - 2
            assertTrue(payloadSize >= 0)
            assertEquals(payloadSize, input.skipBytes(payloadSize))
            inScan = marker == 0xda
            sawScan = sawScan || inScan
        }
    }
}
