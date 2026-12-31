# SIVA — ComfyUI MCP

One MCP server for ComfyUI, in two identical faces. **SIVA** (Shared Inference
& Visual Automation) gives any MCP client one headless entry point: run
workflows, search Civitai and HuggingFace, download models, inspect nodes, and
troubleshoot — no GUI, no tray, no panel. Only the ComfyUI backend on `:8188`
needs to be up.

The **Blood** port (`blood/`) is the default — same 52 tools, 773 KB binary,
1.5 s clean build. The **Rust** build (`src/`) is the reference. See
`docs/blood-comparison.md` for the measured numbers and the one-line switch.

It consolidates two proven faces into one binary:

- **artokun/comfyui-mcp** (Node) — workflows, jobs, outputs, templates, nodes,
  workflow slots, `download_model`.
- **vavilonska/comfyui-mcp-bridge** (Rust) — `server_status`, `comfyui_discover`,
  and the Civitai CLI tools.

Neither is vendored here (only `vendor/civitai/civitai.exe` + its LICENSE are).

## Install (60 seconds)

Prerequisites: Blood (`~/.blood/toolchains/v0.0.28/blood`) or Rust (1.101+),
`comfy` CLI 1.18, a running ComfyUI backend on `:8188`, and `wine` (optional,
for the vendored Civitai CLI).

```sh
git clone https://github.com/Sharkelot/siva.git
cd siva
cd blood && ~/.blood/toolchains/v0.0.28/blood check && ~/.blood/toolchains/v0.0.28/blood test
~/.blood/toolchains/v0.0.28/blood build -o siva
```

Rust reference, same tools:

```sh
cargo build --release --locked
cargo test --locked
```

Then point your MCP client at the binary:

```json
{
  "mcpServers": {
    "siva": {
      "command": "/path/to/siva/blood/siva",
      "env": {
        "COMFY_LOCAL_URL": "http://127.0.0.1:8188",
        "COMFY_WHERE": "local"
      }
    }
  }
}
```

Or run it as a service:

```sh
./blood/siva --http --bind 127.0.0.1:8765
# curl http://127.0.0.1:8765/health
```

Or install the systemd unit:

```sh
cp comfy-unified.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now comfy-unified.service
```

## Quick start

1. Start the backend: `comfy launch --background -- --port 8188` (or use the
   `launch_comfyui` tool).
2. Call `server_info` — it reports the backend version, queue, and GPU.
3. `civitai_search_models` / `hf_search_models` → `civitai_plan_download` /
   `hf_download_model` → verify with `list_local_models` / `object_info`.
4. `run_workflow` (wait=false) → `job(action=wait)` → `fetch_outputs`.

## Tools (52)

Server/core: `server_info`, `launch_comfyui`, `run_workflow`, `job`,
`fetch_outputs`, `system_stats`, `free_vram`, `get_logs`, `upload_file`.

Workflow authoring: `validate_workflow`, `list_workflow_slots`,
`set_workflow_slot` (in place, never `--stdout`), `vary_workflow`,
`list_workflow_notes`, `create_workflow`.

Templates: `search_templates`, `get_template`, `fetch_template` (writes file),
`check_template`, `run_template` (mandatory runnability check first).

Nodes/models: `nodes`, `get_node_info`, `object_info`, `search_models`,
`list_local_models`, `download_model`.

Node browser (live `comfy nodes`): `node_route` (upstream|downstream with
`--limit` only, default 20 cap 100; `path` from_type → to_type with
`--max-depth`/`--max-paths`/`--exact|--loose`, no `--limit`),
`node_catalog` (`types` ranked by connectivity, `--limit` default 25;
`categories` with `prefix`, counts per category, 851 total),
`node_lookup` (one class via `nodes show`), `node_aliases` (friendly name /
alias / display name → class from one cached `/object_info` fetch: exact
class, then display name, then `search_aliases`). `nodes(action=ls)` caps
at 100 rows by default and filters by `--category`.

Bridge: `server_status`, `comfyui_discover`, `civitai_search_models`,
`civitai_get_model`, `civitai_get_version`, `civitai_plan_download`,
`civitai_download` (UUID, poll separately), `civitai_download_status`,
`civitai_downloads_list`, `civitai_download_cancel`.

New: `hf_search_models`, `hf_download_model` (hub API; gated 401 named;
lands in `~/ComfyUI-Shared/models/<folder>`; verified via
`/object_info/<Loader>`), `troubleshoot` (queue + system_stats +
object_info expected-node diff).

Layer 2: `auth_keys` (`comfy auth list|set|remove`; the only place a key
lives), `model_library` (folders / folder listing / downloads /
status / cancel / confirmed remove — `model list` is a table, not JSON),
`health_check` (`outdated` + `knowledge status`), `job_watch`
(`--json-stream` events, capped), `quick_render` (`comfy run --prompt`,
bundled default) + `preview`, `node_ops` (text rows parsed; mutations
owner-gated by `confirm`, restart required), `cloud_status`
(whoami/status/logout, read-only), `discover` (full CLI surface, capped).

## API keys

Both binaries take the same keys, no restart needed:

| Key | Where | Effect |
|---|---|---|
| `HF_TOKEN` (or `token` argument) | per-call arg, then env, then `comfy auth` (`huggingface`) | HuggingFace `Authorization: Bearer`. Without it gated repos return 401 naming the token; with a valid token they return 403 until the repo licence is accepted on the account. |
| `CIVITAI_API_KEY` | env, then `comfy auth` (`civitai`) | Passed through to the vendored Civitai CLI. Without it, `models search` still works (public, no auth); `download`/`plan` show `auth: required` until set. |

`auth_keys` (`comfy auth`) writes `~/.config/comfy-cli/secrets.json` — the
only place a key should live. The CLI redacts keys as `***`; the tools
never echo them back.

HF search works with no key. Set the keys once in the server's environment:

```sh
export HF_TOKEN="$(vw run --env HF_TOKEN='huggingface.co' -- printenv HF_TOKEN)"
export CIVITAI_API_KEY="$(vw run --env CIVITAI_TOKEN='Civit AI' -- printenv CIVITAI_TOKEN)"
```

Then verify with `hf_search_models` and `civitai_search_models`.

## Civitai

No Linux binary is published upstream. `civitai` on PATH (extensionless)
wins; otherwise the vendored PE32+ `civitai.exe` (0.1.102) runs via an
extensionless `civitai` shim in `<data_dir>/bin/` (wine when present).
All calls use `--no-update-check` first. Downloads return a UUID — poll
`civitai_download_status` separately.

## Hermes

One `comfy-unified` entry in each of `research-goblin`, `goblin-nsfw`,
`goblin-3d`, `tcg-goblin` (command = release binary,
`COMFY_LOCAL_URL=http://127.0.0.1:8188`, `COMFY_WHERE=local`,
timeout 900, lazy true). Verify with
`hermes -p <profile> mcp test comfy-unified`.

## Details

Headless by default: stdio MCP, no GUI/tray/panel/browser. Only the ComfyUI
backend on `:8188` needs to be up. `launch_comfyui` runs
`comfy launch --background -- --port 8188`; stop/restart/update are
owner-gated and deliberately not tools. rmcp `3` (caret; 3.17.1 at time of
writing, MCP 2026-07-28), tokio, axum.