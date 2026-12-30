use ppi_core::{
    ChatRequest, Message, ProviderCompat, ProviderError, Role, StopReason, StreamEvent, ToolSpec,
    Usage,
};
use serde_json::{Map, Value, json};

const DEFAULT_REASONING_FIELD: &str = "reasoning_content";

/// Builds the OpenAI-compatible `/chat/completions` JSON request body.
///
/// Key ordering is deterministic (`serde_json/preserve_order`) to keep prompt prefixes cache-friendly.
pub fn build_request_body(req: &ChatRequest) -> Value {
    let compat = &req.model.compat;
    let mut body = Map::new();

    body.insert("model".to_string(), Value::String(req.model.id.clone()));
    body.insert("stream".to_string(), Value::Bool(true));

    if compat.send_stream_options_usage {
        body.insert(
            "stream_options".to_string(),
            json!({ "include_usage": true }),
        );
    }

    let messages: Vec<Value> = req
        .messages
        .iter()
        .map(|msg| serialize_message(msg, compat))
        .collect();
    body.insert("messages".to_string(), Value::Array(messages));

    if !req.tools.is_empty() {
        let tools: Vec<Value> = req.tools.iter().map(serialize_tool).collect();
        body.insert("tools".to_string(), Value::Array(tools));
    }

    if let Some(temperature) = req.temperature {
        body.insert("temperature".to_string(), json!(temperature));
    }

    if let Some(max_tokens) = req.max_tokens {
        let key = if compat.use_max_completion_tokens {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        body.insert(key.to_string(), json!(max_tokens));
    }

    Value::Object(body)
}

fn serialize_tool(tool: &ToolSpec) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": tool.name,
            "description": tool.description,
            "parameters": tool.parameters,
        }
    })
}

fn serialize_message(msg: &Message, compat: &ProviderCompat) -> Value {
    let mut obj = Map::new();

    match msg.role {
        Role::System => {
            obj.insert("role".to_string(), Value::String("system".to_string()));
            obj.insert("content".to_string(), Value::String(msg.text_content()));
        }
        Role::User => {
            obj.insert("role".to_string(), Value::String("user".to_string()));
            obj.insert("content".to_string(), Value::String(msg.text_content()));
        }
        Role::Tool => {
            obj.insert("role".to_string(), Value::String("tool".to_string()));
            obj.insert(
                "tool_call_id".to_string(),
                Value::String(msg.tool_call_id.clone().unwrap_or_default()),
            );
            obj.insert("content".to_string(), Value::String(msg.text_content()));
        }
        Role::Assistant => {
            let text = msg.text_content();
            let tool_calls = msg.tool_calls();

            obj.insert("role".to_string(), Value::String("assistant".to_string()));
            let content = if text.is_empty() && !tool_calls.is_empty() {
                Value::Null
            } else {
                Value::String(text)
            };
            obj.insert("content".to_string(), content);

            if compat.replay_reasoning_in_tool_turns
                && !tool_calls.is_empty()
                && let Some(thinking) = msg.thinking_content()
                && !thinking.is_empty()
            {
                let field = compat
                    .reasoning_field
                    .as_deref()
                    .unwrap_or(DEFAULT_REASONING_FIELD);
                obj.insert(field.to_string(), Value::String(thinking));
            }

            if !tool_calls.is_empty() {
                let serialized_calls: Vec<Value> = tool_calls
                    .into_iter()
                    .map(|tc| {
                        let arguments = match &tc.arguments {
                            Value::String(raw) => raw.clone(),
                            other => {
                                serde_json::to_string(other).unwrap_or_else(|_| "{}".to_string())
                            }
                        };
                        json!({
                            "id": tc.id,
                            "type": "function",
                            "function": {
                                "name": tc.name,
                                "arguments": arguments,
                            }
                        })
                    })
                    .collect();
                obj.insert("tool_calls".to_string(), Value::Array(serialized_calls));
            }
        }
    }

    Value::Object(obj)
}

/// Parses a single SSE JSON payload into zero or more `StreamEvent`s.
pub fn parse_chunk_events(
    data: &str,
    compat: &ProviderCompat,
) -> Result<Vec<StreamEvent>, ProviderError> {
    let trimmed = data.trim();
    if trimmed.is_empty() || trimmed == "[DONE]" {
        return Ok(Vec::new());
    }

    let value: Value = serde_json::from_str(trimmed)
        .map_err(|e| ProviderError::Stream(format!("Invalid SSE JSON chunk: {e}")))?;

    if let Some(err_val) = value.get("error")
        && !err_val.is_null()
    {
        let msg = err_val
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| err_val.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| err_val.to_string());
        return Err(ProviderError::Stream(format!(
            "Provider stream error: {msg}"
        )));
    }

    let mut events = Vec::new();
    let mut finish_reason: Option<StopReason> = None;

    if let Some(choice) = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
    {
        if let Some(delta) = choice.get("delta") {
            extract_delta_events(delta, compat, &mut events);
        }
        if let Some(reason_str) = choice.get("finish_reason").and_then(Value::as_str)
            && !reason_str.is_empty()
        {
            finish_reason = Some(map_finish_reason(reason_str));
        }
    }

    if let Some(usage_val) = value.get("usage")
        && usage_val.is_object()
    {
        events.push(StreamEvent::Usage(parse_usage(usage_val)));
    }

    if let Some(reason) = finish_reason {
        events.push(StreamEvent::Done(reason));
    }

    Ok(events)
}

fn extract_delta_events(delta: &Value, compat: &ProviderCompat, events: &mut Vec<StreamEvent>) {
    let reasoning_field = compat
        .reasoning_field
        .as_deref()
        .unwrap_or(DEFAULT_REASONING_FIELD);

    let thinking = delta
        .get(reasoning_field)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            delta
                .get("reasoning")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        });

    if let Some(thinking) = thinking {
        events.push(StreamEvent::ThinkingDelta(thinking.to_string()));
    }

    if let Some(text) = delta.get("content").and_then(Value::as_str)
        && !text.is_empty()
    {
        events.push(StreamEvent::TextDelta(text.to_string()));
    }

    if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
        for tc in tool_calls {
            let index = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            let id = tc
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let function = tc.get("function");
            let name = function
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let arguments_delta = function
                .and_then(|f| f.get("arguments"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();

            if id.is_some() || name.is_some() || !arguments_delta.is_empty() {
                events.push(StreamEvent::ToolCallDelta {
                    index,
                    id,
                    name,
                    arguments_delta,
                });
            }
        }
    }
}

fn map_finish_reason(reason: &str) -> StopReason {
    match reason {
        "stop" => StopReason::Stop,
        "tool_calls" | "function_call" => StopReason::ToolUse,
        "length" => StopReason::Length,
        "content_filter" => StopReason::Error,
        _ => StopReason::Stop,
    }
}

fn parse_usage(usage: &Value) -> Usage {
    let input_tokens = usage
        .get("prompt_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = usage
        .get("completion_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_read_tokens = usage
        .get("prompt_cache_hit_tokens")
        .and_then(Value::as_u64)
        .or_else(|| {
            usage
                .get("prompt_tokens_details")
                .and_then(|d| d.get("cached_tokens"))
                .and_then(Value::as_u64)
        })
        .unwrap_or(0);
    let cache_write_tokens = usage
        .get("cache_creation_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    Usage {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
    }
}
