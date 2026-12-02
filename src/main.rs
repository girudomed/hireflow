mod audit;
mod auth;
mod automations;
mod api;
mod error;
mod events;
mod funnel;
mod ops;
mod retynex;
mod scenarios;
mod routes;
mod security;
mod sender;
mod totp;
mod transition;
mod util;
mod view;

use std::sync::Arc;

use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use tower_http::compression::CompressionLayer;
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;
use axum::http::{header, HeaderValue};
use tower_http::trace::TraceLayer;
use tracing_subscriber::EnvFilter;

pub struct AppState {
    pub db: PgPool,
    pub tpl: minijinja::Environment<'static>,
    pub limiter: security::Limiter,
    pub api_rate: security::ApiRate,
    /// будит фоновую синхронизацию Retynex (кнопка «Обновить»)
    pub rx_notify: tokio::sync::Notify,
}

pub type S = Arc<AppState>;

/// `hireflow healthcheck` — для HEALTHCHECK в Docker (в образе нет curl).
fn healthcheck() -> ! {
    use std::io::{Read, Write};
    let port = std::env::var("BIND").ok().and_then(|b| b.rsplit(':').next().map(String::from)).unwrap_or_else(|| "8080".into());
    let ok = std::net::TcpStream::connect(format!("127.0.0.1:{port}"))
        .and_then(|mut c| {
            c.set_read_timeout(Some(std::time::Duration::from_secs(3)))?;
            c.write_all(b"GET /healthz HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
            let mut buf = String::new();
            c.read_to_string(&mut buf)?;
            Ok(buf.starts_with("HTTP/1.0 200") || buf.starts_with("HTTP/1.1 200"))
        })
        .unwrap_or(false);
    std::process::exit(if ok { 0 } else { 1 });
}

async fn shutdown_signal() {
    let ctrl_c = async { let _ = tokio::signal::ctrl_c().await; };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
    tracing::info!("Получен сигнал остановки, завершаюсь");
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    if std::env::args().nth(1).as_deref() == Some("healthcheck") {
        healthcheck();
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("hireflow=info,tower_http=warn")),
        )
        .init();

    let url = std::env::var("DATABASE_URL")?;
    let db = PgPoolOptions::new().max_connections(10).connect(&url).await?;
    sqlx::migrate!("./migrations").run(&db).await?;

    auth::ensure_admin(&db).await?;
    routes::privacy::spawn_job(db.clone());

    let mut tpl = view::build_env();
    let asset_v = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    tpl.add_global("asset_v", minijinja::Value::from(asset_v));
    tpl.add_global("stale_days", minijinja::Value::from(routes::ui::stale_days()));

    let state = Arc::new(AppState { db, tpl, limiter: security::Limiter::new(), api_rate: security::ApiRate::new(), rx_notify: tokio::sync::Notify::new() });
    retynex::spawn(state.clone());

    // статика versioned через ?v=<время старта> → можно кэшировать надолго
    let statics = axum::Router::new()
        .fallback_service(ServeDir::new("static"))
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        ));

    let app = routes::router(state)
        .nest("/static", statics)
        .layer(axum::middleware::from_fn(security::guard))
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http());

    let addr = std::env::var("BIND").unwrap_or_else(|_| "0.0.0.0:8080".into());
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!("HireFlow слушает на {addr}");
    axum::serve(listener, app).with_graceful_shutdown(shutdown_signal()).await?;
    Ok(())
}
