//! The agent loop: send the conversation, run the tools the model asks
//! for, send the results back, until the model is done or the player stops.

use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::watch;

use crate::llm::{
    ChatRequest, ChatResponse, LlmError, LlmProvider, Message, Part, Role, Stop, ToolSpec, Usage,
};
use crate::prompt;
use crate::tools::{Emitter, GameInfo, Tools, specs_for};

/// Most model calls for one message from the player.
pub const MAX_STEPS: usize = 60;
/// Output limit per model call.
pub const MAX_TOKENS: u32 = 16_000;
/// Extra attempts when a reply stream breaks off.
const RETRIES: u32 = 2;

/// What the player sees of the agent's work.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Event {
    /// Reply text as it streams in.
    Text {
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    ToolStarted {
        id: String,
        name: String,
        summary: String,
    },
    #[serde(rename_all = "camelCase")]
    ToolFinished {
        id: String,
        ok: bool,
        summary: String,
    },
    #[serde(rename_all = "camelCase")]
    CheatSaved {
        profile_id: String,
        name: String,
    },
    Usage {
        total: Usage,
    },
    /// The agent stopped and waits for the player.
    Finished {
        reason: FinishReason,
        message: Option<String>,
    },
}

/// Full detail of each tool call, for a debug log. The player doesn't see it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Trace {
    #[serde(rename_all = "camelCase")]
    ToolCall {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    #[serde(rename_all = "camelCase")]
    ToolResult {
        id: String,
        is_error: bool,
        content: String,
    },
}

pub type Tracer = Arc<dyn Fn(Trace) + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FinishReason {
    Done,
    Stopped,
    Refused,
    Limit,
    Error,
}

/// Stops a running agent from another task.
#[derive(Debug)]
pub struct Cancel {
    tx: watch::Sender<bool>,
}

impl Default for Cancel {
    fn default() -> Self {
        Cancel {
            tx: watch::channel(false).0,
        }
    }
}

impl Cancel {
    pub fn cancel(&self) {
        self.tx.send_replace(true);
    }

    pub fn reset(&self) {
        self.tx.send_replace(false);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.tx.borrow()
    }

    pub async fn cancelled(&self) {
        let mut rx = self.tx.subscribe();
        let _ = rx.wait_for(|c| *c).await;
    }
}

pub struct Agent {
    provider: Arc<dyn LlmProvider>,
    tools: Arc<Tools>,
    specs: Vec<ToolSpec>,
    system: String,
    messages: Vec<Message>,
    usage: Usage,
    emit: Emitter,
    trace: Option<Tracer>,
}

impl Agent {
    pub fn new(
        provider: Arc<dyn LlmProvider>,
        tools: Arc<Tools>,
        game: &GameInfo,
        emit: Emitter,
    ) -> Agent {
        Agent {
            provider,
            tools,
            specs: specs_for(game),
            system: prompt::system(game),
            messages: Vec::new(),
            usage: Usage::default(),
            emit,
            trace: None,
        }
    }

    /// Also report every tool call's input and full result, for a debug log.
    pub fn with_trace(mut self, trace: Tracer) -> Agent {
        self.trace = Some(trace);
        self
    }

    fn trace(&self, t: Trace) {
        if let Some(f) = &self.trace {
            f(t);
        }
    }

    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    pub fn provider(&self) -> &dyn LlmProvider {
        &*self.provider
    }

    /// Add the player's text, joining it to a user message that is still
    /// last (after a stop or refusal) so roles keep alternating.
    fn push_user_text(&mut self, text: String) {
        match self.messages.last_mut() {
            Some(m) if m.role == Role::User => m.parts.push(Part::Text { text }),
            _ => self.messages.push(Message::user_text(text)),
        }
    }

    fn finish(&self, reason: FinishReason, message: Option<String>) -> FinishReason {
        (self.emit)(Event::Finished { reason, message });
        reason
    }

