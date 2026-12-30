use futures::StreamExt;
use ppi_core::{
    ChatRequest, ContentBlock, LlmProvider, Message, ModelSpec, ProviderCompat, ProviderError,
    Role, StopReason, StreamEvent, ToolCall, ToolSpec, Usage,
};
use ppi_providers::{
    Catalog, CompatMode, MockProvider, MockTurn, OpenAiCompatProvider, ProviderProfile,
    ProviderStore, build_request_body, parse_chunk_events, profile_from_preset,
};
use serde_json::json;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

fn deepseek_reasoner_spec() -> ModelSpec {
    Catalog::builtin()
        .resolve(Some("deepseek"), Some("deepseek-reasoner"))
        .expect("builtin deepseek-reasoner")
        .model
}

fn openai_o3_spec() -> ModelSpec {
    Catalog::builtin()
        .resolve(Some("openai"), Some("o3-mini"))
        .expect("builtin o3-mini")
        .model
}

#[test]
fn request_body_replays_deepseek_reasoning_only_on_tool_turns() {
    let assistant_with_tool = Message {
        role: Role::Assistant,
        content: vec![
            ContentBlock::Thinking {
                text: "Let me inspect Cargo.toml first.".to_string(),
            },
            ContentBlock::ToolCall(ToolCall {
                id: "call_1".to_string(),
                name: "read".to_string(),
                arguments: json!({"path": "Cargo.toml"}),
            }),
        ],
        tool_call_id: None,
        tool_name: None,
        is_error: false,
    };

    let assistant_plain = Message {
        role: Role::Assistant,
        content: vec![
            ContentBlock::Thinking {
                text: "Final thought.".to_string(),
            },
            ContentBlock::Text {
                text: "Done!".to_string(),
            },
        ],
        tool_call_id: None,
        tool_name: None,
        is_error: false,
    };

    let req = ChatRequest {
        model: deepseek_reasoner_spec(),
        messages: vec![
            Message::system("You are helpful."),
            Message::user("Read Cargo.toml"),
            assistant_with_tool,
            Message::tool_result("call_1", "read", "[workspace]", false),
            assistant_plain,
        ],
        tools: vec![ToolSpec {
            name: "read".to_string(),
            description: "Read a file".to_string(),
            parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
        }],
        temperature: Some(0.2),
        max_tokens: Some(4096),
    };

    let body = build_request_body(&req);
    assert_eq!(body["model"], "deepseek-reasoner");
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"]["include_usage"], true);
    assert_eq!(body["max_tokens"], 4096);
    assert!(body.get("max_completion_tokens").is_none());

    let msgs = body["messages"].as_array().expect("messages array");
    assert_eq!(msgs.len(), 5);

    // Assistant tool turn MUST include reasoning_content and OpenAI tool_calls format.
    let tool_turn = &msgs[2];
    assert_eq!(tool_turn["role"], "assistant");
    assert_eq!(
        tool_turn["reasoning_content"],
        "Let me inspect Cargo.toml first."
    );
    let tool_calls = tool_turn["tool_calls"].as_array().expect("tool_calls");
    assert_eq!(tool_calls.len(), 1);
    assert_eq!(tool_calls[0]["id"], "call_1");
    assert_eq!(tool_calls[0]["type"], "function");
    assert_eq!(tool_calls[0]["function"]["name"], "read");
    assert_eq!(
        tool_calls[0]["function"]["arguments"],
        "{\"path\":\"Cargo.toml\"}"
    );

    // Tool result turn.
    let tool_res = &msgs[3];
    assert_eq!(tool_res["role"], "tool");
    assert_eq!(tool_res["tool_call_id"], "call_1");
    assert_eq!(tool_res["content"], "[workspace]");

    // Plain assistant turn without tool calls omits reasoning_content.
    let plain_turn = &msgs[4];
    assert_eq!(plain_turn["role"], "assistant");
    assert_eq!(plain_turn["content"], "Done!");
    assert!(plain_turn.get("reasoning_content").is_none());
}

