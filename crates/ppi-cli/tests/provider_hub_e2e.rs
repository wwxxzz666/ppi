use std::fs;
use std::process::{Command, Stdio};
use std::sync::Arc;

use ppi_cli::auth::AuthStore;
use ppi_cli::commands::ReplContext;
use ppi_cli::config::AppConfig;
use ppi_cli::default_provider_factory;
use ppi_cli::modes::tui::{build_preset_templates, build_provider_cards, run_tui_controller};
use ppi_core::{ToolRegistry, Usage};
use ppi_providers::{Catalog, MockProvider, ProviderStore};
use ppi_tools::ShellKind;
use ppi_tui::{NoticeKind, ProfileDraft, TuiAction, TuiUpdate};
use tempfile::TempDir;
use tokio::sync::mpsc;

#[test]
fn cli_provider_subcommands_e2e_and_print_regression() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("ppi_home");
    let bin = env!("CARGO_BIN_EXE_ppi");

    let run = |args: &[&str]| {
        Command::new(bin)
            .args(args)
            .env("PPI_HOME", &home)
            .env_remove("DEEPSEEK_API_KEY")
            .env_remove("MIMO_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .env_remove("PPI_API_KEY")
            .output()
            .expect("failed to execute ppi")
    };

    // 1. `ppi provider presets` lists all 12 built-in presets
    let presets = run(&["provider", "presets"]);
    assert!(
        presets.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&presets.stderr)
    );
    let presets_out = String::from_utf8_lossy(&presets.stdout);
    for id in [
        "deepseek",
        "mimo",
        "mimo-sgp",
        "openai",
        "openrouter",
        "siliconflow",
        "kimi",
        "zhipu",
        "minimax",
        "qwen",
        "volcengine",
        "ollama",
    ] {
        assert!(presets_out.contains(id), "missing preset '{id}':\n{presets_out}");
    }

    // 2. Add preset profile (mimo-main) with --use
    let secret_mimo = "tp-secret999xyz";
    let add1 = run(&[
        "provider",
        "add",
        "--preset",
        "mimo",
        "--id",
        "mimo-main",
        "--api-key",
        secret_mimo,
        "--use",
    ]);
    assert!(
        add1.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&add1.stderr)
    );
    let add1_out = String::from_utf8_lossy(&add1.stdout);
    assert!(!add1_out.contains(secret_mimo), "raw key leaked: {add1_out}");

    // 3. Add custom relay profile
    let secret_relay = "sk-relay888abcdef";
    let add2 = run(&[
        "provider",
        "add",
        "--id",
        "my-relay",
        "--name",
        "My Relay",
        "--base-url",
        "https://relay.example/v1",
        "--api-key",
        secret_relay,
        "--models",
        "gpt-4.1,deepseek-v3",
    ]);
    assert!(
        add2.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&add2.stderr)
    );
    assert!(!String::from_utf8_lossy(&add2.stdout).contains(secret_relay));

    // 4. `ppi provider list` NEVER leaks raw keys, shows masked keys + active marker
    let list = run(&["provider", "list"]);
    assert!(list.status.success());
    let list_out = String::from_utf8_lossy(&list.stdout);
    assert!(list_out.contains("mimo-main"), "list:\n{list_out}");
    assert!(list_out.contains("my-relay"), "list:\n{list_out}");
    assert!(list_out.contains("local"), "ollama local missing:\n{list_out}");
    assert!(!list_out.contains(secret_mimo), "raw mimo key leaked:\n{list_out}");
    assert!(!list_out.contains(secret_relay), "raw relay key leaked:\n{list_out}");

    // 5. Clone mimo-main -> mimo-main-copy
    let cloned = run(&["provider", "clone", "mimo-main"]);
    assert!(
        cloned.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&cloned.stderr)
    );
    assert!(String::from_utf8_lossy(&cloned.stdout).contains("mimo-main-copy"));

    // 6. Edit my-relay display name
    let edited = run(&["provider", "edit", "my-relay", "--name", "Fast Relay"]);
    assert!(
        edited.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&edited.stderr)
    );

    // 7. Use my-relay deepseek-v3
    let switched = run(&["provider", "use", "my-relay", "deepseek-v3"]);
    assert!(
        switched.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&switched.stderr)
    );
    let cfg = AppConfig::load(Some(&home), tmp.path()).unwrap();
    assert_eq!(cfg.default_provider.as_deref(), Some("my-relay"));
    assert_eq!(cfg.default_model.as_deref(), Some("deepseek-v3"));

    // 8. Remove mimo-main-copy
    let removed = run(&["provider", "rm", "mimo-main-copy"]);
    assert!(
        removed.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&removed.stderr)
    );

    let store = ProviderStore::load(Some(&home)).unwrap();
    assert!(store.get("mimo-main-copy").is_none());
    assert_eq!(store.get("my-relay").unwrap().name, "Fast Relay");
    assert_eq!(store.active_profile.as_deref(), Some("my-relay"));

    // 9. Regression: `ppi -p "provider word test"` does NOT invoke the `provider` subcommand
    let print_check = Command::new(bin)
        .args(["--provider", "deepseek", "-p", "provider word test"])
        .env("PPI_HOME", &home)
        .env_remove("DEEPSEEK_API_KEY")
        .env_remove("PPI_API_KEY")
        .stdin(Stdio::null())
        .output()
        .expect("failed to execute ppi -p");
    assert!(!print_check.status.success());
    let err_text = String::from_utf8_lossy(&print_check.stderr);
    assert!(
        err_text.contains("Missing API key"),
        "expected missing key error (not subcommand parse error), got:\n{err_text}"
    );
}

