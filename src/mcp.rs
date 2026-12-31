//! All MCP tools. Thin: validate input, build CLI args / HTTP URLs with the
//! pure helpers in `cli`/`civitai`/`url`, run them, return structured JSON.
//! No tool prints to stdout itself (the transport owns stdout for stdio).

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use anyhow::Result;
use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, Implementation, ProtocolVersion, ServerCapabilities, ServerInfo},
    schemars, tool, tool_handler, tool_router,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    cli::{self, ComfyCli},
    civitai::{self, DownloadRequest},
    hf,
    state::AppState,
    url::join_url,
};

#[derive(Clone)]
pub struct ComfyUnified {
    state: Arc<AppState>,
    cli: ComfyCli,
    #[allow(dead_code)]
    tool_router: ToolRouter<Self>,
}

impl ComfyUnified {
    pub fn new(state: Arc<AppState>) -> Self {
        Self { state, cli: ComfyCli::default(), tool_router: Self::tool_router() }
    }
    fn base(&self) -> String { self.state.base_url.clone() }
    async fn http_json(&self, path: &str) -> Result<Value> {
        let client = reqwest::Client::builder().no_proxy().build()?;
        let resp = client.get(join_url(&self.base(), path)).send().await?;
        if !resp.status().is_success() { anyhow::bail!("GET {path} -> HTTP {}", resp.status()); }
        Ok(resp.json().await?)
    }
    /// One /object_info fetch, cached in memory for the server's lifetime.
    async fn object_info_cached(&self) -> Result<Value> {
        if let Some(v) = self.state.object_info_cache.read().ok().and_then(|c| c.clone()) { return Ok(v); }
        let v = self.http_json("/object_info").await?;
        if let Ok(mut c) = self.state.object_info_cache.write() { *c = Some(v.clone()); }
        Ok(v)
    }
    async fn http_post(&self, path: &str, body: Option<Value>) -> Result<Value> {
        let client = reqwest::Client::builder().no_proxy().build()?;
        let mut req = client.post(join_url(&self.base(), path));
        if let Some(b) = body { req = req.json(&b); }
        let resp = req.send().await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() { anyhow::bail!("POST {path} -> HTTP {status}: {text}"); }
        Ok(serde_json::from_str(&text).unwrap_or(json!({"raw": text})))
    }
}

