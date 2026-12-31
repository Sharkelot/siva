//! `comfy` CLI wrapper. Every command goes through `comfy --json <...>`
//! (envelope/1 on stdout) except `launch`, which prints plain text.
//! Builders are pure and unit-tested; runners only execute them.

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::{ffi::OsString, path::Path, process::Stdio};

pub fn comfy_bin() -> String {
    std::env::var("COMFY_BIN").ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| "comfy".to_owned())
}

#[derive(Clone, Debug)]
pub struct ComfyCli { pub bin: String }

impl Default for ComfyCli {
    fn default() -> Self { Self { bin: comfy_bin() } }
}

impl ComfyCli {
    /// Run with `--json` as the global flag, parse the envelope.
    pub async fn run_json(&self, args: &[String]) -> Result<Value> {
        let mut full = vec!["--json".to_owned()];
        full.extend(args.iter().cloned());
        let out = self.exec(&full).await?;
        let env: Value = serde_json::from_str(&out.stdout)
            .with_context(|| format!("comfy returned non-JSON: {}", out.stdout.chars().take(200).collect::<String>()))?;
        if env.get("ok").and_then(Value::as_bool) == Some(false) {
            let err = env.get("error").cloned().unwrap_or(Value::Null);
            bail!("comfy error: {}", serde_json::to_string(&err).unwrap_or_default());
        }
        Ok(env)
    }

    /// Run without `--json` (launch prints plain text; success is exit 0).
    pub async fn run_text(&self, args: &[String]) -> Result<String> {
        let out = self.exec(args).await?;
        Ok(out.stdout)
    }

    /// Run without `--json`, returning stdout regardless of exit code
    /// (`cloud status` exits 1 when signed out, envelope still on stdout).
    pub async fn run_text_loose(&self, args: &[String]) -> Result<String> {
        let mut cmd = tokio::process::Command::new(&self.bin);
        cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        let out = cmd.output().await.with_context(|| format!("failed to run `{}`", self.bin))?;
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Run with a hard wall-clock cap, returning whatever stdout arrived
    /// (even on timeout / nonzero exit). Used by `jobs watch`, whose
    /// `--timeout` is per-event only and can otherwise hang forever.
    pub async fn run_capped(&self, args: &[String], wall_secs: u64) -> (String, bool) {
        use tokio::io::AsyncReadExt;
        let mut cmd = tokio::process::Command::new(&self.bin);
        cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        let mut child = match cmd.spawn() { Ok(c) => c, Err(_) => return (String::new(), true) };
        let Some(mut stdout) = child.stdout.take() else { return (String::new(), true) };
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(wall_secs.max(1));
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline { let _ = child.kill().await; return (String::from_utf8_lossy(&buf).into_owned(), true); }
            match tokio::time::timeout(deadline - now, stdout.read(&mut chunk)).await {
                Ok(Ok(0)) => break,
                Ok(Ok(n)) => buf.extend_from_slice(&chunk[..n]),
                _ => { let _ = child.kill().await; return (String::from_utf8_lossy(&buf).into_owned(), true); }
            }
        }
        let _ = child.wait().await;
        (String::from_utf8_lossy(&buf).into_owned(), false)
    }

