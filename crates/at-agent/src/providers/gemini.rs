//! Google Gemini API (`models/{model}:streamGenerateContent?alt=sse`).
//!
//! Parts can carry a `thoughtSignature` that must go back with the part it
//! came on, so the model's own parts are replayed exactly as received.

use serde_json::{Map, Value, json};

use super::ProviderConfig;
use crate::http::{Http, SseEvent, read_sse};
use crate::llm::{
    BoxFuture, ChatRequest, ChatResponse, ErrorKind, LlmError, LlmProvider, Message, Part,
    ProviderKind, Raw, Role, Stop, TextSink, Usage,
};

pub struct Gemini {
    pub(crate) http: Http,
    pub(crate) config: ProviderConfig,
    pub(crate) key: String,
}

/// Gemini takes an OpenAPI-style schema: upper-case types and no
/// `additionalProperties`.
pub(crate) fn schema(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, val) in map {
                match k.as_str() {
                    "additionalProperties" | "$schema" => {}
                    "type" => {
                        out.insert(
                            k.clone(),
                            Value::String(val.as_str().unwrap_or("").to_uppercase()),
                        );
                    }
                    "properties" => {
                        let props = val
                            .as_object()
                            .map(|p| p.iter().map(|(n, s)| (n.clone(), schema(s))).collect())
                            .unwrap_or_default();
                        out.insert(k.clone(), Value::Object(props));
                    }
                    _ => {
                        out.insert(k.clone(), schema(val));
                    }
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(schema).collect()),
        other => other.clone(),
    }
}

pub(crate) fn body(req: &ChatRequest<'_>, config: &ProviderConfig) -> Value {
    let decls: Vec<Value> = req
        .tools
        .iter()
        .map(|t| json!({"name": t.name, "description": t.description, "parameters": schema(&t.schema)}))
        .collect();
    let mut body = json!({
        "systemInstruction": {"parts": [{"text": req.system}]},
        "contents": contents(req.messages),
        "generationConfig": {"maxOutputTokens": req.max_tokens},
    });
    if !decls.is_empty() {
        body["tools"] = json!([{"functionDeclarations": decls}]);
    }
    // Gemini 3 and later take a thinking level, named in upper case.
    if let Some(effort) = config.effort.as_deref().filter(|e| !e.is_empty()) {
        body["generationConfig"]["thinkingConfig"] =
            json!({"thinkingLevel": effort.to_uppercase()});
    }
    body
}

fn contents(messages: &[Message]) -> Vec<Value> {
    messages
        .iter()
        .map(|m| match m.role {
            Role::Assistant => m.raw_for(ProviderKind::Gemini).cloned().unwrap_or_else(|| {
                let parts: Vec<Value> = m
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        Part::Text { text } if !text.is_empty() => Some(json!({"text": text})),
                        Part::ToolCall { name, input, .. } => Some(json!({"functionCall": {
                            "name": name,
                            "args": if input.is_object() { input.clone() } else { json!({}) },
                        }})),
                        _ => None,
                    })
                    .collect();
                json!({"role": "model", "parts": parts})
            }),
            Role::User => {
                let parts: Vec<Value> = m
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        Part::Text { text } => Some(json!({"text": text})),
                        Part::ToolResult {
                            name,
                            content,
                            is_error,
                            ..
                        } => {
                            let key = if *is_error { "error" } else { "result" };
                            Some(json!({"functionResponse": {"name": name, "response": {key: content}}}))
                        }
                        Part::ToolCall { .. } => None,
                    })
                    .collect();
                json!({"role": "user", "parts": parts})
            }
        })
        .collect()
}

#[derive(Default)]
pub(crate) struct Accumulator {
    parts: Vec<Value>,
    finish: Option<String>,
    blocked: Option<String>,
    usage: Usage,
    seen: bool,
}