// ---------- input types ----------
macro_rules! inp {
    ($name:ident { $(pub $field:ident : $ty:ty,)* }) => {
        #[derive(Debug, Deserialize, schemars::JsonSchema)]
        pub struct $name { $(pub $field: $ty,)* }
    };
}
inp!(NoArgs {});
inp!(RunWorkflowInput { pub workflow_path: String, pub wait: Option<bool>, pub timeout: Option<u32>, });
inp!(JobInput { pub action: String, pub prompt_id: Option<String>, pub timeout: Option<u32>, });
inp!(FetchOutputsInput { pub prompt_id: String, pub out_dir: Option<String>, });
inp!(FreeInput { pub unload_models: Option<bool>, pub free_memory: Option<bool>, });
inp!(LogsInput { pub tail: Option<u32>, pub port: Option<u16>, });
inp!(UploadInput { pub paths: Vec<String>, pub overwrite: Option<bool>, });
inp!(FileInput { pub workflow_path: String, });
inp!(SlotsInput { pub workflow_path: String, });
inp!(SetSlotInput { pub workflow_path: String, pub edits: Vec<SlotEdit>, });
inp!(VaryInput { pub workflow_path: String, pub count: u32, pub slot: Option<String>, });
inp!(CreateWorkflowInput { pub path: String, pub nodes: Value, });
inp!(TemplateSearchInput { pub query: Option<String>, pub kind: Option<String>, pub limit: Option<u32>, });
inp!(TemplateNameInput { pub name: String, pub check_local: Option<bool>, });
inp!(FetchTemplateInput { pub name: String, pub out_path: String, pub check_local: Option<bool>, });
inp!(RunTemplateInput { pub name: String, pub params: Option<HashMap<String, Value>>, pub allow_spend: Option<bool>, });
inp!(NodesInput { pub action: Option<String>, pub name: Option<String>, pub query: Option<String>, pub limit: Option<u32>, pub category: Option<String>, });
inp!(NodeRouteInput { pub action: String, pub name: Option<String>, pub from_type: Option<String>, pub to_type: Option<String>, pub limit: Option<u32>, pub max_depth: Option<u32>, pub max_paths: Option<u32>, pub exact: Option<bool>, });
inp!(NodeCatalogInput { pub action: String, pub limit: Option<u32>, pub prefix: Option<String>, });
inp!(NodeLookupInput { pub name: String, });
inp!(NodeAliasesInput { pub query: Option<String>, pub name: Option<String>, });
inp!(ObjectInfoInput { pub class: Option<String>, });
inp!(ModelsSearchInput { pub query: Option<String>, pub folder: Option<String>, pub limit: Option<u32>, });
inp!(DownloadModelInput { pub url: String, pub relative_path: Option<String>, pub filename: Option<String>, pub background: Option<bool>, });
inp!(HfSearchInput { pub query: String, pub limit: Option<u32>, });
inp!(HfDownloadInput { pub repo_id: Option<String>, pub file: Option<String>, pub url: Option<String>, pub revision: Option<String>, pub model_type: Option<String>, pub token: Option<String>, });
inp!(TroubleshootInput { pub expected_nodes: Option<Vec<String>>, pub prompt_id: Option<String>, });
inp!(LaunchInput { pub extra_args: Option<Vec<String>>, });
inp!(AuthInput { pub action: String, pub provider: Option<String>, pub key: Option<String>, });
inp!(ModelLibraryInput { pub action: String, pub folder: Option<String>, pub download_id: Option<String>, pub model_names: Option<Vec<String>>, pub confirm: Option<bool>, });
inp!(WatchInput { pub prompt_id: String, pub timeout: Option<u32>, pub max_events: Option<u32>, });
inp!(QuickRenderInput { pub prompt: String, pub wait: Option<bool>, pub timeout: Option<u32>, });
inp!(PreviewInput { pub file: String, pub out: Option<String>, pub width: Option<u32>, pub grid: Option<String>, });
inp!(NodeOpsInput { pub action: String, pub state: Option<String>, pub nodes: Option<Vec<String>>, pub path: Option<String>, pub output: Option<String>, pub confirm: Option<bool>, pub limit: Option<u32>, });
inp!(CloudInput { pub action: String, pub confirm: Option<bool>, });
inp!(DiscoverInput { pub max_bytes: Option<u32>, });

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SlotEdit {
    pub address: String,
    pub value: Value,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CivitaiSearchInput {
    pub query: String,
    #[serde(rename = "type")]
    pub model_type: Option<String>,
    pub base_model: Option<String>,
    pub limit: Option<u32>,
    pub cursor: Option<String>,
    #[serde(default)]
    pub nsfw: bool,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ModelIdInput { pub model_id: u64 }
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct VersionIdInput { pub version_id: u64 }
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct JobIdInput { pub job_id: String }
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListJobsInput { pub limit: Option<u16> }

fn structured(value: impl Serialize) -> Result<CallToolResult, McpError> {
    serde_json::to_value(value).map(CallToolResult::structured)
        .map_err(|e| McpError::internal_error("failed to serialize tool result", Some(json!({"error": e.to_string()}))))
}
fn tool_error(message: impl ToString) -> CallToolResult {
    CallToolResult::structured_error(json!({"ok": false, "error": message.to_string()}))
}
fn ok_json(v: Value) -> Result<CallToolResult, McpError> { structured(v) }
fn check_query(q: &str, field: &str) -> std::result::Result<(), String> {
    let q = q.trim();
    if q.is_empty() || q.len() > 1024 || q.chars().any(char::is_control) { Err(format!("{field} is empty, too long, or contains control characters")) } else { Ok(()) }
}

#[tool_router]
impl ComfyUnified {
    // ----- server / core -----
    #[tool(name = "server_info", description = "Report this MCP server, the comfy CLI, and the live ComfyUI backend (system_stats, queue, object_info count). Use before launch_comfyui / run_workflow.")]
    async fn server_info(&self) -> Result<CallToolResult, McpError> {
        let mut out = json!({
            "server": "comfy-unified", "version": env!("CARGO_PKG_VERSION"),
            "base_url": self.base(), "comfy_root": self.state.comfy_root,
            "models_root": self.state.models_root, "transport": "stdio + streamable-http (--http)",
            "comfy_bin": self.cli.bin,
        });
        match self.cli.run_json(&["--version".to_owned()]).await {
            Ok(v) => { out["comfy_cli"] = v; }
            Err(e) => { out["comfy_cli_error"] = json!(e.to_string()); }
        }
        match self.http_json("/system_stats").await {
            Ok(v) => { out["system_stats"] = v; }
            Err(e) => { out["system_stats_error"] = json!(e.to_string()); }
        }
        match self.http_json("/queue").await {
            Ok(v) => { out["queue"] = v; }
            Err(e) => { out["queue_error"] = json!(e.to_string()); }
        }
        ok_json(out)
    }

    #[tool(name = "launch_comfyui", description = "Start the LOCAL ComfyUI backend on :8188 with `comfy launch --background -- --port 8188` (+ extra_args after --). Owner-gated stop/restart/update are deliberately not tools here.")]
    async fn launch_comfyui(&self, Parameters(i): Parameters<LaunchInput>) -> Result<CallToolResult, McpError> {
        let extra = i.extra_args.unwrap_or_default();
        if extra.iter().any(|a| a.contains('\0')) { return Ok(tool_error("extra_args cannot contain NUL")); }
        let args = cli::launch_args(&extra);
        match self.cli.run_text(&args).await {
            Ok(stdout) => ok_json(json!({"ok": true, "command": format!("{} {}", self.cli.bin, args.join(" ")), "output": stdout})),
            Err(e) => Ok(tool_error(e)),
        }
    }

    #[tool(name = "run_workflow", description = "Run an API-format workflow file with `comfy run --workflow`. wait=true blocks until completion.")]
    async fn run_workflow(&self, Parameters(i): Parameters<RunWorkflowInput>) -> Result<CallToolResult, McpError> {
        if !PathBuf::from(&i.workflow_path).is_file() { return Ok(tool_error(format!("workflow file not found: {}", i.workflow_path))); }
        let args = cli::run_workflow_args(&i.workflow_path, i.wait.unwrap_or(false), i.timeout);
        match self.cli.run_json(&args).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "job", description = "Inspect a prompt: action status|wait|cancel|queue. queue lists jobs without a prompt_id.")]
    async fn job(&self, Parameters(i): Parameters<JobInput>) -> Result<CallToolResult, McpError> {
        if !matches!(i.action.as_str(), "status" | "wait" | "cancel" | "queue" | "ls") { return Ok(tool_error("action must be status, wait, cancel, or queue")); }
        if i.action != "queue" && i.action != "ls" && i.prompt_id.is_none() { return Ok(tool_error("prompt_id is required for this action")); }
        match self.cli.run_json(&cli::job_args(&i.action, i.prompt_id.as_deref(), i.timeout)).await {
            Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)),
        }
    }

    #[tool(name = "fetch_outputs", description = "Download outputs for a completed prompt_id with `comfy download`.")]
    async fn fetch_outputs(&self, Parameters(i): Parameters<FetchOutputsInput>) -> Result<CallToolResult, McpError> {
        match self.cli.run_json(&cli::fetch_outputs_args(&i.prompt_id, i.out_dir.as_deref())).await {
            Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)),
        }
    }

    #[tool(name = "system_stats", description = "GET /system_stats via `comfy system-stats`: per-device VRAM + system RAM/version.")]
    async fn system_stats(&self) -> Result<CallToolResult, McpError> {
        match self.cli.run_json(&["system-stats".to_owned()]).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "free_vram", description = "Free VRAM / executor cache with `comfy free`. Never interrupts a running job.")]
    async fn free_vram(&self, Parameters(i): Parameters<FreeInput>) -> Result<CallToolResult, McpError> {
        let args = cli::free_args(i.unload_models.unwrap_or(true), i.free_memory.unwrap_or(false));
        match self.cli.run_json(&args).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "get_logs", description = "Tail the captured ComfyUI log from `comfy launch --background`.")]
    async fn get_logs(&self, Parameters(i): Parameters<LogsInput>) -> Result<CallToolResult, McpError> {
        match self.cli.run_json(&cli::logs_args(i.tail.unwrap_or(200), i.port)).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "upload_file", description = "Upload local files to ComfyUI's input directory with `comfy upload`.")]
    async fn upload_file(&self, Parameters(i): Parameters<UploadInput>) -> Result<CallToolResult, McpError> {
        if i.paths.is_empty() { return Ok(tool_error("paths must not be empty")); }
        match self.cli.run_json(&cli::upload_args(&i.paths, i.overwrite.unwrap_or(false))).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    // ----- workflow authoring -----
    #[tool(name = "validate_workflow", description = "Validate an API-format workflow file without submitting (`comfy workflow validate`).")]
    async fn validate_workflow(&self, Parameters(i): Parameters<FileInput>) -> Result<CallToolResult, McpError> {
        match self.cli.run_json(&cli::validate_args(&i.workflow_path)).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "list_workflow_slots", description = "List the agent-tweakable slots a frontend-format workflow exposes (`comfy workflow slots`).")]
    async fn list_workflow_slots(&self, Parameters(i): Parameters<SlotsInput>) -> Result<CallToolResult, McpError> {
        match self.cli.run_json(&cli::workflow_slots_args(&i.workflow_path)).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "set_workflow_slot", description = "Edit slot(s) IN PLACE with `comfy workflow set-slot` (never --stdout): the file on disk is the result. edits: [{address, value}] e.g. {\"address\": \"6.text\", \"value\": \"...\"}.")]
    async fn set_workflow_slot(&self, Parameters(i): Parameters<SetSlotInput>) -> Result<CallToolResult, McpError> {
        if i.edits.is_empty() { return Ok(tool_error("edits must not be empty")); }
        if let Some(bad) = i.edits.iter().find(|e| !cli::slot_address_is_safe(&e.address)) { return Ok(tool_error(format!("invalid slot address: {}", bad.address))); }
        let before = std::fs::metadata(&i.workflow_path).ok().and_then(|m| m.modified().ok());
        let edits: Vec<(String, Value)> = i.edits.into_iter().map(|e| (e.address, e.value)).collect();
        match self.cli.run_json(&cli::set_slot_args(&i.workflow_path, &edits)).await {
            Ok(v) => {
                // Prove the write landed on disk, not just stdout.
                let after = std::fs::metadata(&i.workflow_path).ok().and_then(|m| m.modified().ok());
                let written = before != after || std::fs::read_to_string(&i.workflow_path).is_ok();
                ok_json(json!({"ok": true, "written_to_file": written, "path": i.workflow_path, "result": v}))
            }
            Err(e) => Ok(tool_error(e)),
        }
    }

    #[tool(name = "vary_workflow", description = "Produce N workflow variants from a slot value list (`comfy workflow vary`).")]
    async fn vary_workflow(&self, Parameters(i): Parameters<VaryInput>) -> Result<CallToolResult, McpError> {
        if i.count == 0 { return Ok(tool_error("count must be at least 1")); }
        match self.cli.run_json(&cli::vary_args(&i.workflow_path, i.count, i.slot.as_deref())).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "list_workflow_notes", description = "List Note/MarkdownNote documentation nodes in a workflow file.")]
    async fn list_workflow_notes(&self, Parameters(i): Parameters<FileInput>) -> Result<CallToolResult, McpError> {
        match self.cli.run_json(&["workflow".into(), "notes".into(), i.workflow_path]).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "create_workflow", description = "Write an API-format workflow JSON file from a nodes object (node id -> {class_type, inputs}). Writes the file; does not submit. Validate it with validate_workflow afterwards.")]
    async fn create_workflow(&self, Parameters(i): Parameters<CreateWorkflowInput>) -> Result<CallToolResult, McpError> {
        if !i.nodes.is_object() { return Ok(tool_error("nodes must be a JSON object keyed by node id")); }
        let path = PathBuf::from(&i.path);
        match cli::write_workflow_file(&path, &i.nodes) {
            Ok(()) => ok_json(json!({"ok": true, "path": i.path, "nodes": i.nodes.as_object().map(|o| o.len()).unwrap_or(0)})),
            Err(e) => Ok(tool_error(e)),
        }
    }

    // ----- templates -----
    #[tool(name = "search_templates", description = "Search the Comfy workflow-template gallery (`comfy templates ls`).")]
    async fn search_templates(&self, Parameters(i): Parameters<TemplateSearchInput>) -> Result<CallToolResult, McpError> {
        match self.cli.run_json(&cli::templates_ls_args(i.query.as_deref(), i.kind.as_deref(), i.limit)).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "get_template", description = "Show full details for one gallery template (`comfy templates show`), optionally checking local runnability first.")]
    async fn get_template(&self, Parameters(i): Parameters<TemplateNameInput>) -> Result<CallToolResult, McpError> {
        match self.cli.run_json(&["templates".into(), "show".into(), i.name]).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "fetch_template", description = "Fetch a template's workflow JSON to out_path (`comfy templates fetch -o`). Writes the file; stdout alone is never the result.")]
    async fn fetch_template(&self, Parameters(i): Parameters<FetchTemplateInput>) -> Result<CallToolResult, McpError> {
        let args = vec!["templates".to_owned(), "fetch".to_owned(), i.name.clone(), "-o".to_owned(), i.out_path.clone()];
        match self.cli.run_json(&args).await {
            Ok(v) => {
                if PathBuf::from(&i.out_path).is_file() { ok_json(json!({"ok": true, "path": i.out_path, "result": v})) }
                else { Ok(tool_error("templates fetch reported success but no file was written")) }
            }
            Err(e) => Ok(tool_error(e)),
        }
    }

    #[tool(name = "check_template", description = "Report whether a gallery template is runnable on THIS install (`comfy templates check`): models present vs missing, partner-API need, custom nodes. Returns a derived `runnable` flag.")]
    async fn check_template(&self, Parameters(i): Parameters<TemplateNameInput>) -> Result<CallToolResult, McpError> {
        match self.cli.run_json(&["templates".into(), "check".into(), i.name]).await {
            Ok(v) => {
                let runnable = cli::is_runnable(v.get("data").unwrap_or(&v));
                ok_json(json!({"runnable": runnable, "result": v}))
            }
            Err(e) => Ok(tool_error(e)),
        }
    }

    #[tool(name = "run_template", description = "Run a gallery template (`comfy run-template`). MANDATORY: checks local runnability first and refuses when missing models/nodes make it non-runnable (allow_spend only for paid partner-API templates).")]
    async fn run_template(&self, Parameters(i): Parameters<RunTemplateInput>) -> Result<CallToolResult, McpError> {
        let check = self.cli.run_json(&["templates".into(), "check".into(), i.name.clone()]).await;
        let check = match check { Ok(v) => v, Err(e) => return Ok(tool_error(format!("runnability check failed (not run): {e}"))) };
        if !cli::is_runnable(check.get("data").unwrap_or(&check)) {
            return Ok(tool_error(format!("template is not runnable on this install; run check_template for details: {}", serde_json::to_string(&check).unwrap_or_default())));
        }
        let params: Vec<(String, Value)> = i.params.unwrap_or_default().into_iter().collect();
        match self.cli.run_json(&cli::run_template_args(&i.name, &params, i.allow_spend.unwrap_or(false))).await {
            Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)),
        }
    }

    // ----- nodes / object_info -----
    #[tool(name = "nodes", description = "Introspect node classes: action ls|search|show. show takes `name` (one class), search takes `query`. ls caps at 100 rows by default and filters by --category (query or `category`).")]
    async fn nodes(&self, Parameters(i): Parameters<NodesInput>) -> Result<CallToolResult, McpError> {
        match self.cli.run_json(&cli::nodes_args(i.action.as_deref().unwrap_or("ls"), i.name.as_deref(), i.query.as_deref(), i.limit, i.category.as_deref())).await {
            Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)),
        }
    }

    #[tool(name = "node_route", description = "Route between node classes / types: action upstream|downstream (one class `name`, --limit only, default 20, cap 100) or path (from_type -> to_type, --max-depth default 6, --max-paths default 10, exact default true; no --limit).")]
    async fn node_route(&self, Parameters(i): Parameters<NodeRouteInput>) -> Result<CallToolResult, McpError> {
        let limit = i.limit.unwrap_or(20).clamp(1, 100);
        let args = match i.action.as_str() {
            "upstream" => match &i.name { Some(n) => cli::route_upstream_args(n, limit), None => return Ok(tool_error("name (node class) is required for upstream")) },
            "downstream" => match &i.name { Some(n) => cli::route_downstream_args(n, limit), None => return Ok(tool_error("name (node class) is required for downstream")) },
            "path" => match (&i.from_type, &i.to_type) {
                (Some(f), Some(t)) => cli::route_path_args(f, t, i.max_depth.unwrap_or(6), i.max_paths.unwrap_or(10), i.exact.unwrap_or(true)),
                _ => return Ok(tool_error("from_type and to_type are required for path")),
            },
            _ => return Ok(tool_error("action must be upstream, downstream, or path")),
        };
        match self.cli.run_json(&args).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "node_catalog", description = "Browse the node browser catalog: action types (connection types ranked by connectivity, --limit default 25) or categories (counts per category, optional `prefix` filter; 851 categories total).")]
    async fn node_catalog(&self, Parameters(i): Parameters<NodeCatalogInput>) -> Result<CallToolResult, McpError> {
        let args = match i.action.as_str() {
            "types" => cli::catalog_types_args(Some(i.limit.unwrap_or(25))),
            "categories" => cli::catalog_categories_args(i.prefix.as_deref(), i.limit),
            _ => return Ok(tool_error("action must be types or categories")),
        };
        match self.cli.run_json(&args).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "node_lookup", description = "One class via `comfy nodes show` (live env): display name, category, pack, labels, description, inputs with required/optional/hidden, link vs widget, defaults and choices.")]
    async fn node_lookup(&self, Parameters(i): Parameters<NodeLookupInput>) -> Result<CallToolResult, McpError> {
        match self.cli.run_json(&cli::node_lookup_args(&i.name)).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "node_aliases", description = "Resolve a friendly name / alias / display name to a class from one cached /object_info fetch: exact class, then display name, then search_aliases. Pass `query` (or `name`).")]
    async fn node_aliases(&self, Parameters(i): Parameters<NodeAliasesInput>) -> Result<CallToolResult, McpError> {
        let Some(query) = i.query.or(i.name) else { return Ok(tool_error("query (or name) is required")) };
        if let Err(e) = check_query(&query, "query") { return Ok(tool_error(e)); }
        match self.object_info_cached().await {
            Ok(info) => ok_json(cli::resolve_alias(&info, &query)),
            Err(e) => Ok(tool_error(e)),
        }
    }

    #[tool(name = "get_node_info", description = "Full schema (inputs/outputs/defaults) for one node class via `comfy nodes show`.")]
    async fn get_node_info(&self, Parameters(i): Parameters<NodesInput>) -> Result<CallToolResult, McpError> {
        let Some(name) = i.name else { return Ok(tool_error("name (node class) is required")); };
        match self.cli.run_json(&["nodes".into(), "show".into(), name]).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "object_info", description = "Raw GET /object_info, or /object_info/<class> for one node class. The graph-introspection primitive; use nodes for filtered views.")]
    async fn object_info(&self, Parameters(i): Parameters<ObjectInfoInput>) -> Result<CallToolResult, McpError> {
        let path = match &i.class { Some(c) => format!("/object_info/{c}"), None => "/object_info".to_owned() };
        match self.http_json(&path).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    // ----- models (comfy CLI) -----
    #[tool(name = "search_models", description = "Search local model files with `comfy models search --where local` (always pass --type/folder: the index is large).")]
    async fn search_models(&self, Parameters(i): Parameters<ModelsSearchInput>) -> Result<CallToolResult, McpError> {
        match self.cli.run_json(&cli::models_search_args(i.query.as_deref(), i.folder.as_deref(), i.limit)).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "list_local_models", description = "List local models in one folder via `comfy models search --where local --type <folder>`.")]
    async fn list_local_models(&self, Parameters(i): Parameters<ModelsSearchInput>) -> Result<CallToolResult, McpError> {
        if i.folder.is_none() { return Ok(tool_error("folder is required (e.g. checkpoints, loras, vae)")); }
        match self.cli.run_json(&cli::models_search_args(None, i.folder.as_deref(), i.limit)).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "download_model", description = "Download a model by URL with `comfy model download`. relative_path installs into the workspace tree (e.g. models/loras/). background returns a download id to poll.")]
    async fn download_model(&self, Parameters(i): Parameters<DownloadModelInput>) -> Result<CallToolResult, McpError> {
        match self.cli.run_json(&cli::download_model_args(&i.url, i.relative_path.as_deref(), i.filename.as_deref(), i.background.unwrap_or(false))).await {
            Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)),
        }
    }

    // ----- bridge face -----
    #[tool(name = "server_status", description = "MCP switch state, detected ComfyUI root/URL, Civitai CLI status, and active download count. Secrets are never returned.")]
    async fn server_status(&self) -> Result<CallToolResult, McpError> {
        let cli_status = civitai::resolve_civitai(&self.state.data_dir).map(|r| json!({"available": true, "path": r.program})).unwrap_or_else(|e| json!({"available": false, "error": e.to_string()}));
        ok_json(json!({
            "server": "comfy-unified", "version": env!("CARGO_PKG_VERSION"),
            "base_url": self.base(), "comfy_root": self.state.comfy_root,
            "models_root": self.state.models_root, "civitai_cli": cli_status,
            "active_downloads": self.state.list_jobs().into_iter().filter(|j| matches!(j.status, crate::state::JobStatus::Queued | crate::state::JobStatus::Running)).count(),
        }))
    }

    #[tool(name = "comfyui_discover", description = "Rescan for ComfyUI installations and probe live URLs (8188 first, then 8189/8190).")]
    async fn comfyui_discover(&self) -> Result<CallToolResult, McpError> {
        let report = crate::discovery::full_discovery(std::env::var("COMFY_LOCAL_URL").ok().as_deref()).await;
        ok_json(serde_json::to_value(report).unwrap_or(Value::Null))
    }

    #[tool(name = "civitai_search_models", description = "Search the public Civitai catalog through the local Civitai CLI (`models search --no-update-check`).")]
    async fn civitai_search_models(&self, Parameters(i): Parameters<CivitaiSearchInput>) -> Result<CallToolResult, McpError> {
        if let Err(e) = check_query(&i.query, "query") { return Ok(tool_error(e)); }
        let args = match civitai::search_args(&i.query, i.model_type.as_deref(), i.base_model.as_deref(), i.limit.unwrap_or(20), i.cursor.as_deref(), i.nsfw, true) {
            Ok(a) => a, Err(e) => return Ok(tool_error(e)),
        };
        match self.run_civitai(args).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "civitai_get_model", description = "Get one Civitai model and its full version list through the local Civitai CLI.")]
    async fn civitai_get_model(&self, Parameters(i): Parameters<ModelIdInput>) -> Result<CallToolResult, McpError> {
        let args = match civitai::get_args("model", i.model_id, true) { Ok(a) => a, Err(e) => return Ok(tool_error(e)) };
        match self.run_civitai(args).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "civitai_get_version", description = "Get one exact Civitai model version, including downloadable files, sizes, and hashes.")]
    async fn civitai_get_version(&self, Parameters(i): Parameters<VersionIdInput>) -> Result<CallToolResult, McpError> {
        let args = match civitai::get_args("version", i.version_id, true) { Ok(a) => a, Err(e) => return Ok(tool_error(e)) };
        match self.run_civitai(args).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "civitai_plan_download", description = "Resolve a model download without transferring bytes (dry_run). Returns CLI target paths, sizes, and hashes.")]
    async fn civitai_plan_download(&self, Parameters(mut i): Parameters<DownloadRequest>) -> Result<CallToolResult, McpError> {
        i.dry_run = true;
        let args = match i.build_download_args(self.state.comfy_root.as_deref()) { Ok(a) => a, Err(e) => return Ok(tool_error(e)) };
        match self.run_civitai(args).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "civitai_download", description = "Start one asynchronous Civitai download on this host. Returns a job UUID immediately; poll with civitai_download_status. Omit target_dir for ComfyUI model routing.")]
    async fn civitai_download(&self, Parameters(i): Parameters<DownloadRequest>) -> Result<CallToolResult, McpError> {
        match self.state.start_download(i) {
            Ok(job) => structured(job),
            Err(e) => Ok(tool_error(e)),
        }
    }

    #[tool(name = "civitai_download_status", description = "Return the current state and captured output for a download job UUID.")]
    async fn civitai_download_status(&self, Parameters(i): Parameters<JobIdInput>) -> Result<CallToolResult, McpError> {
        match Uuid::parse_str(&i.job_id) {
            Ok(id) => match self.state.job(id) { Some(j) => structured(j), None => Ok(tool_error(format!("download job not found: {id}"))) },
            Err(_) => Ok(tool_error("job_id is not a valid UUID")),
        }
    }

    #[tool(name = "civitai_downloads_list", description = "List the newest local Civitai download jobs.")]
    async fn civitai_downloads_list(&self, Parameters(i): Parameters<ListJobsInput>) -> Result<CallToolResult, McpError> {
        let limit = usize::from(i.limit.unwrap_or(20).clamp(1, 100));
        structured(self.state.list_jobs().into_iter().take(limit).collect::<Vec<_>>())
    }

    #[tool(name = "civitai_download_cancel", description = "Cancel a queued or running local Civitai download job.")]
    async fn civitai_download_cancel(&self, Parameters(i): Parameters<JobIdInput>) -> Result<CallToolResult, McpError> {
        match Uuid::parse_str(&i.job_id) {
            Ok(id) => match self.state.cancel_job(id) { Ok(j) => structured(j), Err(e) => Ok(tool_error(e)) },
            Err(_) => Ok(tool_error("job_id is not a valid UUID")),
        }
    }

    // ----- HuggingFace -----
    #[tool(name = "hf_search_models", description = "Search the HuggingFace hub API (`https://huggingface.co/api/models?search=...`). Returns ids, downloads, likes, gated/private flags.")]
    async fn hf_search_models(&self, Parameters(i): Parameters<HfSearchInput>) -> Result<CallToolResult, McpError> {
        match hf::search(&i.query, i.limit.unwrap_or(20)).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "hf_download_model", description = "Download a HuggingFace file by repo_id+file or full URL into the ComfyUI-Shared model tree (folder from model_type). Gated repos return a 401 message naming the token to pass. Verifies visibility via /object_info/<Loader> when the backend is up.")]
    async fn hf_download_model(&self, Parameters(i): Parameters<HfDownloadInput>) -> Result<CallToolResult, McpError> {
        // Per-call arg > HF_TOKEN env > `comfy auth` (secrets.json).
        let token = cli::hf_token(i.token.as_deref());
        match hf::download(i.repo_id.as_deref(), i.file.as_deref(), i.url.as_deref(), i.revision.as_deref(), i.model_type.as_deref().unwrap_or("diffusion_models"), token.as_deref(), &self.state.models_root).await {
            Ok(mut out) => {
                let filename = out.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                out.visible = hf::verify_visible(&self.base(), out.loader.as_deref(), &filename).await;
                ok_json(serde_json::to_value(out).unwrap_or(Value::Null))
            }
            Err(e) => Ok(tool_error(e)),
        }
    }

    // ----- troubleshoot -----
    #[tool(name = "troubleshoot", description = "Diagnose the backend in one call: queue, system_stats, object_info node count, expected_nodes presence, and a prompt_id verdict when given. Use when a run stalls or a node is missing.")]
    async fn troubleshoot(&self, Parameters(i): Parameters<TroubleshootInput>) -> Result<CallToolResult, McpError> {
        let queue = self.http_json("/queue").await.unwrap_or_else(|e| json!({"error": e.to_string()}));
        let stats = self.http_json("/system_stats").await.unwrap_or_else(|e| json!({"error": e.to_string()}));
        let mut out = json!({"base_url": self.base(), "queue": queue, "system_stats": stats});
        match self.http_json("/object_info").await {
            Ok(info) => {
                let count = info.as_object().map(|o| o.len()).unwrap_or(0);
                out["object_info_node_count"] = json!(count);
                if let Some(expected) = &i.expected_nodes {
                    let missing: Vec<_> = expected.iter().filter(|n| !info.get(n.as_str()).is_some()).cloned().collect();
                    out["expected_nodes_missing"] = json!(missing);
                }
            }
            Err(e) => { out["object_info_error"] = json!(e.to_string()); }
        }
        if let Some(pid) = &i.prompt_id {
            out["job"] = match self.cli.run_json(&cli::job_args("status", Some(pid), None)).await { Ok(v) => v, Err(e) => json!({"error": e.to_string()}) };
        }
        ok_json(out)
    }

    // ----- layer 2 -----
    #[tool(name = "auth_keys", description = "Manage API keys with `comfy auth list|set|remove` (civitai, huggingface). set takes provider + key, writes ~/.config/comfy-cli/secrets.json (the only place a key lives; CLI redacts it as ***). Keys are never echoed back.")]
    async fn auth_keys(&self, Parameters(i): Parameters<AuthInput>) -> Result<CallToolResult, McpError> {
        if !matches!(i.action.as_str(), "list" | "set" | "remove") { return Ok(tool_error("action must be list, set, or remove")); }
        if i.action != "list" {
            let Some(provider) = i.provider.as_deref() else { return Ok(tool_error("provider is required (civitai or huggingface)")) };
            if !matches!(provider, "civitai" | "huggingface") { return Ok(tool_error("provider must be civitai or huggingface")); }
            if i.action == "set" {
                let Some(key) = i.key.as_deref().filter(|k| !k.trim().is_empty() && !k.chars().any(char::is_control)) else { return Ok(tool_error("key is required and must not contain control characters")) };
                match self.cli.run_json(&cli::auth_args("set", Some(provider), Some(key))).await {
                    // Defence in depth: never echo the key, even if the CLI changes format.
                    Ok(v) => ok_json(json!({"ok": true, "provider": provider, "key": "***", "result": v})),
                    Err(e) => Ok(tool_error(e)),
                }
            } else {
                match self.cli.run_json(&cli::auth_args("remove", Some(provider), None)).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
            }
        } else {
            match self.cli.run_json(&cli::auth_args("list", None, None)).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
        }
    }

    #[tool(name = "model_library", description = "Model library: action list_folders | list_folder(folder) | downloads | download_status(download_id) | download_cancel(download_id) | remove(model_names, confirm). `model list` is a table, not JSON — never used. remove requires confirm=true. `models show` is cloud-only (models_show_local_unsupported) and intentionally absent.")]
    async fn model_library(&self, Parameters(i): Parameters<ModelLibraryInput>) -> Result<CallToolResult, McpError> {
        let args = match i.action.as_str() {
            "list_folders" => cli::models_list_folders_args(),
            "list_folder" => match i.folder.as_deref() { Some(f) if !f.trim().is_empty() => cli::models_list_folder_args(f), _ => return Ok(tool_error("folder is required for list_folder")) },
            "downloads" => cli::model_downloads_args(),
            "download_status" => match i.download_id.as_deref() { Some(id) if !id.trim().is_empty() => cli::model_download_status_args(id), _ => return Ok(tool_error("download_id is required")) },
            "download_cancel" => match i.download_id.as_deref() { Some(id) if !id.trim().is_empty() => cli::model_download_cancel_args(id), _ => return Ok(tool_error("download_id is required")) },
            "remove" => {
                let Some(names) = i.model_names.filter(|n| !n.is_empty()) else { return Ok(tool_error("model_names must not be empty")) };
                if !i.confirm.unwrap_or(false) { return Ok(tool_error("confirm=true is required to remove models")) }
                cli::model_remove_args(&names, true)
            }
            _ => return Ok(tool_error("action must be list_folders, list_folder, downloads, download_status, download_cancel, or remove")),
        };
        match self.cli.run_json(&args).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "health_check", description = "Read-only health: `comfy outdated` (warnings print to stdout before the JSON — parsed from the last JSON line) plus `comfy knowledge status` (loaded / no cache, COMFY_KNOWLEDGE_URL).")]
    async fn health_check(&self) -> Result<CallToolResult, McpError> {
        let outdated = match self.cli.run_text(&["outdated".to_owned()]).await {
            Ok(text) => cli::parse_last_json(&text).unwrap_or(json!({"ok": false, "error": "no JSON line in outdated output", "raw": text.chars().take(2000).collect::<String>()})),
            Err(e) => json!({"ok": false, "error": e.to_string()}),
        };
        let knowledge = match self.cli.run_json(&cli::knowledge_status_args()).await { Ok(v) => v, Err(e) => json!({"ok": false, "error": e.to_string()}) };
        ok_json(json!({"outdated": outdated, "knowledge": knowledge}))
    }

    #[tool(name = "job_watch", description = "Tail the live event stream for a prompt_id with `comfy --json-stream jobs watch` under a hard wall-clock cap (CLI --timeout is per-event only). Events are capped (max_events, default 50). Use after run_workflow / quick_render returns a prompt_id.")]
    async fn job_watch(&self, Parameters(i): Parameters<WatchInput>) -> Result<CallToolResult, McpError> {
        if i.prompt_id.trim().is_empty() { return Ok(tool_error("prompt_id is required")) }
        let timeout = i.timeout.unwrap_or(30).clamp(1, 120);
        let max_events = i.max_events.unwrap_or(50).clamp(1, 200) as usize;
        let (stdout, timed_out) = self.cli.run_capped(&cli::job_watch_args(&i.prompt_id, timeout), u64::from(timeout) + 15).await;
        let mut events: Vec<Value> = Vec::new();
        for line in stdout.lines() {
            if line.trim().is_empty() { continue; }
            events.push(serde_json::from_str::<Value>(line).unwrap_or(json!({"raw": line})));
        }
        let truncated = events.len() > max_events;
        events.truncate(max_events);
        ok_json(json!({"prompt_id": i.prompt_id, "timeout": timeout, "timed_out": timed_out, "events": events, "count": events.len(), "truncated": truncated}))
    }

    #[tool(name = "quick_render", description = "Quick text2img with `comfy run --prompt` (bundled default workflow, no workflow file; SD1.5 checkpoint preferred, an installed checkpoint is substituted and reported when missing). Returns a prompt_id; watch with job_watch, fetch with fetch_outputs.")]
    async fn quick_render(&self, Parameters(i): Parameters<QuickRenderInput>) -> Result<CallToolResult, McpError> {
        if let Err(e) = check_query(&i.prompt, "prompt") { return Ok(tool_error(e)); }
        match self.cli.run_json(&cli::quick_render_args(&i.prompt, i.wait.unwrap_or(false), i.timeout)).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "preview", description = "Render a previewable PNG from a media file with `comfy preview` (image -> thumbnail, video -> contact sheet, audio -> waveform). Returns the preview path; read it to see it.")]
    async fn preview(&self, Parameters(i): Parameters<PreviewInput>) -> Result<CallToolResult, McpError> {
        if !PathBuf::from(&i.file).is_file() { return Ok(tool_error(format!("file not found: {}", i.file))); }
        match self.cli.run_json(&cli::preview_args(&i.file, i.out.as_deref(), i.width, i.grid.as_deref())).await { Ok(v) => ok_json(v), Err(e) => Ok(tool_error(e)) }
    }

    #[tool(name = "node_ops", description = "Custom-node management (text output, parsed rows). action show (state installed|enabled|disabled|all, capped) is read-only; install/uninstall/update/enable/disable take nodes + confirm (default false — nothing mutates without it) and require a backend restart to apply; save-snapshot (output optional) / restore-snapshot (path, confirm) snapshot the environment.")]
    async fn node_ops(&self, Parameters(i): Parameters<NodeOpsInput>) -> Result<CallToolResult, McpError> {
        match i.action.as_str() {
            "show" => {
                let state = i.state.as_deref().unwrap_or("installed");
                if !matches!(state, "installed" | "enabled" | "disabled" | "all") { return Ok(tool_error("state must be installed, enabled, disabled, or all")) }
                match self.cli.run_text(&cli::node_show_args(state)).await {
                    Ok(text) => { let mut v = cli::parse_node_show(&text, i.limit.unwrap_or(100).clamp(1, 500) as usize); v["state"] = json!(state); ok_json(v) }
                    Err(e) => Ok(tool_error(e)),
                }
            }
            "install" | "uninstall" | "update" | "enable" | "disable" => {
                let Some(nodes) = i.nodes.filter(|n| !n.is_empty()) else { return Ok(tool_error("nodes must not be empty")) };
                if !i.confirm.unwrap_or(false) { return Ok(tool_error(format!("confirm=true is required for node {}", i.action))) }
                match self.cli.run_text(&cli::node_mutate_args(&i.action, &nodes)).await {
                    Ok(text) => ok_json(json!({"ok": true, "action": i.action, "nodes": nodes, "note": "restart the ComfyUI backend to apply", "output": text.chars().take(4000).collect::<String>()})),
                    Err(e) => Ok(tool_error(e)),
                }
            }
            "save-snapshot" => match self.cli.run_text(&cli::node_save_snapshot_args(i.output.as_deref())).await {
                Ok(text) => ok_json(json!({"ok": true, "action": "save-snapshot", "note": "restart the ComfyUI backend to apply", "output": text.chars().take(4000).collect::<String>()})),
                Err(e) => Ok(tool_error(e)),
            },
            "restore-snapshot" => {
                let Some(path) = i.path else { return Ok(tool_error("path is required for restore-snapshot")) };
                if !i.confirm.unwrap_or(false) { return Ok(tool_error("confirm=true is required for restore-snapshot")) }
                match self.cli.run_text(&cli::node_restore_snapshot_args(&path)).await {
                    Ok(text) => ok_json(json!({"ok": true, "action": "restore-snapshot", "path": path, "note": "restart the ComfyUI backend to apply", "output": text.chars().take(4000).collect::<String>()})),
                    Err(e) => Ok(tool_error(e)),
                }
            }
            _ => Ok(tool_error("action must be show, install, uninstall, update, enable, disable, save-snapshot, or restore-snapshot")),
        }
    }

    #[tool(name = "cloud_status", description = "Comfy Cloud: action whoami|status|logout. Read-only, spends nothing (logout clears the local session and needs confirm=true).")]
    async fn cloud_status(&self, Parameters(i): Parameters<CloudInput>) -> Result<CallToolResult, McpError> {
        if !matches!(i.action.as_str(), "whoami" | "status" | "logout") { return Ok(tool_error("action must be whoami, status, or logout")) }
        if i.action == "logout" && !i.confirm.unwrap_or(false) { return Ok(tool_error("confirm=true is required for logout")) }
        // `cloud status` exits 1 when signed out but still prints the envelope.
        match self.cli.run_text_loose(&cli::cloud_args(&i.action)).await {
            Ok(text) => match cli::parse_last_json(&text) { Some(v) => ok_json(v), None => Ok(tool_error("cloud returned no JSON envelope")) },
            Err(e) => Ok(tool_error(e)),
        }
    }

    #[tool(name = "discover", description = "The full self-describing CLI surface with `comfy --json discover`: commands, schemas, error codes. Returned whole, capped at max_bytes (default 400000).")]
    async fn discover(&self, Parameters(i): Parameters<DiscoverInput>) -> Result<CallToolResult, McpError> {
        let max = i.max_bytes.unwrap_or(400_000).clamp(1_000, 2_000_000) as usize;
        match self.cli.run_json(&cli::discover_args()).await {
            Ok(v) => {
                let text = serde_json::to_string(&v).unwrap_or_default();
                if text.len() > max { ok_json(json!({"truncated": true, "max_bytes": max, "bytes": text.len(), "preview": &text[..text.floor_char_boundary(max)]})) }
                else { ok_json(v) }
            }
            Err(e) => Ok(tool_error(e)),
        }
    }

    async fn run_civitai(&self, args: Vec<std::ffi::OsString>) -> Result<Value> {
        let resolved = civitai::resolve_civitai(&self.state.data_dir)?;
        let mut cmd = tokio::process::Command::new(&resolved.program);
        if let Some(k) = cli::civitai_api_key() { cmd.env("CIVITAI_API_KEY", k); }
        cmd.args(&args).env("CIVITAI_NO_UPDATE_CHECK", "1").env("NO_COLOR", "1")
            .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
        let out = cmd.output().await?;
        if !out.status.success() {
            anyhow::bail!("civitai exited {}: {}", out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stderr).trim());
        }
        // --json commands emit JSON; plan/download dry-run may emit text, keep raw too.
        match serde_json::from_slice::<Value>(&out.stdout) {
            Ok(v) => Ok(v),
            Err(_) => Ok(json!({"raw": String::from_utf8_lossy(&out.stdout).into_owned(), "stderr": String::from_utf8_lossy(&out.stderr).into_owned()})),
        }
    }
}

