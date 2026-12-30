# `ppi` — Personal Pi Agent

A minimal, AI-editable coding agent written in Rust, inspired by [Pi](https://github.com/earendil-works/pi).

`ppi` is designed from the ground up for **fast comprehension, safe small-scope edits, and fast offline verification** — both for humans and for coding agents editing `ppi` itself.

## Core Philosophy

- **AI-first modularity**: Every `.rs` source file under `crates/*/src/` is kept **≤ 450 lines** (targeting ≤ 300), enforced automatically by `xtask`.
- **Strict layering**: `ppi-core` has zero HTTP, filesystem, CLI, or TUI dependencies. All IO is injected via `LlmProvider`, `Tool`, and `ToolPolicy` traits.
- **Safe, mainstream Rust**: Workspace sets `unsafe_code = "forbid"`, targets stable Rust 1.88+ (Edition 2024), and avoids macro/lifetime gymnastics.
- **Zero external CLI dependencies**: Built-in `grep` and `find` are pure Rust (`ignore`, `grep-searcher`, `globset`) — no `rg` or `fd` installation required.
- **100% offline self-verification**: Full multi-turn agent loop, TUI, REPL, JSON, and RPC tests run offline against `MockProvider` via `cargo run -p xtask -- check`.

## Features

- **6-crate layered workspace** (`ppi-core`, `ppi-providers`, `ppi-session`, `ppi-tools`, `ppi-tui`, `ppi-cli`) guarded by `xtask`.
- **12 built-in OpenAI-compatible presets** + unlimited custom relays & multi-account profiles:
  - `deepseek` (DeepSeek), `mimo` (Xiaomi MiMo Token Plan CN), `mimo-sgp` (Xiaomi MiMo Token Plan SGP), `openai` (OpenAI), `openrouter` (OpenRouter), `siliconflow` (SiliconFlow), `kimi` (Moonshot Kimi), `zhipu` (Zhipu GLM), `minimax` (MiniMax), `qwen` (Alibaba Qwen), `volcengine` (Volcengine), and `ollama` (local Ollama, no API key required).
  - Supports streaming reasoning/thinking deltas (`reasoning_content` / `reasoning`), tool-turn reasoning replay, prompt-cache-friendly JSON key ordering, and cache token accounting.
- **CC-Switch-style Provider & Model Hub**:
  - Press `Ctrl+M` in the TUI (or run `/provider` / `/model`) for a dual-tab `[Providers]` / `[Models]` overlay with a Preset Picker, 6-field Profile Editor, profile cloning, and masked API key entry.
  - Manage profiles from the shell with `ppi provider list | presets | add | use | edit | clone | rm` (persisted to `~/.ppi/providers.json`).
- **JSONL tree sessions**: Append-only conversation trees under `~/.ppi/sessions/` with in-place branching (`/branch`), LLM-driven summarization (`/compact`), crash-truncated trailing line recovery, and session resumption (`-c` / `-r`).
- **Progressive `AGENTS.md` & `SKILL.md` discovery**: Automatically loads project instructions (`AGENTS.md`, `.ppi/instructions.md`) and builds a compact `<skills>` index from `.ppi/skills/*/SKILL.md`, `.agents/skills/*/SKILL.md`, and `~/.ppi/skills/*/SKILL.md` so full skill docs are loaded on demand via `read`.
- **7 built-in pure-Rust tools**: `read`, `write`, `edit`, `shell` (PowerShell on Windows with Win32 Job Object process-tree cleanup; `sh` on Unix), `grep`, `find`, and `ls`.
- **5 interaction modes**: Full-screen `ratatui` TUI (default on interactive TTYs), plain line-based REPL (`--mode repl` / `--no-tui`), single-shot Print (`-p`), JSONL event stream (`--mode json`), and bidirectional JSONL RPC (`--mode rpc`).

## Quick Start

### Prerequisites

- **Rust 1.88+** (Edition 2024)

### 1. Launch the Interactive TUI

`ppi` opens immediately on an interactive terminal — even before an API key is configured:

```bash
cargo run -p ppi-cli
```

Inside the TUI:
- Press **`Ctrl+M`** to open the Provider & Model Hub, press **`a`** to add a profile from a preset (or custom relay), or select any provider and press **`Enter`** to configure its API key.
- Or run **`/login`** directly in the prompt composer.

### 2. Configure Providers via CLI or Environment

```bash
# Inspect all 12 built-in presets and saved profiles
cargo run -p ppi-cli -- provider presets
cargo run -p ppi-cli -- provider list

# Add and activate a provider profile (saved to ~/.ppi/providers.json)
cargo run -p ppi-cli -- provider add --preset deepseek --api-key "<YOUR_API_KEY>" --use

# Add a local Ollama profile (no API key required)
cargo run -p ppi-cli -- provider add --preset ollama --use

# Switch active profile / model at any time
cargo run -p ppi-cli -- provider use deepseek deepseek-reasoner

# List all available models (built-in + ~/.ppi/models.json + ~/.ppi/providers.json)
cargo run -p ppi-cli -- --list-models
```

Alternatively, export a preset's environment variable (`DEEPSEEK_API_KEY`, `OPENAI_API_KEY`, `MIMO_API_KEY`, `OPENROUTER_API_KEY`, etc.) or pass `--provider`, `--model`, `--base-url`, or `--api-key`.

### 3. Single-Shot Print, JSONL, REPL, and RPC Modes

```bash
# Single-shot print mode with @file context attachment
ppi -p "Summarize @Cargo.toml"

# Plain line-based REPL (no full-screen TUI)
ppi --mode repl

# Continue most recent session for this directory
ppi -c

# Machine-readable JSONL AgentEvent stream
ppi --mode json --no-session -p "List Rust files in crates/"

# Bidirectional JSONL RPC server (stdin commands -> stdout responses & events)
printf '{"type":"get_state"}\n{"type":"shutdown"}\n' | ppi --mode rpc --no-session
```

Supported RPC commands: `prompt`, `steer`, `follow_up`, `abort`, `get_state`, `compact`, `new_session`, and `shutdown`.

### 4. Windows Safe Self-Rebuild & Install

On Windows, [`scripts/rebuild-self.ps1`](scripts/rebuild-self.ps1) runs `cargo run -p xtask -- check`, compiles the release binary, smoke-checks `--version`, and installs `ppi.exe` to `~/.ppi/bin/ppi.exe` while backing up the previous binary to `ppi.prev.exe` for instant rollback:

```powershell
.\scripts\rebuild-self.ps1
```

## TUI Keybindings

### Main Workspace

| Key | Action |
| --- | --- |
| `Enter` | Send prompt, run highlighted slash command, or **steer** while streaming |
| `Alt+Enter` / `Shift+Enter` / `Ctrl+J` | Insert newline in multi-line composer |
| `Tab` | Autocomplete slash command |
| `Up` / `Down` | Navigate slash-command popup, multi-line composer, or prompt history |
| `Ctrl+M` | Open Dual-Tab Provider & Model Hub (`[Providers]` / `[Models]`) |
| `Ctrl+T` | Toggle collapsible thinking / reasoning blocks |
| `Esc` | Abort active streaming turn (or close open modal) |
| `Ctrl+C` | Abort active turn; clear input if non-empty; exit when idle and empty |
| `Ctrl+D` | Exit when idle and input is empty |
| `PageUp` / `PageDown` / Mouse Wheel | Scroll transcript (`End` jumps back to bottom) |

### Provider & Model Hub (`Ctrl+M`)

| Key | Action |
| --- | --- |
| `Tab` / `Left` / `Right` | Switch between `[Providers]` and `[Models]` tabs |
| `Up` / `Down` | Select provider card or model |
| `Enter` | Activate selected provider or model (opens key setup if missing) |
| `a` (`[Providers]`) | Open Preset Picker to add a new profile or custom relay |
| `e` (`[Providers]`) | Open 6-field Profile Editor for the highlighted provider |
| `c` (`[Providers]`) | Clone the highlighted provider into a new profile |
| `d` (`[Providers]`) | Delete a custom profile (press twice to confirm) |
| `/` (`[Providers]`) | Filter providers (type directly on `[Models]` to filter models) |
| `F2` / `Ctrl+K` (`[Models]`) | Configure API key and base URL for the highlighted model's provider |
| `Esc` | Clear filter / cancel delete / close modal |

### Interactive Slash Commands

`/help`, `/provider [id]`, `/model [provider/model]`, `/login [provider] [key] [url]`, `/new`, `/resume [id]`, `/branch [entry_id]`, `/compact [keep_recent]`, `/tools`, `/cost`, `/skills`, `/clear`, `/exit` (`/quit`).

## Architecture & Configuration

```text
crates/
├── ppi-core       Pure protocol types, AgentLoop, LlmProvider/Tool/ToolPolicy traits (no HTTP/FS/TUI)
├── ppi-providers  OpenAI-compatible SSE client, 12 presets, multi-profile store, MockProvider
├── ppi-session    JSONL tree session persistence, in-place branching, LLM-driven compaction
├── ppi-tools      7 pure-Rust built-in tools (read/write/edit/shell/grep/find/ls) + thin registry
├── ppi-tui        ratatui + crossterm full-screen TUI & Dual-Tab Provider/Model Hub
└── ppi-cli        CLI entrypoint, ~/.ppi config/providers/auth, AGENTS.md & SKILL.md discovery, modes
xtask/             Architecture & quality guard (line limits, crate layering, clippy, offline tests)
docs/              Architecture notes
scripts/           Safe Windows self-rebuild & rollback helper
```

Runtime state lives under `~/.ppi/` (override with `PPI_HOME`):
- `config.toml` — default provider, model, shell preference, max turns
- `providers.json` — saved provider profiles and custom relays (`0600` on Unix)
- `auth.json` — fallback API keys and base URLs managed via `/login` (`0600` on Unix)
- `models.json` — custom provider/model catalog overrides
- `skills/*/SKILL.md` — global skills
- `sessions/` — per-workspace JSONL session trees

See [`docs/architecture.md`](docs/architecture.md) for the data flow and design decisions, and [`AGENTS.md`](AGENTS.md) for contributor rules and 3-step extension recipes.

## Development & Verification

```bash
# Full quality guard: file line limits (<= 450), crate layering, clippy -D warnings, and all offline tests
cargo run -p xtask -- check

# Fast structure-only check (< 1s)
cargo run -p xtask -- structure

# Targeted crate tests
cargo test -p ppi-cli
```

## License

Licensed under the [MIT License](LICENSE).
