package dev.fieldlog.app

import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.layout.Box
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Share
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.res.stringResource
import androidx.core.content.FileProvider
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.fieldlog_core.ExportFormat
import uniffi.fieldlog_core.LogEntry
import uniffi.fieldlog_core.exportEntries
import uniffi.fieldlog_core.exportFileName
import uniffi.fieldlog_core.exportMediaType
import java.io.File

/** The formats the note list exports, in menu order. */
internal val EXPORT_FORMATS = listOf(ExportFormat.GEO_JSON, ExportFormat.GPX, ExportFormat.CSV)

/** An export written to the cache, with the media type a share sheet needs. */
internal data class ExportFile(val file: File, val mediaType: String)

/**
 * Writes note exports into [directory], where the app's FileProvider shares them.
 * Each export replaces the previous files, so exports do not pile up in the cache.
 * The core formats the file, so the text matches the backend and web notebook exports.
 */
internal class NoteExporter(
    private val directory: File,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val render: (List<LogEntry>, ExportFormat) -> String = ::exportEntries,
    private val fileName: (ExportFormat) -> String = ::exportFileName,
    private val mediaType: (ExportFormat) -> String = ::exportMediaType,
) {
    /** Writes [entries] in [format] under the core's suggested file name and returns the written file. */
    suspend fun write(entries: List<LogEntry>, format: ExportFormat): ExportFile = withContext(ioDispatcher) {
        val text = render(entries, format)
        directory.deleteRecursively()
        check(directory.mkdirs())
        val file = File(directory, fileName(format))
        file.writeText(text, Charsets.UTF_8)
        ExportFile(file, mediaType(format))
    }

    companion object {
        /** The cache folder that `entry_camera_paths.xml` exposes for exports. */
        fun inCache(context: Context) = NoteExporter(File(context.cacheDir, "note-export"))
    }
}

/** The menu label for exporting in [format]. */
internal fun ExportFormat.labelResource(): Int = when (this) {
    ExportFormat.GEO_JSON -> R.string.export_geojson
    ExportFormat.GPX -> R.string.export_gpx
    ExportFormat.CSV -> R.string.export_csv
}

/** The top bar's export button and its menu of formats. [onExport] receives the chosen format. */
@Composable
internal fun ExportMenu(enabled: Boolean, onExport: (ExportFormat) -> Unit) {
    var expanded by remember { mutableStateOf(false) }
    Box {
        IconButton(onClick = { expanded = true }, enabled = enabled) {
            Icon(Icons.Default.Share, stringResource(R.string.export_notes))
        }
        DropdownMenu(expanded = expanded && enabled, onDismissRequest = { expanded = false }) {
            EXPORT_FORMATS.forEach { format ->
                DropdownMenuItem(
                    text = { Text(stringResource(format.labelResource())) },
                    onClick = {
                        expanded = false
                        onExport(format)
                    },
                )
            }
        }
    }
}

/** Builds the send intent for [export], readable by the chosen app through [uri] and its read grant. */
internal fun exportShareIntent(export: ExportFile, uri: Uri): Intent = Intent(Intent.ACTION_SEND).apply {
    type = export.mediaType
    putExtra(Intent.EXTRA_STREAM, uri)
    putExtra(Intent.EXTRA_SUBJECT, export.file.name)
    clipData = ClipData.newRawUri(export.file.name, uri)
    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
}

/**
 * Exports [entries] in [format] and opens the share sheet for the file.
 * Returns the message to show when the export could not be written or no app can receive it, or null on success.
 */
internal suspend fun shareNoteExport(context: Context, entries: List<LogEntry>, format: ExportFormat): Int? {
    val export = cancellableResult { NoteExporter.inCache(context).write(entries, format) }.getOrNull()
        ?: return R.string.export_failed
    val uri = runCatching {
        FileProvider.getUriForFile(context, "${context.packageName}.entry-camera", export.file)
    }.getOrNull() ?: return R.string.export_failed
    val chooser = Intent.createChooser(exportShareIntent(export, uri), context.getString(R.string.export_notes))
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    return if (startActivityOrFalse(chooser, context::startActivity)) null else R.string.export_share_unavailable
}
