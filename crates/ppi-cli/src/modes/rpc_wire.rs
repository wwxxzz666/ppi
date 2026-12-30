use anyhow::Result;
use ppi_core::AgentEvent;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncWrite, AsyncWriteExt};

#[derive(Debug, Deserialize)]
pub(super) struct RpcEnvelope {
    #[serde(default)]
    pub id: Option<Value>,
    #[serde(flatten)]
    pub cmd: RpcCommand,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum RpcCommand {
    Prompt {
        message: String,
        #[serde(default)]
        streaming: Option<Value>,
    },
    Steer {
        message: String,
    },
    FollowUp {
        message: String,
    },
    Abort,
    GetState,
    Compact {
        #[serde(default)]
        keep_recent: Option<usize>,
    },
    NewSession,
    Shutdown,
}

#[derive(Debug, Serialize)]
struct RpcResponse {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<Value>,
    command: &'static str,
    success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct RpcEventLine {
    #[serde(rename = "type")]
    kind: &'static str,
    event: AgentEvent,
}

pub(super) async fn write_ok<W: AsyncWrite + Unpin>(
    writer: &mut W,
    id: Option<Value>,
    command: &'static str,
    data: Value,
) -> Result<()> {
    let resp = RpcResponse {
        kind: "response",
        id,
        command,
        success: true,
        data: Some(data),
        error: None,
    };
    write_json_line(writer, &resp).await
}

pub(super) async fn write_err<W: AsyncWrite + Unpin>(
    writer: &mut W,
    id: Option<Value>,
    command: &'static str,
    error: String,
) -> Result<()> {
    let resp = RpcResponse {
        kind: "response",
        id,
        command,
        success: false,
        data: None,
        error: Some(error),
    };
    write_json_line(writer, &resp).await
}

pub(super) async fn write_event<W: AsyncWrite + Unpin>(
    writer: &mut W,
    event: AgentEvent,
) -> Result<()> {
    let line = RpcEventLine {
        kind: "event",
        event,
    };
    write_json_line(writer, &line).await
}

async fn write_json_line<W: AsyncWrite + Unpin>(
    writer: &mut W,
    value: &impl Serialize,
) -> Result<()> {
    let mut line = serde_json::to_string(value)?;
    line.push('\n');
    writer.write_all(line.as_bytes()).await?;
    writer.flush().await?;
    Ok(())
}
