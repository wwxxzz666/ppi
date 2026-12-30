use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use ppi_core::{
    ChatRequest, EventStream, LlmProvider, ProviderCompat, ProviderError, StopReason, StreamEvent,
};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::debug;

pub use crate::openai_wire::{build_request_body, parse_chunk_events};
use crate::sse::{SseEvent, SseParser};

const CONNECT_TIMEOUT_SECS: u64 = 30;
const STREAM_CHANNEL_CAPACITY: usize = 64;

/// Streaming client for OpenAI-compatible and DeepSeek Chat Completions APIs.
#[derive(Debug, Clone)]
pub struct OpenAiCompatProvider {
    id: String,
    base_url: String,
    api_key: String,
    client: reqwest::Client,
}

impl OpenAiCompatProvider {
    pub fn new(
        id: impl Into<String>,
        base_url: impl Into<String>,
        api_key: impl Into<String>,
    ) -> Result<Self, ProviderError> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .build()
            .map_err(|e| ProviderError::Http(format!("Failed to build HTTP client: {e}")))?;
        Self::with_client(id, base_url, api_key, client)
    }

    pub fn with_client(
        id: impl Into<String>,
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        client: reqwest::Client,
    ) -> Result<Self, ProviderError> {
        let id = id.into();
        let base_url = base_url.into().trim().trim_end_matches('/').to_string();
        let api_key = api_key.into();

        if id.trim().is_empty() {
            return Err(ProviderError::InvalidConfig(
                "Provider id cannot be empty".to_string(),
            ));
        }
        if base_url.is_empty() {
            return Err(ProviderError::InvalidConfig(
                "Provider base_url cannot be empty".to_string(),
            ));
        }

        Ok(Self {
            id,
            base_url,
            api_key,
            client,
        })
    }

    fn completions_url(&self) -> String {
        if self.base_url.ends_with("/chat/completions") {
            self.base_url.clone()
        } else {
            format!("{}/chat/completions", self.base_url)
        }
    }
}

#[async_trait]
impl LlmProvider for OpenAiCompatProvider {
    fn id(&self) -> &str {
        &self.id
    }

    async fn stream(
        &self,
        req: ChatRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, ProviderError> {
        if cancel.is_cancelled() {
            return Ok(aborted_stream());
        }

        let url = self.completions_url();
        let body = build_request_body(&req);
        let compat = req.model.compat.clone();

        debug!(provider = %self.id, model = %req.model.id, url = %url, "Sending chat completions request");

        let mut builder = self
            .client
            .post(&url)
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .json(&body);

        if !self.api_key.is_empty() {
            builder = builder.bearer_auth(&self.api_key);
        }

        let response = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                return Ok(aborted_stream());
            }
            res = builder.send() => {
                res.map_err(|e| ProviderError::Http(e.to_string()))?
            }
        };

        if !response.status().is_success() {
            let status = response.status().as_u16();
            let raw_body = response.text().await.unwrap_or_default();
            let message = extract_api_error_message(&raw_body, status);
            return Err(ProviderError::Api { status, message });
        }

        let (tx, rx) = mpsc::channel(STREAM_CHANNEL_CAPACITY);
        let byte_stream = response.bytes_stream();
        tokio::spawn(pump_sse_stream(byte_stream, compat, cancel, tx));

        let stream = futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        Ok(Box::pin(stream))
    }
}

async fn pump_sse_stream<S>(
    mut byte_stream: S,
    compat: ProviderCompat,
    cancel: CancellationToken,
    tx: mpsc::Sender<Result<StreamEvent, ProviderError>>,
) where
    S: futures::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Unpin,
{
    let mut parser = SseParser::new();
    let mut pending_done: Option<StopReason> = None;

    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => {
                let _ = tx.send(Ok(StreamEvent::Done(StopReason::Aborted))).await;
                return;
            }
            maybe_chunk = byte_stream.next() => {
                match maybe_chunk {
                    Some(Ok(bytes)) => match parser.feed(&bytes) {
                        Ok(events) => {
                            if !emit_sse_events(events, &compat, &mut pending_done, &tx).await {
                                return;
                            }
                        }
                        Err(err) => {
                            let _ = tx.send(Err(err)).await;
                            return;
                        }
                    },
                    Some(Err(err)) => {
                        let _ = tx.send(Err(ProviderError::Http(err.to_string()))).await;
                        return;
                    }
                    None => {
                        match parser.finish() {
                            Ok(events) => {
                                if !emit_sse_events(events, &compat, &mut pending_done, &tx).await {
                                    return;
                                }
                            }
                            Err(err) => {
                                let _ = tx.send(Err(err)).await;
                                return;
                            }
                        }
                        let reason = pending_done.unwrap_or(StopReason::Stop);
                        let _ = tx.send(Ok(StreamEvent::Done(reason))).await;
                        return;
                    }
                }
            }
        }
    }
}

async fn emit_sse_events(
    sse_events: Vec<SseEvent>,
    compat: &ProviderCompat,
    pending_done: &mut Option<StopReason>,
    tx: &mpsc::Sender<Result<StreamEvent, ProviderError>>,
) -> bool {
    for sse_event in sse_events {
        match sse_event {
            SseEvent::Done => {
                let reason = pending_done.take().unwrap_or(StopReason::Stop);
                let _ = tx.send(Ok(StreamEvent::Done(reason))).await;
                return false;
            }
            SseEvent::Data(data) => match parse_chunk_events(&data, compat) {
                Ok(events) => {
                    for event in events {
                        match event {
                            StreamEvent::Done(reason) => *pending_done = Some(reason),
                            other => {
                                if tx.send(Ok(other)).await.is_err() {
                                    return false;
                                }
                            }
                        }
                    }
                }
                Err(err) => {
                    let _ = tx.send(Err(err)).await;
                    return false;
                }
            },
        }
    }
    true
}

fn aborted_stream() -> EventStream {
    Box::pin(futures::stream::once(async {
        Ok(StreamEvent::Done(StopReason::Aborted))
    }))
}

fn extract_api_error_message(raw_body: &str, status: u16) -> String {
    let trimmed = raw_body.trim();
    if let Ok(json_val) = serde_json::from_str::<Value>(trimmed)
        && let Some(msg) = json_val
            .get("error")
            .and_then(|e| e.get("message").and_then(Value::as_str).or_else(|| e.as_str()))
    {
        return msg.to_string();
    }
    if trimmed.is_empty() {
        format!("HTTP {status}")
    } else {
        trimmed.to_string()
    }
}
