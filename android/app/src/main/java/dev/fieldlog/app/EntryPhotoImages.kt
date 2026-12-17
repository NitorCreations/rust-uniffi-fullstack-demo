package dev.fieldlog.app

import android.content.ContentResolver
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.RectF
import android.net.Uri
import android.os.Build
import androidx.exifinterface.media.ExifInterface
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import java.io.ByteArrayOutputStream
import java.io.IOException

// Keep a 12 MP capture intact until resizing, while subsampling larger sensor images before decoding.
private const val MAX_DECODE_PIXELS = 16_777_216L
private const val PREVIEW_DIMENSION = 768
private val jpegQualities = listOf(90, 78, 64, 50, 36)
private val heifMimeTypes = setOf("image/heic", "image/heif", "image/heic-sequence", "image/heif-sequence")

/** The device cannot decode the picked image format, such as HEIC before Android 9. */
internal class UnsupportedPhotoFormatException : IOException("Unsupported photo format")

internal suspend fun normalizeEntryPhoto(
    resolver: ContentResolver,
    uri: Uri,
    maxBytes: UInt,
    maxDimension: UInt,
): ByteArray = withContext(Dispatchers.IO) {
    require(maxBytes > 0u && maxDimension in 1u..Int.MAX_VALUE.toUInt())
    val dimension = maxDimension.toInt()
    if (!canDecodePhoto(resolver.getType(uri), Build.VERSION.SDK_INT)) throw UnsupportedPhotoFormatException()
    fun open() = resolver.openInputStream(uri) ?: throw IOException("Cannot open image")

    val orientation = open().use {
        ExifInterface(it).getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL)
    }
    val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    open().use { BitmapFactory.decodeStream(it, null, options) }
    val decode = BitmapFactory.Options().apply {
        inSampleSize = sampleSize(options.outWidth, options.outHeight, dimension)
        inPreferredConfig = Bitmap.Config.ARGB_8888
    }
    ensureActive()
    val source = open().use { BitmapFactory.decodeStream(it, null, decode) } ?: throw IOException("Cannot decode image")
    // Draw into a fresh bitmap so no source EXIF, XMP, gain map or other metadata survives.
    var bitmap = try {
        orientedBitmap(source, orientation, dimension)
    } finally {
        source.recycle()
    }
    try {
        var jpeg = encodeJpeg(bitmap, maxBytes)
        while (jpeg == null) {
            val largestDimension = maxOf(bitmap.width, bitmap.height)
            if (largestDimension <= 1) throw IOException("JPEG does not fit the byte limit")
            val smaller = orientedBitmap(bitmap, ExifInterface.ORIENTATION_NORMAL, largestDimension * 3 / 4)
            bitmap.recycle()
            bitmap = smaller
            jpeg = encodeJpeg(bitmap, maxBytes)
        }
        jpeg
    } finally {
        bitmap.recycle()
    }
}

internal suspend fun decodeEntryPhotoPreview(jpeg: ByteArray): Bitmap = withContext(Dispatchers.IO) {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(jpeg, 0, jpeg.size, bounds)
    val decode = BitmapFactory.Options().apply {
        inSampleSize = sampleSize(bounds.outWidth, bounds.outHeight, PREVIEW_DIMENSION)
    }
    BitmapFactory.decodeByteArray(jpeg, 0, jpeg.size, decode) ?: throw IOException("Cannot decode JPEG preview")
}

/** Whether this Android version decodes images of the given MIME type. HEIF decoding arrived in Android 9. */
internal fun canDecodePhoto(mimeType: String?, sdk: Int): Boolean =
    sdk >= Build.VERSION_CODES.P || mimeType?.lowercase() !in heifMimeTypes

/** The editor message for a photo that could not be prepared. */
internal fun Throwable.photoErrorResource(): Int = if (this is UnsupportedPhotoFormatException) {
    R.string.photo_heic_unsupported
} else {
    R.string.photo_processing_failed
}

private suspend fun encodeJpeg(bitmap: Bitmap, maxBytes: UInt): ByteArray? {
    for (quality in jpegQualities) {
        currentCoroutineContext().ensureActive()
        val output = ByteArrayOutputStream()
        if (!bitmap.compress(Bitmap.CompressFormat.JPEG, quality, output)) throw IOException("Cannot encode JPEG")
        val jpeg = stripJpegEncoderMetadata(output.toByteArray())
        if (jpeg.size.toUInt() <= maxBytes) return jpeg
    }
    return null
}

private fun sampleSize(width: Int, height: Int, dimension: Int): Int {
    if (width <= 0 || height <= 0) throw IOException("Invalid image dimensions")
    var sample = 1
    val largestDimension = maxOf(width, height)
    while (largestDimension / sample / 2 >= dimension ||
        (width.toLong() / sample) * (height / sample) > MAX_DECODE_PIXELS
    ) {
        sample *= 2
    }
    return sample
}

private fun orientedBitmap(source: Bitmap, orientation: Int, dimension: Int): Bitmap {
    val transform = Matrix().apply {
        when (orientation) {
            ExifInterface.ORIENTATION_FLIP_HORIZONTAL -> setScale(-1f, 1f)

            ExifInterface.ORIENTATION_ROTATE_180 -> setRotate(180f)

            ExifInterface.ORIENTATION_FLIP_VERTICAL -> setScale(1f, -1f)

            ExifInterface.ORIENTATION_TRANSPOSE -> {
                setRotate(90f)
                postScale(-1f, 1f)
            }

            ExifInterface.ORIENTATION_ROTATE_90 -> setRotate(90f)

            ExifInterface.ORIENTATION_TRANSVERSE -> {
                setRotate(90f)
                postScale(1f, -1f)
            }

            ExifInterface.ORIENTATION_ROTATE_270 -> setRotate(270f)
        }
    }
    val bounds = RectF(0f, 0f, source.width.toFloat(), source.height.toFloat())
    transform.mapRect(bounds)
    val ratio = minOf(1f, dimension / maxOf(bounds.width(), bounds.height()))
    val width = (bounds.width() * ratio).toInt().coerceIn(1, dimension)
    val height = (bounds.height() * ratio).toInt().coerceIn(1, dimension)
    transform.postTranslate(-bounds.left, -bounds.top)
    transform.postScale(width / bounds.width(), height / bounds.height())
    return Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888).apply {
        setHasAlpha(false)
        Canvas(this).apply {
            drawColor(Color.WHITE)
            drawBitmap(source, transform, Paint(Paint.FILTER_BITMAP_FLAG))
        }
    }
}
