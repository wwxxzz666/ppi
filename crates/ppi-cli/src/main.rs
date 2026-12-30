use std::io::{IsTerminal, Read};
use std::path::Path;

use anyhow::{Context, Result, bail};
use clap::Parser;
use ppi_cli::args::{CliArgs, CliCommand, OutputMode};
use ppi_cli::config::ppi_home;
use ppi_cli::modes::{
    json::run_json, print::run_print_with_session, repl::run_repl, rpc::run_rpc, tui::run_tui_mode,
};
use ppi_cli::prompt::build_user_prompt;
use ppi_cli::provider_cli::run_provider_command;
use ppi_cli::{build_runtime_context, format_model_list, load_merged_catalog};
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() -> Result<()> {
    init_tracing();

    let args = CliArgs::parse();
    let home = ppi_home();
    let cwd = match &args.cwd {
        Some(dir) => dir.clone(),
        None => std::env::current_dir().context("Failed to determine current directory")?,
    };

    if let Some(CliCommand::Provider { action }) = args.command {
        return run_provider_command(action, home.as_deref(), &cwd);
    }

    let (catalog, _) = load_merged_catalog(home.as_deref())?;

    if args.list_models {
        print!("{}", format_model_list(&catalog));
        return Ok(());
    }

    match args.mode {
        OutputMode::Rpc => {
            let mut ctx = build_runtime_context(&args, home.as_deref(), &cwd, catalog, true)?;
            run_rpc(&mut ctx).await
        }
        OutputMode::Repl => {
            let mut ctx = build_runtime_context(&args, home.as_deref(), &cwd, catalog, true)?;
            run_repl(&mut ctx).await
        }
        OutputMode::Json => {
            let user_prompt = read_single_shot_prompt(&args, &cwd)?;
            if user_prompt.is_empty() {
                bail!("--mode json requires a positional prompt or piped stdin");
            }
            let mut ctx = build_runtime_context(&args, home.as_deref(), &cwd, catalog, false)?;
            let system_prompt = ctx.system_prompt();
            let config = ctx.agent_config();
            let cancel = install_ctrl_c_cancel();
            let mut stdout = std::io::stdout();
            run_json(
                ctx.provider,
                ctx.tools,
                config,
                system_prompt,
                user_prompt,
                &mut ctx.session,
                &mut stdout,
                cancel,
            )
            .await?;
            Ok(())
        }
        OutputMode::Text => {
            let interactive_tty = !args.print
                && args.prompt.is_empty()
                && !args.stdin
                && std::io::stdin().is_terminal()
                && std::io::stdout().is_terminal();

            if interactive_tty {
                let mut ctx = build_runtime_context(&args, home.as_deref(), &cwd, catalog, true)?;
                if args.no_tui {
                    return run_repl(&mut ctx).await;
                }
                return run_tui_mode(&mut ctx).await;
            }

            let user_prompt = read_single_shot_prompt(&args, &cwd)?;
            if user_prompt.is_empty() {
                print_usage_hint();
                return Ok(());
            }

            let mut ctx = build_runtime_context(&args, home.as_deref(), &cwd, catalog, false)?;
            let system_prompt = ctx.system_prompt();
            let config = ctx.agent_config();
            let cancel = install_ctrl_c_cancel();
            let mut stdout = std::io::stdout();
            let mut stderr = std::io::stderr();
            run_print_with_session(
                ctx.provider,
                ctx.tools,
                config,
                system_prompt,
                user_prompt,
                args.show_thinking,
                &mut ctx.session,
                &mut stdout,
                &mut stderr,
                cancel,
            )
            .await?;
            Ok(())
        }
    }
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .without_time()
        .try_init();
}

fn install_ctrl_c_cancel() -> CancellationToken {
    let cancel = CancellationToken::new();
    let cancel_signal = cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            cancel_signal.cancel();
        }
    });
    cancel
}

fn read_single_shot_prompt(args: &CliArgs, cwd: &Path) -> Result<String> {
    let (prompt_args, explicit_stdin) = extract_stdin_marker(&args.prompt, args.stdin);
    let stdin_text = read_piped_stdin(prompt_args.is_empty(), explicit_stdin)?;
    build_user_prompt(&prompt_args, stdin_text.as_deref(), cwd)
}

fn extract_stdin_marker(prompt: &[String], stdin_flag: bool) -> (Vec<String>, bool) {
    let mut explicit = stdin_flag;
    let mut filtered = Vec::with_capacity(prompt.len());
    for token in prompt {
        if token == "-" {
            explicit = true;
        } else {
            filtered.push(token.clone());
        }
    }
    (filtered, explicit)
}

fn read_piped_stdin(prompt_empty: bool, explicit_stdin: bool) -> Result<Option<String>> {
    if !prompt_empty && !explicit_stdin {
        return Ok(None);
    }
    let stdin = std::io::stdin();
    if !explicit_stdin && stdin.is_terminal() {
        return Ok(None);
    }
    let mut buf = String::new();
    stdin
        .lock()
        .read_to_string(&mut buf)
        .context("Failed to read piped stdin")?;
    Ok(Some(buf))
}

fn print_usage_hint() {
    eprintln!(
        "No prompt provided.\n\n\
         Usage:\n  \
           ppi                                   # interactive TUI (default on TTY)\n  \
           ppi provider list                     # list/manage saved provider profiles\n  \
           ppi --no-tui  /  ppi --mode repl      # plain line-based interactive REPL\n  \
           ppi -p \"Explain @Cargo.toml\"          # single-shot print mode\n  \
           ppi -c -p \"Continue from last turn\"   # continue latest session\n  \
           ppi --mode json -p \"List files\"       # JSONL event stream\n  \
           ppi --mode rpc                        # JSONL RPC stdin/stdout mode\n  \
           echo \"Summarize this\" | ppi           # piped stdin\n  \
           ppi --list-models\n  \
           ppi --help"
    );
}