#[tokio::test]
async fn tui_controller_provider_hub_crud_and_local_ollama() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("ppi_home");
    let cwd = tmp.path().join("proj");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&cwd).unwrap();

    let catalog = Catalog::builtin();
    let resolved = catalog.resolve(Some("deepseek"), Some("deepseek-chat")).unwrap();
    let mut ctx = ReplContext {
        session: None,
        ephemeral_messages: Vec::new(),
        catalog,
        resolved,
        provider: Arc::new(MockProvider::new(vec![])),
        provider_factory: default_provider_factory(None, None),
        provider_store: ProviderStore::default(),
        auth_store: AuthStore::default(),
        has_api_key: false,
        base_url_override: None,
        api_key_override: None,
        tools: ToolRegistry::new(),
        skills: Vec::new(),
        context_docs: Vec::new(),
        total_usage: Usage::default(),
        show_thinking: false,
        cwd: cwd.clone(),
        ppi_home: Some(home.clone()),
        shell: ShellKind::Auto,
        max_turns: 8,
        temperature: None,
        max_tokens: None,
    };

    // Preset templates include all 12 built-ins + custom
    let templates = build_preset_templates();
    assert_eq!(templates.len(), 13);
    assert_eq!(templates.last().unwrap().id, "custom");
    assert!(!build_provider_cards(&ctx).is_empty());

    let (action_tx, action_rx) = mpsc::unbounded_channel();
    let (update_tx, mut update_rx) = mpsc::unbounded_channel();

    let ctrl = tokio::spawn(async move {
        run_tui_controller(&mut ctx, action_rx, update_tx)
            .await
            .unwrap();
        ctx
    });

    // 1. Bare /provider opens Provider Hub
    action_tx
        .send(TuiAction::SlashCommand("/provider".to_string()))
        .unwrap();
    let mut saw_hub = false;
    while !saw_hub {
        if matches!(update_rx.recv().await.unwrap(), TuiUpdate::OpenProviderHub) {
            saw_hub = true;
        }
    }

    // 2. SaveProfile creates custom relay with masked key notice
    let relay_secret = "sk-relay-supersecret-777";
    action_tx
        .send(TuiAction::SaveProfile(ProfileDraft {
            original_id: None,
            id: "relay-1".to_string(),
            name: "Relay One".to_string(),
            preset: None,
            base_url: "https://relay.test/v1".to_string(),
            api_key: Some(relay_secret.to_string()),
            models: vec!["gpt-4.1".to_string(), "deepseek-r1".to_string()],
            default_model: "gpt-4.1".to_string(),
            is_deepseek_compat: true,
            requires_key: true,
            activate: true,
        }))
        .unwrap();

    let mut saw_relay_meta = false;
    let mut saw_relay_card = false;
    let mut saw_relay_notice = false;
    while !(saw_relay_meta && saw_relay_card && saw_relay_notice) {
        match update_rx.recv().await.unwrap() {
            TuiUpdate::Meta(m) if m.provider == "relay-1" => {
                assert!(m.has_api_key);
                assert_eq!(m.model, "gpt-4.1");
                saw_relay_meta = true;
            }
            TuiUpdate::ProvidersList(cards) => {
                let card = cards.iter().find(|c| c.id == "relay-1").unwrap();
                assert!(card.is_custom_profile);
                assert!(card.is_active);
                assert!(card.has_key);
                assert!(!card.api_key_masked.contains(relay_secret));
                assert!(card.api_key_masked.contains("sk-••••777"));
                saw_relay_card = true;
            }
            TuiUpdate::Notice { kind, text } if text.contains("Relay One") => {
                assert_eq!(kind, NoticeKind::Success);
                assert!(!text.contains(relay_secret), "raw secret leaked: {text}");
                saw_relay_notice = true;
            }
            _ => {}
        }
    }

    // 3. SwitchProvider to local ollama works with empty key & has_api_key == true
    action_tx
        .send(TuiAction::SwitchProvider {
            id: "ollama".to_string(),
        })
        .unwrap();
    let mut saw_ollama_meta = false;
    while !saw_ollama_meta {
        if let TuiUpdate::Meta(m) = update_rx.recv().await.unwrap()
            && m.provider == "ollama"
        {
            assert!(m.has_api_key, "local ollama must report has_api_key = true");
            saw_ollama_meta = true;
        }
    }

    // 4. CloneProfile clones relay-1 -> relay-1-copy
    action_tx
        .send(TuiAction::CloneProfile {
            id: "relay-1".to_string(),
        })
        .unwrap();
    let mut saw_clone = false;
    while !saw_clone {
        if let TuiUpdate::ProvidersList(cards) = update_rx.recv().await.unwrap()
            && cards.iter().any(|c| c.id == "relay-1-copy")
        {
            saw_clone = true;
        }
    }

    // 5. SaveProfile editing relay-1 with api_key: None preserves existing saved key!
    action_tx
        .send(TuiAction::SaveProfile(ProfileDraft {
            original_id: Some("relay-1".to_string()),
            id: "relay-1".to_string(),
            name: "Relay Renamed".to_string(),
            preset: None,
            base_url: "https://relay.test/v1".to_string(),
            api_key: None,
            models: vec!["gpt-4.1".to_string()],
            default_model: "gpt-4.1".to_string(),
            is_deepseek_compat: false,
            requires_key: true,
            activate: true,
        }))
        .unwrap();
    let mut saw_renamed = false;
    while !saw_renamed {
        if let TuiUpdate::Notice { kind, text } = update_rx.recv().await.unwrap()
            && text.contains("Relay Renamed")
        {
            assert_eq!(kind, NoticeKind::Success);
            assert!(!text.contains(relay_secret));
            saw_renamed = true;
        }
    }
    let persisted = ProviderStore::load(Some(&home)).unwrap();
    assert_eq!(persisted.get("relay-1").unwrap().api_key, relay_secret);

    // 6. DeleteProfile removes relay-1-copy
    action_tx
        .send(TuiAction::DeleteProfile {
            id: "relay-1-copy".to_string(),
        })
        .unwrap();
    let mut saw_deleted = false;
    while !saw_deleted {
        if let TuiUpdate::ProvidersList(cards) = update_rx.recv().await.unwrap()
            && !cards.iter().any(|c| c.id == "relay-1-copy")
        {
            saw_deleted = true;
        }
    }

    action_tx.send(TuiAction::Quit).unwrap();
    let final_ctx = ctrl.await.unwrap();
    assert!(final_ctx.provider_store.get("relay-1-copy").is_none());
    assert_eq!(
        final_ctx.provider_store.get("relay-1").unwrap().name,
        "Relay Renamed"
    );
}
