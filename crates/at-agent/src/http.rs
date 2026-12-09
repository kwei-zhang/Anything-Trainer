//! HTTP for the adapters: JSON requests with retries, and Server-Sent
//! Events read from a streaming response.

use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue, RETRY_AFTER};
use reqwest::{Client, Response, StatusCode};
use serde_json::Value;

use crate::llm::{ErrorKind, LlmError};

/// Attempts for a request that fails with a retryable status.
const ATTEMPTS: u32 = 4;
/// Longest wait between attempts.
const MAX_BACKOFF: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct Http {
    client: Client,
}

impl Default for Http {
    fn default() -> Self {
        Self::new()
    }
}

impl Http {
    pub fn new() -> Self {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .user_agent(concat!("AnythingTrainer/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_default();
        Http { client }
    }

    pub fn headers(pairs: &[(&'static str, &str)]) -> Result<HeaderMap, LlmError> {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            let value = HeaderValue::from_str(value).map_err(|_| {
                LlmError::new(
                    ErrorKind::Auth,
                    "The API key contains characters that can't be sent.",
                )
            })?;
            map.insert(HeaderName::from_static(name), value);
        }
        Ok(map)
    }

    /// POST `body`, retrying on rate limits and overloads. Returns the
    /// response once its status is a success.
    pub async fn post(
        &self,
        url: &str,
        headers: &HeaderMap,
        body: &Value,
    ) -> Result<Response, LlmError> {
        self.send(|| self.client.post(url).headers(headers.clone()).json(body))
            .await
    }

    pub async fn get_json(&self, url: &str, headers: &HeaderMap) -> Result<Value, LlmError> {
        let resp = self
            .send(|| {
                self.client
                    .get(url)
                    .headers(headers.clone())
                    .timeout(Duration::from_secs(30))
            })
            .await?;
        resp.json()
            .await
            .map_err(|e| LlmError::protocol(format!("The model list couldn't be read: {e}")))
    }

    async fn send(
        &self,
        build: impl Fn() -> reqwest::RequestBuilder,
    ) -> Result<Response, LlmError> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            let result = build().send().await;
            let err = match result {
                Ok(resp) if resp.status().is_success() => return Ok(resp),
                Ok(resp) => {
                    let wait = retry_after(&resp);
                    let err = error_from(resp).await;
                    (err, wait)
                }
                Err(e) => (network_error(&e), None),
            };
            let (err, wait) = err;
            if !err.retryable() || attempt >= ATTEMPTS {
                return Err(err);
            }
            let backoff = wait
                .unwrap_or(Duration::from_secs(1 << attempt))
                .min(MAX_BACKOFF);
            tokio::time::sleep(backoff).await;
        }
    }
}

fn retry_after(resp: &Response) -> Option<Duration> {
    let text = resp.headers().get(RETRY_AFTER)?.to_str().ok()?;
    text.trim().parse::<f64>().ok().map(Duration::from_secs_f64)
}

fn network_error(e: &reqwest::Error) -> LlmError {
    let what = if e.is_timeout() {
        "The provider took too long to answer."
    } else if e.is_connect() {
        "Couldn't connect to the provider. Check the address and your internet connection."
    } else {
        "The connection to the provider failed."
    };
    LlmError::new(ErrorKind::Network, format!("{what} ({e})"))
}

/// Turn an error response into a message a player can act on.
pub async fn error_from(resp: Response) -> LlmError {
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    let detail = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|v| {
            let e = v.get("error").unwrap_or(&v);
            e.get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| e.as_str().map(str::to_string))
        })
        .unwrap_or_else(|| body.chars().take(300).collect());
    let (kind, what) = match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            (ErrorKind::Auth, "The provider rejected the API key.")
        }
        StatusCode::NOT_FOUND => (
            ErrorKind::BadRequest,
            "The provider doesn't know that model or address.",
        ),
        StatusCode::TOO_MANY_REQUESTS => (
            ErrorKind::RateLimited,
            "The provider's rate limit was reached.",
        ),
        s if s.as_u16() == 529 || s == StatusCode::SERVICE_UNAVAILABLE => (
            ErrorKind::Overloaded,
            "The provider is overloaded right now.",
        ),
        s if s.is_server_error() => (ErrorKind::Server, "The provider had an internal error."),
        _ => (ErrorKind::BadRequest, "The provider refused the request."),
    };
    let detail = detail.trim();
    LlmError::new(
        kind,
        if detail.is_empty() {
            format!("{what} (HTTP {})", status.as_u16())
        } else {
            format!("{what} (HTTP {}: {detail})", status.as_u16())
        },
    )
}

/// One Server-Sent Event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
}

/// Incremental SSE parser: feed bytes, take complete events.
#[derive(Default)]
pub struct SseParser {
    buf: Vec<u8>,
    event: String,
    data: Vec<String>,
}

impl SseParser {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<SseEvent> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(nl) = self.buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=nl).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                if !self.data.is_empty() || !self.event.is_empty() {
                    out.push(SseEvent {
                        event: std::mem::take(&mut self.event),
                        data: std::mem::take(&mut self.data).join("\n"),
                    });
                }
            } else if let Some(v) = line.strip_prefix("data:") {
                self.data.push(v.strip_prefix(' ').unwrap_or(v).to_string());
            } else if let Some(v) = line.strip_prefix("event:") {
                self.event = v.trim().to_string();
            }
            // Comments (":") and other fields are ignored.
        }
        out
    }

    /// An event left without a closing blank line when the stream ended.
    pub fn finish(&mut self) -> Option<SseEvent> {
        let rest = std::mem::take(&mut self.buf);
        let mut out = self.feed(&rest);
        out.extend(self.feed(b"\n\n"));
        out.pop()
    }
}

/// Read a streaming response, handing each event to `on_event`. Stops early
/// when `on_event` returns `false`.
pub async fn read_sse(
    mut resp: Response,
    mut on_event: impl FnMut(SseEvent) -> Result<bool, LlmError>,
) -> Result<(), LlmError> {
    let mut parser = SseParser::default();
    loop {
        let chunk = resp.chunk().await.map_err(|e| {
            LlmError::new(
                ErrorKind::Network,
                format!("The reply stream broke off ({e})."),
            )
        })?;
        let Some(chunk) = chunk else { break };
        for ev in parser.feed(&chunk) {
            if !on_event(ev)? {
                return Ok(());
            }
        }
    }
    if let Some(ev) = parser.finish() {
        on_event(ev)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_events_split_across_chunks() {
        let mut p = SseParser::default();
        assert!(p.feed(b"event: message_start\ndata: {\"a\"").is_empty());
        let out = p.feed(b":1}\n\n: comment\ndata: x\r\ndata: y\n\n");
        assert_eq!(
            out,
            vec![
                SseEvent {
                    event: "message_start".into(),
                    data: "{\"a\":1}".into()
                },
                SseEvent {
                    event: String::new(),
                    data: "x\ny".into()
                },
            ]
        );
        p.feed(b"data: [DONE]");
        assert_eq!(p.finish().unwrap().data, "[DONE]");
    }
}
