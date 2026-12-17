package dev.fieldlog.app

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import kotlinx.coroutines.CancellationException
import uniffi.fieldlog_core.AuthException
import uniffi.fieldlog_core.BackgroundSyncResult
import uniffi.fieldlog_core.FieldlogClient
import uniffi.fieldlog_core.FieldlogException
import uniffi.fieldlog_core.OfflineException
import uniffi.fieldlog_core.OfflineStore
import uniffi.fieldlog_core.releaseConfiguration
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/** Schedules or cancels unique network-constrained background sync work without passing secrets in job inputs. */
internal interface SyncScheduler {
    fun schedule(delaySeconds: Long = 0L)
    fun cancel()
}

internal object NoOpSyncScheduler : SyncScheduler {
    override fun schedule(delaySeconds: Long) = Unit
    override fun cancel() = Unit
}

internal class WorkManagerSyncScheduler(context: Context) : SyncScheduler {
    private val workManager = WorkManager.getInstance(context.applicationContext)

    override fun schedule(delaySeconds: Long) {
        val constraints = Constraints.Builder()
            .setRequiredNetworkType(NetworkType.CONNECTED)
            .build()
        val request = OneTimeWorkRequestBuilder<FieldlogSyncWorker>()
            .setConstraints(constraints)
            .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, INITIAL_BACKOFF_SECONDS, TimeUnit.SECONDS)
            .apply {
                if (delaySeconds > 0L) setInitialDelay(delaySeconds, TimeUnit.SECONDS)
            }
            .build()
        val policy = if (delaySeconds > 0L) ExistingWorkPolicy.REPLACE else ExistingWorkPolicy.KEEP
        workManager.enqueueUniqueWork(UNIQUE_WORK_NAME, policy, request)
    }

    override fun cancel() {
        workManager.cancelUniqueWork(UNIQUE_WORK_NAME)
    }

    internal companion object {
        const val UNIQUE_WORK_NAME = "fieldlog-offline-sync"
        private const val INITIAL_BACKOFF_SECONDS = 15L
    }
}

/** Observes validated internet connectivity while the app is in the foreground and notifies when connectivity returns. */
internal class NetworkConnectivityObserver(context: Context, private val onConnected: () -> Unit) {
    private val manager = context.applicationContext.getSystemService(ConnectivityManager::class.java)
    private var registered = false
    private val wasDisconnected = AtomicBoolean(false)

    private val callback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            if (wasDisconnected.compareAndSet(true, false)) {
                onConnected()
            }
        }

        override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) {
            val validated = capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) &&
                capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)
            if (validated) {
                if (wasDisconnected.compareAndSet(true, false)) {
                    onConnected()
                }
            } else {
                wasDisconnected.set(true)
            }
        }

        override fun onLost(network: Network) {
            wasDisconnected.set(true)
        }
    }

    fun start() {
        if (registered || manager == null) return
        val active = manager.activeNetwork?.let(manager::getNetworkCapabilities)
        wasDisconnected.set(
            active == null ||
                !active.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) ||
                !active.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED),
        )
        try {
            manager.registerDefaultNetworkCallback(callback)
            registered = true
        } catch (_: SecurityException) {
            registered = false
        }
    }

    fun stop() {
        if (!registered || manager == null) return
        try {
            manager.unregisterNetworkCallback(callback)
        } catch (_: IllegalArgumentException) {
            // Already unregistered by the system.
        }
        registered = false
    }
}

/**
 * Reopens and revalidates deployment, erasure fence, account session,
 * backend client, and offline store from persisted app-private state
 * so background workers never carry credentials or note data in job inputs.
 * The shared core's background pass decides whether to send anything and whether to retry.
 */
