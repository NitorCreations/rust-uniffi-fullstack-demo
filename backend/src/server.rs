//! Database initialization and the public and admin HTTP server lifecycle.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::middleware::from_fn_with_state;
use axum::routing::get;
use jiff_sqlx::Timestamp;
use tokio::net::TcpListener;

#[cfg(feature = "local-dev")]
use crate::DEV_ACCOUNT_ID;
use crate::photo_store::{PhotoStore, PhotoStoreError};
use crate::telemetry::{Telemetry, TelemetryError};
use crate::version::VERSION_STRING;
use crate::{AppState, Authenticator, Config, build_admin_router, build_router, db};

mod database;

const CLEANUP_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(15);

/// How often expired receipts, sessions, upload reservations, and deleted notes past their undo window are removed.
/// A deleted note fills its account's quota until then, so the interval is short.
const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(60);
const MAINTENANCE_PHOTO_DELETE_BATCH: usize = 256;

/// Summary of one bounded maintenance pass (`--run-maintenance`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaintenanceReport {
    /// Number of due `photo_deletions` objects removed during this pass.
    pub photo_deletions_completed: usize,
    /// Whether an error interrupted the `photo_deletions` drain before the queue emptied.
    pub photo_deletions_interrupted: bool,
}

/// Initialized backend with bound public and admin listeners.
///
/// Logging is configured by the caller.
/// Requests are served only after [`Self::run`] is called.
pub struct Server {
    listener: TcpListener,
    admin_listener: TcpListener,
    router: Router,
    admin_router: Router,
    telemetry: Arc<Telemetry>,
    cleanup: AppState,
    draining: Arc<AtomicBool>,
}

#[derive(Clone)]
struct ReadinessState {
    app: AppState,
    draining: Arc<AtomicBool>,
}

