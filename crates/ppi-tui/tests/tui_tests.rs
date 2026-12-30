use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ppi_core::{AgentEvent, ContentBlock, Message, StopReason, ToolCall, ToolOutput, Usage};
use ppi_tui::theme;
use ppi_tui::{
    ActiveModal, AuthField, HubTab, InputBuffer, ModelChoice, NoticeKind, PresetTemplate,
    ProfileDraft, ProfileField, ProviderCard, ToolStatus, TranscriptItem, TuiAction, TuiMeta,
    TuiStartOptions, TuiState, TuiUpdate, handle_key_event, handle_paste_event, render_diff,
    render_frame, render_markdown,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tokio::sync::mpsc;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn type_str(
    s: &str,
    state: &mut TuiState,
    input: &mut InputBuffer,
    tx: &mpsc::UnboundedSender<TuiAction>,
) {
    for ch in s.chars() {
        handle_key_event(key(KeyCode::Char(ch)), state, input, tx);
    }
}

fn sample_meta(has_api_key: bool) -> TuiMeta {
    TuiMeta {
        provider: "deepseek".to_string(),
        model: "deepseek-chat".to_string(),
        cwd: "/workspace/ppi".to_string(),
        session_id: Some("abcdef1234567890".to_string()),
        show_thinking: false,
        has_api_key,
        initial_usage: Usage::default(),
    }
}

fn sample_commands() -> Vec<(String, String)> {
    vec![
        ("/help".to_string(), "Show available commands".to_string()),
        ("/clear".to_string(), "Start a fresh session".to_string()),
        ("/cost".to_string(), "Show token usage".to_string()),
        ("/compact".to_string(), "Compact history".to_string()),
        ("/resume".to_string(), "Resume a saved session".to_string()),
        (
            "/provider".to_string(),
            "Manage provider profiles".to_string(),
        ),
        (
            "/model".to_string(),
            "Switch or configure model".to_string(),
        ),
        ("/login".to_string(), "Save provider API key".to_string()),
        ("/exit".to_string(), "Exit ppi".to_string()),
    ]
}

fn sample_models() -> Vec<ModelChoice> {
    vec![
        ModelChoice {
            provider: "deepseek".to_string(),
            model: "deepseek-chat".to_string(),
            name: "DeepSeek Chat".to_string(),
            context_window: 128_000,
            supports_thinking: false,
            has_key: true,
            base_url: "https://api.deepseek.com/v1".to_string(),
        },
        ModelChoice {
            provider: "mimo".to_string(),
            model: "mimo-v2.6-pro".to_string(),
            name: "MiMo v2.6 Pro".to_string(),
            context_window: 262_144,
            supports_thinking: true,
            has_key: false,
            base_url: "https://token-plan-cn.xiaomimimo.com/v1".to_string(),
        },
        ModelChoice {
            provider: "openai".to_string(),
            model: "gpt-4o".to_string(),
            name: "GPT-4o".to_string(),
            context_window: 128_000,
            supports_thinking: false,
            has_key: true,
            base_url: "https://api.openai.com/v1".to_string(),
        },
    ]
}

fn sample_providers() -> Vec<ProviderCard> {
    vec![
        ProviderCard {
            id: "deepseek".to_string(),
            name: "DeepSeek Main".to_string(),
            preset: Some("deepseek".to_string()),
            base_url: "https://api.deepseek.com/v1".to_string(),
            api_key_masked: "sk-••••1234".to_string(),
            has_key: true,
            requires_key: true,
            models: vec![
                "deepseek-chat".to_string(),
                "deepseek-reasoner".to_string(),
            ],
            default_model: "deepseek-chat".to_string(),
            is_deepseek_compat: true,
            is_custom_profile: true,
            is_active: true,
        },
        ProviderCard {
            id: "mimo".to_string(),
            name: "Xiaomi MiMo CN".to_string(),
            preset: Some("mimo".to_string()),
            base_url: "https://token-plan-cn.xiaomimimo.com/v1".to_string(),
            api_key_masked: String::new(),
            has_key: false,
            requires_key: true,
            models: vec!["mimo-v2.6-pro".to_string(), "mimo-v2.6-flash".to_string()],
            default_model: "mimo-v2.6-pro".to_string(),
            is_deepseek_compat: true,
            is_custom_profile: false,
            is_active: false,
        },
        ProviderCard {
            id: "ollama".to_string(),
            name: "Ollama (Local)".to_string(),
            preset: Some("ollama".to_string()),
            base_url: "http://127.0.0.1:11434/v1".to_string(),
            api_key_masked: String::new(),
            has_key: false,
            requires_key: false,
            models: vec!["qwen2.5-coder:14b".to_string()],
            default_model: "qwen2.5-coder:14b".to_string(),
            is_deepseek_compat: true,
            is_custom_profile: true,
            is_active: false,
        },
    ]
}

fn sample_presets() -> Vec<PresetTemplate> {
    vec![
        PresetTemplate {
            id: "deepseek".to_string(),
            name: "DeepSeek".to_string(),
            base_url: "https://api.deepseek.com/v1".to_string(),
            default_model: "deepseek-chat".to_string(),
            models: vec!["deepseek-chat".to_string(), "deepseek-reasoner".to_string()],
            is_deepseek_compat: true,
            requires_key: true,
        },
        PresetTemplate {
            id: "ollama".to_string(),
            name: "Ollama (Local)".to_string(),
            base_url: "http://127.0.0.1:11434/v1".to_string(),
            default_model: "qwen2.5-coder:14b".to_string(),
            models: vec!["qwen2.5-coder:14b".to_string()],
            is_deepseek_compat: true,
            requires_key: false,
        },
        PresetTemplate {
            id: "custom".to_string(),
            name: "Custom OpenAI-Compatible Relay".to_string(),
            base_url: String::new(),
            default_model: String::new(),
            models: Vec::new(),
            is_deepseek_compat: true,
            requires_key: true,
        },
    ]
}

fn sample_options(initial_messages: Vec<Message>, has_api_key: bool) -> TuiStartOptions {
    TuiStartOptions {
        meta: sample_meta(has_api_key),
        initial_messages,
        slash_commands: sample_commands(),
        models: sample_models(),
        providers: sample_providers(),
        presets: sample_presets(),
    }
}

fn render_to_buffer(
    state: &TuiState,
    input: &InputBuffer,
    width: u16,
    height: u16,
) -> ratatui::buffer::Buffer {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("create test terminal");
    terminal
        .draw(|frame| render_frame(frame, state, input))
        .expect("draw frame");
    terminal.backend().buffer().clone()
}

fn buffer_text(buf: &ratatui::buffer::Buffer) -> String {
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn row_text(buf: &ratatui::buffer::Buffer, y: u16) -> String {
    let mut out = String::new();
    for x in 0..buf.area.width {
        out.push_str(buf[(x, y)].symbol());
    }
    out
}

#[test]
fn render_welcome_screen_header_footer_and_idle_vs_running_input() {
    let mut state = TuiState::new(sample_options(Vec::new(), false));
    state.usage = Usage {
        input_tokens: 120,
        output_tokens: 45,
        cache_read_tokens: 30,
        cache_write_tokens: 10,
    };
    let input = InputBuffer::new();

    let buf_no_key = render_to_buffer(&state, &input, 114, 22);
    let header_no_key = row_text(&buf_no_key, 0);
    assert!(header_no_key.contains("◆ ppi"));
    assert!(header_no_key.contains("deepseek/deepseek-chat"));
    assert!(header_no_key.contains("key needed"));
    assert!(header_no_key.contains("abcdef12"));
    assert!(header_no_key.contains("idle"));

    let welcome_no_key = buffer_text(&buf_no_key);
    assert!(welcome_no_key.contains("Personal Pi Agent"));
    assert!(welcome_no_key.contains("API key not configured for deepseek"));
    assert!(welcome_no_key.contains("Ctrl+M"));
    assert!(welcome_no_key.contains("/login"));
    assert_eq!(buf_no_key[(0, 18)].fg, theme::ACCENT_INDIGO);

    let footer = row_text(&buf_no_key, 21);
    assert!(footer.contains("Ctrl+M providers/models"), "footer={footer}");
    assert!(footer.contains("in=120 out=45 cache=40"), "footer={footer}");

    state.meta.has_api_key = true;
    let buf_ready = render_to_buffer(&state, &input, 114, 22);
    assert!(row_text(&buf_ready, 0).contains("● ready"));
    assert!(!buffer_text(&buf_ready).contains("API key not configured"));

    state.is_running = true;
    state.meta.session_id = None;
    state.tick_spinner();
    let running_buf = render_to_buffer(&state, &input, 114, 22);
    let running_header = row_text(&running_buf, 0);
    assert!(running_header.contains("ephemeral"));
    assert!(running_header.contains("running"));
    assert!(buffer_text(&running_buf).contains("Streaming · Esc abort · Enter steer"));
    assert_eq!(running_buf[(0, 18)].fg, theme::SEMANTIC_WARNING);
}

#[test]
fn render_transcript_notices_thinking_markdown_and_tinted_edit_diff() {
    let mut state = TuiState::new(sample_options(Vec::new(), true));
    state.push_user_message("Fix the greeting");
    state.apply_update(TuiUpdate::Agent(AgentEvent::ThinkingDelta {
        delta: "Step 1: inspect main.rs\nStep 2: edit line".to_string(),
    }));
    state.apply_update(TuiUpdate::Agent(AgentEvent::ToolExecStart {
        id: "call_1".to_string(),
        name: "edit".to_string(),
        arguments: r#"{"path":"src/main.rs"}"#.parse().unwrap(),
    }));
    let diff_output = "\
Applied 1 replacement(s) in src/main.rs:
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,2 +1,2 @@
-fn main() { println!(\"old\"); }
+fn main() { println!(\"new\"); }";
    state.apply_update(TuiUpdate::Agent(AgentEvent::ToolExecEnd {
        id: "call_1".to_string(),
        name: "edit".to_string(),
        output: ToolOutput::ok(diff_output),
    }));
    state.apply_update(TuiUpdate::Agent(AgentEvent::TextDelta {
        delta: "# Summary\nUpdated **main.rs** with `new`.\n- Verified build\n```rust\nlet x = 1;\n```"
            .to_string(),
    }));
    state.apply_update(TuiUpdate::Notice {
        kind: NoticeKind::Info,
        text: "Session info notice".to_string(),
    });
    state.apply_update(TuiUpdate::Notice {
        kind: NoticeKind::Success,
        text: "Saved config".to_string(),
    });
    state.apply_update(TuiUpdate::Notice {
        kind: NoticeKind::Warning,
        text: "Queued steering message".to_string(),
    });
    state.apply_update(TuiUpdate::Notice {
        kind: NoticeKind::Error,
        text: "Something failed".to_string(),
    });
    state.apply_update(TuiUpdate::RunFinished { error: None });

    let input = InputBuffer::new();
    let buf = render_to_buffer(&state, &input, 100, 38);
    let text = buffer_text(&buf);

    assert!(text.contains("Thinking · 2 lines · Ctrl+T"));
    assert!(!text.contains("Step 1: inspect main.rs"));
    assert!(text.contains("· Session info notice"));
    assert!(text.contains("✓ Saved config"));
    assert!(text.contains("! Queued steering message"));
    assert!(text.contains("✕ Something failed"));
    assert!(!text.contains('ℹ'), "no emoji icons allowed");

    let mut saw_hunk = false;
    let mut saw_remove = false;
    let mut saw_add = false;
    for y in 1..34 {
        let line = row_text(&buf, y);
        if let Some(col) = line.find("@@")
            && buf[(col as u16, y)].fg == theme::ACCENT_SKY
        {
            saw_hunk = true;
        }
        if let Some(col) = line.find("-fn")
            && buf[(col as u16, y)].fg == theme::SEMANTIC_ERROR
            && buf[(col as u16, y)].bg == theme::BG_DIFF_REMOVE
        {
            saw_remove = true;
        }
        if let Some(col) = line.find("+fn")
            && buf[(col as u16, y)].fg == theme::SEMANTIC_SUCCESS
            && buf[(col as u16, y)].bg == theme::BG_DIFF_ADD
        {
            saw_add = true;
        }
    }
    assert!(saw_hunk && saw_remove && saw_add);

    state.toggle_thinking();
    let expanded = buffer_text(&render_to_buffer(&state, &input, 100, 42));
    assert!(expanded.contains("Step 1: inspect main.rs"));
}

#[test]
fn slash_popup_enter_resolves_highlighted_command_and_modals() {
    let mut state = TuiState::new(sample_options(Vec::new(), true));
    let mut input = InputBuffer::new();
    let (tx, mut rx) = mpsc::unbounded_channel();

    input.set_text("/co");
    let popup_text = buffer_text(&render_to_buffer(&state, &input, 96, 20));
    assert!(popup_text.contains("Commands · ↑↓ select · Enter run · Tab fill"));
    assert!(popup_text.contains("/cost"));
    assert!(popup_text.contains("/compact"));

    input.set_text("/re");
    handle_key_event(key(KeyCode::Enter), &mut state, &mut input, &tx);
    assert_eq!(
        rx.try_recv().ok(),
        Some(TuiAction::SlashCommand("/resume".to_string()))
    );

    input.set_text("/cle");
    handle_key_event(key(KeyCode::Enter), &mut state, &mut input, &tx);
    assert_eq!(
        rx.try_recv().ok(),
        Some(TuiAction::SlashCommand("/clear".to_string()))
    );

    input.set_text("/");
    handle_key_event(key(KeyCode::Down), &mut state, &mut input, &tx);
    handle_key_event(key(KeyCode::Enter), &mut state, &mut input, &tx);
    assert_eq!(
        rx.try_recv().ok(),
        Some(TuiAction::SlashCommand("/clear".to_string()))
    );

    input.set_text("/lo");
    handle_key_event(key(KeyCode::Tab), &mut state, &mut input, &tx);
    assert_eq!(input.text(), "/login ");

    // `/model` opens Hub on Models tab
    input.set_text("/model");
    handle_key_event(key(KeyCode::Enter), &mut state, &mut input, &tx);
    assert!(matches!(
        &state.active_modal,
        Some(ActiveModal::Hub(hub)) if hub.tab == HubTab::Models
    ));
    handle_key_event(key(KeyCode::Esc), &mut state, &mut input, &tx);

    // `/provider` opens Hub on Providers tab
    input.set_text("/provider");
    handle_key_event(key(KeyCode::Enter), &mut state, &mut input, &tx);
    assert!(matches!(
        &state.active_modal,
        Some(ActiveModal::Hub(hub)) if hub.tab == HubTab::Providers
    ));
    handle_key_event(key(KeyCode::Esc), &mut state, &mut input, &tx);

    // `/login` opens Auth modal
    input.set_text("/login");
    handle_key_event(key(KeyCode::Enter), &mut state, &mut input, &tx);
    assert!(matches!(
        &state.active_modal,
        Some(ActiveModal::AuthSetup(auth)) if auth.provider == "deepseek"
    ));
}

#[test]
fn provider_hub_tabs_filter_switch_clone_and_two_step_delete() {
    let mut state = TuiState::new(sample_options(Vec::new(), true));
    let mut input = InputBuffer::new();
    let (tx, mut rx) = mpsc::unbounded_channel();

    // Ctrl+M opens Providers tab
    handle_key_event(ctrl('m'), &mut state, &mut input, &tx);
    assert!(matches!(
        &state.active_modal,
        Some(ActiveModal::Hub(hub)) if hub.tab == HubTab::Providers
    ));

    let hub_text = buffer_text(&render_to_buffer(&state, &input, 108, 24));
    assert!(hub_text.contains("Providers (3)"), "hub={hub_text}");
    assert!(hub_text.contains("Models (3)"), "hub={hub_text}");
    assert!(hub_text.contains("DeepSeek Main"), "hub={hub_text}");
    assert!(hub_text.contains("sk-••••1234"), "hub={hub_text}");
    assert!(hub_text.contains("● local"), "hub={hub_text}");

    // Tab switches to Models tab and back
    handle_key_event(key(KeyCode::Tab), &mut state, &mut input, &tx);
    assert!(matches!(
        &state.active_modal,
        Some(ActiveModal::Hub(hub)) if hub.tab == HubTab::Models
    ));
    handle_key_event(key(KeyCode::Tab), &mut state, &mut input, &tx);
    assert!(matches!(
        &state.active_modal,
        Some(ActiveModal::Hub(hub)) if hub.tab == HubTab::Providers
    ));

    // `/` filters providers; first Esc exits filter without closing modal
    handle_key_event(key(KeyCode::Char('/')), &mut state, &mut input, &tx);
    type_str("ollama", &mut state, &mut input, &tx);
    let filtered_text = buffer_text(&render_to_buffer(&state, &input, 108, 24));
    assert!(filtered_text.contains("Ollama (Local)"));
    assert!(!filtered_text.contains("DeepSeek Main"));
    handle_key_event(key(KeyCode::Esc), &mut state, &mut input, &tx);
    assert!(matches!(
        &state.active_modal,
        Some(ActiveModal::Hub(hub)) if !hub.provider_filtering && hub.provider_query.is_empty()
    ));

    // `c` clones selected card (`deepseek`)
    handle_key_event(key(KeyCode::Char('c')), &mut state, &mut input, &tx);
    assert_eq!(
        rx.try_recv().ok(),
        Some(TuiAction::CloneProfile {
            id: "deepseek".to_string()
        })
    );

    // Two-step delete on saved profile (`deepseek`): first `d` asks confirmation, second `d` deletes
    handle_key_event(key(KeyCode::Char('d')), &mut state, &mut input, &tx);
    assert!(rx.try_recv().is_err());
    let confirm_text = buffer_text(&render_to_buffer(&state, &input, 108, 24));
    assert!(
        confirm_text.contains("Press d again to delete 'DeepSeek Main'"),
        "confirm={confirm_text}"
    );
    handle_key_event(key(KeyCode::Char('d')), &mut state, &mut input, &tx);
    assert_eq!(
        rx.try_recv().ok(),
        Some(TuiAction::DeleteProfile {
            id: "deepseek".to_string()
        })
    );

    // Enter on ready provider (`deepseek`, selected 0) emits SwitchProvider
    handle_key_event(key(KeyCode::Enter), &mut state, &mut input, &tx);
    assert!(state.active_modal.is_none());
    assert_eq!(
        rx.try_recv().ok(),
        Some(TuiAction::SwitchProvider {
            id: "deepseek".to_string()
        })
    );

    // Re-open Hub, select unconfigured `mimo` (index 1), Enter opens ProfileEditor focused on ApiKey
    state.apply_update(TuiUpdate::OpenProviderHub);
    handle_key_event(key(KeyCode::Down), &mut state, &mut input, &tx);
    handle_key_event(key(KeyCode::Enter), &mut state, &mut input, &tx);
    assert!(matches!(
        &state.active_modal,
        Some(ActiveModal::ProfileEditor(ed))
            if ed.id == "mimo" && ed.active_field == ProfileField::ApiKey
    ));
}

#[test]
fn preset_picker_to_profile_editor_create_and_edit_preserves_existing_key() {
    let mut state = TuiState::new(sample_options(Vec::new(), true));
    let mut input = InputBuffer::new();
    let (tx, mut rx) = mpsc::unbounded_channel();

    // Open Hub -> press `a` -> Preset Picker
    handle_key_event(ctrl('m'), &mut state, &mut input, &tx);
    handle_key_event(key(KeyCode::Char('a')), &mut state, &mut input, &tx);
    assert!(matches!(
        state.active_modal,
        Some(ActiveModal::PresetPicker(_))
    ));
    let preset_text = buffer_text(&render_to_buffer(&state, &input, 100, 24));
    assert!(preset_text.contains("Ollama (Local)"));
    assert!(preset_text.contains("Custom OpenAI-Compatible Relay"));

    // Filter to `custom` -> Enter opens ProfileEditor
    type_str("custom", &mut state, &mut input, &tx);
    handle_key_event(key(KeyCode::Enter), &mut state, &mut input, &tx);
    assert!(matches!(
        state.active_modal,
        Some(ActiveModal::ProfileEditor(_))
    ));

    // Fill Name -> Tab (ID already suggested) -> Tab BaseUrl -> Tab ApiKey -> Tab Models -> Tab Compat (Space toggles)
    type_str("My Fast Relay", &mut state, &mut input, &tx);
    handle_key_event(key(KeyCode::Tab), &mut state, &mut input, &tx); // ID
    handle_key_event(key(KeyCode::Tab), &mut state, &mut input, &tx); // BaseUrl
    handle_paste_event("https://relay.example.com/v1\n", &mut state, &mut input);
    handle_key_event(key(KeyCode::Tab), &mut state, &mut input, &tx); // ApiKey
    let secret = "sk-relay-ultra-secret-999";
    handle_paste_event(secret, &mut state, &mut input);

    // Assert raw secret NEVER rendered in ProfileEditor buffer!
    let editor_screen = buffer_text(&render_to_buffer(&state, &input, 100, 26));
    assert!(editor_screen.contains("••••"), "screen={editor_screen}");
    assert!(
        !editor_screen.contains(secret) && !editor_screen.contains("ultra-secret"),
        "raw secret leaked to screen: {editor_screen}"
    );

    handle_key_event(key(KeyCode::Tab), &mut state, &mut input, &tx); // Models
    type_str("gpt-4.1, deepseek-v3", &mut state, &mut input, &tx);
    handle_key_event(key(KeyCode::Tab), &mut state, &mut input, &tx); // Compat
    handle_key_event(key(KeyCode::Char(' ')), &mut state, &mut input, &tx); // toggle -> OpenAI Standard

    handle_key_event(key(KeyCode::Enter), &mut state, &mut input, &tx);
    assert!(state.active_modal.is_none());
    assert_eq!(
        rx.try_recv().ok(),
        Some(TuiAction::SaveProfile(ProfileDraft {
            original_id: None,
            id: "custom-relay".to_string(),
            name: "My Fast Relay".to_string(),
            preset: None,
            base_url: "https://relay.example.com/v1".to_string(),
            api_key: Some(secret.to_string()),
            models: vec!["gpt-4.1".to_string(), "deepseek-v3".to_string()],
            default_model: "gpt-4.1".to_string(),
            is_deepseek_compat: false,
            requires_key: true,
            activate: true,
        }))
    );

    // Editing an existing saved profile (`e`) with blank key emits `api_key: None`
    handle_key_event(ctrl('m'), &mut state, &mut input, &tx);
    handle_key_event(key(KeyCode::Char('e')), &mut state, &mut input, &tx);
    let edit_screen = buffer_text(&render_to_buffer(&state, &input, 100, 26));
    assert!(
        edit_screen.contains("(kept existing: sk-••••1234)"),
        "edit_screen={edit_screen}"
    );
    handle_key_event(key(KeyCode::Enter), &mut state, &mut input, &tx);
    assert_eq!(
        rx.try_recv().ok(),
        Some(TuiAction::SaveProfile(ProfileDraft {
            original_id: Some("deepseek".to_string()),
            id: "deepseek".to_string(),
            name: "DeepSeek Main".to_string(),
            preset: Some("deepseek".to_string()),
            base_url: "https://api.deepseek.com/v1".to_string(),
            api_key: None,
            models: vec![
                "deepseek-chat".to_string(),
                "deepseek-reasoner".to_string(),
            ],
            default_model: "deepseek-chat".to_string(),
            is_deepseek_compat: true,
            requires_key: true,
            activate: true,
        }))
    );
}

#[test]
fn models_tab_filter_and_auth_modal_masks_key() {
    let mut state = TuiState::new(sample_options(Vec::new(), false));
    let mut input = InputBuffer::new();
    let (tx, mut rx) = mpsc::unbounded_channel();

    // Open Models tab -> filter `openai` -> Enter emits SelectModel
    state.apply_update(TuiUpdate::OpenModelPicker);
    type_str("openai", &mut state, &mut input, &tx);
    handle_key_event(key(KeyCode::Enter), &mut state, &mut input, &tx);
    assert_eq!(
        rx.try_recv().ok(),
        Some(TuiAction::SelectModel {
            provider: "openai".to_string(),
            model: "gpt-4o".to_string(),
        })
    );

    // Filter unconfigured `mimo` -> Enter transitions to AuthSetup
    state.apply_update(TuiUpdate::OpenModelPicker);
    type_str("mimo", &mut state, &mut input, &tx);
    handle_key_event(key(KeyCode::Enter), &mut state, &mut input, &tx);
    assert!(matches!(
        &state.active_modal,
        Some(ActiveModal::AuthSetup(auth)) if auth.provider == "mimo"
    ));

    // Empty Enter shows validation error
    handle_key_event(key(KeyCode::Enter), &mut state, &mut input, &tx);
    assert!(matches!(
        &state.active_modal,
        Some(ActiveModal::AuthSetup(auth)) if auth.error.is_some()
    ));

    let secret = "sk-super-secret-token-987654";
    handle_paste_event(&format!("{secret}\n"), &mut state, &mut input);
    let auth_screen = buffer_text(&render_to_buffer(&state, &input, 100, 22));
    assert!(auth_screen.contains("Configure mimo"));
    assert!(auth_screen.contains("••••"));
    assert!(!auth_screen.contains(secret) && !auth_screen.contains("super-secret"));

    handle_key_event(key(KeyCode::Tab), &mut state, &mut input, &tx);
    assert!(matches!(
        &state.active_modal,
        Some(ActiveModal::AuthSetup(auth)) if auth.active_field == AuthField::BaseUrl
    ));
    handle_paste_event("/custom", &mut state, &mut input);
    handle_key_event(key(KeyCode::Enter), &mut state, &mut input, &tx);
    assert_eq!(
        rx.try_recv().ok(),
        Some(TuiAction::SaveAuth {
            provider: "mimo".to_string(),
            api_key: secret.to_string(),
            base_url: Some("https://token-plan-cn.xiaomimimo.com/v1/custom".to_string()),
            switch_model: Some("mimo-v2.6-pro".to_string()),
        })
    );
}

#[test]
fn state_transitions_input_cjk_and_markdown_helpers() {
    let initial = vec![
        Message::system("system prompt ignored"),
        Message::user("hello"),
        Message::assistant(vec![
            ContentBlock::Thinking {
                text: "pondering".to_string(),
            },
            ContentBlock::ToolCall(ToolCall {
                id: "t1".to_string(),
                name: "read".to_string(),
                arguments: r#"{"path":"Cargo.toml"}"#.parse().unwrap(),
            }),
            ContentBlock::Text {
                text: "done reading".to_string(),
            },
        ]),
        Message::tool_result("t1", "read", "[workspace]", false),
    ];

    let mut state = TuiState::new(sample_options(initial, true));
    assert_eq!(state.items.len(), 4);
    assert!(matches!(
        &state.items[2],
        TranscriptItem::ToolCall {
            id,
            status: ToolStatus::Ok,
            output: Some(out),
            ..
        } if id == "t1" && out == "[workspace]"
    ));

    state.apply_update(TuiUpdate::Agent(AgentEvent::AgentStart));
    state.apply_update(TuiUpdate::Agent(AgentEvent::TextDelta {
        delta: "Hi!".to_string(),
    }));
    state.apply_update(TuiUpdate::Agent(AgentEvent::AgentEnd {
        total_usage: Usage {
            input_tokens: 50,
            output_tokens: 20,
            cache_read_tokens: 5,
            cache_write_tokens: 0,
        },
        stop_reason: StopReason::Stop,
    }));
    assert!(!state.is_running);

    state.apply_update(TuiUpdate::ProvidersList(Vec::new()));
    assert!(state.providers.is_empty());

    state.toggle_thinking();
    let mut updated_meta = sample_meta(true);
    updated_meta.model = "deepseek-reasoner".to_string();
    updated_meta.show_thinking = false;
    state.apply_update(TuiUpdate::Meta(updated_meta));
    assert!(state.show_thinking && state.meta.show_thinking);

    let mut input = InputBuffer::new();
    input.insert_str("你好世界");
    assert_eq!(input.cursor_display_col(), 8);
    input.move_left();
    input.insert_char('🦀');
    assert_eq!(input.text(), "你好世🦀界");

    let md = render_markdown("## 标题\n这是 **加粗** 和 `代码`\n```rust\nlet a = 1;\n```");
    assert!(md.len() >= 5);
    let diff = render_diff("--- a/f.rs\n+++ b/f.rs\n@@ -1 +1 @@\n-old\n+new\n ctx");
    assert_eq!(diff[3].spans[0].style.bg, Some(theme::BG_DIFF_REMOVE));
    assert_eq!(diff[4].spans[0].style.bg, Some(theme::BG_DIFF_ADD));
    assert!(state.apply_update(TuiUpdate::Exit));
}
