use std::net::SocketAddr;

use tomika_backend::{build_app, config::Config, connect, init_tracing, state::AppState};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // A local .env file is optional; real environment variables take precedence.
    let _ = dotenvy::dotenv();
    let config = Config::load()?;
    init_tracing(&config);
    let pool = connect(&config).await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    let addr = config.bind_addr;
    if !config.stripe_enabled() {
        tracing::warn!("STRIPE_SECRET_KEY is not set: checkout, portal and sync answer 503");
    }
    let app = build_app(AppState::new(pool, config)?).await?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(%addr, "listening");
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

async fn shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            signal.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = terminate => {} }
    tracing::info!("shutting down");
}