#[test]
fn request_body_respects_compat_flags() {
    let mut model = openai_o3_spec();
    model.compat.send_stream_options_usage = false;
    model.compat.replay_reasoning_in_tool_turns = false;

    let assistant_with_tool = Message {
        role: Role::Assistant,
        content: vec![
            ContentBlock::Thinking {
                text: "Hidden reasoning".to_string(),
            },
            ContentBlock::ToolCall(ToolCall {
                id: "tc_1".to_string(),
                name: "ls".to_string(),
                arguments: json!({}),
            }),
        ],
        tool_call_id: None,
        tool_name: None,
        is_error: false,
    };

    let req = ChatRequest {
        model,
        messages: vec![assistant_with_tool],
        tools: vec![],
        temperature: None,
        max_tokens: Some(2048),
    };

    let body = build_request_body(&req);
    assert_eq!(body["max_completion_tokens"], 2048);
    assert!(body.get("max_tokens").is_none());
    assert!(body.get("stream_options").is_none());
    assert!(body.get("tools").is_none());
    assert!(body["messages"][0].get("reasoning_content").is_none());
}

#[test]
fn parse_chunk_events_deepseek_reasoning_text_and_cache_hit_usage() {
    let compat = ProviderCompat::deepseek_default();

    let chunk1 = r#"{"choices":[{"index":0,"delta":{"reasoning_content":"step 1"},"finish_reason":null}]}"#;
    let chunk2 = r#"{"choices":[{"index":0,"delta":{"content":"Answer"},"finish_reason":null}]}"#;
    let chunk3 = r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":1000,"completion_tokens":200,"prompt_cache_hit_tokens":750,"prompt_cache_miss_tokens":250}}"#;

    let ev1 = parse_chunk_events(chunk1, &compat).expect("chunk1");
    assert!(matches!(ev1.as_slice(), [StreamEvent::ThinkingDelta(s)] if s == "step 1"));

    let ev2 = parse_chunk_events(chunk2, &compat).expect("chunk2");
    assert!(matches!(ev2.as_slice(), [StreamEvent::TextDelta(s)] if s == "Answer"));

    let ev3 = parse_chunk_events(chunk3, &compat).expect("chunk3");
    assert_eq!(ev3.len(), 2);
    match &ev3[0] {
        StreamEvent::Usage(u) => {
            assert_eq!(u.input_tokens, 1000);
            assert_eq!(u.output_tokens, 200);
            assert_eq!(u.cache_read_tokens, 750);
            assert_eq!(u.cache_write_tokens, 0);
        }
        other => panic!("expected Usage before Done, got {other:?}"),
    }
    assert!(matches!(ev3[1], StreamEvent::Done(StopReason::Stop)));
}

