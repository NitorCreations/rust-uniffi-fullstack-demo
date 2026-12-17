package dev.fieldlog.app

import android.graphics.Bitmap
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.CancellationException

private sealed interface PhotoPreview {
    data object Loading : PhotoPreview
    data object Failed : PhotoPreview
    data class Ready(val bitmap: Bitmap) : PhotoPreview
}

/**
 * A swipeable gallery of a saved note's photos in display order.
 * Nothing downloads until the user asks to see the photos, and then each page loads its photo by ID through [load].
 */
@Composable
internal fun SavedPhotoGallery(photoIds: List<String>, load: suspend (photoId: String) -> ByteArray) {
    var shown by rememberSaveable { mutableStateOf(false) }
    if (!shown) {
        TextButton(onClick = { shown = true }) { Text(stringResource(R.string.show_saved_photos)) }
        return
    }
    val pagerState = rememberPagerState { photoIds.size }
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        HorizontalPager(
            state = pagerState,
            pageSpacing = 8.dp,
            key = { page -> photoIds[page] },
        ) { page ->
            val photoId = photoIds[page]
            GalleryPhoto(
                load = { load(photoId) },
                description = stringResource(R.string.photo_position, page + 1, photoIds.size),
            )
        }
        if (photoIds.size > 1) {
            Text(
                stringResource(R.string.photo_position, pagerState.currentPage + 1, photoIds.size),
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/**
 * A square photo thumbnail that opens full screen when tapped.
 * It shows [position] as a placeholder while [load] is null, and an optional remove button when [onRemove] is set.
 */
@Composable
internal fun PhotoThumbnail(
    position: Int,
    load: (suspend () -> ByteArray)?,
    description: String,
    onRemove: (() -> Unit)? = null,
    removeDescription: String = "",
    enabled: Boolean = true,
) {
    var attempt by remember { mutableIntStateOf(0) }
    var preview by remember { mutableStateOf<PhotoPreview>(PhotoPreview.Loading) }
    var showFullScreen by remember { mutableStateOf(false) }
    if (load != null) {
        LaunchedEffect(attempt) {
            preview = PhotoPreview.Loading
            preview = loadPreview(load)
        }
    }
    Box(
        Modifier
            .size(THUMBNAIL_SIZE)
            .clip(RoundedCornerShape(8.dp))
            .background(MaterialTheme.colorScheme.surfaceVariant),
    ) {
        val photo = preview
        when {
            load == null -> Text(
                position.toString(),
                Modifier.align(Alignment.Center).semantics { contentDescription = description },
                style = MaterialTheme.typography.titleMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )

            photo is PhotoPreview.Ready -> {
                val image = remember(photo.bitmap) { photo.bitmap.asImageBitmap() }
                Image(
                    bitmap = image,
                    contentDescription = description,
                    contentScale = ContentScale.Crop,
                    modifier = Modifier.fillMaxSize().clickable { showFullScreen = true },
                )
                if (showFullScreen) {
                    FullScreenPhotoDialog(photo.bitmap, description) { showFullScreen = false }
                }
            }

            photo == PhotoPreview.Failed -> IconButton(
                onClick = { attempt++ },
                modifier = Modifier.align(Alignment.Center),
            ) {
                Icon(Icons.Default.Refresh, stringResource(R.string.photo_thumbnail_retry, position))
            }

            else -> CircularProgressIndicator(Modifier.align(Alignment.Center).size(24.dp))
        }
        if (onRemove != null) {
            IconButton(
                onClick = onRemove,
                enabled = enabled,
                modifier = Modifier.align(Alignment.TopEnd),
                colors = IconButtonDefaults.iconButtonColors(
                    containerColor = Color.Black.copy(alpha = 0.55f),
                    contentColor = Color.White,
                ),
            ) {
                Icon(Icons.Default.Close, contentDescription = removeDescription)
            }
        }
    }
}

@Composable
private fun GalleryPhoto(load: suspend () -> ByteArray, description: String) {
    var attempt by remember { mutableIntStateOf(0) }
    var preview by remember { mutableStateOf<PhotoPreview>(PhotoPreview.Loading) }
    var showFullScreen by remember { mutableStateOf(false) }
    LaunchedEffect(attempt) {
        preview = PhotoPreview.Loading
        preview = loadPreview(load)
    }
    when (val photo = preview) {
        PhotoPreview.Loading -> Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(stringResource(R.string.photo_loading))
            LinearProgressIndicator(Modifier.fillMaxWidth())
        }

        PhotoPreview.Failed -> Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            ErrorText(R.string.saved_photo_load_failed)
            TextButton(onClick = { attempt++ }) { Text(stringResource(R.string.retry)) }
        }

        is PhotoPreview.Ready -> {
            PhotoImage(photo.bitmap, description, onClick = { showFullScreen = true })
            if (showFullScreen) {
                FullScreenPhotoDialog(photo.bitmap, description) { showFullScreen = false }
            }
        }
    }
}

@Composable
private fun PhotoImage(bitmap: Bitmap, description: String, onClick: () -> Unit) {
    val image = remember(bitmap) { bitmap.asImageBitmap() }
    Image(
        bitmap = image,
        contentDescription = description,
        contentScale = ContentScale.Fit,
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(max = 240.dp)
            .clip(RoundedCornerShape(12.dp))
            .clickable(onClick = onClick),
    )
}

@Composable
private fun FullScreenPhotoDialog(bitmap: Bitmap, description: String, onDismiss: () -> Unit) {
    val image = remember(bitmap) { bitmap.asImageBitmap() }
    var scale by remember { mutableFloatStateOf(1f) }
    var offset by remember { mutableStateOf(Offset.Zero) }
    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(Color.Black)
                .windowInsetsPadding(WindowInsets.safeDrawing),
        ) {
            Image(
                bitmap = image,
                contentDescription = description,
                contentScale = ContentScale.Fit,
                modifier = Modifier
                    .fillMaxSize()
                    .pointerInput(Unit) {
                        detectTransformGestures { _, pan, zoom, _ ->
                            val nextScale = (scale * zoom).coerceIn(1f, 4f)
                            scale = nextScale
                            offset = if (nextScale > 1f) offset + pan else Offset.Zero
                        }
                    }
                    .pointerInput(Unit) {
                        detectTapGestures(
                            onDoubleTap = {
                                if (scale > 1.25f) {
                                    scale = 1f
                                    offset = Offset.Zero
                                } else {
                                    scale = 2.5f
                                }
                            },
                        )
                    }
                    .graphicsLayer(
                        scaleX = scale,
                        scaleY = scale,
                        translationX = offset.x,
                        translationY = offset.y,
                    ),
            )
            IconButton(
                onClick = onDismiss,
                modifier = Modifier.align(Alignment.TopEnd).padding(12.dp),
                colors = IconButtonDefaults.iconButtonColors(
                    containerColor = Color.Black.copy(alpha = 0.55f),
                    contentColor = Color.White,
                ),
            ) {
                Icon(Icons.Default.Close, contentDescription = stringResource(R.string.close_photo))
            }
        }
    }
}

private suspend fun loadPreview(load: suspend () -> ByteArray): PhotoPreview = try {
    PhotoPreview.Ready(decodeEntryPhotoPreview(load()))
} catch (e: CancellationException) {
    throw e
} catch (_: Exception) {
    PhotoPreview.Failed
}

private val THUMBNAIL_SIZE = 96.dp
