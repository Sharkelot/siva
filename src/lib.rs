pub mod cli;
pub mod civitai;
pub mod discovery;
pub mod hf;
pub mod http;
pub mod mcp;
pub mod state;
pub mod url;

pub const APP_NAME: &str = "comfy-unified";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");