//! Anthropic Messages API (`POST /v1/messages`, streamed).
//!
//! Thinking is left to the model's default (always on for Claude Opus 5.5);
//! depth is set with `output_config.effort`. Thinking blocks come back in
//! the raw reply and are sent back unchanged on later turns. Top-level
//! `cache_control` caches the system prompt, tools and conversation so far.

use serde_json::{Value, json};

use super::ProviderConfig;
use crate::http::{Http, SseEvent, read_sse};
use crate::llm::{
    BoxFuture, ChatRequest, ChatResponse, ErrorKind, LlmError, LlmProvider, Message, Part,
    ProviderKind, Raw, Role, Stop, TextSink, Usage, parse_arguments,
};

pub const API_VERSION: &str = "2026-10-21";

pub struct Anthropic {
    pub(crate) http: Http,
    pub(crate) config: ProviderConfig,
    pub(crate) key: String,
}

pub(crate) fn body(req: &ChatRequest<'_>, config: &ProviderConfig) -> Value {
    let tools: Vec<Value> = req
        .tools
        .iter()
        .map(|t| json!({"name": t.name, "description": t.description, "input_schema": t.schema}))
        .collect();
    let mut body = json!({
        "model": config.model,
        "max_tokens": req.max_tokens,
        "system": [{"type": "text", "text": req.system}],
        "messages": messages(req.messages),
        "stream": true,
        "cache_control": {"type": "ephemeral"},
    });
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    if let Some(effort) = config.effort.as_deref().filter(|e| !e.is_empty()) {
        body["output_config"] = json!({"effort": effort});
    }
    body
}

fn messages(messages: &[Message]) -> Vec<Value> {
    messages
        .iter()
        .map(|m| match m.role {
            Role::Assistant => m.raw_for(ProviderKind::Anthropic).cloned().unwrap_or_else(|| {
                let content: Vec<Value> = m
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        Part::Text { text } if !text.is_empty() => Some(json!({"type": "text", "text": text})),
                        Part::ToolCall { id, name, input } => {
                            Some(json!({"type": "tool_use", "id": id, "name": name, "input": object(input)}))
                        }
                        _ => None,
                    })
                    .collect();
                json!({"role": "assistant", "content": content})
            }),
            Role::User => {
                let content: Vec<Value> = m
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        Part::Text { text } => Some(json!({"type": "text", "text": text})),
                        Part::ToolResult {
                            call_id,
                            content,
                            is_error,
                            ..
                        } => Some(json!({
                            "type": "tool_result",
                            "tool_use_id": call_id,
                            "content": content,
                            "is_error": is_error,
                        })),
                        Part::ToolCall { .. } => None,
                    })
                    .collect();
                json!({"role": "user", "content": content})
            }
        })
        .collect()
}

/// Unparseable tool input is replayed as an empty object.
fn object(input: &Value) -> Value {
    if input.is_object() {
        input.clone()
    } else {
        json!({})
    }
}

/// Builds the reply from the event stream.
#[derive(Default)]
pub(crate) struct Accumulator {
    blocks: Vec<Value>,
    partial_json: Vec<String>,
    stop_reason: Option<String>,
    usage: Usage,
    done: bool,
}

impl Accumulator {
    pub(crate) fn on_event(
        &mut self,
        ev: &SseEvent,
        on_text: TextSink<'_>,
    ) -> Result<bool, LlmError> {
        if ev.data.is_empty() {
            return Ok(true);
        }
        let v: Value = serde_json::from_str(&ev.data)
            .map_err(|e| LlmError::protocol(format!("Claude sent an unreadable event ({e}).")))?;
        match v["type"].as_str().unwrap_or(&ev.event) {
            "message_start" => {
                let u = &v["message"]["usage"];
                self.usage.input_tokens = u["input_tokens"].as_u64().unwrap_or(0);
                self.usage.cached_tokens = u["cache_read_input_tokens"].as_u64().unwrap_or(0);
            }
            "content_block_start" => {
                let index = v["index"].as_u64().unwrap_or(self.blocks.len() as u64) as usize;
                while self.blocks.len() <= index {
                    self.blocks.push(Value::Null);
                    self.partial_json.push(String::new());
                }
                self.blocks[index] = v["content_block"].clone();
            }
            "content_block_delta" => {
                let index = v["index"].as_u64().unwrap_or(0) as usize;
                let Some(block) = self.blocks.get_mut(index) else {
                    return Ok(true);
                };
                let d = &v["delta"];
                match d["type"].as_str().unwrap_or("") {
                    "text_delta" => {
                        let t = d["text"].as_str().unwrap_or("");
                        append(block, "text", t);
                        on_text(t);
                    }
                    "input_json_delta" => {
                        self.partial_json[index].push_str(d["partial_json"].as_str().unwrap_or(""))
                    }
                    "thinking_delta" => {
                        append(block, "thinking", d["thinking"].as_str().unwrap_or(""))
                    }
                    "signature_delta" => block["signature"] = d["signature"].clone(),
                    _ => {}
                }
            }
            "content_block_stop" => {
                let index = v["index"].as_u64().unwrap_or(0) as usize;
                if let Some(block) = self.blocks.get_mut(index)
                    && block["type"] == "tool_use"
                {
                    let text = &self.partial_json[index];
                    if !text.is_empty() {
                        block["input"] = parse_arguments(text);
                    }
                }
            }
            "message_delta" => {
                if let Some(r) = v["delta"]["stop_reason"].as_str() {
                    self.stop_reason = Some(r.to_string());
                }
                if let Some(n) = v["usage"]["output_tokens"].as_u64() {
                    self.usage.output_tokens = n;
                }
            }
            "message_stop" => {
                self.done = true;
                return Ok(false);
            }
            "error" => {
                let e = &v["error"];
                let kind = match e["type"].as_str() {
                    Some("overloaded_error") => ErrorKind::Overloaded,
                    Some("rate_limit_error") => ErrorKind::RateLimited,
                    Some("api_error") => ErrorKind::Server,
                    _ => ErrorKind::BadRequest,
                };
                return Err(LlmError::new(
                    kind,
                    format!(
                        "Claude stopped with an error: {}",
                        e["message"].as_str().unwrap_or("unknown")
                    ),
                ));
            }
            _ => {}
        }
        Ok(true)
    }