#[test]
fn parse_chunk_events_openai_tool_call_deltas_and_cached_tokens() {
    let compat = ProviderCompat::openai_default();

    let c1 = r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_abc","type":"function","function":{"name":"read","arguments":"{\"pa"}}]},"finish_reason":null}]}"#;
    let c2 = r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"a.rs\"}"}}]},"finish_reason":null}]}"#;
    let c3 = r#"{"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}"#;
    let c4 = r#"{"choices":[],"usage":{"prompt_tokens":500,"completion_tokens":40,"prompt_tokens_details":{"cached_tokens":320}}}"#;

    let e1 = parse_chunk_events(c1, &compat).expect("c1");
    assert_eq!(e1.len(), 1);
    match &e1[0] {
        StreamEvent::ToolCallDelta {
            index,
            id,
            name,
            arguments_delta,
        } => {
            assert_eq!(*index, 0);
            assert_eq!(id.as_deref(), Some("call_abc"));
            assert_eq!(name.as_deref(), Some("read"));
            assert_eq!(arguments_delta, "{\"pa");
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let e2 = parse_chunk_events(c2, &compat).expect("c2");
    match &e2[0] {
        StreamEvent::ToolCallDelta {
            index,
            id,
            name,
            arguments_delta,
        } => {
            assert_eq!(*index, 0);
            assert!(id.is_none());
            assert!(name.is_none());
            assert_eq!(arguments_delta, "th\":\"a.rs\"}");
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let e3 = parse_chunk_events(c3, &compat).expect("c3");
    assert!(matches!(e3.as_slice(), [StreamEvent::Done(StopReason::ToolUse)]));

    let e4 = parse_chunk_events(c4, &compat).expect("c4");
    match e4.as_slice() {
        [StreamEvent::Usage(u)] => {
            assert_eq!(u.input_tokens, 500);
            assert_eq!(u.output_tokens, 40);
            assert_eq!(u.cache_read_tokens, 320);
        }
        other => panic!("unexpected usage events: {other:?}"),
    }
}

#[test]
fn parse_chunk_events_custom_reasoning_field_and_length_reason() {
    let compat = ProviderCompat {
        reasoning_field: Some("reasoning".to_string()),
        ..ProviderCompat::openai_default()
    };

    let chunk = r#"{"choices":[{"index":0,"delta":{"reasoning":"thinking..."},"finish_reason":"length"}]}"#;
    let events = parse_chunk_events(chunk, &compat).expect("custom reasoning");
    assert_eq!(events.len(), 2);
    assert!(matches!(&events[0], StreamEvent::ThinkingDelta(s) if s == "thinking..."));
    assert!(matches!(&events[1], StreamEvent::Done(StopReason::Length)));
}

#[test]
fn parse_chunk_events_reasoning_alias_fallback() {
    let ds_compat = ProviderCompat::deepseek_default();

    // Primary field is `reasoning_content`, but `delta.reasoning` alias still parses as ThinkingDelta.
    let alias_only = r#"{"choices":[{"index":0,"delta":{"reasoning":"mimo thought"},"finish_reason":null}]}"#;
    let ev1 = parse_chunk_events(alias_only, &ds_compat).expect("alias only");
    assert!(matches!(ev1.as_slice(), [StreamEvent::ThinkingDelta(s)] if s == "mimo thought"));

    // Empty primary field falls back to non-empty `delta.reasoning`.
    let empty_primary = r#"{"choices":[{"index":0,"delta":{"reasoning_content":"","reasoning":"fallback thought"},"finish_reason":null}]}"#;
    let ev2 = parse_chunk_events(empty_primary, &ds_compat).expect("empty primary fallback");
    assert!(matches!(ev2.as_slice(), [StreamEvent::ThinkingDelta(s)] if s == "fallback thought"));

    // Also works under openai_default() where reasoning_field is None.
    let oai_compat = ProviderCompat::openai_default();
    let ev3 = parse_chunk_events(alias_only, &oai_compat).expect("openai alias fallback");
    assert!(matches!(ev3.as_slice(), [StreamEvent::ThinkingDelta(s)] if s == "mimo thought"));
}

#[test]
fn catalog_builtin_mimo_preset_and_list_models() {
    let catalog = Catalog::builtin();

    let preset = catalog
        .provider_preset("mimo")
        .expect("builtin mimo provider preset");
    assert_eq!(preset.name, "Xiaomi MiMo Token Plan CN");
    assert_eq!(preset.base_url, "https://token-plan-cn.xiaomimimo.com/v1");
    assert_eq!(preset.api_key_env, "MIMO_API_KEY");
    assert!(preset.compat.replay_reasoning_in_tool_turns);
    assert_eq!(
        preset.compat.reasoning_field.as_deref(),
        Some("reasoning_content")
    );

    // Default model for provider "mimo" is mimo-v2.6-pro.
    let pro = catalog
        .resolve(Some("mimo"), None)
        .expect("resolve default mimo model");
    assert_eq!(pro.model.id, "mimo-v2.6-pro");
    assert_eq!(pro.model.provider, "mimo");
    assert_eq!(pro.model.context_window, 262_144);
    assert_eq!(pro.model.max_output_tokens, 32_768);
    assert!(pro.model.supports_thinking);
    assert_eq!(pro.base_url, "https://token-plan-cn.xiaomimimo.com/v1");
    assert_eq!(pro.api_key_env, "MIMO_API_KEY");

    // Explicit provider + model and model-only resolution.
    let flash = catalog
        .resolve(Some("mimo"), Some("mimo-v2.6-flash"))
        .expect("resolve mimo-v2.6-flash");
    assert_eq!(flash.model.context_window, 262_144);
    assert_eq!(flash.model.max_output_tokens, 32_768);
    assert!(flash.model.supports_thinking);

    let ultra = catalog
        .resolve(None, Some("mimo-v2.6-pro-ultraspeed"))
        .expect("resolve mimo-v2.6-pro-ultraspeed without provider");
    assert_eq!(ultra.model.provider, "mimo");
    assert_eq!(ultra.base_url, "https://token-plan-cn.xiaomimimo.com/v1");
    assert_eq!(ultra.api_key_env, "MIMO_API_KEY");
    assert_eq!(ultra.model.context_window, 262_144);
    assert_eq!(ultra.model.max_output_tokens, 32_768);
    assert!(ultra.model.supports_thinking);

    // All 3 MiMo models appear in list_models().
    let model_ids: Vec<String> = catalog.list_models().into_iter().map(|m| m.id).collect();
    for expected in [
        "mimo-v2.6-pro",
        "mimo-v2.6-flash",
        "mimo-v2.6-pro-ultraspeed",
    ] {
        assert!(
            model_ids.iter().any(|id| id == expected),
            "expected '{expected}' in list_models(): {model_ids:?}"
        );
    }
}

#[test]
fn catalog_has_all_12_builtin_presets_with_expected_metadata() {
    let catalog = Catalog::builtin();
    let expected: &[(&str, &str, &str, bool, &[&str])] = &[
        (
            "deepseek",
            "https://api.deepseek.com/v1",
            "DEEPSEEK_API_KEY",
            true,
            &["deepseek-chat", "deepseek-reasoner"],
        ),
        (
            "mimo",
            "https://token-plan-cn.xiaomimimo.com/v1",
            "MIMO_API_KEY",
            true,
            &["mimo-v2.6-pro", "mimo-v2.6-flash", "mimo-v2.6-pro-ultraspeed"],
        ),
        (
            "mimo-sgp",
            "https://token-plan-sgp.xiaomimimo.com/v1",
            "MIMO_SGP_API_KEY",
            true,
            &["mimo-v2.6-pro", "mimo-v2.6-flash"],
        ),
        (
            "openai",
            "https://api.openai.com/v1",
            "OPENAI_API_KEY",
            true,
            &["gpt-4o", "gpt-4.1", "o3-mini"],
        ),
        (
            "openrouter",
            "https://openrouter.ai/api/v1",
            "OPENROUTER_API_KEY",
            true,
            &["anthropic/claude-sonnet-4", "openai/gpt-4.1", "deepseek/deepseek-r1"],
        ),
        (
            "siliconflow",
            "https://api.siliconflow.cn/v1",
            "SILICONFLOW_API_KEY",
            true,
            &[
                "deepseek-ai/DeepSeek-V3",
                "deepseek-ai/DeepSeek-R1",
                "Qwen/Qwen2.5-Coder-32B-Instruct",
            ],
        ),
        (
            "kimi",
            "https://api.moonshot.cn/v1",
            "MOONSHOT_API_KEY",
            true,
            &["kimi-k2-0905-preview", "kimi-k2-thinking"],
        ),
        (
            "zhipu",
            "https://open.bigmodel.cn/api/paas/v4",
            "ZHIPU_API_KEY",
            true,
            &["glm-4.5", "glm-4.5-air"],
        ),
        (
            "minimax",
            "https://api.minimaxi.com/v1",
            "MINIMAX_API_KEY",
            true,
            &["MiniMax-M1"],
        ),
        (
            "qwen",
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            "DASHSCOPE_API_KEY",
            true,
            &["qwen3-coder-plus", "qwen-plus", "qwq-32b"],
        ),
        (
            "volcengine",
            "https://ark.cn-beijing.volces.com/api/v3",
            "ARK_API_KEY",
            true,
            &["deepseek-v3", "doubao-seed-1-6"],
        ),
        (
            "ollama",
            "http://127.0.0.1:11434/v1",
            "",
            false,
            &["qwen2.5-coder:14b", "deepseek-r1:14b"],
        ),
    ];

    assert_eq!(catalog.providers().len(), expected.len());
    for (id, base_url, api_key_env, requires_key, models) in expected {
        let p = catalog
            .provider_preset(id)
            .unwrap_or_else(|| panic!("missing builtin preset '{id}'"));
        assert_eq!(p.base_url, *base_url, "base_url mismatch for {id}");
        assert_eq!(p.api_key_env, *api_key_env, "api_key_env mismatch for {id}");
        assert_eq!(p.requires_api_key, *requires_key, "requires_api_key mismatch for {id}");
        let actual_models: Vec<&str> = p.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(actual_models, *models, "models mismatch for {id}");
    }

    let ollama = catalog.resolve(Some("ollama"), None).expect("resolve ollama");
    assert!(!ollama.requires_api_key);
    assert_eq!(ollama.model.id, "qwen2.5-coder:14b");
}

#[test]
fn provider_store_crud_persistence_and_catalog_merge_profiles() {
    let dir = TempDir::new().expect("tempdir");

    // Missing providers.json loads as empty default store.
    let mut store = ProviderStore::load(Some(dir.path())).expect("load empty");
    assert!(store.profiles.is_empty());
    assert!(store.active_profile.is_none());

    let builtin = Catalog::builtin();
    let mimo_preset = builtin.provider_preset("mimo").expect("mimo preset");
    let openai_preset = builtin.provider_preset("openai").expect("openai preset");

    // Create multi-account profile from preset + custom relay profile.
    let mut mimo_work =
        profile_from_preset(mimo_preset, Some("mimo-work"), Some("MiMo Work Account"));
    mimo_work.api_key = "sk-mimo-work-secret".to_string();
    assert!(mimo_work.compat_mode.is_deepseek());
    assert!(mimo_work.requires_api_key);

    let oai_prof = profile_from_preset(openai_preset, None, None);
    assert!(!oai_prof.compat_mode.is_deepseek());
    assert_eq!(oai_prof.compat_mode, CompatMode::OpenAi);

    let relay = ProviderProfile {
        id: "my-relay".to_string(),
        name: "Private Relay".to_string(),
        preset: None,
        base_url: "https://relay.internal.example/v1".to_string(),
        api_key: "sk-relay-123".to_string(),
        api_key_env: String::new(),
        models: vec!["relay-coder".to_string(), "relay-fast".to_string()],
        default_model: "relay-fast".to_string(),
        compat_mode: CompatMode::OpenAi,
        requires_api_key: true,
    };

    store.upsert(mimo_work);
    store.upsert(relay);
    assert!(store.set_active("mimo-work"));
    assert!(!store.set_active("nonexistent"));

    // make_unique_id sanitizes and deduplicates.
    assert_eq!(store.make_unique_id("My Relay!!"), "my-relay-2");
    assert_eq!(store.make_unique_id("  New_Profile 01 "), "new_profile-01");

    // clone_profile produces <id>-copy and <id>-copy-2.
    let c1 = store.clone_profile("mimo-work").expect("clone 1");
    assert_eq!(c1.id, "mimo-work-copy");
    assert_eq!(c1.name, "MiMo Work Account (Copy)");
    let c2 = store.clone_profile("mimo-work").expect("clone 2");
    assert_eq!(c2.id, "mimo-work-copy-2");

    // rename_or_upsert updates id in place and syncs active_profile.
    let mut renamed = store.get("mimo-work").expect("mimo-work").clone();
    renamed.id = "mimo-primary".to_string();
    renamed.name = "MiMo Primary".to_string();
    store.rename_or_upsert(Some("mimo-work"), renamed);
    assert!(store.get("mimo-work").is_none());
    assert!(store.get("mimo-primary").is_some());
    assert_eq!(store.active_profile.as_deref(), Some("mimo-primary"));

    // Save & reload round-trip.
    let saved_path = store.save(dir.path()).expect("save store");
    assert_eq!(saved_path, dir.path().join("providers.json"));
    let reloaded = ProviderStore::load(Some(dir.path())).expect("reload store");
    assert_eq!(reloaded.active_profile.as_deref(), Some("mimo-primary"));
    assert_eq!(reloaded.profiles.len(), 4);

    // Merge profiles into Catalog and resolve multi-account + custom relay.
    let mut catalog = Catalog::builtin();
    catalog.merge_profiles(&reloaded);

    let resolved_mimo = catalog
        .resolve(Some("mimo-primary"), None)
        .expect("resolve mimo-primary");
    assert_eq!(resolved_mimo.model.provider, "mimo-primary");
    assert_eq!(resolved_mimo.model.id, "mimo-v2.6-pro");
    assert_eq!(resolved_mimo.model.context_window, 262_144);
    assert!(resolved_mimo.model.compat.replay_reasoning_in_tool_turns);

    let resolved_relay = catalog
        .resolve(Some("my-relay"), None)
        .expect("resolve my-relay");
    assert_eq!(resolved_relay.base_url, "https://relay.internal.example/v1");
    assert_eq!(resolved_relay.model.id, "relay-fast");
    assert!(!resolved_relay.model.compat.replay_reasoning_in_tool_turns);

    // Delete active profile falls back to first remaining profile.
    let mut store_del = reloaded;
    assert!(store_del.delete("mimo-primary"));
    assert_eq!(store_del.active_profile.as_deref(), Some("my-relay"));
    assert!(!store_del.delete("does-not-exist"));
}

#[test]
fn catalog_defaults_models_json_override_and_arbitrary_slug() {
    let builtin = Catalog::builtin();
    let default = builtin.resolve(None, None).expect("default model");
    assert_eq!(default.model.provider, "deepseek");
    assert_eq!(default.model.id, "deepseek-chat");
    assert_eq!(default.api_key_env, "DEEPSEEK_API_KEY");
    assert!(!default.model.supports_thinking);
    assert_eq!(default.model.context_window, 128_000);
    assert_eq!(default.model.max_output_tokens, 8_192);

    // Resolving known OpenAI model without passing provider selects OpenAI automatically.
    let gpt = builtin
        .resolve(None, Some("gpt-4o"))
        .expect("resolve gpt-4o");
    assert_eq!(gpt.model.provider, "openai");
    assert_eq!(gpt.api_key_env, "OPENAI_API_KEY");

    // Unknown model slug under known provider inherits provider compat dynamically.
    let custom_slug = builtin
        .resolve(Some("deepseek"), Some("deepseek-v3.2-experimental"))
        .expect("arbitrary model slug");
    assert_eq!(custom_slug.model.id, "deepseek-v3.2-experimental");
    assert_eq!(custom_slug.model.provider, "deepseek");
    assert!(custom_slug.model.compat.replay_reasoning_in_tool_turns);
    assert_eq!(
        custom_slug.model.compat.reasoning_field.as_deref(),
        Some("reasoning_content")
    );

    // Missing models.json in ppi_home gracefully loads builtins.
    let dir = TempDir::new().expect("tempdir");
    let loaded_missing = Catalog::load(Some(dir.path())).expect("load without models.json");
    assert_eq!(loaded_missing.list_models().len(), builtin.list_models().len());

    // Write models.json overriding deepseek base_url and adding custom provider + model.
    let models_json = r#"{
      "providers": [
        {
          "id": "deepseek",
          "base_url": "https://proxy.example.com/deepseek/v1",
          "models": [
            {
              "id": "deepseek-custom-v4",
              "name": "DeepSeek Custom V4",
              "context_window": 256000,
              "max_output_tokens": 32768,
              "supports_thinking": true
            }
          ]
        },
        {
          "id": "local-vllm",
          "name": "Local vLLM",
          "base_url": "http://127.0.0.1:8000/v1",
          "api_key_env": "LOCAL_VLLM_KEY",
          "compat": {
            "reasoning_field": "reasoning",
            "replay_reasoning_in_tool_turns": true,
            "send_stream_options_usage": true,
            "use_max_completion_tokens": false
          },
          "models": [
            {
              "id": "qwen-coder-32b",
              "context_window": 65536
            }
          ]
        }
      ]
    }"#;
    std::fs::write(dir.path().join("models.json"), models_json).expect("write models.json");

    let catalog = Catalog::load(Some(dir.path())).expect("load models.json");
    let ds = catalog
        .resolve(Some("deepseek"), Some("deepseek-custom-v4"))
        .expect("custom deepseek model");
    assert_eq!(ds.base_url, "https://proxy.example.com/deepseek/v1");
    assert_eq!(ds.model.context_window, 256_000);
    assert!(ds.model.supports_thinking);
    assert!(ds.model.compat.replay_reasoning_in_tool_turns);

    let local = catalog
        .resolve(Some("local-vllm"), Some("any-unlisted-model"))
        .expect("custom provider unknown slug");
    assert_eq!(local.base_url, "http://127.0.0.1:8000/v1");
    assert_eq!(local.api_key_env, "LOCAL_VLLM_KEY");
    assert_eq!(local.model.compat.reasoning_field.as_deref(), Some("reasoning"));
    assert!(local.model.compat.replay_reasoning_in_tool_turns);

    assert!(catalog.provider_preset("local-vllm").is_some());
    assert!(catalog.resolve(Some("does-not-exist"), None).is_err());
}

#[tokio::test]
async fn mock_provider_records_requests_and_streams_turns() {
    let provider = MockProvider::new(vec![
        MockTurn::thinking_and_text("hmm", "calling tool").with_usage(Usage {
            input_tokens: 10,
            output_tokens: 5,
            cache_read_tokens: 4,
            cache_write_tokens: 0,
        }),
        MockTurn::tool_calls(vec![ToolCall {
            id: "c1".to_string(),
            name: "read".to_string(),
            arguments: json!({"path": "README.md"}),
        }]),
        MockTurn::text("All done"),
    ]);

    let req = ChatRequest {
        model: deepseek_reasoner_spec(),
        messages: vec![Message::user("hi")],
        tools: vec![],
        temperature: None,
        max_tokens: None,
    };

    let cancel = CancellationToken::new();

    // Turn 1
    let mut s1 = provider
        .stream(req.clone(), cancel.clone())
        .await
        .expect("turn 1");
    let mut turn1_events = Vec::new();
    while let Some(item) = s1.next().await {
        turn1_events.push(item.expect("event"));
    }
    assert_eq!(turn1_events.len(), 4);
    assert!(matches!(&turn1_events[0], StreamEvent::ThinkingDelta(t) if t == "hmm"));
    assert!(matches!(&turn1_events[1], StreamEvent::TextDelta(t) if t == "calling tool"));
    assert!(matches!(&turn1_events[2], StreamEvent::Usage(u) if u.cache_read_tokens == 4));
    assert!(matches!(&turn1_events[3], StreamEvent::Done(StopReason::Stop)));

    // Turn 2 (tool call)
    let mut s2 = provider
        .stream(req.clone(), cancel.clone())
        .await
        .expect("turn 2");
    let mut turn2_events = Vec::new();
    while let Some(item) = s2.next().await {
        turn2_events.push(item.expect("event"));
    }
    assert!(matches!(
        &turn2_events[0],
        StreamEvent::ToolCallDelta { index: 0, id: Some(id), name: Some(name), arguments_delta }
        if id == "c1" && name == "read" && arguments_delta == "{\"path\":\"README.md\"}"
    ));
    assert!(matches!(&turn2_events[1], StreamEvent::Done(StopReason::ToolUse)));

    // Turn 3 (cancelled mid-stream)
    cancel.cancel();
    let mut s3 = provider
        .stream(req.clone(), cancel.clone())
        .await
        .expect("turn 3");
    let aborted = s3.next().await.expect("one event").expect("ok");
    assert!(matches!(aborted, StreamEvent::Done(StopReason::Aborted)));

    // Turn 4 (exhausted)
    let err = provider
        .stream(req, CancellationToken::new())
        .await
        .err()
        .expect("exhausted turns should error");
    assert!(matches!(err, ProviderError::InvalidConfig(_)));

    assert_eq!(provider.recorded_requests().len(), 4);
}

async fn read_http_request(sock: &mut tokio::net::TcpStream) -> String {
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    let mut header_end = None;
    let mut content_length = 0usize;

    loop {
        let n = sock.read(&mut buf).await.expect("read request");
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buf[..n]);

        if header_end.is_none()
            && let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n")
        {
            let end = pos + 4;
            header_end = Some(end);
            let headers = String::from_utf8_lossy(&data[..end]);
            for line in headers.lines() {
                if let Some((k, v)) = line.split_once(':')
                    && k.eq_ignore_ascii_case("content-length")
                {
                    content_length = v.trim().parse().unwrap_or(0);
                }
            }
        }

        if let Some(end) = header_end
            && data.len() >= end + content_length
        {
            break;
        }
    }

    String::from_utf8_lossy(&data).into_owned()
}

#[tokio::test]
async fn openai_compat_provider_streams_local_sse_and_maps_http_errors() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");

    // Spawn mock HTTP server that responds to 1st request with SSE (finish_reason before usage)
    // and 2nd request with HTTP 400 JSON error.
    let server = tokio::spawn(async move {
        // Request 1: streaming SSE
        let (mut sock, _) = listener.accept().await.expect("accept 1");
        let raw_req = read_http_request(&mut sock).await;
        assert!(raw_req.starts_with("POST /v1/chat/completions HTTP/1.1"));
        assert!(raw_req.to_lowercase().contains("authorization: bearer test-secret"));

        let sse_body = concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"plan\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":3,\"prompt_cache_hit_tokens\":8}}\n\n",
            "data: [DONE]\n\n",
        );
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            sse_body.len(),
            sse_body
        );
        sock.write_all(resp.as_bytes()).await.expect("write 1");
        let _ = sock.shutdown().await;
        drop(sock);

        // Request 2: HTTP 400 error
        let (mut sock2, _) = listener.accept().await.expect("accept 2");
        let _ = read_http_request(&mut sock2).await;
        let err_body = r#"{"error":{"message":"Missing reasoning_content"}}"#;
        let resp2 = format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            err_body.len(),
            err_body
        );
        sock2.write_all(resp2.as_bytes()).await.expect("write 2");
        let _ = sock2.shutdown().await;
    });

    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("no_proxy client");
    let provider = OpenAiCompatProvider::with_client(
        "deepseek",
        format!("http://{addr}/v1"),
        "test-secret",
        client,
    )
    .expect("provider");

    let req = ChatRequest {
        model: deepseek_reasoner_spec(),
        messages: vec![Message::user("hello")],
        tools: vec![],
        temperature: None,
        max_tokens: None,
    };

    let mut stream = provider
        .stream(req.clone(), CancellationToken::new())
        .await
        .expect("stream 1");
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        events.push(item.expect("ok event"));
    }

    // Usage from trailing chunk MUST arrive before final Done(Stop).
    assert_eq!(events.len(), 4);
    assert!(matches!(&events[0], StreamEvent::ThinkingDelta(s) if s == "plan"));
    assert!(matches!(&events[1], StreamEvent::TextDelta(s) if s == "ok"));
    assert!(matches!(&events[2], StreamEvent::Usage(u) if u.input_tokens == 12 && u.cache_read_tokens == 8));
    assert!(matches!(&events[3], StreamEvent::Done(StopReason::Stop)));

    // 2nd request returns ProviderError::Api { status: 400, message }
    let err = provider
        .stream(req, CancellationToken::new())
        .await
        .err()
        .expect("expected 400 error");
    match err {
        ProviderError::Api { status, message } => {
            assert_eq!(status, 400);
            assert_eq!(message, "Missing reasoning_content");
        }
        other => panic!("expected ProviderError::Api, got {other:?}"),
    }

    server.await.expect("server task");
}