    async fn chat(&self, cancel: &Cancel) -> Option<Result<ChatResponse, LlmError>> {
        let emit = Arc::clone(&self.emit);
        let on_text = move |t: &str| {
            if !t.is_empty() {
                emit(Event::Text {
                    text: t.to_string(),
                })
            }
        };
        let mut attempt = 0;
        loop {
            let req = ChatRequest {
                system: &self.system,
                messages: &self.messages,
                tools: &self.specs,
                max_tokens: MAX_TOKENS,
            };
            let result = tokio::select! {
                r = self.provider.chat(req, &on_text) => r,
                _ = cancel.cancelled() => return None,
            };
            match result {
                Err(e) if e.retryable() && attempt < RETRIES => {
                    attempt += 1;
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(3 * u64::from(attempt))) => {}
                        _ = cancel.cancelled() => return None,
                    }
                }
                other => return Some(other),
            }
        }
    }

    /// Handle one message from the player and work until the model is done.
    pub async fn send(&mut self, text: String, cancel: &Cancel) -> FinishReason {
        self.push_user_text(text);
        for _ in 0..MAX_STEPS {
            if cancel.is_cancelled() {
                return self.finish(FinishReason::Stopped, None);
            }
            let reply = match self.chat(cancel).await {
                None => return self.finish(FinishReason::Stopped, None),
                Some(Err(e)) => return self.finish(FinishReason::Error, Some(e.message)),
                Some(Ok(r)) => r,
            };
            self.usage.input_tokens += reply.usage.input_tokens;
            self.usage.output_tokens += reply.usage.output_tokens;
            self.usage.cached_tokens += reply.usage.cached_tokens;
            (self.emit)(Event::Usage { total: self.usage });

            if let Stop::Refused { detail } = &reply.stop {
                // Never run tools from a refused reply, and keep it out of
                // the history.
                let why = detail
                    .as_deref()
                    .map(|d| format!(" ({d})"))
                    .unwrap_or_default();
                return self.finish(
                    FinishReason::Refused,
                    Some(format!(
                        "The model declined to continue{why}. Rephrase the request, or choose another model or provider in AI Provider settings."
                    )),
                );
            }
            let calls: Vec<(String, String, serde_json::Value)> = reply
                .message
                .tool_calls()
                .map(|(id, name, input)| (id.to_string(), name.to_string(), input.clone()))
                .collect();
            let stop = reply.stop.clone();
            self.messages.push(reply.message);

            if calls.is_empty() {
                return match stop {
                    Stop::MaxTokens => self.finish(
                        FinishReason::Limit,
                        Some(
                            "The reply was cut off at the output limit. Send “continue” to go on."
                                .into(),
                        ),
                    ),
                    Stop::Other { reason } => self.finish(
                        FinishReason::Error,
                        Some(format!("The model stopped unexpectedly ({reason}).")),
                    ),
                    _ => self.finish(FinishReason::Done, None),
                };
            }

            let mut results = Vec::new();
            for (id, name, input) in calls {
                let (content, is_error) = if stop == Stop::MaxTokens {
                    (
                        "Your reply hit the output limit, so this call wasn't run. Call it again with a shorter reply.".to_string(),
                        true,
                    )
                } else if cancel.is_cancelled() {
                    ("Stopped by the player.".to_string(), true)
                } else {
                    (self.emit)(Event::ToolStarted {
                        id: id.clone(),
                        name: name.clone(),
                        summary: Tools::describe(&name, &input),
                    });
                    self.trace(Trace::ToolCall {
                        id: id.clone(),
                        name: name.clone(),
                        input: input.clone(),
                    });
                    let out = self.tools.call(&name, &input, cancel).await;
                    self.trace(Trace::ToolResult {
                        id: id.clone(),
                        is_error: out.is_error,
                        content: out.content.clone(),
                    });
                    (self.emit)(Event::ToolFinished {
                        id: id.clone(),
                        ok: !out.is_error,
                        summary: out.summary,
                    });
                    (out.content, out.is_error)
                };
                results.push(Part::ToolResult {
                    call_id: id,
                    name,
                    content,
                    is_error,
                });
            }
            self.messages.push(Message {
                role: Role::User,
                parts: results,
                raw: None,
            });
        }
        self.finish(
            FinishReason::Limit,
            Some(format!(
                "Stopped after {MAX_STEPS} steps. Send a message to let the AI continue."
            )),
        )
    }
}
