//! One internal format for conversations with any LLM provider.
//!
//! Adapters translate it to and from each provider's own API. An assistant
//! message keeps the provider's original reply (`raw`) because some
//! providers need parts of it sent back unchanged on later turns, such as
//! Claude's thinking blocks, OpenAI reasoning items and Gemini thought
//! signatures. `raw` is only ever replayed to the provider that wrote it.

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProviderKind {
    Anthropic,
    OpenAi,
    Gemini,
    /// DeepSeek, through its Chat Completions API.
    DeepSeek,
    /// Any OpenAI-compatible Chat Completions endpoint.
    Compatible,
}

impl ProviderKind {
    pub const ALL: [ProviderKind; 5] = [
        ProviderKind::Anthropic,
        ProviderKind::OpenAi,
        ProviderKind::Gemini,
        ProviderKind::DeepSeek,
        ProviderKind::Compatible,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ProviderKind::Anthropic => "Anthropic",
            ProviderKind::OpenAi => "OpenAI",
            ProviderKind::Gemini => "Google Gemini",
            ProviderKind::DeepSeek => "DeepSeek",
            ProviderKind::Compatible => "OpenAI-compatible endpoint",
        }
    }

    /// Name the API key is saved under.
    pub fn key_name(self) -> &'static str {
        match self {
            ProviderKind::Anthropic => "anthropic",
            ProviderKind::OpenAi => "openai",
            ProviderKind::Gemini => "gemini",
            ProviderKind::DeepSeek => "deepseek",
            ProviderKind::Compatible => "compatible",
        }
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            ProviderKind::Anthropic => "https://api.anthropic.com/v1",
            ProviderKind::OpenAi => "https://api.openai.com/v1",
            ProviderKind::Gemini => "https://generativelanguage.googleapis.com/v1beta",
            ProviderKind::DeepSeek => "https://api.deepseek.com",
            ProviderKind::Compatible => "http://localhost:11434/v1",
        }
    }

    /// The model suggested when none is chosen yet.
    pub fn default_model(self) -> &'static str {
        match self {
            ProviderKind::Anthropic => "claude-opus-5-5",
            ProviderKind::DeepSeek => "deepseek-v4-pro",
            ProviderKind::OpenAi | ProviderKind::Gemini | ProviderKind::Compatible => "",
        }
    }

    /// Whether the provider needs an API key (local servers usually don't).
    pub fn needs_key(self) -> bool {
        !matches!(self, ProviderKind::Compatible)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Part {
    Text {
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    ToolCall {
        id: String,
        name: String,
        /// The arguments, or a JSON string holding unparseable input.
        input: Value,
    },
    #[serde(rename_all = "camelCase")]
    ToolResult {
        call_id: String,
        name: String,
        content: String,
        is_error: bool,
    },
}

/// A provider's own form of an assistant message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Raw {
    pub provider: ProviderKind,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub parts: Vec<Part>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<Raw>,
}

impl Message {
    pub fn user_text(text: impl Into<String>) -> Message {
        Message {
            role: Role::User,
            parts: vec![Part::Text { text: text.into() }],
            raw: None,
        }
    }

    /// The provider's own form, if it came from `kind`.
    pub fn raw_for(&self, kind: ProviderKind) -> Option<&Value> {
        self.raw
            .as_ref()
            .filter(|r| r.provider == kind)
            .map(|r| &r.value)
    }

    pub fn text(&self) -> String {
        self.parts
            .iter()
            .filter_map(|p| match p {
                Part::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }

    pub fn tool_calls(&self) -> impl Iterator<Item = (&str, &str, &Value)> {
        self.parts.iter().filter_map(|p| match p {
            Part::ToolCall { id, name, input } => Some((id.as_str(), name.as_str(), input)),
            _ => None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    /// JSON Schema for the input object.
    pub schema: Value,
}

pub struct ChatRequest<'a> {
    pub system: &'a str,
    pub messages: &'a [Message],
    pub tools: &'a [ToolSpec],
    pub max_tokens: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Stop {
    /// The reply asks for tools to be run.
    ToolUse,
    /// The reply is complete.
    End,
    /// The reply was cut off by the output limit.
    MaxTokens,
    /// The provider's safety system declined.
    Refused { detail: Option<String> },
    /// Anything else the provider reported.
    Other { reason: String },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatResponse {
    pub message: Message,
    pub stop: Stop,
    pub usage: Usage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorKind {
    /// The key is missing, wrong or lacks access.
    Auth,
    RateLimited,
    Overloaded,
    /// The request was refused as invalid (often an unknown model).
    BadRequest,
    Network,
    Server,
    /// The reply couldn't be understood.
    Protocol,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LlmError {
    pub kind: ErrorKind,
    pub message: String,
}

impl LlmError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        LlmError {
            kind,
            message: message.into(),
        }
    }

    pub fn protocol(message: impl Into<String>) -> Self {
        LlmError::new(ErrorKind::Protocol, message)
    }

    /// Worth trying the same request again later.
    pub fn retryable(&self) -> bool {
        matches!(
            self.kind,
            ErrorKind::RateLimited | ErrorKind::Overloaded | ErrorKind::Network | ErrorKind::Server
        )
    }
}

impl fmt::Display for LlmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// Called with each piece of reply text as it streams in.
pub type TextSink<'a> = &'a (dyn Fn(&str) + Send + Sync);

pub trait LlmProvider: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn model(&self) -> &str;
    fn chat<'a>(
        &'a self,
        req: ChatRequest<'a>,
        on_text: TextSink<'a>,
    ) -> BoxFuture<'a, Result<ChatResponse, LlmError>>;
}

/// Parse tool arguments, keeping unparseable input as a string so the tool
/// layer can report it back to the model.
pub(crate) fn parse_arguments(text: &str) -> Value {
    if text.trim().is_empty() {
        return Value::Object(Default::default());
    }
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_is_only_for_its_provider() {
        let m = Message {
            role: Role::Assistant,
            parts: vec![],
            raw: Some(Raw {
                provider: ProviderKind::Anthropic,
                value: Value::Null,
            }),
        };
        assert!(m.raw_for(ProviderKind::Anthropic).is_some());
        assert!(m.raw_for(ProviderKind::Gemini).is_none());
    }

    #[test]
    fn arguments_keep_bad_json_as_text() {
        assert_eq!(parse_arguments(""), serde_json::json!({}));
        assert_eq!(parse_arguments("{\"a\":1}"), serde_json::json!({"a": 1}));
        assert_eq!(parse_arguments("{\"a\":"), Value::String("{\"a\":".into()));
    }
}
