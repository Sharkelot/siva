//! ComfyUI discovery: validate a root, probe local ports, pick a base URL.
//! Port order is canonical-first: 8188, then 8189, then 8190.

use std::{path::{Path, PathBuf}, time::Duration};

use serde::{Deserialize, Serialize};

pub const COMMON_PORTS: [u16; 3] = [8188, 8189, 8190];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComfyCandidate {
    pub path: PathBuf,
    pub source: String,
    pub valid: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscoveryReport {
    pub selected: Option<ComfyCandidate>,
    pub candidates: Vec<ComfyCandidate>,
    pub base_url: Option<String>,
}

pub fn validate_comfyui_root(path: &Path) -> bool {
    path.is_dir() && path.join("main.py").is_file() && path.join("folder_paths.py").is_file()
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Candidate roots in priority order (env first, then known install layouts).
/// Pure apart from `HOME`/env reads; does not require a running server.
pub fn candidate_roots() -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    for var in ["COMFYUI_PATH", "COMFYUI_ROOT", "COMFYUI_HOME"] {
        if let Some(v) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            out.push((PathBuf::from(v), format!("environment:{var}")));
        }
    }
    if let Some(home) = home_dir() {
        out.push((home.join("mnt/comfy-nvme/comfy/ComfyUI (1)/ComfyUI"), "desktop-install".to_owned()));
        out.push((home.join("ComfyUI"), "home:ComfyUI".to_owned()));
        out.push((home.join("Projects/ComfyUI"), "home:Projects/ComfyUI".to_owned()));
    }
    out
}

pub fn discover_roots() -> Vec<ComfyCandidate> {
    let mut seen = std::collections::HashSet::new();
    candidate_roots()
        .into_iter()
        .filter_map(|(path, source)| {
            let valid = validate_comfyui_root(&path);
            // Keep only valid roots, or the first (env) candidate even if invalid
            // so callers see *why* nothing matched.
            if !valid && source.starts_with("environment:") {
                return Some(ComfyCandidate { path, source, valid });
            }
            valid.then_some(ComfyCandidate { path, source, valid })
        })
        .filter(|c| seen.insert(c.path.clone()))
        .collect()
}

pub async fn probe_url(base_url: &str) -> bool {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_millis(300))
        .timeout(Duration::from_millis(800))
        .build() else { return false };
    let Ok(resp) = client.get(crate::url::join_url(base_url, "/system_stats")).send().await else { return false };
    if !resp.status().is_success() { return false; }
    let Ok(body) = resp.text().await else { return false };
    serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .is_some_and(|o| o.contains_key("system") && o.contains_key("devices"))
}

/// Probe `manual` first (preserved even when offline), else common ports.
pub async fn discover_base_url(manual: Option<&str>) -> (Option<String>, bool) {
    if let Some(m) = manual.map(str::trim).filter(|v| !v.is_empty()) {
        let url = crate::url::normalize_base_url(Some(m));
        return (Some(url.clone()), probe_url(&url).await);
    }
    for port in COMMON_PORTS {
        let url = format!("http://127.0.0.1:{port}");
        if probe_url(&url).await {
            return (Some(url), true);
        }
    }
    (None, false)
}

pub async fn full_discovery(manual_url: Option<&str>) -> DiscoveryReport {
    let candidates = discover_roots();
    let selected = candidates.first().cloned();
    let (base_url, _) = discover_base_url(manual_url).await;
    DiscoveryReport { selected, candidates, base_url }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn root_validation_requires_entry_files() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!validate_comfyui_root(dir.path()));
        std::fs::write(dir.path().join("main.py"), "").unwrap();
        assert!(!validate_comfyui_root(dir.path()));
        std::fs::write(dir.path().join("folder_paths.py"), "").unwrap();
        assert!(validate_comfyui_root(dir.path()));
    }
    #[test]
    fn common_ports_are_canonical_first() {
        assert_eq!(COMMON_PORTS, [8188, 8189, 8190]);
    }
}