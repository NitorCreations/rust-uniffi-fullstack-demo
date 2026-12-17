//! Graceful OS shutdown signals and optional dual-listener HTTP serving.

use std::io;
use std::net::SocketAddr;

use axum::Router;
use tokio::net::TcpListener;

/// Wait for `Ctrl+C` or Unix `SIGTERM` so HTTP servers can drain active requests cleanly.
pub async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(error = %err, "failed to listen for Ctrl+C");
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(err) => tracing::error!(error = %err, "failed to listen for SIGTERM"),
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    tracing::info!("shutting down");
}

/// Serve `app` on `listener` and, when `admin` is provided, serve the private admin router alongside it.
///
/// Both listeners drain cleanly when [`shutdown_signal`] fires.
///
/// # Errors
/// Returns an [`io::Error`] if binding the optional admin listener or serving either listener fails.
pub async fn serve_with_optional_admin(
    listener: TcpListener,
    app: Router,
    admin: Option<(SocketAddr, Router)>,
    service_name: &str,
) -> io::Result<()> {
    if let Some((admin_addr, admin_app)) = admin {
        let admin_listener = TcpListener::bind(admin_addr).await?;
        tracing::info!(%admin_addr, service = service_name, "admin metrics listening");
        let (public_result, admin_result) = tokio::join!(
            axum::serve(listener, app).with_graceful_shutdown(shutdown_signal()),
            axum::serve(admin_listener, admin_app).with_graceful_shutdown(shutdown_signal()),
        );
        public_result?;
        admin_result?;
    } else {
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown_signal())
            .await?;
    }
    Ok(())
}
