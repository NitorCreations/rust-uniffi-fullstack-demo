package dev.fieldlog.app

import android.os.Build
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.IOException

class EntryPhotoFormatTest {
    @Test
    fun heicPhotosAreRefusedOnlyBeforeAndroid9() {
        assertFalse(canDecodePhoto("image/heic", Build.VERSION_CODES.O_MR1))
        assertFalse(canDecodePhoto("IMAGE/HEIF", Build.VERSION_CODES.O))
        assertTrue(canDecodePhoto("image/heic", Build.VERSION_CODES.P))
        assertTrue(canDecodePhoto("image/jpeg", Build.VERSION_CODES.O))
        assertTrue(canDecodePhoto(null, Build.VERSION_CODES.O))
    }

    @Test
    fun unsupportedFormatsHaveTheirOwnMessage() {
        assertEquals(R.string.photo_heic_unsupported, UnsupportedPhotoFormatException().photoErrorResource())
        assertEquals(R.string.photo_processing_failed, IOException("Cannot decode image").photoErrorResource())
    }
}