fn plain_text(p: &Value) -> bool {
    p.get("text").is_some() && p.get("thoughtSignature").is_none() && p.get("thought").is_none()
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
            .map_err(|e| LlmError::protocol(format!("Gemini sent an unreadable event ({e}).")))?;
        if let Some(e) = v.get("error") {
            let msg = e["message"].as_str().unwrap_or("unknown error");
            return Err(LlmError::new(
                ErrorKind::Server,
                format!("Gemini stopped with an error: {msg}"),
            ));
        }
        self.seen = true;
        if let Some(reason) = v["promptFeedback"]["blockReason"].as_str() {
            self.blocked = Some(reason.to_string());
        }
        let cand = &v["candidates"][0];
        for p in cand["content"]["parts"].as_array().into_iter().flatten() {
            if p.get("thought").and_then(Value::as_bool) != Some(true)
                && let Some(t) = p["text"].as_str()
            {
                on_text(t);
            }
            // Join streamed text pieces; anything signed stays separate.
            match self.parts.last_mut() {
                Some(last) if plain_text(last) && plain_text(p) => {
                    let joined = format!(
                        "{}{}",
                        last["text"].as_str().unwrap_or(""),
                        p["text"].as_str().unwrap_or("")
                    );
                    last["text"] = Value::String(joined);
                }
                _ => self.parts.push(p.clone()),
            }
        }
        if let Some(f) = cand["finishReason"].as_str() {
            self.finish = Some(f.to_string());
        }
        let u = &v["usageMetadata"];
        if u.is_object() {
            self.usage = Usage {
                input_tokens: u["promptTokenCount"].as_u64().unwrap_or(0),
                output_tokens: u["candidatesTokenCount"].as_u64().unwrap_or(0)
                    + u["thoughtsTokenCount"].as_u64().unwrap_or(0),
                cached_tokens: u["cachedContentTokenCount"].as_u64().unwrap_or(0),
            };
        }
        Ok(true)
    }

    pub(crate) fn finish(self) -> Result<ChatResponse, LlmError> {
        if !self.seen {
            return Err(LlmError::new(
                ErrorKind::Network,
                "Gemini's reply ended early.",
            ));
        }
        let mut parts = Vec::new();
        let mut n = 0;
        for p in &self.parts {
            if let Some(call) = p.get("functionCall") {
                n += 1;
                parts.push(Part::ToolCall {
                    id: call["id"]
                        .as_str()
                        .map_or_else(|| format!("gemini_call_{n}"), str::to_string),
                    name: call["name"].as_str().unwrap_or("").to_string(),
                    input: call.get("args").cloned().unwrap_or_else(|| json!({})),
                });
            } else if p.get("thought").and_then(Value::as_bool) != Some(true)
                && let Some(t) = p["text"].as_str()
            {
                parts.push(Part::Text {
                    text: t.to_string(),
                });
            }
        }
        let has_calls = parts.iter().any(|p| matches!(p, Part::ToolCall { .. }));
        let stop = if let Some(reason) = self.blocked {
            Stop::Refused {
                detail: Some(reason),
            }
        } else {
            match self.finish.as_deref() {
                Some("MAX_TOKENS") => Stop::MaxTokens,
                Some("SAFETY" | "PROHIBITED_CONTENT" | "BLOCKLIST" | "SPII" | "RECITATION") => {
                    Stop::Refused {
                        detail: self.finish.clone(),
                    }
                }
                _ if has_calls => Stop::ToolUse,
                Some("STOP") | None => Stop::End,
                Some(other) => Stop::Other {
                    reason: other.to_string(),
                },
            }
        };
        Ok(ChatResponse {
            message: Message {
                role: Role::Assistant,
                parts,
                raw: Some(Raw {
                    provider: ProviderKind::Gemini,
                    value: json!({"role": "model", "parts": self.parts}),
                }),
            },
            stop,
            usage: self.usage,
        })
    }
}

fn headers(key: &str) -> Result<reqwest::header::HeaderMap, LlmError> {
    Http::headers(&[
        ("x-goog-api-key", key),
        ("content-type", "application/json"),
    ])
}

