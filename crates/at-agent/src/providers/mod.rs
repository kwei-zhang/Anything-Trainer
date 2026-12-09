//! Provider adapters, built from the user's settings.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::http::Http;
use crate::llm::{
    ChatRequest, ErrorKind, LlmError, LlmProvider, Message, ProviderKind, Stop, ToolSpec,
};

pub mod anthropic;
pub mod compatible;
pub mod gemini;
pub mod openai;

/// What the user chose in Settings for one provider. The key is kept apart,
/// in the system's credential store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    pub model: String,
    /// Overrides the provider's address (required for compatible endpoints).
    #[serde(default)]
    pub base_url: Option<String>,
    /// Reasoning effort where the provider supports it ("low" to "max").
    #[serde(default)]
    pub effort: Option<String>,
}

impl ProviderConfig {
    pub fn new(kind: ProviderKind, model: &str) -> Self {
        ProviderConfig {
            kind,
            model: model.to_string(),
            base_url: None,
            effort: None,
        }
    }

    pub fn with_effort(mut self, effort: &str) -> Self {
        self.effort = Some(effort.to_string());
        self
    }

    pub fn base_url(&self) -> String {
        self.base_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .unwrap_or(self.kind.default_base_url())
            .trim_end_matches('/')
            .to_string()
    }
}

fn require_key(config: &ProviderConfig, key: Option<String>) -> Result<String, LlmError> {
    match key.filter(|k| !k.trim().is_empty()) {
        Some(k) => Ok(k.trim().to_string()),
        None if !config.kind.needs_key() => Ok(String::new()),
        None => Err(LlmError::new(
            ErrorKind::Auth,
            format!(
                "Add your {} API key in AI Provider settings.",
                config.kind.label()
            ),
        )),
    }
}

/// The adapter for `config`. `key` comes from the credential store.
pub fn build(
    config: &ProviderConfig,
    key: Option<String>,
) -> Result<Arc<dyn LlmProvider>, LlmError> {
    if config.model.trim().is_empty() {
        return Err(LlmError::new(
            ErrorKind::BadRequest,
            "Choose a model in AI Provider settings.",
        ));
    }
    let key = require_key(config, key)?;
    let http = Http::new();
    let config = config.clone();
    Ok(match config.kind {
        ProviderKind::Anthropic => Arc::new(anthropic::Anthropic { http, config, key }),
        ProviderKind::OpenAi => Arc::new(openai::OpenAi { http, config, key }),
        ProviderKind::Gemini => Arc::new(gemini::Gemini { http, config, key }),
        ProviderKind::DeepSeek | ProviderKind::Compatible => {
            Arc::new(compatible::Compatible { http, config, key })
        }
    })
}

/// Model ids the provider offers, sorted.
pub async fn list_models(
    config: &ProviderConfig,
    key: Option<String>,
) -> Result<Vec<String>, LlmError> {
    let key = require_key(config, key)?;
    let http = Http::new();
    let mut models = match config.kind {
        ProviderKind::Anthropic => anthropic::list_models(&http, config, &key).await?,
        ProviderKind::OpenAi | ProviderKind::DeepSeek | ProviderKind::Compatible => {
            openai::list_models(&http, config, &key).await?
        }
        ProviderKind::Gemini => gemini::list_models(&http, config, &key).await?,
    };
    models.sort();
    models.dedup();
    Ok(models)
}

