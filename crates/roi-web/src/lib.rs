//! The public ROI web application.
//!
//! Server-rendered HTML with HTMX for progress polling. No frontend
//! framework, no client-side routing, and the site works without
//! JavaScript except for live progress updates.
//!
//! The application is useful to a visitor who never creates an account:
//! entering a username requires no registration, and authentication is
//! only needed for actions that require proven ownership.

pub mod routes;
pub mod state;
pub mod views;
pub mod worker;

pub use state::AppState;

/// Build the router, including static assets.
///
/// Static files are embedded rather than read from disk, so a single
/// binary can be deployed without shipping an asset directory alongside
/// it. HTMX is vendored for the same reason: a third-party script tag on
/// every page would be both a supply-chain and a privacy dependency.
pub fn app(state: std::sync::Arc<AppState>) -> axum::Router {
    use axum::routing::get;

    axum::Router::new()
        .route("/static/roi.css", get(serve_css))
        .route("/static/roi.js", get(serve_js))
        .route("/static/htmx.min.js", get(serve_htmx))
        .route("/robots.txt", get(serve_robots))
        .merge(routes::router(state))
        .layer(tower_http::trace::TraceLayer::new_for_http())
}

const CSS: &str = include_str!("../static/roi.css");
const JS: &str = include_str!("../static/roi.js");
const HTMX: &str = include_str!("../static/htmx.min.js");

/// Discourage crawlers from queueing collection work, and from indexing
/// the account directory.
///
/// The analyze endpoint costs real API budget, so it is disallowed even
/// though it is a POST. The directory is disallowed because it lists
/// people who did not ask to be listed: reachable for a visitor who
/// follows a link, but not surfaced in search results for someone's
/// name. Individual reports stay allowed, since they are cached reads
/// that a developer may want to share.
const ROBOTS: &str =
    "User-agent: *\nDisallow: /analyze\nDisallow: /jobs/\nDisallow: /directory\nAllow: /\n";

async fn serve_css() -> impl axum::response::IntoResponse {
    asset("text/css; charset=utf-8", CSS)
}

async fn serve_js() -> impl axum::response::IntoResponse {
    asset("text/javascript; charset=utf-8", JS)
}

async fn serve_htmx() -> impl axum::response::IntoResponse {
    asset("text/javascript; charset=utf-8", HTMX)
}

async fn serve_robots() -> impl axum::response::IntoResponse {
    asset("text/plain; charset=utf-8", ROBOTS)
}

fn asset(content_type: &'static str, body: &'static str) -> axum::response::Response {
    use axum::http::header;
    use axum::response::IntoResponse;
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        body,
    )
        .into_response()
}

/// Run the server until shutdown is requested.
///
/// Graceful shutdown matters because a collection job holds a database
/// lease; letting in-flight requests finish avoids leaving a job looking
/// stuck until its lease expires.
pub async fn serve(state: std::sync::Arc<AppState>) -> anyhow::Result<()> {
    let bind = state.config.bind.clone();
    let listener = tokio::net::TcpListener::bind(&bind).await?;
    tracing::info!("ROI listening on http://{bind}");

    axum::serve(
        listener,
        app(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c().await.ok();
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("shutting down");
}
