use std::io::{self, Stdout};
use std::sync::Once;
use std::time::Duration;

use crossterm::cursor::Show;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
    EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use futures::StreamExt;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::mpsc;

use crate::input::InputBuffer;
use crate::modal::{handle_modal_key, handle_modal_paste};
use crate::render::render_frame;
use crate::state::TuiState;
use crate::types::{TuiAction, TuiStartOptions, TuiUpdate};

const SPINNER_INTERVAL_MS: u64 = 100;
const PAGE_SCROLL_LINES: usize = 10;
const MOUSE_SCROLL_LINES: usize = 3;

static PANIC_HOOK_ONCE: Once = Once::new();

/// RAII guard that enters raw + alternate screen mode and always restores the terminal on drop.
struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        install_panic_hook();
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(err) = execute!(
            stdout,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste
        ) {
            restore_terminal_state();
            return Err(err);
        }
        let backend = CrosstermBackend::new(stdout);
        let terminal = match Terminal::new(backend) {
            Ok(term) => term,
            Err(err) => {
                restore_terminal_state();
                return Err(err);
            }
        };
        Ok(Self { terminal })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal_state();
    }
}

fn install_panic_hook() {
    PANIC_HOOK_ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal_state();
            prev(info);
        }));
    });
}

fn restore_terminal_state() {
    let _ = disable_raw_mode();
    let mut stdout = io::stdout();
    let _ = execute!(
        stdout,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen,
        Show
    );
}

/// Run the interactive full-screen `ppi` terminal UI event loop.
pub async fn run_tui(
    options: TuiStartOptions,
    action_tx: mpsc::UnboundedSender<TuiAction>,
    mut update_rx: mpsc::UnboundedReceiver<TuiUpdate>,
) -> io::Result<()> {
    let mut guard = TerminalGuard::enter()?;
    let mut state = TuiState::new(options);
    let mut input = InputBuffer::new();
    let mut events = EventStream::new();
    let mut spinner = tokio::time::interval(Duration::from_millis(SPINNER_INTERVAL_MS));

    guard
        .terminal
        .draw(|frame| render_frame(frame, &state, &input))?;

    loop {
        let mut needs_redraw = false;

        tokio::select! {
            maybe_event = events.next() => {
                match maybe_event {
                    Some(Ok(event)) => {
                        if handle_terminal_event(event, &mut state, &mut input, &action_tx) {
                            break;
                        }
                        needs_redraw = true;
                    }
                    Some(Err(err)) => return Err(err),
                    None => break,
                }
            }
            maybe_update = update_rx.recv() => {
                match maybe_update {
                    Some(update) => {
                        let should_exit = state.apply_update(update);
                        needs_redraw = true;
                        if should_exit {
                            break;
                        }
                    }
                    None => break,
                }
            }
            _ = spinner.tick() => {
                if state.is_running {
                    state.tick_spinner();
                    needs_redraw = true;
                }
            }
        }

        if needs_redraw {
            guard
                .terminal
                .draw(|frame| render_frame(frame, &state, &input))?;
        }
    }

    Ok(())
}

fn handle_terminal_event(
    event: Event,
    state: &mut TuiState,
    input: &mut InputBuffer,
    action_tx: &mpsc::UnboundedSender<TuiAction>,
) -> bool {
    match event {
        Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
            handle_key_event(key, state, input, action_tx)
        }
        Event::Mouse(mouse) if state.active_modal.is_none() => {
            match mouse.kind {
                MouseEventKind::ScrollUp => state.scroll_up(MOUSE_SCROLL_LINES),
                MouseEventKind::ScrollDown => state.scroll_down(MOUSE_SCROLL_LINES),
                _ => {}
            }
            false
        }
        Event::Paste(text) => {
            handle_paste_event(&text, state, input);
            false
        }
        Event::Resize(_, _) => false,
        _ => false,
    }
}

/// Process pasted clipboard text (routed to the active modal if one is open).
pub fn handle_paste_event(text: &str, state: &mut TuiState, input: &mut InputBuffer) {
    if state.active_modal.is_some() {
        handle_modal_paste(text, state);
    } else {
        input.insert_str(text);
        state.completion_idx = 0;
    }
}