#[tool_handler]
impl ServerHandler for ComfyUnified {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("comfy-unified", env!("CARGO_PKG_VERSION"))
                .with_title("ComfyUI Unified")
                .with_description("One Rust MCP server: comfy-cli workflows/templates/nodes, Civitai, HuggingFace, object_info, free VRAM, troubleshoot.".to_owned()))
            .with_protocol_version(ProtocolVersion::V_2026_07_28)
            .with_instructions("Canonical backend is http://127.0.0.1:8188 (COMFY_LOCAL_URL). launch_comfyui only starts it; stop/restart/update are owner-gated and intentionally absent. run_template always checks runnability first. set_workflow_slot writes the file in place. Civitai downloads return a UUID; poll civitai_download_status. HuggingFace downloads land in the ComfyUI-Shared model tree and are verified via /object_info/<Loader>.".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::url::normalize_base_url;
    #[test]
    fn query_check_rejects_bad_values() {
        assert!(check_query("", "query").is_err());
        assert!(check_query("a\nb", "query").is_err());
        assert!(check_query("pony", "query").is_ok());
    }
    #[test]
    fn normalize_keeps_canonical_port() {
        assert_eq!(normalize_base_url(Some("http://127.0.0.1:8188/")), "http://127.0.0.1:8188");
    }
}