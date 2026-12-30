pub mod json;
pub mod print;
pub mod repl;
pub mod rpc;
mod rpc_wire;
pub mod tui;
mod tui_actions;
mod tui_profiles;

use anyhow::Result;
use ppi_core::{Message, Role};
use ppi_session::Session;

/// Assemble `[optional System, ...history, User(user_prompt)]` and return
/// `(messages, start_idx)` where `start_idx` points to the newly added user message.
pub fn prepare_messages(
    system_prompt: &str,
    history: &[Message],
    user_prompt: String,
) -> (Vec<Message>, usize) {
    let mut messages = Vec::with_capacity(history.len() + 2);
    if !system_prompt.trim().is_empty() {
        messages.push(Message::system(system_prompt));
    }
    messages.extend(history.iter().cloned());
    let start_idx = messages.len();
    messages.push(Message::user(user_prompt));
    (messages, start_idx)
}

/// Append newly produced messages from a turn into `session`, skipping `System` messages.
/// Avoids persisting a dangling unanswered user prompt when turn 1 fails immediately.
pub fn persist_new_messages(
    session: &mut Option<Session>,
    messages: &[Message],
    start_idx: usize,
    succeeded: bool,
) -> Result<()> {
    let Some(sess) = session.as_mut() else {
        return Ok(());
    };
    if start_idx >= messages.len() {
        return Ok(());
    }
    if !succeeded && messages.len() <= start_idx + 1 {
        return Ok(());
    }

    for msg in &messages[start_idx..] {
        if msg.role != Role::System {
            sess.append_message(msg.clone())?;
        }
    }
    Ok(())
}