/// Process a single key press. Returns `true` when the TUI loop should exit.
pub fn handle_key_event(
    key: KeyEvent,
    state: &mut TuiState,
    input: &mut InputBuffer,
    action_tx: &mpsc::UnboundedSender<TuiAction>,
) -> bool {
    if state.active_modal.is_some() {
        handle_modal_key(key, state, action_tx);
        return false;
    }

    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);

    match key.code {
        KeyCode::Char('c') if ctrl && !alt => {
            if state.is_running {
                let _ = action_tx.send(TuiAction::Abort);
            } else if !input.is_empty() {
                input.clear();
                state.completion_idx = 0;
            } else {
                let _ = action_tx.send(TuiAction::Quit);
                return true;
            }
        }
        KeyCode::Char('d') if ctrl && !alt => {
            if !state.is_running && input.is_empty() {
                let _ = action_tx.send(TuiAction::Quit);
                return true;
            }
        }
        KeyCode::Char('m') | KeyCode::Char('M') if ctrl && !alt => {
            state.open_provider_hub();
        }
        KeyCode::Char('t') if ctrl && !alt => {
            state.toggle_thinking();
        }
        KeyCode::Char('j') if ctrl && !alt => {
            input.insert_newline();
            state.completion_idx = 0;
        }
        KeyCode::Esc => {
            if state.is_running {
                let _ = action_tx.send(TuiAction::Abort);
            }
        }
        KeyCode::Enter if shift || alt => {
            input.insert_newline();
            state.completion_idx = 0;
        }
        KeyCode::Enter => {
            submit_input(state, input, action_tx);
        }
        KeyCode::Tab => {
            if input.apply_completion(&state.slash_commands, state.completion_idx) {
                state.completion_idx = 0;
            }
        }
        KeyCode::Up => {
            let match_count = input.matching_commands(&state.slash_commands).len();
            if match_count > 0 {
                state.completion_idx = (state.completion_idx + match_count - 1) % match_count;
            } else {
                input.move_up();
            }
        }
        KeyCode::Down => {
            let match_count = input.matching_commands(&state.slash_commands).len();
            if match_count > 0 {
                state.completion_idx = (state.completion_idx + 1) % match_count;
            } else {
                input.move_down();
            }
        }
        KeyCode::Left => input.move_left(),
        KeyCode::Right => input.move_right(),
        KeyCode::Home => input.move_home(),
        KeyCode::End => {
            if state.scroll_from_bottom > 0 {
                state.scroll_to_bottom();
            } else {
                input.move_end();
            }
        }
        KeyCode::PageUp => state.scroll_up(PAGE_SCROLL_LINES),
        KeyCode::PageDown => state.scroll_down(PAGE_SCROLL_LINES),
        KeyCode::Backspace => {
            input.backspace();
            state.completion_idx = 0;
        }
        KeyCode::Delete => {
            input.delete();
            state.completion_idx = 0;
        }
        KeyCode::Char(c) if (!ctrl && !alt) || (ctrl && alt) => {
            input.insert_char(c);
            state.completion_idx = 0;
        }
        _ => {}
    }

    false
}

fn submit_input(
    state: &mut TuiState,
    input: &mut InputBuffer,
    action_tx: &mpsc::UnboundedSender<TuiAction>,
) {
    let raw = input.text();
    let trimmed = raw.trim().to_string();
    if trimmed.is_empty() {
        return;
    }

    if state.is_running {
        input.push_history(raw);
        input.clear();
        state.completion_idx = 0;
        let _ = action_tx.send(TuiAction::Steer(trimmed));
        return;
    }

    if let Some(resolved) = input.resolve_slash_command(&state.slash_commands, state.completion_idx)
    {
        input.push_history(resolved.clone());
        input.clear();
        state.completion_idx = 0;
        dispatch_resolved_slash(resolved, state, action_tx);
        return;
    }

    input.push_history(raw);
    input.clear();
    state.completion_idx = 0;

    if trimmed.starts_with('/') {
        dispatch_resolved_slash(trimmed, state, action_tx);
    } else {
        state.push_user_message(trimmed.clone());
        let _ = action_tx.send(TuiAction::SubmitPrompt(trimmed));
    }
}

fn dispatch_resolved_slash(
    command: String,
    state: &mut TuiState,
    action_tx: &mpsc::UnboundedSender<TuiAction>,
) {
    let lower = command.trim().to_ascii_lowercase();
    if lower == "/provider" || lower == "/providers" {
        state.open_provider_hub();
    } else if lower == "/model" {
        state.open_model_picker();
    } else if lower == "/login" {
        state.open_auth_for_current_provider();
    } else {
        let _ = action_tx.send(TuiAction::SlashCommand(command));
    }
}
