# `ppi` Architecture

`ppi` (Personal Pi Agent) follows a single-direction layered architecture so any tool, provider, session store, or frontend can be modified in isolation.

## Data Flow

```text
User Input (CLI args / stdin / @file / interactive REPL / RPC JSONL)
  │
  ▼
ppi-cli (config + AGENTS.md + SKILL.md discovery + prompt assembly + slash commands)
  ├──► ppi-session (JSONL tree persistence, in-place branching, LLM compaction)
  ▼
ppi-core::AgentLoop
  ├──► LlmProvider::stream(ChatRequest)  ──► ppi-providers (OpenAI-compat / DeepSeek / MiMo / Mock)
  │       ◄── StreamEvent (ThinkingDelta / TextDelta / ToolCallDelta / Usage / Done)
  ├──► ToolPolicy::before_call(name, args)
  ├──► ToolRegistry::get(name) -> Tool::execute(ctx, args) ──► ppi-tools (read/write/edit/shell/grep/find/ls)
  ├──► ToolPolicy::after_call(...)
  └──► Emits AgentEvent stream ──► ppi-tui (TUI) / print / REPL / JSONL (`--mode json`) / RPC (`--mode rpc`)
```

## Key Design Decisions

1. **Pure `ppi-core`**: Zero network or filesystem dependencies. All IO is injected via `LlmProvider` and `Tool` traits, making multi-turn agent loops 100% testable offline with `MockProvider`.
2. **Unified OpenAI-Compatible Driver (`DeepSeek` / `OpenAI` / `MiMo`)**: One clean SSE streaming implementation (`openai_compat.rs` + `openai_wire.rs`) parameterized by `ProviderCompat`:
   - Captures `delta.reasoning_content` (and `delta.reasoning` alias fallback) as `ThinkingDelta`.
   - Replays `reasoning_content` on assistant tool-call turns when `replay_reasoning_in_tool_turns` is enabled.
   - Preserves JSON key order (`serde_json/preserve_order`) to keep prompt prefixes cache-friendly and records `prompt_cache_hit_tokens` into `Usage.cache_read_tokens`.
3. **JSONL Tree Sessions (`ppi-session`)**: Append-only JSONL files under `~/.ppi/sessions/--<cwd>--/` where each entry links via `id`/`parent_id`:
   - Supports in-place branching (`/branch <entry_id>`) without mutating prior history.
   - Tolerates crash-truncated trailing lines cleanly on reopen.
   - Supports LLM-driven compaction (`/compact`) that appends a `Compaction` summary node while keeping the full original tree intact.
4. **Progressive `SKILL.md` Discovery**: Discovers skills in `<cwd>/.ppi/skills/*/SKILL.md`, `<cwd>/.agents/skills/*/SKILL.md`, and `~/.ppi/skills/*/SKILL.md` (innermost wins), injecting only a compact `<skills>` index into the system prompt so full instructions are loaded on demand via `read`.
5. **Pure-Rust Cross-Platform Tools**: `grep` and `find` use `ignore` + `grep-searcher` + `globset` (no external `rg`/`fd` required). `shell` defaults to PowerShell on Windows (`pwsh` then `powershell`) and `sh` on Unix, with process-tree cleanup via Win32 Job Objects on Windows.
6. **Headless & Interactive Frontends (`ppi-cli` + `ppi-tui`)**:
   - Full-screen interactive TUI (`ppi-tui`, default on interactive TTYs; launches immediately even without pre-set API keys): `ratatui` + `crossterm` UI with Tokyo Night TrueColor palette, streaming Markdown, collapsible thinking blocks (`Ctrl+T`), colored `edit` diff cards, CC-Switch-style dual-tab Provider & Model Hub (`Ctrl+M` / `/provider` / `/model`, with Preset Picker + 6-field Profile Editor for multi-account & custom relay profiles), Auth Setup modal (`/login`), slash-command autocomplete popup (`Tab`/`Enter`), mid-turn `Esc` abort / `Enter` steer, and RAII terminal restoration.
   - Provider management CLI (`ppi provider list|presets|add|use|edit|clone|rm`): manage 12 built-in presets (DeepSeek, Xiaomi MiMo CN/SGP, OpenAI, OpenRouter, SiliconFlow, Kimi, Zhipu, MiniMax, Qwen, Volcengine, local Ollama) plus unlimited custom relays and multi-account profiles in `~/.ppi/providers.json`.
   - Plain line-based interactive REPL (`--mode repl` or `--no-tui`): slash commands (`/help`, `/provider`, `/model`, `/login`, `/new`, `/resume`, `/branch`, `/compact`, `/tools`, `/cost`, `/skills`, `/clear`, `/exit`) with `Ctrl+C` aborting only the active turn.
   - Single-shot print mode (`-p` / positional prompt / piped stdin).
   - Machine-readable `--mode json` (one `AgentEvent` JSONL per line) and bidirectional `--mode rpc` (async JSONL command/event loop supporting mid-turn `abort`, `steer`, `follow_up`, `get_state`, `compact`, `new_session`, `shutdown`).
7. **Configuration Directory**: Independent `~/.ppi/` (`PPI_HOME` env override):
   - `~/.ppi/config.toml` — default provider, model, shell preference, max turns
   - `~/.ppi/providers.json` — CC-Switch-style saved provider profiles (multi-account, custom relays, active profile; `0600` on Unix)
   - `~/.ppi/auth.json` — fallback provider API keys & optional custom base URLs (`0600` on Unix; managed via `/login`)
   - `~/.ppi/models.json` — custom provider/model catalog overrides
   - `~/.ppi/skills/*/SKILL.md` — global skills
   - `~/.ppi/sessions/` — per-workspace JSONL session trees
   - `<project>/.ppi/config.toml` & `<project>/.ppi/instructions.md` — optional project-level overrides
