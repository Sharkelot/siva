//! URL handling: ComfyUI base URL, HuggingFace hub URLs, model folders.
//! Pure functions only; network code lives in `hf` / `discovery`.

use std::path::PathBuf;

/// `http://127.0.0.1:8188/` -> `http://127.0.0.1:8188`. Empty/blank -> canonical default.
pub fn normalize_base_url(value: Option<&str>) -> String {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => v.trim_end_matches('/').to_owned(),
        None => "http://127.0.0.1:8188".to_owned(),
    }
}

/// Parse `COMFY_LOCAL_URL` (or the first set of the given vars) into a base URL.
pub fn base_url_from_env() -> String {
    for key in ["COMFY_LOCAL_URL", "COMFYUI_URL", "COMFY_URL"] {
        if let Ok(v) = std::env::var(key) {
            if !v.trim().is_empty() {
                return normalize_base_url(Some(&v));
            }
        }
    }
    normalize_base_url(None)
}

pub fn join_url(base: &str, path: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), path.trim_start_matches('/'))
}

/// Encode a single path segment (percent-encode everything except unreserved).
pub fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// HuggingFace hub search: `https://huggingface.co/api/models?search=<q>&limit=<n>`.
/// `query` may be empty (then no `search` param). Limit clamped to 1..=100.
pub fn hf_search_url(query: &str, limit: u32) -> String {
    let limit = limit.clamp(1, 100);
    let mut url = format!("https://huggingface.co/api/models?limit={limit}");
    let q = query.trim();
    if !q.is_empty() {
        // Form-encode the query value (spaces as %20, not +).
        let mut enc = String::new();
        for b in q.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    enc.push(b as char)
                }
                _ => enc.push_str(&format!("%{b:02X}")),
            }
        }
        url.push_str(&format!("&search={enc}"));
    }
    url
}

/// Resolve URL for a file in a HF repo: `https://huggingface.co/<repo>/resolve/<rev>/<file>`.
/// `revision` defaults to `main`. File may contain `/` (subfolders preserved).
pub fn hf_resolve_url(repo_id: &str, revision: Option<&str>, file: &str) -> String {
    let rev = revision.map(str::trim).filter(|r| !r.is_empty()).unwrap_or("main");
    let file_enc: Vec<String> = file
        .trim_start_matches('/')
        .split('/')
        .filter(|seg| !seg.is_empty())
        .map(encode_segment)
        .collect();
    format!(
        "https://huggingface.co/{}/resolve/{}/{}",
        repo_id.trim_matches('/'),
        encode_segment(rev),
        file_enc.join("/")
    )
}

/// Accept a full HF download URL or a `repo_id` + filename pair. Returns the resolve URL.
pub fn hf_download_url(repo_id: Option<&str>, file: Option<&str>, url: Option<&str>, revision: Option<&str>) -> Result<String, String> {
    if let Some(u) = url.map(str::trim).filter(|u| !u.is_empty()) {
        if u.starts_with("http://") || u.starts_with("https://") {
            return Ok(u.to_owned());
        }
        return Err("url must start with http:// or https://".to_owned());
    }
    let repo = repo_id.ok_or("repo_id or url is required")?;
    let file = file.ok_or("file is required when repo_id is used")?;
    if repo.matches('/').count() != 1 {
        return Err("repo_id must be in `owner/name` form".to_owned());
    }
    Ok(hf_resolve_url(repo, revision, file))
}

/// Map a caller model-type label to a ComfyUI-Shared model folder.
/// Unknown -> `diffusion_models` (explicit, documented in the report).
pub fn model_type_to_folder(model_type: &str) -> &'static str {
    match model_type.trim().to_ascii_lowercase().as_str() {
        "checkpoint" | "checkpoints" | "ckpt" => "checkpoints",
        "unet" | "diffusion" | "diffusion_model" | "diffusion_models" => "diffusion_models",
        "vae" => "vae",
        "lora" | "loras" => "loras",
        "clip" | "text_encoder" | "text_encoders" => "text_encoders",
        "controlnet" | "control_net" => "controlnet",
        "upscale" | "upscaler" | "upscale_model" | "upscale_models" => "upscale_models",
        "embedding" | "embeddings" => "embeddings",
        "gligen" => "gligen",
        "hypernetwork" | "hypernetworks" => "hypernetworks",
        "audio" | "audio_encoder" | "audio_encoders" => "audio_encoders",
        _ => "diffusion_models",
    }
}

