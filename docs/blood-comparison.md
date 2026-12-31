# SIVA in Blood — comparison with the Rust reference

The Rust binary (`src/`, `cargo build --release`) is the reference. The Blood
port lives in `blood/` (package `siva`, Blood 0.0.28) and implements the same
52 tools, the same headless stdio MCP default, the same `--http --bind
127.0.0.1:8765` mode, the same env (`COMFY_LOCAL_URL`, `COMFY_WHERE`), the same
canonical backend `:8188`, and the same launch line
`comfy launch --background -- --port 8188`. Layer 2 was added to both trees
together, so they stay at the same 52.

Build the Blood binary:

```sh
export PATH="$HOME/.blood/bin:$PATH"
cd blood
blood test            # 26 tests
blood check && blood lint
blood build -o siva   # gitignored; /siva in blood/.gitignore
```

`blood/siva` drops into the same MCP config as the Rust binary:

```json
{ "command": "/path/to/comfy-unified/blood/siva",
  "env": { "COMFY_LOCAL_URL": "http://127.0.0.1:8188", "COMFY_WHERE": "local" } }
```

## Measured (this machine, 2026-12-31, ComfyUI 0.50.0 on :8188)

| | Rust (reference) | Blood (`blood/`) |
|---|---|---|
| Clean build | `cargo build --release --locked`: **49.6 s** | `blood build -o siva`: **1.5 s** |
| Binary size | **20 MB** (stripped, LTO fat) | **773 KB** (stripped) |
| Idle RSS (initialize, stdio) | 6,092 KB | 2,824 KB |
| Tests | `cargo test --locked`: **24 passed** | `blood test`: **26 passed** |
| Edit → check | cold `cargo check`: 14.2 s; warm: 0.08 s | one-line edit: **0.013 s** (incremental store); `blood check`: ok |
| `tools/list` | 52 | 52 |
| `server_info` live | comfyui 0.50.0, queue present | comfyui 0.50.0, queue present |
| Hermes | `hermes -p research-goblin mcp test comfy-unified`: ✓ Connected, 52 tools (re-verify) | same, on `blood/siva`: ✓ Connected (592 ms), 43 tools (pre layer 2) |

**Decision (2026-12-31): Blood is the default.** Every Hermes profile
(`research-goblin`, `goblin-nsfw`, `goblin-3d`, `tcg-goblin`) and the
`comfy-unified.service` HTTP unit now point at `blood/siva` — verified with
`hermes -p <profile> mcp test comfy-unified` → 52 tools discovered on all four,
and `/health` → `siva 0.1.0` on :8765. The Rust binary stays as the reference
for rebuilds and a one-line fallback; switch back with
`sed` on the `command:` line (or `ExecStart`) in each profile's `config.yaml`
and `~/.config/systemd/user/comfy-unified.service`, then restart the service.

Both numbers are real: Blood's win is cold start, not warm check — a warm
`cargo check` (0.08 s) is in the same league as Blood's incremental check.
RAM was measured once each (VmRSS after `initialize`); treat it as indicative,
not precise. The Blood binary was built from a clean tree; the Rust timing is
after `cargo clean`.

## Equivalence evidence

- `tools/list` returns 52 tools from both binaries (same set; Rust sorts by
  name, Blood lists in registry order — see the verify scripts in the
  layer-2 report). Names match `README.md`.
- `server_info` against the live backend reports `comfyui_version 0.50.0` and
  a populated queue from both.
- `troubleshoot` on the Blood binary: `object_info_node_count: 4779`,
  `expected_nodes_missing: ["NoSuchNodeXYZ"]` (the planted bad node only).
- `set_workflow_slot` on a real frontend-format template wrote in place
  (`written_to_file: true`, value changed on disk, no `--stdout`).
- `check_template` / `run_template`: `image_flux2` reports
  `runnable: false` and `run_template` refuses before running — same verdict
  as the raw `comfy --json templates check image_flux2` (`missing-models`).
- `civitai_plan_download` (model 257749) and `civitai_download` run through
  the vendored PE32+ `civitai.exe` 0.1.102 shim (wine) with
  `--no-update-check`; the download returns a UUID and writes a job file.
- `hf_search_models` returns live hub results; `hf_download_model` lands in
  `~/ComfyUI-Shared/models/<folder>` and reports bytes/loader.
- `--http` on the Blood binary: `/health` → `siva 0.1.0`, `tools/list` → 52,
  `server_info` live. (Port 8765 was already held by the Rust service in the
  test, so the Blood server was exercised on 8766.)

## Typed effects (the experiment)

Pure builders (`cli.blood`, `url.blood`, `civitai.blood`) declare no `needs`
and are unit-tested in isolation. Boundary functions declare exactly what they
touch: `run_process` needs `{ std.sys.Process }`, the HTTP client needs
`{ std.sys.Net }`, file helpers need `{ std.sys.Fs }`, env reads need
`{ std.sys.Env }`, job ids need `{ std.sys.Clock }`. `main` wires
`provide { std.sys.Host }`-style layers; tests swap `std.sys.MemFs` /
`std.sys.Clock.Live`. That made the port's structure read like the Rust
split (pure arg builders vs. runners) with the services visible in the
signature instead of implied by `tokio`/`reqwest` imports.