/// Errors that prevent the backend from starting or serving requests.
#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    /// Production connections require explicit verified TCP transport and the unprivileged runtime login.
    #[error(
        "production DATABASE_URL requires a TCP host, fieldlog_runtime, sslmode=verify-full and an absolute sslrootcert"
    )]
    ProductionDatabase,
    /// Postgres could not be reached.
    #[error("failed to connect to database")]
    Database(#[source] sqlx::Error),
    /// An embedded migration failed.
    #[error("failed to apply database migrations")]
    Migration(#[source] sqlx::migrate::MigrateError),
    /// The database does not have the expected schema.
    #[error("expected schema not available; initialize an empty database from backend/schema.sql")]
    Schema(#[source] sqlx::Error),
    /// The anonymous development account could not be created.
    #[cfg(feature = "local-dev")]
    #[error("failed to create the development account")]
    DevelopmentAccount(#[source] sqlx::Error),
    /// The token verifier could not be initialized.
    #[error("failed to create the token verifier")]
    Authentication(#[source] reqwest::Error),
    /// The browser login service could not be initialized.
    #[error("failed to initialize browser login")]
    BrowserLogin,
    /// A public or admin address could not be bound.
    #[error("failed to bind {listener} address {address}")]
    Bind {
        /// Listener that failed.
        listener: &'static str,
        /// Requested address.
        address: SocketAddr,
        /// Underlying socket error.
        #[source]
        source: io::Error,
    },
    /// Metrics could not be initialized.
    #[error("failed to initialize metrics")]
    Telemetry(#[from] TelemetryError),
    /// Photo object storage could not be initialized.
    #[error("failed to initialize photo storage")]
    PhotoStore(#[from] PhotoStoreError),
    /// The public HTTP server failed.
    #[error("server error")]
    Serve(#[source] io::Error),
}

impl Server {
    /// Connect to Postgres, apply embedded migrations, check the schema, and bind both listeners.
    ///
    /// Seeds the development account when anonymous access is enabled.
    /// Metrics configuration is read from the environment, including optional OTLP export.
    ///
    /// # Errors
    /// Returns a [`ServerError`] if database initialization, authentication, binding, or metrics setup fails.
    pub async fn bind(config: Config) -> Result<Self, ServerError> {
        let pool = database::connect(
            &config.database_url,
            config.database_max_connections,
            config.environment.is_production(),
        )
        .await?;

        let migrator = sqlx::migrate!("./migrations");
        if migrator.iter().next().is_some() {
            migrator.run(&pool).await.map_err(ServerError::Migration)?;
        }

        check_schema(&pool).await?;

        #[cfg(feature = "local-dev")]
        if config.auth.dev_anonymous {
            db::ensure_account(&pool, DEV_ACCOUNT_ID)
                .await
                .map_err(ServerError::DevelopmentAccount)?;
            tracing::warn!("requests without a token use the development account");
        }
        if config.auth.oidc.is_some() {
            tracing::info!("accepting OIDC access tokens");
        }
        let auth = Arc::new(Authenticator::new(config.auth).map_err(ServerError::Authentication)?);
        let photos = Arc::new(PhotoStore::from_config(&config.photos)?);
        let state = AppState::new(pool, auth, photos);
        let cleanup = state.clone();
        let listener = bind_listener(config.address, "public").await?;
        let admin_listener = bind_listener(config.admin_address, "admin").await?;
        let telemetry = Arc::new(Telemetry::from_env()?);
        telemetry.observe_db_pool(state.pool.clone(), config.database_max_connections);
        let mut router_config = config.router;
        let browser = match config.web {
            Some(web) => Some(
                crate::web_auth::router(
                    state.clone(),
                    web,
                    router_config.request_timeout,
                    crate::upload::UploadPolicy::with_telemetry(
                        router_config.upload_timeouts,
                        router_config.request_timeout,
                        Arc::clone(&telemetry),
                    ),
                )
                .await
                .map_err(|()| ServerError::BrowserLogin)?,
            ),
            None => None,
        };
        if browser.is_some() {
            router_config.docs_enabled = false;
        }
        let draining = Arc::new(AtomicBool::new(false));
        let router = build_router(state.clone(), Arc::clone(&telemetry), &router_config, browser);
        let admin_router = build_admin_router(&telemetry)
            .merge(
                Router::new()
                    .route("/ready", get(readiness))
                    .route("/live", get(|| async { StatusCode::OK }))
                    .with_state(ReadinessState {
                        app: state,
                        draining: Arc::clone(&draining),
                    }),
            )
            .layer(from_fn_with_state(
                router_config.request_timeout,
                crate::middleware::limit_request_time,
            ));
        tracing::info!(
            version = VERSION_STRING,
            environment = ?config.environment,
            "listening on http://{}, metrics on http://{}/metrics",
            listener.local_addr().map_err(ServerError::Serve)?,
            admin_listener.local_addr().map_err(ServerError::Serve)?
        );
        Ok(Self {
            listener,
            admin_listener,
            router,
            admin_router,
            telemetry,
            cleanup,
            draining,
        })
    }

    /// Serve both listeners until `shutdown` resolves, then drain connections and shut down telemetry.
    ///
    /// Admin server and telemetry shutdown failures are logged without masking the public server result.
    ///
    /// # Errors
    /// Returns [`ServerError::Serve`] if the public HTTP server fails.
    pub async fn run(self, shutdown: impl Future<Output = ()> + Send + 'static) -> Result<(), ServerError> {
        let Self {
            listener,
            admin_listener,
            router,
            admin_router,
            telemetry,
            cleanup,
            draining,
        } = self;
        let (stop_workers, workers_stopping) = tokio::sync::watch::channel(false);
        let pool = cleanup.pool.clone();
        let mut receipts_stopping = workers_stopping.clone();
        let receipts = tokio::spawn(async move {
            let mut interval = tokio::time::interval(MAINTENANCE_INTERVAL);
            loop {
                tokio::select! {
                    _ = interval.tick() => {
                        if db::prune_receipts(&pool).await.is_err() {
                            tracing::warn!("could not prune expired receipts");
                        }
                        if db::expire_upload_reservations(&pool).await.is_err() {
                            tracing::warn!("could not expire upload reservations");
                        }
                    }
                    _ = receipts_stopping.changed() => break,
                }
            }
        });
        let cleanup_pool = cleanup.pool.clone();
        let photo_deletions_task = {
            let photos = Arc::clone(&cleanup.photos);
            let pool = cleanup_pool.clone();
            let notify = Arc::clone(&cleanup.photo_delete_notify);
            let stopping = workers_stopping;
            tokio::spawn(async move { photos.run_deletion_worker(&pool, &notify, stopping).await })
        };
        let (stop_admin, admin_stopping) = tokio::sync::oneshot::channel::<()>();
        let admin = tokio::spawn(
            axum::serve(admin_listener, admin_router)
                .with_graceful_shutdown(async move { admin_stopping.await.unwrap_or_default() })
                .into_future(),
        );
        let stop_workers_on_signal = stop_workers.clone();
        let public_shutdown = async move {
            shutdown.await;
            draining.store(true, Ordering::Release);
            if stop_workers_on_signal.send(true).is_err() {
                tracing::debug!("background workers already stopped before shutdown signal");
            }
        };
        let result = axum::serve(listener, router)
            .with_graceful_shutdown(public_shutdown)
            .await;
        if stop_workers.send(true).is_err() {
            tracing::debug!("background workers already stopped after server shutdown");
        }
        if tokio::time::timeout(CLEANUP_SHUTDOWN_TIMEOUT, receipts).await.is_err() {
            tracing::warn!("receipt pruning task did not finish within shutdown timeout");
        }
        if tokio::time::timeout(CLEANUP_SHUTDOWN_TIMEOUT, photo_deletions_task)
            .await
            .is_err()
        {
            tracing::warn!("photo deletion task did not finish within shutdown timeout");
        }
        stop_admin.send(()).unwrap_or_default();
        match admin.await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!(%error, "admin server error"),
            Err(error) => tracing::warn!(%error, "admin server task failed"),
        }
        match tokio::task::spawn_blocking(move || telemetry.shutdown()).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => tracing::warn!("could not shut down telemetry cleanly"),
            Err(error) => tracing::warn!(%error, "metrics shutdown task failed"),
        }
        cleanup_pool.close().await;
        result.map_err(ServerError::Serve)
    }

    /// Return the bound public address, including the OS-assigned port when configured with port zero.
    ///
    /// # Errors
    /// Returns an error if the socket address cannot be read.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Return the bound private metrics address.
    ///
    /// # Errors
    /// Returns an error if the socket address cannot be read.
    pub fn admin_local_addr(&self) -> io::Result<SocketAddr> {
        self.admin_listener.local_addr()
    }

    /// Run one bounded maintenance pass without binding HTTP listeners and exit.
    ///
    /// Prunes expired receipts and web sessions, queues photos of expired upload reservations for deletion,
    /// then drains due `photo_deletions` objects.
    /// Intended for scheduled maintenance tasks in container environments such as ECS/Fargate scheduled tasks.
    ///
    /// # Errors
    /// Returns a [`ServerError`] if database connection, schema verification,
    /// photo storage initialization, or receipt pruning fails.
    pub async fn run_maintenance(config: Config) -> Result<MaintenanceReport, ServerError> {
        let pool = database::connect(
            &config.database_url,
            config.database_max_connections,
            config.environment.is_production(),
        )
        .await?;
        check_schema(&pool).await?;
        let photos = PhotoStore::from_config(&config.photos)?;
        db::prune_receipts(&pool).await.map_err(ServerError::Database)?;
        db::expire_upload_reservations(&pool)
            .await
            .map_err(ServerError::Database)?;
        let (photo_deletions_completed, photo_deletions_interrupted) = photos
            .drain_deletions(&pool, MAINTENANCE_PHOTO_DELETE_BATCH, || false)
            .await;
        tracing::info!(
            photo_deletions_completed,
            photo_deletions_interrupted,
            "completed maintenance pass"
        );
        pool.close().await;
        Ok(MaintenanceReport {
            photo_deletions_completed,
            photo_deletions_interrupted,
        })
    }
}

/// Private probe. Keep database and issuer details off the wire, including during recovery.
async fn readiness(State(state): State<ReadinessState>) -> StatusCode {
    if state.draining.load(Ordering::Acquire) {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    if crate::routes::health(State(state.app.clone())).await.is_ok() && state.app.auth.ready().await.is_ok() {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}

async fn check_schema(pool: &sqlx::PgPool) -> Result<(), ServerError> {
    sqlx::query!(
        r#"SELECT e.id, e.owner_id, m.request_id, m.digest, m.entry_id, m.owner_id AS receipt_owner, e.revision, e.title, e.note,
              e.created_at AS "created_at: Timestamp", e.observed_at AS "observed_at: Timestamp", e.updated_at AS "updated_at: Timestamp",
              e.latitude, e.longitude, e.deleted_at AS "entry_deleted_at: Timestamp", p.object_key, p.byte_size, p.sha256,
              au.id AS audio_id, au.object_key AS audio_key, au.byte_size AS audio_size, au.duration_ms, au.sha256 AS audio_sha256,
              pd.object_key AS pending_photo_key, pd.next_attempt AS "photo_next_attempt: Timestamp",
              pu.object_key AS reserved_photo_key, pu.expires_at AS "reservation_expires_at: Timestamp",
              i.issuer, i.subject, a.id AS account_id,
              d.deleted_at AS "deleted_at: Timestamp"
       FROM entries e LEFT JOIN entry_photos p ON p.entry_id = e.id LEFT JOIN entry_audio au ON au.entry_id = e.id
       CROSS JOIN photo_deletions pd CROSS JOIN pending_uploads pu
       CROSS JOIN account_identities i JOIN accounts a ON a.id = i.account_id
       CROSS JOIN deleted_identities d CROSS JOIN mutation_receipts m LIMIT 0"#
    )
    .fetch_optional(pool)
    .await
    .map_err(ServerError::Schema)?;

    sqlx::query!(
        r#"SELECT l.state_hash, l.browser_hash, l.nonce, l.verifier, l.destination, l.reauth_session,
              l.expires_at AS "attempt_expires_at: Timestamp",
              s.token_hash AS session_token, s.account_id, s.issuer AS session_issuer, s.subject AS session_subject,
              s.provider_id, s.csrf, s.created_at AS "session_created_at: Timestamp",
              s.last_seen AS "session_last_seen: Timestamp", s.reauth_at AS "session_reauth_at: Timestamp",
              r.token_hash AS receipt_token, r.issuer AS receipt_issuer, r.subject AS receipt_subject,
              r.expires_at AS "receipt_expires_at: Timestamp"
       FROM web_login_attempts l
       CROSS JOIN web_sessions s
       CROSS JOIN web_deletion_receipts r
       LIMIT 0"#
    )
    .fetch_optional(pool)
    .await
    .map_err(ServerError::Schema)?;
    Ok(())
}

async fn bind_listener(address: SocketAddr, listener: &'static str) -> Result<TcpListener, ServerError> {
    TcpListener::bind(address).await.map_err(|source| ServerError::Bind {
        listener,
        address,
        source,
    })
}
