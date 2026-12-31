//! Civitai CLI: pure arg builders, the vendored PE32+ `civitai.exe`, and an
//! extensionless shim for Linux (no Linux binary is published upstream).
//! Resolution order: a `civitai` on PATH (extensionless, native) wins; else
//! the shim in `<data_dir>/bin/civitai` wrapping the extracted .exe via wine
//! when wine is present, else invoking the .exe directly.

use anyhow::{bail, Context, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{ffi::OsString, fs, path::{Path, PathBuf}};

pub const CIVITAI_VERSION: &str = "0.1.102";
const CIVITAI_EXE: &[u8] = include_bytes!("../vendor/civitai/civitai.exe");
pub const CIVITAI_LICENSE: &str = include_str!("../vendor/civitai/LICENSE");

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DownloadRequest {
    pub model_id: Option<u64>,
    pub version_id: Option<u64>,
    pub file: Option<String>,
    #[serde(default)]
    pub all: bool,
    pub target_dir: Option<PathBuf>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub dry_run: bool,
    pub for_base: Option<String>,
}

impl DownloadRequest {
    pub fn validate(&self) -> Result<()> {
        match (self.model_id, self.version_id) {
            (Some(1..), None) | (None, Some(1..)) => {}
            (Some(0), None) => bail!("model_id must be greater than zero"),
            (None, Some(0)) => bail!("version_id must be greater than zero"),
            _ => bail!("exactly one of model_id or version_id must be supplied"),
        }
        if self.file.is_some() && self.all { bail!("file and all are mutually exclusive"); }
        if let Some(f) = &self.file { validate_text("file", f)?; }
        if let Some(f) = &self.for_base { validate_text("for_base", f)?; }
        if let Some(t) = &self.target_dir {
            if t.as_os_str().is_empty() { bail!("target_dir cannot be empty"); }
            if !t.is_absolute() { bail!("target_dir must be absolute"); }
        }
        Ok(())
    }

    /// `civitai --no-update-check download ...` (after the program name).
    pub fn build_download_args(&self, auto_comfy_root: Option<&Path>) -> Result<Vec<OsString>> {
        self.validate()?;
        let mut args = vec![OsString::from("--no-update-check"), OsString::from("download")];
        if let Some(id) = self.model_id { push(&mut args, "--model", id.to_string()); }
        if let Some(id) = self.version_id { push(&mut args, "--version", id.to_string()); }
        if let Some(f) = &self.file { push(&mut args, "--file", f.clone()); }
        else if self.all { args.push(OsString::from("--all")); }
        if let Some(t) = &self.target_dir {
            args.push(OsString::from("--out-dir")); args.push(t.as_os_str().to_owned());
        } else {
            let root = auto_comfy_root.ok_or_else(|| anyhow::anyhow!("target_dir is required when no ComfyUI root was discovered"))?;
            if !root.is_absolute() { bail!("discovered ComfyUI root must be absolute"); }
            args.extend([OsString::from("--layout"), OsString::from("comfyui"), OsString::from("--root"), root.as_os_str().to_owned()]);
        }
        if let Some(b) = &self.for_base { push(&mut args, "--for-base", b.clone()); }
        if self.force { args.push(OsString::from("--force")); }
        if self.dry_run { args.push(OsString::from("--dry-run")); }
        Ok(args)
    }
}

fn validate_text(name: &str, v: &str) -> Result<()> {
    let v = v.trim();
    if v.is_empty() { bail!("{name} cannot be empty"); }
    if v.chars().any(char::is_control) { bail!("{name} cannot contain control characters"); }
    if v.starts_with('-') { bail!("{name} cannot begin with '-'"); }
    Ok(())
}
fn push(args: &mut Vec<OsString>, flag: &str, value: impl AsRef<std::ffi::OsStr>) {
    args.push(OsString::from(flag)); args.push(value.as_ref().to_owned());
}

/// `civitai --no-update-check models search --query ... [--json]`
pub fn search_args(query: &str, model_type: Option<&str>, base_model: Option<&str>, limit: u32, cursor: Option<&str>, nsfw: bool, json: bool) -> Result<Vec<OsString>> {
    validate_text("query", query)?;
    if let Some(t) = model_type { validate_text("type", t)?; }
    let limit = limit.clamp(1, 100);
    let mut a = vec![OsString::from("--no-update-check"), OsString::from("models"), OsString::from("search"),
        OsString::from("--query"), OsString::from(query), OsString::from("--limit"), OsString::from(limit.to_string())];
    if let Some(t) = model_type { push(&mut a, "--type", t); }
    if let Some(b) = base_model { push(&mut a, "--base-model", b); }
    if let Some(c) = cursor { push(&mut a, "--cursor", c); }
    if nsfw { a.push(OsString::from("--nsfw")); }
    if json { a.push(OsString::from("--json")); }
    Ok(a)
}

/// `models get <id>` / `model-versions get <id>` (after the program name).
pub fn get_args(kind: &str, id: u64, json: bool) -> Result<Vec<OsString>> {
    if id == 0 { bail!("id must be greater than zero"); }
    let sub = match kind { "model" => "models", "version" => "model-versions", _ => bail!("kind must be model or version") };
    let mut a = vec![OsString::from("--no-update-check"), OsString::from(sub), OsString::from("get"), OsString::from(id.to_string())];
    if json { a.push(OsString::from("--json")); }
    Ok(a)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProgram { pub program: PathBuf, pub prefix_args: Vec<PathBuf> }

/// Pure resolution: first PATH entry containing a file named exactly
/// `civitai` (extensionless) wins; otherwise the shim/exe in `bin_dir`.
/// `has_wine` only affects the shim's interpreter line.
pub fn resolve_program(path_entries: &[PathBuf], bin_dir: &Path, has_wine: bool) -> ResolvedProgram {
    for dir in path_entries {
        let cand = dir.join("civitai");
        if cand.is_file() { return ResolvedProgram { program: cand, prefix_args: vec![] }; }
    }
    let exe = bin_dir.join(format!("civitai-{CIVITAI_VERSION}.exe"));
    if has_wine && exe.is_file() {
        // The shim is the single entry point for the .exe path.
        return ResolvedProgram { program: bin_dir.join("civitai"), prefix_args: vec![] };
    }
    ResolvedProgram { program: exe, prefix_args: vec![] }
}

pub fn has_wine_on_path() -> bool {
    std::env::var_os("PATH").map(|p| std::env::split_paths(&p).any(|d| d.join("wine").is_file())).unwrap_or(false)
}

/// Extract the vendored .exe and write the extensionless `civitai` shim.
/// The shim delegates to wine when available, else runs the .exe directly
/// (which fails clearly on a bare Linux install with no wine).
pub fn ensure_bundled_civitai(data_dir: &Path) -> Result<PathBuf> {
    let bin_dir = data_dir.join("bin");
    fs::create_dir_all(&bin_dir).context("create civitai bin dir")?;
    let exe = bin_dir.join(format!("civitai-{CIVITAI_VERSION}.exe"));
    if fs::read(&exe).map(|b| b != CIVITAI_EXE).unwrap_or(true) {
        fs::write(&exe, CIVITAI_EXE)?;
    }
    let shim = bin_dir.join("civitai");
    let script = if has_wine_on_path() {
        format!("#!/bin/sh\nexec wine \"{}\" \"$@\"\n", exe.display())
    } else {
        format!("#!/bin/sh\nexec \"{}\" \"$@\"\n", exe.display())
    };
    if fs::read_to_string(&shim).map(|s| s != script).unwrap_or(true) {
        fs::write(&shim, script)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&shim, fs::Permissions::from_mode(0o755));
        let _ = fs::set_permissions(&exe, fs::Permissions::from_mode(0o755));
    }
    Ok(shim)
}

pub fn resolve_civitai(data_dir: &Path) -> Result<ResolvedProgram> {
    ensure_bundled_civitai(data_dir)?;
    let entries: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    Ok(resolve_program(&entries, &data_dir.join("bin"), has_wine_on_path()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn download_args_model_and_version() {
        let r = DownloadRequest { model_id: Some(42), version_id: None, file: None, all: false, target_dir: Some(PathBuf::from("/models")), force: true, dry_run: false, for_base: None };
        let a = r.build_download_args(None).unwrap();
        let s: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert_eq!(&s[..2], ["--no-update-check", "download"]);
        assert!(s.windows(2).any(|w| w == ["--model", "42"]));
        assert!(s.windows(2).any(|w| w == ["--out-dir", "/models"]));
        assert!(s.contains(&"--force".to_owned()));
        let bad = DownloadRequest { model_id: Some(1), version_id: Some(2), ..r.clone() };
        assert!(bad.build_download_args(None).is_err());
        let no_target = DownloadRequest { target_dir: None, ..r.clone() }; let root = no_target.build_download_args(Some(Path::new("/comfy"))).unwrap();
        assert!(root.iter().any(|x| x == &OsString::from("comfyui")) && root.iter().any(|x| x == &OsString::from("--root")));
    }
    #[test]
    fn search_and_get_args() {
        let a = search_args("pony", Some("LORA"), None, 20, None, false, true).unwrap();
        let s: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert!(s.contains(&"--json".to_owned()));
        assert!(s.windows(2).any(|w| w == ["--type", "LORA"]));
        assert!(search_args("", None, None, 5, None, false, false).is_err());
        assert_eq!(get_args("version", 7, true).unwrap().iter().map(|x| x.to_string_lossy().into_owned()).collect::<Vec<_>>(),
            vec!["--no-update-check", "model-versions", "get", "7", "--json"]);
        assert!(get_args("model", 0, true).is_err());
    }
    #[test]
    fn path_civitai_wins_over_shim() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("civitai"), "#!/bin/sh\n").unwrap();
        let r = resolve_program(&[dir.path().to_path_buf()], Path::new("/nonexistent-bin"), false);
        assert_eq!(r.program, dir.path().join("civitai"));
        let r2 = resolve_program(&[], Path::new("/bin"), true);
        assert_eq!(r2.program, PathBuf::from("/bin/civitai-0.1.102.exe"));
    }
    #[test]
    fn shim_extracts_exe_and_is_extensionless() {
        let dir = tempfile::tempdir().unwrap();
        let shim = ensure_bundled_civitai(dir.path()).unwrap();
        assert!(shim.is_file() && shim.extension().is_none());
        assert!(dir.path().join(format!("bin/civitai-{CIVITAI_VERSION}.exe")).is_file());
        assert_eq!(fs::metadata(dir.path().join(format!("bin/civitai-{CIVITAI_VERSION}.exe"))).unwrap().len(), CIVITAI_EXE.len() as u64);
    }
}