//! Shared state: base URL, model roots, Civitai download jobs.
//! Civitai jobs run as background tasks; `civitai_download` returns a UUID
//! immediately and `civitai_download_status` polls the same store.

use anyhow::Result;
use chrono::{SecondsFormat, Utc};
use serde::Serialize;
use std::{collections::HashMap, ffi::OsString, fs, path::{Path, PathBuf}, sync::{Arc, RwLock}};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{civitai::{resolve_civitai, DownloadRequest}, discovery::discover_roots, url::normalize_base_url};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus { Queued, Running, Completed, Failed, Cancelled }

#[derive(Debug, Clone, Serialize)]
pub struct DownloadJob {
    pub id: Uuid,
    pub status: JobStatus,
    pub model_label: String,
    pub target: Option<PathBuf>,
    pub request: DownloadRequest,
    pub created_at: String,
    pub updated_at: String,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub error: Option<String>,
}

fn now() -> String { Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true) }

pub struct AppState {
    pub base_url: String,
    pub data_dir: PathBuf,
    pub models_root: PathBuf,
    pub comfy_root: Option<PathBuf>,
    jobs: Arc<RwLock<HashMap<Uuid, DownloadJob>>>,
    cancellations: Arc<RwLock<HashMap<Uuid, CancellationToken>>>,
    pub object_info_cache: Arc<RwLock<Option<serde_json::Value>>>,
}

impl AppState {
    pub fn load() -> Arc<Self> {
        let base_url = normalize_base_url(std::env::var("COMFY_LOCAL_URL").ok().as_deref());
        let data_dir = std::env::var_os("COMFY_UNIFIED_DATA").map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/comfy-unified")))
            .unwrap_or_else(|| PathBuf::from(".comfy-unified"));
        let _ = fs::create_dir_all(&data_dir);
        let comfy_root = discover_roots().into_iter().next().map(|c| c.path);
        let models_root = std::env::var_os("COMFY_MODELS_DIR").map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("ComfyUI-Shared/models")))
            .unwrap_or_else(|| comfy_root.clone().map(|r| r.join("models")).unwrap_or_else(|| PathBuf::from("models")));
        Arc::new(Self { base_url, data_dir, models_root, comfy_root, jobs: Arc::new(RwLock::new(HashMap::new())), cancellations: Arc::new(RwLock::new(HashMap::new())), object_info_cache: Arc::new(RwLock::new(None)) })
    }

    pub fn job(&self, id: Uuid) -> Option<DownloadJob> { self.jobs.read().ok()?.get(&id).cloned() }
    pub fn list_jobs(&self) -> Vec<DownloadJob> {
        let mut jobs: Vec<_> = self.jobs.read().map(|m| m.values().cloned().collect()).unwrap_or_default();
        jobs.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        jobs
    }

    pub fn cancel_job(&self, id: Uuid) -> Result<DownloadJob> {
        let token = self.cancellations.read().ok().and_then(|m| m.get(&id).cloned());
        if let Some(t) = token { t.cancel(); }
        let mut jobs = self.jobs.write().map_err(|_| anyhow::anyhow!("jobs lock poisoned"))?;
        let job = jobs.get_mut(&id).ok_or_else(|| anyhow::anyhow!("download job not found: {id}"))?;
        if matches!(job.status, JobStatus::Queued | JobStatus::Running) {
            job.status = JobStatus::Cancelled; job.updated_at = now();
        }
        Ok(job.clone())
    }

    /// Start a download; returns the job immediately (UUID first, bytes later).
    pub fn start_download(self: &Arc<Self>, request: DownloadRequest) -> Result<DownloadJob> {
        let mut req = request.clone();
        req.dry_run = false;
        req.validate()?;
        let id = Uuid::new_v4();
        let job = DownloadJob {
            id, status: JobStatus::Queued,
            model_label: req.version_id.map(|v| format!("version:{v}")).or_else(|| req.model_id.map(|m| format!("model:{m}"))).unwrap_or_else(|| "unknown".into()),
            target: req.target_dir.clone().or_else(|| self.comfy_root.clone()),
            request: req.clone(), created_at: now(), updated_at: now(),
            exit_code: None, stdout: String::new(), stderr: String::new(), error: None,
        };
        self.jobs.write().map_err(|_| anyhow::anyhow!("jobs lock poisoned"))?.insert(id, job.clone());
        let token = CancellationToken::new();
        self.cancellations.write().map_err(|_| anyhow::anyhow!("cancellations lock poisoned"))?.insert(id, token.clone());
        let state = Arc::clone(self);
        tokio::spawn(async move { run_job(state, id, req, token).await; });
        Ok(job)
    }
}

