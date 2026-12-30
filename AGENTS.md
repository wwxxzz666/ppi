# AGENTS.md — `ppi` (Personal Pi Agent)

`ppi` is a minimal, AI-editable Rust coding agent inspired by Pi (`earendil-works/pi`).
Every design choice optimizes for **fast comprehension, safe small-scope edits, and fast local verification**.

## Workspace Map

```text
crates/
├── ppi-core       Pure protocol types, AgentLoop, LlmProvider/Tool/ToolPolicy traits (NO HTTP/FS/TUI)
├── ppi-providers  OpenAI-compatible / DeepSeek / MiMo SSE client, 12 presets (`presets.rs`), multi-profile store (`profiles.rs`), MockProvider
├── ppi-session    JSONL tree session persistence, in-place branching, and LLM-driven compaction
├── ppi-tools      Built-in tools — ONE file per tool + thin registry.rs (pure Rust, no rg/fd required)
├── ppi-tui        ratatui + crossterm interactive full-screen terminal UI + Provider & Model Hub (pure UI layer over ppi-core)
└── ppi-cli        Thin CLI entrypoint, ~/.ppi config/providers/auth, `ppi provider` CLI, AGENTS.md & SKILL.md discovery, TUI/REPL/print/JSON/RPC modes
xtask/             Architecture & quality guard (`cargo run -p xtask -- check`)
docs/              Short design docs (see docs/architecture.md)
scripts/           Safe self-rebuild helper (scripts/rebuild-self.ps1)
```

## Hard Rules (Enforced by `xtask`)

1. **No giant files**: Every `.rs` file under `crates/*/src/` MUST stay **<= 450 lines** (aim for <= 300). Put large integration tests under `crates/*/tests/`.
2. **Strict layering**: `ppi-core` MUST NEVER depend on `reqwest`, `clap`, `ratatui`, `crossterm`, `ppi-providers`, `ppi-tools`, or `ppi-cli`.
3. **Zero `unsafe`**: Workspace sets `unsafe_code = "forbid"`. Never weaken it.
4. **No hardcoded closed model enums**: Add/override models in `crates/ppi-providers/src/presets.rs` / `catalog.rs` defaults or `~/.ppi/models.json`.
5. **Single policy choke point**: All tool execution goes through `ToolPolicy` inside `ppi-core::agent`.
6. **Plain, mainstream Rust**: Prefer clear structs/enums/`Arc`/`String` over clever lifetime/macro/GAT gymnastics.
7. **Always verify before finishing**: Run `cargo run -p xtask -- check` (checks file sizes, layer rules, `clippy -D warnings`, and all offline tests).

## 3-Step Extension Recipes

### Recipe 1: Add a New Tool
1. Create `crates/ppi-tools/src/<tool_name>.rs` implementing `ppi_core::Tool` (copy `crates/ppi-tools/src/read.rs` as the golden template).
2. Declare `pub mod <tool_name>;` in `crates/ppi-tools/src/lib.rs` and add 1 registration line in `crates/ppi-tools/src/registry.rs`.
3. Add offline unit tests in `crates/ppi-tools/tests/` using `tempfile::TempDir`, then run `cargo run -p xtask -- check`.

### Recipe 2: Add an OpenAI-Compatible Provider Preset
1. Add a `ProviderPreset` entry in `crates/ppi-providers/src/presets.rs` (base URL, API key env var, `ProviderCompat` flags, default models).
2. If custom wire behavior is needed, add a boolean/field to `ProviderCompat` in `crates/ppi-core/src/provider.rs` and handle it in `crates/ppi-providers/src/openai_wire.rs` / `openai_compat.rs`.
3. Add a wire-serialization/SSE unit test in `crates/ppi-providers/tests/` and run `cargo run -p xtask -- check`.

### Recipe 3: Add a CLI Flag, Mode, or Slash Command
1. Add the option in `crates/ppi-cli/src/args.rs` (or slash command under `crates/ppi-cli/src/commands/`).
2. Wire behavior in a dedicated module under `crates/ppi-cli/src/modes/` or `crates/ppi-cli/src/` (keep `main.rs` thin).
3. Add an offline E2E test using `MockProvider` in `crates/ppi-cli/tests/`, then run `cargo run -p xtask -- check`.

## Verification Commands

```powershell
# Full guard (line limits + layering + clippy + tests)
cargo run -p xtask -- check

# Fast structure-only check (< 1s)
cargo run -p xtask -- structure

# Fast single-crate check after editing a crate
cargo test -p ppi-cli
```