/// Check the model can call tools: ask it to call one and look at the call.
pub async fn self_test(provider: &dyn LlmProvider) -> Result<(), LlmError> {
    let tool = ToolSpec {
        name: "report_ready",
        description: "Report that you are ready. Call this when asked to.",
        schema: json!({
            "type": "object",
            "properties": {"word": {"type": "string", "description": "The word you were asked to report."}},
            "required": ["word"]
        }),
    };
    let messages = [Message::user_text(
        "Call the report_ready tool with word set to \"ready\". Don't write anything else.",
    )];
    let req = ChatRequest {
        system: "You are testing tool calling. Follow the instruction exactly.",
        messages: &messages,
        tools: std::slice::from_ref(&tool),
        max_tokens: 4000,
    };
    let reply = provider.chat(req, &|_| {}).await?;
    if let Stop::Refused { .. } = reply.stop {
        return Err(LlmError::new(
            ErrorKind::BadRequest,
            "The model declined the test request.",
        ));
    }
    let called = reply.message.tool_calls().any(|(_, name, input)| {
        name == "report_ready"
            && input["word"]
                .as_str()
                .is_some_and(|w| w.eq_ignore_ascii_case("ready"))
    });
    if called {
        Ok(())
    } else {
        Err(LlmError::new(
            ErrorKind::BadRequest,
            "The model answered without calling the test tool, so it can't run the trainer agent. Choose a model that supports tool calling.",
        ))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::{Value, json};

    use crate::llm::{Message, Part, ProviderKind, Raw, Role, ToolSpec};

    pub(crate) fn spec() -> ToolSpec {
        ToolSpec {
            name: "scan_start",
            description: "Start a value scan.",
            schema: json!({
                "type": "object",
                "properties": {
                    "value_type": {"type": "string", "enum": ["i32", "f32"]},
                    "value": {"type": "string"}
                },
                "required": ["value_type"],
                "additionalProperties": false
            }),
        }
    }

    /// The provider's own raw form of the first assistant reply.
    fn raw(kind: ProviderKind) -> Value {
        match kind {
            ProviderKind::Anthropic => json!({"role": "assistant", "content": [
                {"type": "thinking", "thinking": "hmm", "signature": "s"},
                {"type": "tool_use", "id": "call_1", "name": "scan_start", "input": {"value_type": "i32"}}
            ]}),
            ProviderKind::OpenAi => json!([
                {"type": "reasoning", "id": "rs_1", "encrypted_content": "enc", "summary": []},
                {"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "scan_start", "arguments": "{\"value_type\":\"i32\"}"}
            ]),
            ProviderKind::Gemini => json!({"role": "model", "parts": [
                {"functionCall": {"name": "scan_start", "args": {"value_type": "i32"}}, "thoughtSignature": "sig"}
            ]}),
            ProviderKind::DeepSeek => json!({"reasoning_content": "I should scan."}),
            ProviderKind::Compatible => Value::Null,
        }
    }

    /// user, assistant (own raw), tool result, assistant from another provider.
    pub(crate) fn conversation(kind: ProviderKind) -> (Vec<Message>, Vec<ToolSpec>) {
        let call = Part::ToolCall {
            id: "call_1".into(),
            name: "scan_start".into(),
            input: json!({"value_type": "i32"}),
        };
        let other = if kind == ProviderKind::Anthropic {
            ProviderKind::Gemini
        } else {
            ProviderKind::Anthropic
        };
        let own = raw(kind);
        let msgs = vec![
            Message::user_text("Find gold"),
            Message {
                role: Role::Assistant,
                parts: vec![call],
                raw: (!own.is_null()).then_some(Raw {
                    provider: kind,
                    value: own,
                }),
            },
            Message {
                role: Role::User,
                parts: vec![Part::ToolResult {
                    call_id: "call_1".into(),
                    name: "scan_start".into(),
                    content: "3 results".into(),
                    is_error: false,
                }],
                raw: None,
            },
            Message {
                role: Role::Assistant,
                parts: vec![
                    Part::Text {
                        text: "Again.".into(),
                    },
                    Part::ToolCall {
                        id: "call_2".into(),
                        name: "scan_start".into(),
                        input: Value::String("{bad".into()),
                    },
                ],
                raw: Some(Raw {
                    provider: other,
                    value: json!({"not": "replayed"}),
                }),
            },
        ];
        (msgs, vec![spec()])
    }
}