impl LlmProvider for Gemini {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Gemini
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
            let model = self.config.model.trim_start_matches("models/");
            let url = format!(
                "{}/models/{model}:streamGenerateContent?alt=sse",
                self.config.base_url()
            );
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
            &format!("{}/models?pageSize=200", config.base_url()),
            &headers(key)?,
        )
        .await?;
    Ok(v["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| {
            m["supportedGenerationMethods"]
                .as_array()
                .is_some_and(|ms| ms.iter().any(|x| x == "generateContent"))
        })
        .filter_map(|m| {
            m["name"]
                .as_str()
                .map(|n| n.trim_start_matches("models/").to_string())
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::SseParser;
    use crate::providers::tests::conversation;

    const STREAM: &str = r#"data: {"candidates":[{"content":{"role":"model","parts":[{"text":"Scanning "}]}}]}

data: {"candidates":[{"content":{"role":"model","parts":[{"text":"now."}]}}]}

data: {"candidates":[{"content":{"role":"model","parts":[{"functionCall":{"name":"scan_start","args":{"value_type":"i32","value":"500"}},"thoughtSignature":"sig=="}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":700,"candidatesTokenCount":20,"thoughtsTokenCount":5}}

"#;

    fn replay(stream: &str) -> Result<ChatResponse, LlmError> {
        let mut acc = Accumulator::default();
        for ev in SseParser::default().feed(stream.as_bytes()) {
            acc.on_event(&ev, &|_| {})?;
        }
        acc.finish()
    }

    #[test]
    fn chunks_join_and_signatures_stay_on_their_part() {
        let r = replay(STREAM).unwrap();
        assert_eq!(r.stop, Stop::ToolUse);
        assert_eq!(r.message.text(), "Scanning now.");
        let calls: Vec<_> = r.message.tool_calls().collect();
        assert_eq!(calls[0].0, "gemini_call_1");
        assert_eq!(calls[0].2["value"], "500");
        assert_eq!(r.usage.output_tokens, 25);
        let raw = r.message.raw_for(ProviderKind::Gemini).unwrap();
        assert_eq!(raw["parts"].as_array().unwrap().len(), 2);
        assert_eq!(raw["parts"][1]["thoughtSignature"], "sig==");
    }

    #[test]
    fn blocks_and_limits() {
        let blocked = r#"data: {"promptFeedback":{"blockReason":"SAFETY"}}

"#;
        assert!(matches!(
            replay(blocked).unwrap().stop,
            Stop::Refused { .. }
        ));
        let cut = r#"data: {"candidates":[{"content":{"parts":[{"text":"x"}]},"finishReason":"MAX_TOKENS"}]}

"#;
        assert_eq!(replay(cut).unwrap().stop, Stop::MaxTokens);
        assert!(replay("").is_err());
    }

    #[test]
    fn request_body_converts_schema_and_roles() {
        let (msgs, tools) = conversation(ProviderKind::Gemini);
        let req = ChatRequest {
            system: "sys",
            messages: &msgs,
            tools: &tools,
            max_tokens: 8000,
        };
        let plain = body(
            &req,
            &ProviderConfig::new(ProviderKind::Gemini, "gemini-4-argon"),
        );
        assert!(plain["generationConfig"].get("thinkingConfig").is_none());
        let b = body(
            &req,
            &ProviderConfig::new(ProviderKind::Gemini, "gemini-4-neon").with_effort("xhigh"),
        );
        assert_eq!(
            b["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "XHIGH"
        );
        assert_eq!(b["generationConfig"]["maxOutputTokens"], 8000);
        let decl = &b["tools"][0]["functionDeclarations"][0];
        assert_eq!(decl["parameters"]["type"], "OBJECT");
        assert_eq!(
            decl["parameters"]["properties"]["value_type"]["type"],
            "STRING"
        );
        assert!(decl["parameters"].get("additionalProperties").is_none());
        let c = b["contents"].as_array().unwrap();
        assert_eq!(c[1]["parts"][0]["thoughtSignature"], "sig");
        assert_eq!(
            c[2]["parts"][0]["functionResponse"]["response"]["result"],
            "3 results"
        );
        assert_eq!(c[3]["role"], "model");
        assert_eq!(c[3]["parts"][1]["functionCall"]["args"], json!({}));
    }
}
