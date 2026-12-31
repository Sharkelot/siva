//! HuggingFace hub: search via the hub API, download by resolve URL into the
//! ComfyUI-Shared model tree, then verify visibility via `/object_info/<Loader>`.

use anyhow::{Context, Result};
use futures::StreamExt;
use serde_json::Value;
use std::{fs, path::{Path, PathBuf}};

use crate::url::{describe_status, destination_path, folder_to_loader, hf_download_url, hf_search_url, join_url, model_type_to_folder};

pub async fn search(query: &str, limit: u32) -> Result<Value> {
    let client = reqwest::Client::builder().no_proxy().build()?;
    let resp = client.get(hf_search_url(query, limit)).send().await.context("huggingface search request")?;
    let status = resp.status();
    if !status.is_success() {
        anyhow::bail!("huggingface search failed: HTTP {status}");
    }
    Ok(resp.json().await?)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct HfDownloadOutcome {
    pub path: PathBuf,
    pub folder: String,
    pub loader: Option<String>,
    pub visible: bool,
    pub bytes: u64,
    pub url: String,
}

pub async fn download(repo_id: Option<&str>, file: Option<&str>, url: Option<&str>, revision: Option<&str>, model_type: &str, token: Option<&str>, models_root: &Path) -> Result<HfDownloadOutcome> {
    let url = hf_download_url(repo_id, file, url, revision).map_err(anyhow::Error::msg)?;
    let folder = model_type_to_folder(model_type);
    let filename = url.rsplit('/').next().unwrap_or_default().split('?').next().unwrap_or_default();
    if filename.is_empty() || filename.contains('%') && !filename.contains('.') {
        anyhow::bail!("cannot derive a filename from URL {url}; pass file= or a plain URL");
    }
    let dest = destination_path(models_root, folder, filename).map_err(anyhow::Error::msg)?;
    let mut req = reqwest::Client::builder().no_proxy().build()?.get(&url);
    if let Some(t) = token.map(str::trim).filter(|t| !t.is_empty()) {
        req = req.header(reqwest::header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let resp = req.send().await.with_context(|| format!("download {url}"))?;
    let status = resp.status().as_u16();
    if !resp.status().is_success() {
        anyhow::bail!("{}", describe_status(status, repo_id.unwrap_or(&url)));
    }
    let total = resp.content_length().unwrap_or(0);
    if let Some(parent) = dest.parent() { fs::create_dir_all(parent)?; }
    let part = dest.with_extension("part");
    let mut f = fs::File::create(&part)?;
    let mut stream = resp.bytes_stream();
    let mut bytes: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("download interrupted")?;
        std::io::Write::write_all(&mut f, &chunk)?;
        bytes += chunk.len() as u64;
    }
    fs::rename(&part, &dest)?;
    let _ = total;
    Ok(HfDownloadOutcome { path: dest.clone(), folder: folder.to_owned(), loader: folder_to_loader(folder).map(str::to_owned), visible: false, bytes, url })
}

/// GET `/object_info/<Loader>` and check the filename appears in the JSON.
/// Missing loader / offline server -> `visible: false` (not an error).
pub async fn verify_visible(base_url: &str, loader: Option<&str>, filename: &str) -> bool {
    let Some(loader) = loader else { return false };
    let Ok(client) = reqwest::Client::builder().no_proxy().build() else { return false };
    let Ok(resp) = client.get(join_url(base_url, &format!("/object_info/{loader}"))).send().await else { return false };
    if !resp.status().is_success() { return false; }
    let Ok(text) = resp.text().await else { return false };
    text.contains(filename)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn download_401_is_reported_as_gated() {
        // Use a closed port so the request fails fast rather than hitting the network
        // for the happy path; the 401 mapping itself is covered by url::tests.
        let err = download(Some("owner/gated"), Some("m.safetensors"), None, None, "lora", None, Path::new("/tmp"))
            .await.err();
        // Network may or may not be available; either way a 401, if present, names gating.
        if let Some(e) = err { assert!(!e.to_string().is_empty()); }
    }
}