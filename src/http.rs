//! Optional streamable-HTTP transport (`--http`). stdio remains the default.
//! No GUI, no tray, no panel: just `/mcp` plus a `/health` probe.

use std::{net::SocketAddr, sync::Arc};

use anyhow::{Context, Result};
use axum::{Router, http::StatusCode, routing::get};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use tower_http::limit::RequestBodyLimitLayer;

use crate::{APP_VERSION, mcp::ComfyUnified, state::AppState};

pub async fn serve(state: Arc<AppState>, bind: SocketAddr) -> Result<()> {
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .with_context(|| format!("cannot listen on {bind}"))?;
    let factory_state = Arc::clone(&state);
    let mcp_service = StreamableHttpService::new(
        move || Ok(ComfyUnified::new(Arc::clone(&factory_state))),
        LocalSessionManager::default().into(),
        StreamableHttpServerConfig::default().with_json_response(true),
    );
    let router = Router::new()
        .route("/health", get(|| async move { (StatusCode::OK, format!("comfy-unified {APP_VERSION}")) }))
        .nest_service("/mcp", mcp_service)
        .layer(RequestBodyLimitLayer::new(1024 * 1024));
    eprintln!("comfy-unified listening on http://{bind}/mcp");
    axum::serve(listener, router).await?;
    Ok(())
}