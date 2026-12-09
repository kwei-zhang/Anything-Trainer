//! OpenAI Responses API (`POST /v1/responses`, streamed).
//!
//! Requests are stateless (`store: false`); reasoning items come back
//! encrypted and are sent back unchanged with the rest of the reply.

use serde_json::{Value, json};

use super::ProviderConfig;
use crate::http::{Http, SseEvent, read_sse};
use crate::llm::{
    BoxFuture, ChatRequest, ChatResponse, ErrorKind, LlmError, LlmProvider, Message, Part,
    ProviderKind, Raw, Role, Stop, TextSink, Usage, parse_arguments,
};

pub struct OpenAi {
    pub(crate) http: Http,
    pub(crate) config: ProviderConfig,
    pub(crate) key: String,
}

pub(crate) fn body(req: &ChatRequest<'_>, config: &ProviderConfig) -> Value {
    let tools: Vec<Value> = req
        .tools
        .iter()
        .map(|t| json!({"type": "function", "name": t.name, "description": t.description, "parameters": t.schema, "strict": false}))
        .collect();
    let mut body = json!({
        "model": config.model,
        "instructions": req.system,
        "input": input(req.messages),
        "max_output_tokens": req.max_tokens,
        "stream": true,
        "store": false,
        "include": ["reasoning.encrypted_content"],
    });
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    if let Some(effort) = config.effort.as_deref().filter(|e| !e.is_empty()) {
        body["reasoning"] = json!({"effort": effort});
    }
    body
}

fn input(messages: &[Message]) -> Vec<Value> {
    let mut out = Vec::new();
    for m in messages {
        match m.role {
            Role::Assistant => match m.raw_for(ProviderKind::OpenAi).and_then(Value::as_array) {
                Some(items) => out.extend(items.iter().cloned()),
                None => {
                    for p in &m.parts {
                        match p {
                            Part::Text { text } if !text.is_empty() => out.push(json!({
                                "role": "assistant",
                                "content": [{"type": "output_text", "text": text}],
                            })),
                            Part::ToolCall { id, name, input } => out.push(json!({
                                "type": "function_call",
                                "call_id": id,
                                "name": name,
                                "arguments": arguments(input),
                            })),
                            _ => {}
                        }
                    }
                }
            },
            Role::User => {
                for p in &m.parts {
                    match p {
                        Part::Text { text } => out.push(json!({
                            "role": "user",
                            "content": [{"type": "input_text", "text": text}],
                        })),
                        Part::ToolResult {
                            call_id, content, ..
                        } => out.push(json!({
                            "type": "function_call_output",
                            "call_id": call_id,
                            "output": content,
                        })),
                        Part::ToolCall { .. } => {}
                    }
                }
            }
        }
    }
    out
}

/// Tool arguments as the JSON text OpenAI-style APIs expect.
pub(crate) fn arguments(input: &Value) -> String {
    match input {
        Value::Object(_) => input.to_string(),
        _ => "{}".into(),
    }
}

#[derive(Default)]
pub(crate) struct Accumulator {
    response: Option<Value>,
}

impl Accumulator {
    pub(crate) fn on_event(
        &mut self,
        ev: &SseEvent,
        on_text: TextSink<'_>,
    ) -> Result<bool, LlmError> {
        if ev.data.is_empty() || ev.data == "[DONE]" {
            return Ok(true);
        }
        let v: Value = serde_json::from_str(&ev.data)
            .map_err(|e| LlmError::protocol(format!("OpenAI sent an unreadable event ({e}).")))?;
        match v["type"].as_str().unwrap_or(&ev.event) {
            "response.output_text.delta" => on_text(v["delta"].as_str().unwrap_or("")),
            "response.completed" | "response.incomplete" => {
                self.response = Some(v["response"].clone());
                return Ok(false);
            }
            "response.failed" => {
                let msg = v["response"]["error"]["message"]
                    .as_str()
                    .unwrap_or("unknown error");
                return Err(LlmError::new(
                    ErrorKind::Server,
                    format!("OpenAI couldn't finish the reply: {msg}"),
                ));
            }
            "error" => {
                let msg = v["message"]
                    .as_str()
                    .or(v["error"]["message"].as_str())
                    .unwrap_or("unknown error");
                return Err(LlmError::new(
                    ErrorKind::Server,
                    format!("OpenAI stopped with an error: {msg}"),
                ));
            }
            _ => {}
        }
        Ok(true)
    }

    pub(crate) fn finish(self) -> Result<ChatResponse, LlmError> {
        let r = self
            .response
            .ok_or_else(|| LlmError::new(ErrorKind::Network, "OpenAI's reply ended early."))?;
        let items = r["output"].as_array().cloned().unwrap_or_default();
        let mut parts = Vec::new();
        let mut refusal = None;
        for item in &items {
            match item["type"].as_str() {
                Some("message") => {
                    for c in item["content"].as_array().into_iter().flatten() {
                        match c["type"].as_str() {
                            Some("output_text") => parts.push(Part::Text {
                                text: c["text"].as_str().unwrap_or("").to_string(),
                            }),
                            Some("refusal") => {
                                refusal = Some(c["refusal"].as_str().unwrap_or("").to_string())
                            }
                            _ => {}
                        }
                    }
                }
                Some("function_call") => parts.push(Part::ToolCall {
                    id: item["call_id"].as_str().unwrap_or("").to_string(),
                    name: item["name"].as_str().unwrap_or("").to_string(),
                    input: parse_arguments(item["arguments"].as_str().unwrap_or("")),
                }),
                _ => {}
            }
        }
        let incomplete = r["incomplete_details"]["reason"].as_str();
        let stop = if refusal.is_some() || incomplete == Some("content_filter") {
            Stop::Refused { detail: refusal }
        } else if incomplete == Some("max_output_tokens") {
            Stop::MaxTokens
        } else if parts.iter().any(|p| matches!(p, Part::ToolCall { .. })) {
            Stop::ToolUse
        } else if let Some(reason) = incomplete {
            Stop::Other {
                reason: reason.to_string(),
            }
        } else {
            Stop::End
        };
        let u = &r["usage"];
        Ok(ChatResponse {
            message: Message {
                role: Role::Assistant,
                parts,
                raw: Some(Raw {
                    provider: ProviderKind::OpenAi,
                    value: Value::Array(items),
                }),
            },
            stop,
            usage: Usage {
                input_tokens: u["input_tokens"].as_u64().unwrap_or(0),
                output_tokens: u["output_tokens"].as_u64().unwrap_or(0),
                cached_tokens: u["input_tokens_details"]["cached_tokens"]
                    .as_u64()
                    .unwrap_or(0),
            },
        })
    }
}