    async fn exec(&self, args: &[String]) -> Result<ExecOut> {
        let mut cmd = tokio::process::Command::new(&self.bin);
        cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        let out = cmd.output().await.with_context(|| format!("failed to run `{}`", self.bin))?;
        if !out.status.success() {
            bail!("`{} {}` exited {}: {}", self.bin, args.join(" "), out.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(ExecOut { stdout: String::from_utf8_lossy(&out.stdout).into_owned(), stderr: String::from_utf8_lossy(&out.stderr).into_owned() })
    }
}

#[derive(Debug)]
pub struct ExecOut { pub stdout: String, pub stderr: String }

// ---------- pure arg builders ----------

/// `comfy launch --background -- --port 8188` (+ caller extras after `--`).
/// The `--` separator is what makes `--port` a ComfyUI extra arg, not a
/// `comfy launch` option (see comfy-cli help: launch has no --port of its own).
pub fn launch_args(extra_args: &[String]) -> Vec<String> {
    let mut args = vec!["launch".to_owned(), "--background".to_owned(), "--".to_owned(), "--port".to_owned(), "8188".to_owned()];
    args.extend(extra_args.iter().cloned());
    args
}

pub fn run_workflow_args(workflow: &str, wait: bool, timeout: Option<u32>) -> Vec<String> {
    let mut a = vec!["run".to_owned(), "--workflow".to_owned(), workflow.to_owned()];
    if wait { a.push("--wait".to_owned()); }
    if let Some(t) = timeout { a.extend(["--timeout".to_owned(), t.to_string()]); }
    a.extend(["--where".to_owned(), "local".to_owned()]);
    a
}

pub fn job_args(action: &str, prompt_id: Option<&str>, timeout: Option<u32>) -> Vec<String> {
    match action {
        "status" => vec!["jobs".into(), "status".into(), prompt_id.unwrap_or_default().into()],
        "wait" => { let mut a = vec!["jobs".into(), "wait".into()]; if let Some(id) = prompt_id { a.push(id.into()); } if let Some(t) = timeout { a.extend(["--timeout".into(), t.to_string()]); } a }
        "cancel" => vec!["jobs".into(), "cancel".into(), prompt_id.unwrap_or_default().into()],
        "queue" | "ls" => vec!["jobs".into(), "ls".into()],
        _ => vec!["jobs".into(), "status".into(), prompt_id.unwrap_or_default().into()],
    }
}

pub fn fetch_outputs_args(prompt_id: &str, out_dir: Option<&str>) -> Vec<String> {
    let mut a = vec!["download".to_owned(), prompt_id.to_owned()];
    if let Some(d) = out_dir { a.extend(["--out-dir".to_owned(), d.to_owned()]); }
    a
}

pub fn templates_ls_args(query: Option<&str>, kind: Option<&str>, limit: Option<u32>) -> Vec<String> {
    let mut a = vec!["templates".to_owned(), "ls".to_owned()];
    if let Some(q) = query.filter(|s| !s.trim().is_empty()) { a.extend(["--name".to_owned(), q.to_owned()]); }
    if let Some(k) = kind.filter(|s| !s.trim().is_empty()) { a.extend(["--type".to_owned(), k.to_owned()]); }
    if let Some(l) = limit { a.extend(["--limit".to_owned(), l.to_string()]); }
    a
}

pub fn run_template_args(name: &str, params: &[(String, Value)], allow_spend: bool) -> Vec<String> {
    let mut a = vec!["run-template".to_owned(), name.to_owned()];
    for (k, v) in params {
        let value = match v {
            Value::String(s) => s.clone(),
            other => serde_json::to_string(other).unwrap_or_default(),
        };
        a.extend(["--param".to_owned(), format!("{k}={value}")]);
    }
    if allow_spend { a.push("--allow-spend".to_owned()); }
    a
}

pub fn nodes_args(action: &str, name: Option<&str>, query: Option<&str>, limit: Option<u32>, category: Option<&str>) -> Vec<String> {
    match action {
        "show" => vec!["nodes".into(), "show".into(), name.unwrap_or_default().into()],
        "search" => { let mut a = vec!["nodes".into(), "search".into(), query.unwrap_or_default().into()]; if let Some(l) = limit { a.extend(["--limit".into(), l.to_string()]); } a }
        // ls: --category from `category` (falling back to `query` for
        // back-compat); bare calls cap at 100 rows, not all 4779.
        _ => { let mut a = vec!["nodes".into(), "ls".into()]; if let Some(c) = category.filter(|s| !s.trim().is_empty()).or_else(|| query.filter(|s| !s.trim().is_empty())) { a.extend(["--category".into(), c.into()]); } a.extend(["--limit".into(), limit.unwrap_or(100).to_string()]); a }
    }
}

pub fn route_upstream_args(name: &str, limit: u32) -> Vec<String> {
    vec!["nodes".into(), "upstream".into(), name.into(), "--limit".into(), limit.to_string()]
}
pub fn route_downstream_args(name: &str, limit: u32) -> Vec<String> {
    vec!["nodes".into(), "downstream".into(), name.into(), "--limit".into(), limit.to_string()]
}
/// `path` has no --limit: --max-depth/--max-paths/--exact|--loose only.
pub fn route_path_args(from_type: &str, to_type: &str, max_depth: u32, max_paths: u32, exact: bool) -> Vec<String> {
    vec!["nodes".into(), "path".into(), from_type.into(), to_type.into(),
        "--max-depth".into(), max_depth.to_string(), "--max-paths".into(), max_paths.to_string(),
        if exact { "--exact".into() } else { "--loose".into() }]
}
pub fn catalog_types_args(limit: Option<u32>) -> Vec<String> {
    let mut a = vec!["nodes".into(), "types".into()];
    if let Some(l) = limit { a.extend(["--limit".into(), l.to_string()]); }
    a
}
pub fn catalog_categories_args(prefix: Option<&str>, limit: Option<u32>) -> Vec<String> {
    let mut a = vec!["nodes".into(), "categories".into()];
    if let Some(p) = prefix.filter(|s| !s.trim().is_empty()) { a.extend(["--prefix".into(), p.into()]); }
    if let Some(l) = limit { a.extend(["--limit".into(), l.to_string()]); }
    a
}
pub fn node_lookup_args(name: &str) -> Vec<String> { vec!["nodes".into(), "show".into(), name.into()] }

/// Resolve a friendly name against one `/object_info` fetch: exact class,
/// then display name (case-insensitive), then `search_aliases`
/// (case-insensitive). Returns the first stage with hits.
pub fn resolve_alias(info: &Value, query: &str) -> Value {
    let q = query.trim();
    let entries: Vec<(&str, &Value)> = info.as_object().map(|o| o.iter().map(|(k, v)| (k.as_str(), v)).collect()).unwrap_or_default();
    let mut stage = |via: &str, pred: &dyn Fn(&str, &Value) -> bool| -> Value {
        let hits: Vec<Value> = entries.iter().filter(|(k, v)| pred(k, v))
            .map(|(k, v)| json!({"class": k, "display_name": v.get("display_name").and_then(Value::as_str).unwrap_or(""), "matched_via": via}))
            .collect();
        if hits.is_empty() { return Value::Null; }
        let first = hits[0].clone();
        json!({"query": q, "class": first["class"], "display_name": first["display_name"], "matched_via": via, "candidates": hits})
    };
    let v = stage("exact_class", &|k, _| k == q); if !v.is_null() { return v; }
    let v = stage("display_name", &|_, v| v.get("display_name").and_then(Value::as_str).is_some_and(|d| d.eq_ignore_ascii_case(q))); if !v.is_null() { return v; }
    let alias = stage("search_aliases", &|_, v| v.get("search_aliases").and_then(Value::as_array).is_some_and(|a| a.iter().filter_map(Value::as_str).any(|x| x.eq_ignore_ascii_case(q))));
    if alias.is_null() { json!({"query": q, "class": Value::Null, "display_name": Value::Null, "matched_via": Value::Null, "candidates": []}) } else { alias }
}

pub fn workflow_slots_args(file: &str) -> Vec<String> { vec!["workflow".into(), "slots".into(), file.into()] }

/// In-place edit: deliberately NO `--stdout`. The file on disk is the result.
pub fn set_slot_args(file: &str, edits: &[(String, Value)]) -> Vec<String> {
    let mut a = vec!["workflow".into(), "set-slot".into(), file.into()];
    for (addr, v) in edits {
        let value = match v { Value::String(s) => s.clone(), other => serde_json::to_string(other).unwrap_or_default() };
        a.push(format!("{addr}={value}"));
    }
    a
}

pub fn vary_args(file: &str, count: u32, slot: Option<&str>) -> Vec<String> {
    let mut a = vec!["workflow".into(), "vary".into(), file.into(), "--count".into(), count.to_string()];
    if let Some(s) = slot { a.extend(["--slot".into(), s.into()]); }
    a
}

pub fn validate_args(file: &str) -> Vec<String> { vec!["workflow".into(), "validate".into(), "--workflow".into(), file.into()] }
pub fn free_args(unload: bool, free_memory: bool) -> Vec<String> {
    let mut a = vec!["free".into()];
    if !unload { a.push("--no-unload-models".into()); }
    if free_memory { a.push("--free-memory".into()); }
    a
}
pub fn logs_args(tail: u32, port: Option<u16>) -> Vec<String> {
    let mut a = vec!["logs".into(), "--tail".into(), tail.to_string()];
    if let Some(p) = port { a.extend(["--port".into(), p.to_string()]); }
    a
}
pub fn upload_args(paths: &[String], overwrite: bool) -> Vec<String> {
    let mut a = vec!["upload".into()];
    for p in paths { a.push(p.clone()); }
    if overwrite { a.push("--overwrite".into()); }
    a
}
pub fn download_model_args(url: &str, relative_path: Option<&str>, filename: Option<&str>, background: bool) -> Vec<String> {
    let mut a = vec!["model".into(), "download".into(), "--url".into(), url.into()];
    if let Some(r) = relative_path { a.extend(["--relative-path".into(), r.into()]); }
    if let Some(f) = filename { a.extend(["--filename".into(), f.into()]); }
    if background { a.push("--background".into()); }
    a
}
pub fn models_search_args(query: Option<&str>, folder: Option<&str>, limit: Option<u32>) -> Vec<String> {
    let mut a = vec!["models".into(), "search".into(), "--where".into(), "local".into()];
    if let Some(q) = query.filter(|s| !s.trim().is_empty()) { a.extend(["--text".into(), q.into()]); }
    if let Some(f) = folder.filter(|s| !s.trim().is_empty()) { a.extend(["--type".into(), f.into()]); }
    if let Some(l) = limit { a.extend(["--limit".into(), l.to_string()]); }
    a
}
// ---------- layer 2: auth / models / health / watch / render / nodes / cloud ----------

/// `~/.config/comfy-cli/secrets.json` — the one place a key lives.
pub fn secrets_file() -> std::path::PathBuf {
    std::env::var_os("HOME").map(|h| Path::new(&h).join(".config/comfy-cli/secrets.json"))
        .unwrap_or_else(|| Path::new(".config/comfy-cli/secrets.json").to_path_buf())
}
/// Read `providers.<provider>.key` from a secrets file (format written by
/// `comfy auth set`: {"providers": {"huggingface": {"key": ..., ...}}}).
pub fn read_stored_key_at(path: &Path, provider: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    v.get("providers")?.get(provider)?.get("key")?.as_str().map(str::trim).filter(|k| !k.is_empty()).map(str::to_owned)
}
pub fn stored_key(provider: &str) -> Option<String> { read_stored_key_at(&secrets_file(), provider) }
/// Resolution order for Civitai: env first, then `comfy auth`.
pub fn civitai_api_key() -> Option<String> {
    std::env::var("CIVITAI_API_KEY").ok().filter(|k| !k.trim().is_empty()).or_else(|| stored_key("civitai"))
}
/// Resolution order for HuggingFace: per-call arg, env, then `comfy auth`.
pub fn hf_token(arg: Option<&str>) -> Option<String> {
    arg.map(str::trim).filter(|k| !k.is_empty()).map(str::to_owned)
        .or_else(|| std::env::var("HF_TOKEN").ok().filter(|k| !k.trim().is_empty()))
        .or_else(|| stored_key("huggingface"))
}

pub fn auth_args(action: &str, provider: Option<&str>, key: Option<&str>) -> Vec<String> {
    match action {
        "set" => vec!["auth".into(), "set".into(), provider.unwrap_or_default().into(), "--key".into(), key.unwrap_or_default().into()],
        "remove" => vec!["auth".into(), "remove".into(), provider.unwrap_or_default().into()],
        _ => vec!["auth".into(), "list".into()],
    }
}
pub fn models_list_folders_args() -> Vec<String> { vec!["models".into(), "list-folders".into()] }
pub fn models_list_folder_args(folder: &str) -> Vec<String> { vec!["models".into(), "list-folder".into(), folder.into()] }
pub fn model_downloads_args() -> Vec<String> { vec!["model".into(), "downloads".into()] }
pub fn model_download_status_args(id: &str) -> Vec<String> { vec!["model".into(), "download-status".into(), id.into()] }
pub fn model_download_cancel_args(id: &str) -> Vec<String> { vec!["model".into(), "download-cancel".into(), id.into()] }
pub fn model_remove_args(names: &[String], confirm: bool) -> Vec<String> {
    let mut a = vec!["model".into(), "remove".into(), "--model-names".into(), names.join(" ")];
    if confirm { a.push("--confirm".into()); }
    a
}
pub fn knowledge_status_args() -> Vec<String> { vec!["knowledge".into(), "status".into()] }
/// `--json-stream` first: NDJSON events, final line is the envelope.
pub fn job_watch_args(prompt_id: &str, timeout: u32) -> Vec<String> {
    vec!["--json-stream".into(), "jobs".into(), "watch".into(), prompt_id.into(), "--timeout".into(), timeout.to_string(), "--where".into(), "local".into()]
}
pub fn quick_render_args(prompt: &str, wait: bool, timeout: Option<u32>) -> Vec<String> {
    let mut a = vec!["run".into(), "--prompt".into(), prompt.into()];
    if wait { a.push("--wait".into()); }
    if let Some(t) = timeout { a.extend(["--timeout".into(), t.to_string()]); }
    a.extend(["--where".into(), "local".into()]);
    a
}
pub fn preview_args(file: &str, out: Option<&str>, width: Option<u32>, grid: Option<&str>) -> Vec<String> {
    let mut a = vec!["preview".into(), file.into()];
    if let Some(o) = out { a.extend(["-o".into(), o.into()]); }
    if let Some(w) = width { a.extend(["--width".into(), w.to_string()]); }
    if let Some(g) = grid { a.extend(["--grid".into(), g.into()]); }
    a
}
pub fn node_show_args(state: &str) -> Vec<String> { vec!["node".into(), "show".into(), state.into()] }
pub fn node_mutate_args(action: &str, nodes: &[String]) -> Vec<String> {
    let mut a = vec!["node".into(), action.into()];
    a.extend(nodes.iter().cloned());
    a
}
pub fn node_save_snapshot_args(output: Option<&str>) -> Vec<String> {
    let mut a = vec!["node".into(), "save-snapshot".into()];
    if let Some(o) = output { a.extend(["--output".into(), o.into()]); }
    a
}
pub fn node_restore_snapshot_args(path: &str) -> Vec<String> { vec!["node".into(), "restore-snapshot".into(), path.into()] }
pub fn cloud_args(action: &str) -> Vec<String> { vec!["cloud".into(), action.into()] }
pub fn discover_args() -> Vec<String> { vec!["discover".into()] }

/// Last line that parses as JSON (e.g. `comfy outdated` prints warnings to
/// stdout before the envelope).
pub fn parse_last_json(text: &str) -> Option<Value> {
    text.lines().rev().find_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
}

/// Parse `comfy node show <state>` text rows:
/// `[    ENABLED    ]  Display Name   pack-id   (author: X   ) [1.2.3]`
/// Returns capped rows; non-row header lines are skipped.
pub fn parse_node_show(text: &str, limit: usize) -> Value {
    let mut rows = Vec::new();
    let mut total = 0usize;
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with('[') || !line.contains(']') { continue; }
        let Some(end) = line.find(']') else { continue };
        let state = line[1..end].trim().to_owned();
        let rest = line[end + 1..].trim();
        if rest.is_empty() { continue; }
        total += 1;
        if rows.len() >= limit { continue; }
        let (body, version) = match rest.rfind(" [") {
            Some(i) if rest.ends_with(']') => (&rest[..i], rest[i + 2..rest.len() - 1].to_owned()),
            _ => (rest, String::new()),
        };
        let (head, author) = match body.find("(author:") {
            Some(i) => (&body[..i], body[i + "(author:".len()..].trim().trim_end_matches(')').trim().to_owned()),
            None => (body, String::new()),
        };
        let head = head.trim();
        let (name, id) = match head.rfind(char::is_whitespace) {
            Some(i) => (head[..i].trim().to_owned(), head[i..].trim().to_owned()),
            None => (String::new(), head.to_owned()),
        };
        rows.push(json!({"state": state, "name": name, "id": id, "author": author, "version": version}));
    }
    json!({"rows": rows, "shown": rows.len(), "total": total, "truncated": total > rows.len()})
}

pub fn object_info_args(class: Option<&str>) -> Vec<String> {
    // Direct HTTP is used for object_info in mcp.rs; this builder is kept for
    // the `comfy nodes show` fallback path (single class only).
    vec!["nodes".into(), "show".into(), class.unwrap_or_default().into()]
}

/// Interpret a `templates check` envelope payload. Runnable iff the payload
/// says so, or it lists no missing models. Used as the mandatory gate before
/// `run_template`.
pub fn is_runnable(payload: &Value) -> bool {
    if let Some(b) = payload.get("runnable").and_then(Value::as_bool) { return b; }
    if let Some(b) = payload.get("ok").and_then(Value::as_bool) {
        // `ok` alone is only meaningful together with a missing-models list.
        if payload.get("missing").and_then(Value::as_array).is_some() {
            return b && payload["missing"].as_array().is_some_and(Vec::is_empty);
        }
        return b;
    }
    payload.get("missing").and_then(Value::as_array).is_some_and(Vec::is_empty)
        && payload.get("present").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
}

pub fn validate_workflow_file(path: &Path) -> Result<()> {
    if !path.is_file() { bail!("workflow file not found: {}", path.display()); }
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    serde_json::from_str::<Value>(&text).map_err(|e| anyhow!("workflow is not valid JSON: {e}"))?;
    Ok(())
}

pub fn write_workflow_file(path: &Path, value: &Value) -> Result<()> {
    if let Some(parent) = path.parent() { std::fs::create_dir_all(parent)?; }
    std::fs::write(path, serde_json::to_string_pretty(value)?)?;
    Ok(())
}

pub fn slot_address_is_safe(addr: &str) -> bool {
    !addr.is_empty() && !addr.contains('\0') && !addr.starts_with('-') && addr.chars().all(|c| !c.is_control())
}

pub fn _unused_os(_: OsString) {}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn launch_uses_background_and_port_8188() {
        let a = launch_args(&[]);
        assert_eq!(a, vec!["launch", "--background", "--", "--port", "8188"]);
        let a = launch_args(&["--listen".into(), "127.0.0.1".into()]);
        assert_eq!(&a[a.len() - 2..], ["--listen", "127.0.0.1"]);
    }
    #[test]
    fn run_and_job_args() {
        assert!(run_workflow_args("w.json", true, Some(60)).contains(&"--wait".to_owned()));
        assert_eq!(job_args("status", Some("abc"), None), vec!["jobs", "status", "abc"]);
        assert_eq!(job_args("queue", None, None), vec!["jobs", "ls"]);
        assert_eq!(fetch_outputs_args("id", Some("/out")), vec!["download", "id", "--out-dir", "/out"]);
    }
    #[test]
    fn set_slot_is_in_place_and_encodes_values() {
        let a = set_slot_args("wf.json", &[("6.text".into(), json!("a pony")), ("3.seed".into(), json!(42))]);
        assert!(!a.contains(&"--stdout".to_owned()), "set-slot must write the file, not stdout: {a:?}");
        assert!(a.contains(&"6.text=a pony".to_owned()));
        assert!(a.contains(&"3.seed=42".to_owned()));
        assert!(slot_address_is_safe("6.text"));
        assert!(!slot_address_is_safe("-bad"));
    }
    #[test]
    fn template_runnable_gate() {
        assert!(is_runnable(&json!({"runnable": true})));
        assert!(!is_runnable(&json!({"runnable": false, "missing": ["x.safetensors"]})));
        assert!(is_runnable(&json!({"ok": true, "missing": []})));
        assert!(!is_runnable(&json!({"ok": true, "missing": ["x"]})));
        assert!(!is_runnable(&json!({"ok": false})));
        let a = run_template_args("image_flux", &[("prompt".into(), json!("hi"))], true);
        assert!(a.contains(&"--allow-spend".to_owned()));
        assert!(a.contains(&"prompt=hi".to_owned()));
    }
    #[test]
    fn node_browser_builders() {
        // ls: bare call caps at 100; category only from query/category.
        assert_eq!(nodes_args("ls", None, None, None, None), vec!["nodes", "ls", "--limit", "100"]);
        assert_eq!(nodes_args("ls", None, Some("sampling/*"), Some(5), None), vec!["nodes", "ls", "--category", "sampling/*", "--limit", "5"]);
        assert_eq!(nodes_args("ls", None, Some("q"), None, Some("loaders*")), vec!["nodes", "ls", "--category", "loaders*", "--limit", "100"]);
        assert_eq!(route_upstream_args("KSampler", 20), vec!["nodes", "upstream", "KSampler", "--limit", "20"]);
        assert_eq!(route_downstream_args("CheckpointLoaderSimple", 100), vec!["nodes", "downstream", "CheckpointLoaderSimple", "--limit", "100"]);
        let p = route_path_args("MODEL", "IMAGE", 6, 10, true);
        assert_eq!(p, vec!["nodes", "path", "MODEL", "IMAGE", "--max-depth", "6", "--max-paths", "10", "--exact"]);
        assert!(!p.contains(&"--limit".to_owned()));
        assert!(route_path_args("MODEL", "IMAGE", 2, 1, false).contains(&"--loose".to_owned()));
        assert_eq!(catalog_types_args(Some(25)), vec!["nodes", "types", "--limit", "25"]);
        assert_eq!(catalog_categories_args(Some("sampling"), None), vec!["nodes", "categories", "--prefix", "sampling"]);
        assert_eq!(catalog_categories_args(None, None), vec!["nodes", "categories"]);
        assert_eq!(node_lookup_args("KSampler"), vec!["nodes", "show", "KSampler"]);
    }
    #[test]
    fn resolve_alias_order() {
        let info = json!({"CheckpointLoaderSimple": {"display_name": "Load Checkpoint", "search_aliases": ["load checkpoint", "ckpt"]}, "KSampler": {"display_name": "KSampler", "search_aliases": ["sampler"]}});
        assert_eq!(resolve_alias(&info, "KSampler")["matched_via"], "exact_class");
        assert_eq!(resolve_alias(&info, "Load Checkpoint")["class"], "CheckpointLoaderSimple");
        assert_eq!(resolve_alias(&info, "load checkpoint")["matched_via"], "display_name"); // display beats alias
        assert_eq!(resolve_alias(&info, "ckpt")["matched_via"], "search_aliases");
        assert_eq!(resolve_alias(&info, "nope")["class"], Value::Null);
    }
    #[test]
    fn layer2_builders() {
        assert_eq!(auth_args("set", Some("huggingface"), Some("k")), vec!["auth", "set", "huggingface", "--key", "k"]);
        assert_eq!(auth_args("list", None, None), vec!["auth", "list"]);
        assert_eq!(models_list_folder_args("checkpoints"), vec!["models", "list-folder", "checkpoints"]);
        assert_eq!(model_remove_args(&["a.safetensors".into(), "b.safetensors".into()], true), vec!["model", "remove", "--model-names", "a.safetensors b.safetensors", "--confirm"]);
        assert_eq!(job_watch_args("pid", 30)[0], "--json-stream");
        assert!(quick_render_args("a cat", false, None).contains(&"--prompt".to_owned()));
        assert_eq!(preview_args("x.png", None, Some(480), None), vec!["preview", "x.png", "--width", "480"]);
        assert_eq!(cloud_args("whoami"), vec!["cloud", "whoami"]);
        assert_eq!(node_mutate_args("install", &["gguf".into()]), vec!["node", "install", "gguf"]);
    }
    #[test]
    fn layer2_parsers() {
        let text = "Warning: license\n{\"ok\": true, \"data\": {\"core\": {}}}";
        assert_eq!(parse_last_json(text).unwrap()["ok"], true);
        assert!(parse_last_json("no json").is_none());
        let rows = parse_node_show("Execute from: /x\n[    ENABLED    ]  ComfyUI GGUF (molbal's fork)  comfyui-gguf-reboot  (author: molbal   ) [nightly]\n[ NOT INSTALLED ]  Foo Bar  foo-bar  (author: Unclaimed   ) [1.0.0]", 10);
        assert_eq!(rows["total"], 2);
        assert_eq!(rows["rows"][0]["id"], "comfyui-gguf-reboot");
        assert_eq!(rows["rows"][0]["state"], "ENABLED");
        assert_eq!(rows["rows"][0]["version"], "nightly");
        let capped = parse_node_show("[ ENABLED ] A a (author: X) [1]\n[ ENABLED ] B b (author: Y) [2]", 1);
        assert_eq!(capped["shown"], 1);
        assert_eq!(capped["truncated"], true);
    }
    #[test]
    fn stored_key_reads_secrets_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("secrets.json");
        std::fs::write(&p, r#"{"providers": {"huggingface": {"key": "HF-1", "updated_at": "x"}, "civitai": {"key": "CV-2"}}}"#).unwrap();
        assert_eq!(read_stored_key_at(&p, "huggingface").as_deref(), Some("HF-1"));
        assert_eq!(read_stored_key_at(&p, "civitai").as_deref(), Some("CV-2"));
        assert_eq!(read_stored_key_at(&p, "nope"), None);
    }
    #[test]
    fn hf_token_arg_wins() {
        assert_eq!(hf_token(Some("ARG")).as_deref(), Some("ARG"));
        assert_eq!(hf_token(Some("  ")), hf_token(None)); // blank arg falls through
    }
    #[test]
    fn misc_builders() {
        assert!(free_args(true, true).contains(&"--free-memory".to_owned()));
        assert!(free_args(false, false).contains(&"--no-unload-models".to_owned()));
        assert_eq!(validate_args("w.json"), vec!["workflow", "validate", "--workflow", "w.json"]);
        assert!(models_search_args(Some("flux"), Some("lora"), Some(5)).contains(&"--type".to_owned()));
    }
}