    pub(crate) fn finish(self) -> Result<ChatResponse, LlmError> {
        if !self.done && self.stop_reason.is_none() {
            return Err(LlmError::new(
                ErrorKind::Network,
                "Claude's reply ended early.",
            ));
        }
        let blocks: Vec<Value> = self.blocks.into_iter().filter(|b| !b.is_null()).collect();
        let mut parts = Vec::new();
        for b in &blocks {
            match b["type"].as_str() {
                Some("text") => parts.push(Part::Text {
                    text: b["text"].as_str().unwrap_or("").to_string(),
                }),
                Some("tool_use") => parts.push(Part::ToolCall {
                    id: b["id"].as_str().unwrap_or("").to_string(),
                    name: b["name"].as_str().unwrap_or("").to_string(),
                    input: b["input"].clone(),
                }),
                _ => {}
            }
        }
        let has_calls = parts.iter().any(|p| matches!(p, Part::ToolCall { .. }));
        let stop = match self.stop_reason.as_deref() {
            Some("tool_use") => Stop::ToolUse,
            Some("end_turn") | Some("stop_sequence") if has_calls => Stop::ToolUse,
            Some("end_turn") | Some("stop_sequence") => Stop::End,
            Some("max_tokens") => Stop::MaxTokens,
            Some("refusal") => Stop::Refused { detail: None },
            Some(other) => Stop::Other {
                reason: other.to_string(),
            },
            None => Stop::End,
        };
        Ok(ChatResponse {
            message: Message {
                role: Role::Assistant,
                parts,
                raw: Some(Raw {
                    provider: ProviderKind::Anthropic,
                    value: json!({"role": "assistant", "content": blocks}),
                }),
            },
            stop,
            usage: self.usage,
        })
    }
}

fn append(block: &mut Value, field: &str, text: &str) {
    let now = block[field].as_str().unwrap_or("").to_string();
    block[field] = Value::String(now + text);
}

pub(crate) fn headers(key: &str) -> Result<reqwest::header::HeaderMap, LlmError> {
    Http::headers(&[
        ("x-api-key", key),
        ("anthropic-version", API_VERSION),
        ("content-type", "application/json"),
    ])
}

impl LlmProvider for Anthropic {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Anthropic
    }

    fn model(&self) -> &str {
        &self.config.model
    }

    fn chat<'a>(
        &'a self,
        req: ChatRequest<'a>,
        on_text: TextSink<'a>,
    ) -> BoxFuture<'a, Result<ChatResponse, LlmError>> {
        Box::pin(async move {
            let url = format!("{}/messages", self.config.base_url());
            let resp = self
                .http
                .post(&url, &headers(&self.key)?, &body(&req, &self.config))
                .await?;
            let mut acc = Accumulator::default();
            read_sse(resp, |ev| acc.on_event(&ev, on_text)).await?;
            acc.finish()
        })
    }
}