async fn run_job(state: Arc<AppState>, id: Uuid, req: DownloadRequest, token: CancellationToken) {
    set_status(&state, id, JobStatus::Running, None);
    let result = async {
        let resolved = resolve_civitai(&state.data_dir)?;
        let args = req.build_download_args(state.comfy_root.as_deref())?;
        let mut cmd = tokio::process::Command::new(&resolved.program);
        if let Some(k) = crate::cli::civitai_api_key() { cmd.env("CIVITAI_API_KEY", k); }
        cmd.args(args).env("CIVITAI_NO_UPDATE_CHECK", "1").env("NO_COLOR", "1").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
        match cmd.spawn() {
            Ok(child) => {
                // kill_on_drop(true) ends the child if the token wins the race.
                tokio::select! {
                    out = child.wait_with_output() => Ok(out?),
                    _ = token.cancelled() => Err(anyhow::anyhow!("cancelled")),
                }
            }
            Err(e) => Err(anyhow::anyhow!("failed to start Civitai CLI at {}: {e}", resolved.program.display())),
        }
    }.await;
    if token.is_cancelled() {
        // Keep Cancelled unless a terminal status was already set by cancel_job.
        if let Ok(mut jobs) = state.jobs.write() {
            if let Some(j) = jobs.get_mut(&id) {
                if matches!(j.status, JobStatus::Queued | JobStatus::Running) { j.status = JobStatus::Cancelled; j.updated_at = now(); }
            }
        }
        return;
    }
    match result {
        Ok(out) => {
            let success = out.status.success();
            if let Ok(mut jobs) = state.jobs.write() {
                if let Some(j) = jobs.get_mut(&id) {
                    j.status = if success { JobStatus::Completed } else { JobStatus::Failed };
                    j.exit_code = out.status.code();
                    j.stdout = String::from_utf8_lossy(&out.stdout).into_owned();
                    j.stderr = String::from_utf8_lossy(&out.stderr).into_owned();
                    if !success { j.error = Some(j.stderr.trim().to_owned()); }
                    j.updated_at = now();
                }
            }
        }
        Err(e) => set_status(&state, id, JobStatus::Failed, Some(e.to_string())),
    }
}

fn set_status(state: &AppState, id: Uuid, status: JobStatus, error: Option<String>) {
    if let Ok(mut jobs) = state.jobs.write() {
        if let Some(j) = jobs.get_mut(&id) {
            if matches!(j.status, JobStatus::Queued | JobStatus::Running) || status == JobStatus::Running {
                j.status = status; j.error = error; j.updated_at = now();
            }
        }
    }
}

pub fn _path_unused(_: &Path, _: OsString) {}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancel_unknown_job_errors() {
        // AppState::load reads env; exercise cancel via a manual instance.
        let state = AppState { base_url: "http://127.0.0.1:8188".into(), data_dir: PathBuf::from("/tmp"), models_root: PathBuf::from("/tmp"), comfy_root: None, jobs: Arc::new(RwLock::new(HashMap::new())), cancellations: Arc::new(RwLock::new(HashMap::new())), object_info_cache: Arc::new(RwLock::new(None)) };
        assert!(state.cancel_job(Uuid::new_v4()).is_err());
    }
}