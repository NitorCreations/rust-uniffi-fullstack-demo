package dev.fieldlog.app

import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.core.content.FileProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.fieldlog_core.entryPhotoLimits
import java.io.File
import java.util.UUID
import java.util.concurrent.TimeUnit

/** Opens the gallery picker or camera for an editor, given its ID and how many photos it still has room for. */
internal class PhotoActions(val pick: (editorId: String, openSlots: Int) -> Unit, val capture: (String) -> Unit)

/** How the gallery picker opens for the photo slots a note has left. */
internal sealed interface PhotoPickerMode {
    /** One slot is left, and the multiple-item picker needs room for at least two. */
    data object Single : PhotoPickerMode

    /** Several slots are left, and the picker lets the user choose up to [maxItems] photos. */
    data class Multiple(val maxItems: Int) : PhotoPickerMode
}

/**
 * Remembers the gallery and camera launchers of the note editor.
 * [openSlots] is how many photos the open editor still has room for, which limits a multiple-item pick.
 */
@Composable
internal fun rememberPhotoActions(model: FieldlogViewModel, openSlots: Int): PhotoActions {
    val context = LocalContext.current.applicationContext
    val cameraPhotos = remember(context) { EntryCameraPhotos(context) }
    var pickerEditorId by rememberSaveable { mutableStateOf<String?>(null) }
    var cameraEditorId by rememberSaveable { mutableStateOf<String?>(null) }
    var cameraFileName by rememberSaveable { mutableStateOf<String?>(null) }

    LaunchedEffect(cameraPhotos) {
        val pendingFileName = cameraFileName
        withContext(Dispatchers.IO) { cameraPhotos.cleanStaleFiles(pendingFileName) }
    }

    suspend fun load(uri: Uri): ByteArray {
        val limits = entryPhotoLimits()
        return normalizeEntryPhoto(context.contentResolver, uri, limits.maxBytes, limits.maxDimension)
    }

    val picker = rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) { uri ->
        val editorId = pickerEditorId
        pickerEditorId = null
        if (editorId != null) {
            if (uri == null) {
                model.finishPhotoSelection(editorId)
            } else {
                model.finishPhotoSelection(editorId) { load(uri) }
            }
        }
    }
    val multipleMaxItems = (photoPickerMode(openSlots) as? PhotoPickerMode.Multiple)?.maxItems ?: MIN_MULTIPLE_ITEMS
    val multiplePicker = rememberLauncherForActivityResult(
        remember(multipleMaxItems) { ActivityResultContracts.PickMultipleVisualMedia(multipleMaxItems) },
    ) { uris ->
        val editorId = pickerEditorId
        pickerEditorId = null
        if (editorId != null) {
            model.finishPhotoSelection(editorId, loads = uris.map { uri -> suspend { load(uri) } })
        }
    }
    val camera = rememberLauncherForActivityResult(remember { CaptureEntryPhoto() }) { saved ->
        val editorId = cameraEditorId
        val file = cameraFileName?.let(cameraPhotos::fileNamed)
        cameraEditorId = null
        cameraFileName = null
        if (editorId == null) {
            file?.let(cameraPhotos::discard)
        } else if (file == null) {
            model.finishPhotoSelection(editorId, error = R.string.camera_photo_failed)
        } else {
            val cleanup = { cameraPhotos.discard(file) }
            if (!saved) {
                model.finishPhotoSelection(editorId, cleanup = cleanup)
            } else {
                model.finishPhotoSelection(editorId, cleanup = cleanup) { load(cameraPhotos.uri(file)) }
            }
        }
    }

    return remember(picker, multiplePicker, camera, cameraPhotos, model) {
        PhotoActions(
            pick = { editorId, slots ->
                val mode = photoPickerMode(slots)
                if (mode != null && pickerEditorId == null && model.beginPhotoSelection(editorId)) {
                    pickerEditorId = editorId
                    val request = PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly)
                    try {
                        when (mode) {
                            PhotoPickerMode.Single -> picker.launch(request)
                            is PhotoPickerMode.Multiple -> multiplePicker.launch(request)
                        }
                    } catch (_: Exception) {
                        pickerEditorId = null
                        model.finishPhotoSelection(editorId, error = R.string.photo_picker_failed)
                    }
                }
            },
            capture = { editorId ->
                if (cameraEditorId == null && model.beginPhotoSelection(editorId)) {
                    cameraEditorId = editorId
                    try {
                        val file = cameraPhotos.create()
                        cameraFileName = file.name
                        camera.launch(cameraPhotos.uri(file))
                    } catch (_: Exception) {
                        cameraFileName?.let(cameraPhotos::fileNamed)?.let(cameraPhotos::discard)
                        cameraEditorId = null
                        cameraFileName = null
                        model.finishPhotoSelection(editorId, error = R.string.camera_photo_failed)
                    }
                }
            },
        )
    }
}

/** The picker for [openSlots] free photo slots, or null when the note is full. */
internal fun photoPickerMode(openSlots: Int): PhotoPickerMode? = when {
    openSlots <= 0 -> null
    openSlots < MIN_MULTIPLE_ITEMS -> PhotoPickerMode.Single
    else -> PhotoPickerMode.Multiple(openSlots)
}

/** How many photos [editor] still has room for when a note holds at most [maxPhotos]. */
internal fun openPhotoSlots(editor: EditorUiState, maxPhotos: Int): Int =
    (maxPhotos - editor.photoCount).coerceAtLeast(0)

// PickMultipleVisualMedia rejects a limit below two.
private const val MIN_MULTIPLE_ITEMS = 2

private class CaptureEntryPhoto : ActivityResultContracts.TakePicture() {
    override fun createIntent(context: Context, input: Uri): Intent = super.createIntent(context, input).apply {
        clipData = ClipData.newRawUri("", input)
        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
    }
}

class EntryCameraFileProvider : FileProvider()

internal class EntryCameraPhotos(private val context: Context) {
    private val directory = File(context.cacheDir, "entry-camera")

    fun create(): File {
        val file = File(directory, "capture-${UUID.randomUUID()}.jpg")
        check(directory.isDirectory || directory.mkdirs())
        check(file.createNewFile())
        return file
    }

    fun fileNamed(name: String): File? = name.takeIf(captureName::matches)?.let { File(directory, it) }

    fun uri(file: File): Uri = FileProvider.getUriForFile(context, "${context.packageName}.entry-camera", file)

    fun discard(file: File) {
        runCatching {
            context.revokeUriPermission(
                uri(file),
                Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION,
            )
        }
        file.delete()
    }

    fun cleanStaleFiles(pendingFileName: String?) {
        val cutoff = System.currentTimeMillis() - TimeUnit.DAYS.toMillis(1)
        directory.listFiles()?.filter {
            it.name != pendingFileName && captureName.matches(it.name) &&
                it.lastModified() < cutoff
        }
            ?.forEach(::discard)
    }

    private companion object {
        val captureName = Regex("capture-[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}\\.jpg")
    }
}