pub(crate) async fn list_models(
    http: &Http,
    config: &ProviderConfig,
    key: &str,
) -> Result<Vec<String>, LlmError> {
    let v = http
        .get_json(
            &format!("{}/models?limit=100", config.base_url()),
            &headers(key)?,
        )
        .await?;
    Ok(v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["id"].as_str().map(str::to_string))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::SseParser;
    use crate::providers::tests::{conversation, spec};

    /// A recorded stream: thinking, text, then a tool call split over deltas.
    const STREAM: &str = r#"event: message_start
data: {"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"usage":{"input_tokens":1200,"cache_read_input_tokens":1000,"output_tokens":1}}}

event: content_block_start
data: {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Gold is likely"}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig123"}}

event: content_block_stop
data: {"type":"content_block_stop","index":0}

event: content_block_start
data: {"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}

event: content_block_delta
data: {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Scanning "}}

event: content_block_delta
data: {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"for 500."}}

event: content_block_stop
data: {"type":"content_block_stop","index":1}

event: content_block_start
data: {"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"scan_start","input":{}}}

event: content_block_delta
data: {"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"value_type\": \"i32\", "}}

event: content_block_delta
data: {"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"\"value\": \"500\"}"}}

event: content_block_stop
data: {"type":"content_block_stop","index":2}

event: message_delta
data: {"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":88}}

event: message_stop
data: {"type":"message_stop"}

"#;

    fn replay(stream: &str) -> (Result<ChatResponse, LlmError>, String) {
        let text = std::sync::Mutex::new(String::new());
        let sink = |t: &str| text.lock().unwrap().push_str(t);
        let mut acc = Accumulator::default();
        let mut p = SseParser::default();
        for ev in p.feed(stream.as_bytes()) {
            if let Err(e) = acc.on_event(&ev, &sink) {
                return (Err(e), String::new());
            }
        }
        (acc.finish(), text.into_inner().unwrap())
    }

    #[test]
    fn stream_becomes_text_tool_call_and_raw_blocks() {
        let (r, streamed) = replay(STREAM);
        let r = r.unwrap();
        assert_eq!(streamed, "Scanning for 500.");
        assert_eq!(r.stop, Stop::ToolUse);
        assert_eq!(r.usage.input_tokens, 1200);
        assert_eq!(r.usage.cached_tokens, 1000);
        assert_eq!(r.usage.output_tokens, 88);
        assert_eq!(r.message.text(), "Scanning for 500.");
        let calls: Vec<_> = r.message.tool_calls().collect();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "toolu_1");
        assert_eq!(calls[0].2, &json!({"value_type": "i32", "value": "500"}));
        // The thinking block is kept, with its signature, for replay.
        let raw = r.message.raw_for(ProviderKind::Anthropic).unwrap();
        assert_eq!(raw["content"][0]["thinking"], "Gold is likely");
        assert_eq!(raw["content"][0]["signature"], "sig123");
        assert_eq!(raw["content"][2]["input"]["value"], "500");
    }

    #[test]
    fn refusal_and_errors_are_reported() {
        let refused = "data: {\"type\":\"message_start\",\"message\":{\"usage\":{}}}\n\n\
            data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"refusal\"},\"usage\":{\"output_tokens\":3}}\n\n\
            data: {\"type\":\"message_stop\"}\n\n";
        assert!(matches!(
            replay(refused).0.unwrap().stop,
            Stop::Refused { .. }
        ));
        let overloaded = "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n";
        let e = replay(overloaded).0.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Overloaded);
        assert!(e.retryable());
        let cut = "data: {\"type\":\"message_start\",\"message\":{\"usage\":{}}}\n\n";
        assert_eq!(replay(cut).0.unwrap_err().kind, ErrorKind::Network);
    }

    #[test]
    fn request_body_replays_raw_and_converts_others() {
        let config =
            ProviderConfig::new(ProviderKind::Anthropic, "claude-opus-5-5").with_effort("high");
        let (msgs, tools) = conversation(ProviderKind::Anthropic);
        let req = ChatRequest {
            system: "You build trainers.",
            messages: &msgs,
            tools: &tools,
            max_tokens: 16000,
        };
        let b = body(&req, &config);
        assert_eq!(b["model"], "claude-opus-5-5");
        assert_eq!(b["output_config"]["effort"], "high");
        assert_eq!(b["cache_control"]["type"], "ephemeral");
        assert!(b.get("temperature").is_none() && b.get("thinking").is_none());
        assert_eq!(b["system"][0]["text"], "You build trainers.");
        assert_eq!(b["tools"][0]["name"], spec().name);
        assert_eq!(b["tools"][0]["input_schema"]["type"], "object");
        let m = b["messages"].as_array().unwrap();
        assert_eq!(m[0]["content"][0]["text"], "Find gold");
        // Its own raw reply goes back untouched, thinking included.
        assert_eq!(m[1]["content"][0]["type"], "thinking");
        assert_eq!(m[2]["content"][0]["type"], "tool_result");
        assert_eq!(m[2]["content"][0]["tool_use_id"], "call_1");
        assert_eq!(m[2]["content"][0]["is_error"], false);
        // A reply from another provider is rebuilt from its parts.
        assert_eq!(m[3]["content"][0]["text"], "Again.");
        assert_eq!(m[3]["content"][1]["type"], "tool_use");
        assert_eq!(m[3]["content"][1]["input"], json!({}));
    }
}
