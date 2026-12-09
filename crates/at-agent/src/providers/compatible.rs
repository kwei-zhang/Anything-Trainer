//! Any OpenAI-compatible Chat Completions endpoint (`POST /chat/completions`,
//! streamed): OpenRouter, Groq, DeepSeek, Azure OpenAI, and local servers
//! such as Ollama and LM Studio.

use serde_json::{Value, json};

use super::ProviderConfig;
use super::openai::{arguments, bearer};
use crate::http::{Http, SseEvent, read_sse};
use crate::llm::{
    BoxFuture, ChatRequest, ChatResponse, LlmError, LlmProvider, Message, Part, ProviderKind, Role,
    Stop, TextSink, Usage, parse_arguments,
};

pub struct Compatible {
    pub(crate) http: Http,
    pub(crate) config: ProviderConfig,
    pub(crate) key: String,
}

pub(crate) fn body(req: &ChatRequest<'_>, config: &ProviderConfig) -> Value {
    let mut messages = vec![json!({"role": "system", "content": req.system})];
    for m in req.messages {
        match m.role {
            Role::Assistant => {
                let text = m.text();
                let calls: Vec<Value> = m
                    .tool_calls()
                    .map(|(id, name, input)| {
                        json!({"id": id, "type": "function", "function": {"name": name, "arguments": arguments(input)}})
                    })
                    .collect();
                let mut msg = json!({"role": "assistant", "content": if text.is_empty() { Value::Null } else { Value::String(text) }});
                if !calls.is_empty() {
                    msg["tool_calls"] = Value::Array(calls);
                }
                messages.push(msg);
            }
            Role::User => {
                for p in &m.parts {
                    match p {
                        Part::Text { text } => {
                            messages.push(json!({"role": "user", "content": text}))
                        }
                        Part::ToolResult {
                            call_id, content, ..
                        } => messages.push(
                            json!({"role": "tool", "tool_call_id": call_id, "content": content}),
                        ),
                        Part::ToolCall { .. } => {}
                    }
                }
            }
        }
    }
    let tools: Vec<Value> = req
        .tools
        .iter()
        .map(|t| json!({"type": "function", "function": {"name": t.name, "description": t.description, "parameters": t.schema}}))
        .collect();
    let mut body = json!({
        "model": config.model,
        "messages": messages,
        "max_tokens": req.max_tokens,
        "stream": true,
    });
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    body
}

#[derive(Default)]
struct CallBuf {
    id: String,
    name: String,
    args: String,
    args_value: Option<Value>,
}

#[derive(Default)]
pub(crate) struct Accumulator {
    text: String,
    calls: Vec<CallBuf>,
    finish: Option<String>,
    usage: Usage,
    seen: bool,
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
        if ev.data.trim() == "[DONE]" {
            return Ok(false);
        }
        let v: Value = serde_json::from_str(&ev.data).map_err(|e| {
            LlmError::protocol(format!("The endpoint sent an unreadable event ({e})."))
        })?;
        if let Some(e) = v.get("error") {
            let msg = e["message"]
                .as_str()
                .or(e.as_str())
                .unwrap_or("unknown error");
            return Err(LlmError::protocol(format!(
                "The endpoint stopped with an error: {msg}"
            )));
        }
        self.seen = true;
        let choice = &v["choices"][0];
        let d = &choice["delta"];
        if let Some(t) = d["content"].as_str() {
            self.text.push_str(t);
            on_text(t);
        }
        for (i, c) in d["tool_calls"].as_array().into_iter().flatten().enumerate() {
            let index = c["index"].as_u64().map_or(i, |n| n as usize);
            while self.calls.len() <= index {
                self.calls.push(CallBuf::default());
            }
            let buf = &mut self.calls[index];
            if let Some(id) = c["id"].as_str() {
                buf.id = id.to_string();
            }
            let f = &c["function"];
            if let Some(n) = f["name"].as_str() {
                buf.name.push_str(n);
            }
            match &f["arguments"] {
                Value::String(s) => buf.args.push_str(s),
                // Some local servers send the arguments as an object.
                obj @ Value::Object(_) => buf.args_value = Some(obj.clone()),
                _ => {}
            }
        }
        if let Some(f) = choice["finish_reason"].as_str() {
            self.finish = Some(f.to_string());
        }
        if let Some(u) = v["usage"].as_object() {
            self.usage.input_tokens = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
            self.usage.output_tokens = u
                .get("completion_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
        }
        Ok(true)
    }

