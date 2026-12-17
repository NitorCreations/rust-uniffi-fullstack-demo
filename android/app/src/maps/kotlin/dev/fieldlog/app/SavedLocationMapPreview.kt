package dev.fieldlog.app

import android.content.Context
import android.widget.FrameLayout
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import com.google.android.gms.common.ConnectionResult
import com.google.android.gms.common.GoogleApiAvailability
import com.google.android.gms.maps.GoogleMap
import com.google.android.gms.maps.GoogleMapOptions
import com.google.android.gms.maps.MapView
import com.google.android.gms.maps.model.CameraPosition
import com.google.android.gms.maps.model.LatLng
import com.google.android.gms.maps.model.MarkerOptions
import dev.fieldlog.app.ui.theme.LocalDarkTheme
import kotlinx.coroutines.delay
import uniffi.fieldlog_core.EntryLocation

private enum class MapPreview { Hidden, Loading, Ready, Unavailable }

@Composable
internal fun SavedLocationMapPreview(location: EntryLocation, loadByDefault: Boolean = false) =
    key(location.latitude, location.longitude) {
        val context = LocalContext.current
        var preview by remember { mutableStateOf(MapPreview.Hidden) }
        fun show() {
            val available = runCatching {
                GoogleApiAvailability.getInstance().isGooglePlayServicesAvailable(context) == ConnectionResult.SUCCESS
            }.getOrDefault(false)
            preview = if (available) MapPreview.Loading else MapPreview.Unavailable
        }
        LaunchedEffect(loadByDefault) {
            if (loadByDefault && preview == MapPreview.Hidden) show()
        }
        LaunchedEffect(preview) {
            if (preview == MapPreview.Loading) {
                delay(10_000)
                preview = MapPreview.Unavailable
            }
        }
        when (preview) {
            MapPreview.Hidden -> {
                Text(
                    stringResource(R.string.saved_map_privacy),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                FilledTonalButton(onClick = ::show) { Text(stringResource(R.string.saved_map_show)) }
            }

            MapPreview.Loading, MapPreview.Ready -> {
                val colorScheme = mapColorScheme(LocalDarkTheme.current)
                Box(Modifier.fillMaxWidth().height(160.dp).clip(RoundedCornerShape(12.dp))) {
                    AndroidView(
                        factory = {
                            val point = LatLng(location.latitude, location.longitude)
                            LiteMapPreviewView(it, point, colorScheme) { loaded ->
                                if (preview == MapPreview.Loading) {
                                    preview = if (loaded) MapPreview.Ready else MapPreview.Unavailable
                                }
                            }
                        },
                        modifier = Modifier.matchParentSize(),
                        update = { it.setColorScheme(colorScheme) },
                        onRelease = { it.close() },
                    )
                    if (preview == MapPreview.Loading) {
                        Surface(Modifier.matchParentSize()) {
                            Box(contentAlignment = Alignment.Center) {
                                Row(
                                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    CircularProgressIndicator(Modifier.size(20.dp))
                                    Text(stringResource(R.string.saved_map_loading))
                                }
                            }
                        }
                    }
                }
            }

            MapPreview.Unavailable -> {
                Text(stringResource(R.string.saved_map_unavailable), style = MaterialTheme.typography.bodySmall)
                TextButton(onClick = ::show) { Text(stringResource(R.string.retry)) }
            }
        }
    }

private class LiteMapPreviewView(
    context: Context,
    point: LatLng,
    private var colorScheme: Int,
    onResult: (Boolean) -> Unit,
) : FrameLayout(context) {
    private var map: GoogleMap? = null
    private var mapView: MapView? = null
    private var closed = false

    init {
        val started = runCatching {
            val options = GoogleMapOptions()
                .liteMode(true)
                .mapToolbarEnabled(false)
                .mapColorScheme(colorScheme)
                .camera(CameraPosition.fromLatLngZoom(point, 13f))
            val view = MapView(context, options)
            mapView = view
            addView(view, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
            // Lite mode does not need the full MapView lifecycle when not using My Location.
            view.onCreate(null)
            view.isClickable = false
            view.getMapAsync { map ->
                if (!closed) {
                    this.map = map
                    map.mapColorScheme = colorScheme
                    val configured = runCatching {
                        map.addMarker(MarkerOptions().position(point))
                        map.setOnMarkerClickListener { true }
                        map.setOnMapLoadedCallback { if (!closed) onResult(true) }
                    }.isSuccess
                    if (!configured) onResult(false)
                }
            }
        }.isSuccess
        if (!started) onResult(false)
    }

    /** Recolors the map when the theme changes while it is visible. */
    fun setColorScheme(next: Int) {
        if (colorScheme == next) return
        colorScheme = next
        runCatching { map?.mapColorScheme = next }
    }

    fun close() {
        closed = true
        runCatching { mapView?.onDestroy() }
        mapView = null
        map = null
    }
}