internal class BackgroundSyncRunner(
    private val preferences: FieldlogPreferences,
    private val deployment: AppDeployment,
    private val accountServices: AccountServices?,
    private val createAnonymousClient: (String) -> EntryClient,
    private val createAnonymousStore: (String) -> OfflineFieldlogStore,
    private val createSyncEngine: (EntryClient, OfflineFieldlogStore) -> FieldlogSyncEngine?,
) {
    suspend fun run(): BackgroundSyncResult {
        if (deployment == AppDeployment.InvalidRelease) return BackgroundSyncResult.Done
        val erasurePending = accountServices?.let { runCatching { it.erasurePending() }.getOrDefault(true) } ?: false
        if (erasurePending) return BackgroundSyncResult.Done
        if (preferences.localOnly) return BackgroundSyncResult.Done

        val issuer = when (deployment) {
            AppDeployment.Development -> preferences.authIssuer.trim()
            AppDeployment.InvalidRelease -> return BackgroundSyncResult.Done
            is AppDeployment.Release -> deployment.issuer
        }
        val signInRequired = preferences.authSignInRequired &&
            (deployment !is AppDeployment.Release || preferences.authIssuer == deployment.issuer)
        val url = when (deployment) {
            AppDeployment.Development -> preferences.backendOverride.ifEmpty { BuildConfig.API_BASE_URL }
            AppDeployment.InvalidRelease -> return BackgroundSyncResult.Done
            is AppDeployment.Release -> deployment.apiBaseUrl
        }
        if (url.isEmpty()) return BackgroundSyncResult.Done

        var session: AccountSession? = null
        var client: EntryClient? = null
        var store: OfflineFieldlogStore? = null
        var engine: FieldlogSyncEngine? = null
        try {
            if (issuer.isNotEmpty()) {
                if (!isSecureUrl(issuer) || !isSecureUrl(url) || signInRequired) {
                    return BackgroundSyncResult.Done
                }
                val services = accountServices ?: return BackgroundSyncResult.Done
                session = try {
                    services.createSession(issuer)
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    return RETRY_AFTER_STORAGE_FAILURE
                }
                val scope = try {
                    session.accountScope()
                } catch (e: CancellationException) {
                    throw e
                } catch (_: AuthException.Platform) {
                    return RETRY_AFTER_STORAGE_FAILURE
                } catch (_: Exception) {
                    return BackgroundSyncResult.Done
                }
                client = try {
                    services.createClient(url, session, scope)
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    return BackgroundSyncResult.Done
                }
                store = try {
                    services.createStore(url, scope)
                } catch (e: CancellationException) {
                    throw e
                } catch (_: OfflineException.Storage) {
                    return RETRY_AFTER_STORAGE_FAILURE
                } catch (_: Exception) {
                    return BackgroundSyncResult.Done
                }
            } else {
                if (deployment != AppDeployment.Development || !preferences.developmentMode) {
                    return BackgroundSyncResult.Done
                }
                client = try {
                    createAnonymousClient(url)
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    return BackgroundSyncResult.Done
                }
                store = try {
                    createAnonymousStore(url)
                } catch (e: CancellationException) {
                    throw e
                } catch (_: OfflineException.Storage) {
                    return RETRY_AFTER_STORAGE_FAILURE
                } catch (_: Exception) {
                    return BackgroundSyncResult.Done
                }
            }

            engine = createSyncEngine(client, store) ?: return BackgroundSyncResult.Done
            return engine.backgroundPass()
        } finally {
            engine?.close()
            store?.close()
            client?.close()
            session?.close()
        }
    }

    private companion object {
        /**
         * Asks for another run when secure or offline storage could not be opened, such as on a locked device.
         * The queue is still there, so ending the job would leave it unsent until the app is opened.
         */
        val RETRY_AFTER_STORAGE_FAILURE = BackgroundSyncResult.RetryLater(STORAGE_RETRY_DELAY_SECONDS)

        /** WorkManager applies its own backoff to a retry, so this only guides a caller that schedules its own. */
        const val STORAGE_RETRY_DELAY_SECONDS: ULong = 15uL
    }
}

/** Unique network-constrained background sync worker backed by the shared Rust single-flight [SyncEngine]. */
internal class FieldlogSyncWorker(appContext: Context, params: WorkerParameters) :
    CoroutineWorker(appContext, params) {
    override suspend fun doWork(): Result {
        val deployment = resolveAppDeployment()
        val offlineDir = applicationContext.noBackupFilesDir.resolve("offline").absolutePath
        val runner = BackgroundSyncRunner(
            preferences = AndroidFieldlogPreferences(applicationContext),
            deployment = deployment,
            accountServices = AndroidAccountServices(applicationContext),
            createAnonymousClient = { url -> RustEntryClient(FieldlogClient(url)) },
            createAnonymousStore = { url -> RustOfflineFieldlogStore(OfflineStore(offlineDir, url)) },
            createSyncEngine = ::defaultSyncEngine,
        )
        return when (runner.run()) {
            BackgroundSyncResult.Done -> Result.success()
            is BackgroundSyncResult.RetryLater -> Result.retry()
        }
    }
}

internal fun resolveAppDeployment(): AppDeployment = if (BuildConfig.DEBUG) {
    AppDeployment.Development
} else {
    try {
        val config = releaseConfiguration()
        AppDeployment.Release(config.apiBaseUrl, config.oidcIssuer)
    } catch (_: FieldlogException) {
        AppDeployment.InvalidRelease
    }
}
