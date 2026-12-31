//! comfy-unified: one Rust MCP server.
//! Default: stdio (headless; needs only the ComfyUI backend on :8188).
//! `--http [--bind 127.0.0.1:8765]`: streamable-HTTP for the systemd unit.

use std::sync::Arc;

use anyhow::Result;
use comfy_unified::{APP_NAME, http, mcp::ComfyUnified, state::AppState};
use rmcp::ServiceExt;

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let state = AppState::load();
    if args.iter().any(|a| a == "--http") {
        let mut bind = "127.0.0.1:8765".to_owned();
        if let Some(pos) = args.iter().position(|a| a == "--bind") {
            if let Some(v) = args.get(pos + 1) {
                bind = v.clone();
            }
        }
        let addr: std::net::SocketAddr = bind.parse()?;
        return http::serve(Arc::clone(&state), addr).await;
    }
    let service = ComfyUnified::new(Arc::clone(&state));
    let running = service.serve(rmcp::transport::stdio()).await?;
    running.waiting().await?;
    let _ = APP_NAME;
    Ok(())
}