# comfy-unified

One Rust MCP server for ComfyUI, replacing the two verified faces:

- **artokun/comfyui-mcp** (Node) — see `/home/coreys/.npm/_npx/28eae33d00f3f7f1/node_modules/comfyui-mcp` (v1.3.3; the Hermes-wired face was the Python `comfy-mcp` 0.10.0 in the ComfyUI venv). Workflows, jobs, outputs, templates, nodes, workflow slots, `download_model`.
- **vavilonska/comfyui-mcp-bridge** (Rust) — `/home/coreys/Projects/comfyui-mcp-bridge`. `server_status`, `comfyui_discover`, and the Civitai CLI tools.

Neither is vendored here (only `vendor/civitai/civitai.exe` + its LICENSE are, from the bridge).

## Run

Headless by default: stdio MCP, no GUI/tray/panel/browser. Only the ComfyUI
backend on `:8188` needs to be up.

```sh
cargo build --release --locked
cargo test --locked
# stdio (Hermes profiles):
COMFY_LOCAL_URL=http://127.0.0.1:8188 COMFY_WHERE=local ./target/release/comfy-unified
# optional HTTP (systemd):
./target/release/comfy-unified --http --bind 127.0.0.1:8765
```

rmcp `3` (caret; 3.17.1 at time of writing, MCP 2026-07-28), tokio, axum.
`launch_comfyui` runs `comfy launch --background -- --port 8188`.
stop/restart/update are owner-gated and deliberately not tools.

## Tools (39)

Server/core: `server_info`, `launch_comfyui`, `run_workflow`, `job`,
`fetch_outputs`, `system_stats`, `free_vram`, `get_logs`, `upload_file`.

Workflow authoring: `validate_workflow`, `list_workflow_slots`,
`set_workflow_slot` (in place, never `--stdout`), `vary_workflow`,
`list_workflow_notes`, `create_workflow`.

Templates: `search_templates`, `get_template`, `fetch_template` (writes file),
`check_template`, `run_template` (mandatory runnability check first).

Nodes/models: `nodes`, `get_node_info`, `object_info`,
`search_models`, `list_local_models`, `download_model`.

Bridge: `server_status`, `comfyui_discover`, `civitai_search_models`,
`civitai_get_model`, `civitai_get_version`, `civitai_plan_download`,
`civitai_download` (UUID, poll separately), `civitai_download_status`,
`civitai_downloads_list`, `civitai_download_cancel`.

New: `hf_search_models`, `hf_download_model` (hub API; gated 401 named;
lands in `~/ComfyUI-Shared/models/<folder>`; verified via
`/object_info/<Loader>`), `troubleshoot` (queue + system_stats +
object_info expected-node diff).

## Civitai

No Linux binary is published upstream. `civitai` on PATH (extensionless)
wins; otherwise the vendored PE32+ `civitai.exe` (0.1.102) runs via an
extensionless `civitai` shim in `<data_dir>/bin/` (wine when present).
All calls use `--no-update-check` first.

## systemd

`comfy-unified.service` (copy to `~/.config/systemd/user/`):

```sh
systemctl --user daemon-reload
systemctl --user enable --now comfy-unified.service
curl http://127.0.0.1:8765/health
```

## Hermes

One `comfy-unified` entry in each of `research-goblin`, `goblin-nsfw`,
`goblin-3d`, `tcg-goblin` (command = release binary,
`COMFY_LOCAL_URL=http://127.0.0.1:8188`, `COMFY_WHERE=local`,
timeout 900, lazy true). Verify with
`hermes -p <profile> mcp test comfy-unified`.