## Gotchas (honest)

- **Pre-alpha churn.** Blood 0.0.28 is pre-alpha with no back-compat promise
  before 1.0.0. `blood check` rejected `let mut`, `if let`, `s.len`,
  `std.path.parent` as an `Option` (it fails `NotFound`), and `try expr catch`
  (postfix is just `expr catch { ... }`) — the guide examples lag the checker
  in places. Budget an afternoon for syntax surprises per feature.
- **No TLS in core std.** The backend is plain `http://127.0.0.1:8188`, so
  `http.blood` dials `std.sys.Net` directly. HuggingFace (`https://`) goes
  through the system `curl` subprocess — a real dependency the Rust version
  did not have (reqwest/rustls). A `http.tls` package exists but is marked
  unaudited.
- **Ownership is verbose in places.** `Vec.push` takes `move`, so every
  borrowed string needs `.clone()` (a `push_str` helper hides most of it);
  `buf<T>.get(i)` is infallible while `Vec.get` fails `NotFound`. Views
  escaping a loop need a clone, or the checker complains.
- **Interpolation slices.** `$hex[0..8]` prints the whole string; use
  `${hex[0..8]}`. Field access needs braces too: `${ctx.comfy_bin}`, not
  `$ctx.comfy_bin` (lint `bare_interp_access`).
- **Jobs are synchronous in Blood.** Rust spawns a task and returns the UUID
  immediately; Blood writes the `queued` job file, runs the child to
  completion, then returns the queued snapshot. Polling still works, but
  `civitai_download` blocks the stdio loop — fine for this server, not a
  general fix.
- **`std.sys.Nonzero` has no public accessor** for its `Output`, so a
  `comfy --json` call that exits 1 loses the envelope error text; Blood
  reports `comfy exited nonzero` where Rust keeps `comfy error: {...}`.
- **`std.os.args()[0]` is the first CLI arg**, not argv[0] — the first
  version of `main` skipped `--http` entirely for that reason.
- **The HTTP server is one request per connection**, headers read until
  CRLFCRLF then exactly `Content-Length` bytes. Good enough for JSON-RPC
  clients (verified with curl and Hermes); not a streamable-HTTP session
  manager like the Rust rmcp one.
- **No pkg dependencies.** The ecosystem has `mcp`, `http`, `http.tls`
  packages; this port hand-rolls both transports with std only, which kept
  the build at 1.5 s and the binary at 773 KB — but also means no
  battle-tested MCP framing. That trade is the point of the experiment.
- **Lint is advisory.** `blood lint` reports 29 advice/warning items
  (mostly `silent_try_discard`, `unused_needs`); none fail the build.
  `blood check` + `blood test` are the gates.

## Verdict

Blood is faster to build and much smaller here (1.5 s / 773 KB vs 49.6 s /
20 MB), with comparable warm edit→check time and lower idle RSS. The cost is
a young stdlib: no TLS, no `include_bytes`, and a checker that wants
ownership spelled out everywhere. For this server — thin wrappers around a
CLI and one HTTP backend — the typed-effects split is a genuine improvement
over the Rust version's implicit tokio/reqwest boundaries. It is not yet a
drop-in replacement for anything needing HTTPS, async jobs, or a large
ecosystem.
- Node browser (added 2026-12-31, both faces): `node_route`, `node_catalog`,
  `node_lookup`, `node_aliases` — live-verified on both binaries (upstream
  KSampler, downstream CheckpointLoaderSimple, path MODEL → IMAGE, types
  default 25, categories 851, lookup KSampler, aliases "load checkpoint" →
  `CheckpointLoaderSimple`). `nodes(action=ls)` caps at 100 rows by default.
- Layer 2 (added 2026-12-31, both faces, 52 tools): `auth_keys`,
  `model_library`, `health_check`, `job_watch`, `quick_render`, `preview`,
  `node_ops`, `cloud_status`, `discover` — one live call per tool per binary.
  Differences: Rust `job_watch` has a hard wall-clock cap (`run_capped`,
  CLI `--timeout` is per-event); Blood uses `sh -c '…; exit 0'` to keep
  stdout on exit 1 and reports `timed_out: false` always. Blood
  `cloud_status(status)` signed out returns `{ok: false, error: "comfy exited
  nonzero"}` where Rust keeps the envelope via `run_text_loose`. `node show`
  is text in both (`--json` does not reach the `cm_cli` subprocess); rows are
  parsed the same way. `comfy outdated` warnings precede the JSON in both;
  parsed from the last JSON line. Key fallback is per-call arg → env →
  `comfy auth` in both; Blood reaches the Civitai child via an `env` prefix
  (its Process API has no env setter).