/// Loader class used for the post-download visibility grep, by folder.
pub fn folder_to_loader(folder: &str) -> Option<&'static str> {
    Some(match folder {
        "checkpoints" => "CheckpointLoaderSimple",
        "diffusion_models" | "unet" => "UNETLoader",
        "vae" => "VAELoader",
        "loras" => "LoraLoader",
        "text_encoders" => "CLIPLoader",
        "controlnet" => "ControlNetLoader",
        "upscale_models" => "UpscaleModelLoader",
        _ => return None,
    })
}

/// Destination for a downloaded file under `<models_root>/<folder>/<filename>`.
/// Rejects absolute filenames and `..` segments (no path escape).
pub fn destination_path(models_root: &std::path::Path, folder: &str, filename: &str) -> Result<PathBuf, String> {
    let name = std::path::Path::new(filename);
    if name.is_absolute() || name.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err("filename must be a plain relative file name".to_owned());
    }
    let file_name = name
        .file_name()
        .ok_or("filename must be a plain relative file name")?;
    Ok(models_root.join(model_type_to_folder(folder)).join(file_name))
}

/// Human-readable message for an HTTP status from a gated HF download.
pub fn describe_status(status: u16, repo_id: &str) -> String {
    match status {
        401 => format!("{repo_id} is gated or requires login: 401 — pass HF token (HF_TOKEN / token argument) and accept the repo licence first"),
        403 => format!("{repo_id}: 403 forbidden — token lacks access or licence not accepted"),
        404 => format!("{repo_id}: 404 not found — check repo_id / file name (see hf_search_models)"),
        429 => format!("{repo_id}: 429 rate-limited — retry later"),
        _ => format!("{repo_id}: HTTP {status}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_normalizes_and_defaults() {
        assert_eq!(normalize_base_url(None), "http://127.0.0.1:8188");
        assert_eq!(normalize_base_url(Some("  ")), "http://127.0.0.1:8188");
        assert_eq!(normalize_base_url(Some("http://127.0.0.1:8188/")), "http://127.0.0.1:8188");
        assert_eq!(join_url("http://127.0.0.1:8188/", "/object_info"), "http://127.0.0.1:8188/object_info");
    }

    #[test]
    fn hf_urls_encode_and_clamp() {
        assert_eq!(hf_search_url("", 20), "https://huggingface.co/api/models?limit=20");
        assert_eq!(hf_search_url("flux 1", 0), "https://huggingface.co/api/models?limit=1&search=flux%201");
        assert_eq!(hf_search_url("x", 999), "https://huggingface.co/api/models?limit=100&search=x");
        assert_eq!(
            hf_resolve_url("owner/repo", None, "sub/dir/model.safetensors"),
            "https://huggingface.co/owner/repo/resolve/main/sub/dir/model.safetensors"
        );
        assert_eq!(
            hf_resolve_url("owner/repo", Some("v1.0"), "m.gguf"),
            "https://huggingface.co/owner/repo/resolve/v1.0/m.gguf"
        );
        assert_eq!(hf_download_url(Some("owner/repo"), Some("m.safetensors"), None, None).unwrap(),
            "https://huggingface.co/owner/repo/resolve/main/m.safetensors");
        assert!(hf_download_url(Some("repo-only"), Some("m"), None, None).is_err());
        assert!(hf_download_url(None, None, Some("ftp://x"), None).is_err());
    }

    #[test]
    fn folder_mapping_and_destination_safety() {
        assert_eq!(model_type_to_folder("Checkpoint"), "checkpoints");
        assert_eq!(model_type_to_folder("lora"), "loras");
        assert_eq!(model_type_to_folder("vae"), "vae");
        assert_eq!(model_type_to_folder("mystery"), "diffusion_models");
        assert_eq!(folder_to_loader("checkpoints"), Some("CheckpointLoaderSimple"));
        let p = destination_path(std::path::Path::new("/models"), "lora", "a.safetensors").unwrap();
        assert_eq!(p, PathBuf::from("/models/loras/a.safetensors"));
        assert!(destination_path(std::path::Path::new("/models"), "lora", "../escape.safetensors").is_err());
        assert!(destination_path(std::path::Path::new("/models"), "lora", "/abs.safetensors").is_err());
        assert!(describe_status(401, "o/r").contains("gated"));
    }
}