pub(crate) fn bearer(key: &str) -> Result<reqwest::header::HeaderMap, LlmError> {
    let auth = format!("Bearer {key}");
    if key.is_empty() {
        Http::headers(&[("content-type", "application/json")])
    } else {
        Http::headers(&[
            ("authorization", &auth),
            ("content-type", "application/json"),
        ])
    }
}

impl LlmProvider for OpenAi {
    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAi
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
            let url = format!("{}/responses", self.config.base_url());
            let resp = self
                .http
                .post(&url, &bearer(&self.key)?, &body(&req, &self.config))
                .await?;
            let mut acc = Accumulator::default();
            read_sse(resp, |ev| acc.on_event(&ev, on_text)).await?;
            acc.finish()
        })
    }
}

/// `GET /models`, shared with OpenAI-compatible endpoints.
pub(crate) async fn list_models(
    http: &Http,
    config: &ProviderConfig,
    key: &str,
) -> Result<Vec<String>, LlmError> {
    let v = http
        .get_json(&format!("{}/models", config.base_url()), &bearer(key)?)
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
    use crate::providers::tests::conversation;

    const STREAM: &str = r#"event: response.created
data: {"type":"response.created","response":{"id":"resp_1","status":"in_progress","output":[]}}

event: response.output_text.delta
data: {"type":"response.output_text.delta","item_id":"msg_1","output_index":1,"content_index":0,"delta":"Scanning."}

event: response.completed
data: {"type":"response.completed","response":{"id":"resp_1","status":"completed","output":[{"type":"reasoning","id":"rs_1","encrypted_content":"enc","summary":[]},{"type":"message","id":"msg_1","role":"assistant","content":[{"type":"output_text","text":"Scanning.","annotations":[]}]},{"type":"function_call","id":"fc_1","call_id":"call_9","name":"scan_start","arguments":"{\"value_type\":\"i32\",\"value\":\"500\"}"}],"usage":{"input_tokens":900,"input_tokens_details":{"cached_tokens":512},"output_tokens":40}}}

"#;

    fn replay(stream: &str) -> Result<ChatResponse, LlmError> {
        let mut acc = Accumulator::default();
        for ev in SseParser::default().feed(stream.as_bytes()) {
            if !acc.on_event(&ev, &|_| {})? {
                break;
            }
        }
        acc.finish()
    }

    #[test]
    fn completed_response_becomes_parts_and_raw_items() {
        let r = replay(STREAM).unwrap();
        assert_eq!(r.stop, Stop::ToolUse);
        assert_eq!(r.message.text(), "Scanning.");
        let calls: Vec<_> = r.message.tool_calls().collect();
        assert_eq!(calls[0].0, "call_9");
        assert_eq!(calls[0].2["value"], "500");
        assert_eq!(r.usage.cached_tokens, 512);
        let raw = r.message.raw_for(ProviderKind::OpenAi).unwrap();
        assert_eq!(raw[0]["encrypted_content"], "enc");
    }

    #[test]
    fn incomplete_and_refused_replies() {
        let cut = r#"data: {"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"output":[]}}

"#;
        assert_eq!(replay(cut).unwrap().stop, Stop::MaxTokens);
        let refused = r#"data: {"type":"response.completed","response":{"status":"completed","output":[{"type":"message","content":[{"type":"refusal","refusal":"I can't help with that."}]}]}}

"#;
        assert!(matches!(
            replay(refused).unwrap().stop,
            Stop::Refused { detail: Some(_) }
        ));
        assert!(replay("data: {\"type\":\"response.created\"}\n\n").is_err());
    }

    #[test]
    fn request_body_uses_items_and_replays_reasoning() {
        let config = ProviderConfig::new(ProviderKind::OpenAi, "gpt-test").with_effort("high");
        let (msgs, tools) = conversation(ProviderKind::OpenAi);
        let b = body(
            &ChatRequest {
                system: "sys",
                messages: &msgs,
                tools: &tools,
                max_tokens: 8000,
            },
            &config,
        );
        assert_eq!(b["instructions"], "sys");
        assert_eq!(b["store"], false);
        assert_eq!(b["reasoning"]["effort"], "high");
        assert_eq!(b["tools"][0]["type"], "function");
        assert_eq!(b["tools"][0]["parameters"]["required"][0], "value_type");
        let input = b["input"].as_array().unwrap();
        assert_eq!(input[0]["content"][0]["type"], "input_text");
        assert_eq!(input[1]["type"], "reasoning");
        assert_eq!(input[2]["type"], "function_call");
        assert_eq!(input[3]["type"], "function_call_output");
        assert_eq!(input[3]["output"], "3 results");
        assert_eq!(input[4]["content"][0]["type"], "output_text");
        assert_eq!(input[5]["arguments"], "{}");
    }
}