    pub(crate) fn finish(self) -> Result<ChatResponse, LlmError> {
        if !self.seen {
            return Err(LlmError::new(
                crate::llm::ErrorKind::Network,
                "The endpoint's reply ended early.",
            ));
        }
        let mut parts = Vec::new();
        if !self.text.is_empty() {
            parts.push(Part::Text { text: self.text });
        }
        for (i, c) in self.calls.into_iter().enumerate() {
            if c.name.is_empty() {
                continue;
            }
            parts.push(Part::ToolCall {
                id: if c.id.is_empty() {
                    format!("call_{}", i + 1)
                } else {
                    c.id
                },
                name: c.name,
                input: c.args_value.unwrap_or_else(|| parse_arguments(&c.args)),
            });
        }
        let has_calls = parts.iter().any(|p| matches!(p, Part::ToolCall { .. }));
        let stop = match self.finish.as_deref() {
            Some("length") => Stop::MaxTokens,
            Some("content_filter") => Stop::Refused { detail: None },
            _ if has_calls => Stop::ToolUse,
            Some("stop") | None => Stop::End,
            Some(other) => Stop::Other {
                reason: other.to_string(),
            },
        };
        Ok(ChatResponse {
            message: Message {
                role: Role::Assistant,
                parts,
                raw: None,
            },
            stop,
            usage: self.usage,
        })
    }
}

impl LlmProvider for Compatible {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Compatible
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
            let url = format!("{}/chat/completions", self.config.base_url());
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::SseParser;
    use crate::providers::tests::conversation;

    const STREAM: &str = r#"data: {"choices":[{"index":0,"delta":{"role":"assistant","content":"Scan"}}]}

data: {"choices":[{"index":0,"delta":{"content":"ning."}}]}

data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_7","type":"function","function":{"name":"scan_start","arguments":"{\"value_type\":"}}]}}]}

data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"i32\"}"}}]}}]}

data: {"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":300,"completion_tokens":12}}

data: [DONE]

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
    fn deltas_build_text_and_tool_calls() {
        let r = replay(STREAM).unwrap();
        assert_eq!(r.stop, Stop::ToolUse);
        assert_eq!(r.message.text(), "Scanning.");
        let calls: Vec<_> = r.message.tool_calls().collect();
        assert_eq!(calls[0].0, "call_7");
        assert_eq!(calls[0].2, &json!({"value_type": "i32"}));
        assert_eq!(r.usage.input_tokens, 300);
    }

    #[test]
    fn local_servers_without_ids_or_with_object_arguments() {
        let s = r#"data: {"choices":[{"delta":{"tool_calls":[{"function":{"name":"scan_start","arguments":{"value_type":"f32"}}}]},"finish_reason":"stop"}]}

"#;
        let r = replay(s).unwrap();
        assert_eq!(r.stop, Stop::ToolUse);
        let calls: Vec<_> = r.message.tool_calls().collect();
        assert_eq!(calls[0].0, "call_1");
        assert_eq!(calls[0].2["value_type"], "f32");
        let cut = "data: {\"choices\":[{\"delta\":{\"content\":\"x\"},\"finish_reason\":\"length\"}]}\n\n";
        assert_eq!(replay(cut).unwrap().stop, Stop::MaxTokens);
    }

    #[test]
    fn request_body_uses_chat_roles() {
        let config = ProviderConfig::new(ProviderKind::Compatible, "llama3.1");
        let (msgs, tools) = conversation(ProviderKind::Compatible);
        let b = body(
            &ChatRequest {
                system: "sys",
                messages: &msgs,
                tools: &tools,
                max_tokens: 4000,
            },
            &config,
        );
        let m = b["messages"].as_array().unwrap();
        assert_eq!(m[0]["role"], "system");
        assert_eq!(m[1]["content"], "Find gold");
        assert_eq!(m[2]["content"], Value::Null);
        assert_eq!(
            m[2]["tool_calls"][0]["function"]["arguments"],
            "{\"value_type\":\"i32\"}"
        );
        assert_eq!(m[3]["role"], "tool");
        assert_eq!(m[3]["tool_call_id"], "call_1");
        assert_eq!(m[4]["content"], "Again.");
        assert_eq!(m[4]["tool_calls"][0]["function"]["arguments"], "{}");
        assert_eq!(b["tools"][0]["function"]["name"], "scan_start");
    }
}
