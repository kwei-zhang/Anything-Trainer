//! Live checks against real providers. They cost a little, so they never
//! run by default: `cargo test -p at-agent --test live -- --ignored`.
//! Each one skips itself when its key (or local server) isn't set up.

use at_agent::llm::ProviderKind;
use at_agent::providers::{ProviderConfig, build, self_test};

async fn check(kind: ProviderKind, key_var: &str, model_var: &str, default_model: &str) {
    let key = std::env::var(key_var).ok();
    if kind.needs_key() && key.is_none() {
        eprintln!("skipped: {key_var} isn't set");
        return;
    }
    let model = std::env::var(model_var).unwrap_or_else(|_| default_model.to_string());
    let mut config = ProviderConfig::new(kind, &model);
    if kind == ProviderKind::Compatible {
        config.base_url = std::env::var("COMPATIBLE_BASE_URL").ok();
    }
    let provider = build(&config, key).unwrap();
    self_test(&*provider).await.unwrap();
}

#[tokio::test]
#[ignore = "calls the Anthropic API"]
async fn anthropic_calls_tools() {
    check(
        ProviderKind::Anthropic,
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_MODEL",
        "claude-opus-5-5",
    )
    .await;
}

#[tokio::test]
#[ignore = "calls the OpenAI API"]
async fn openai_calls_tools() {
    check(
        ProviderKind::OpenAi,
        "OPENAI_API_KEY",
        "OPENAI_MODEL",
        "gpt-5",
    )
    .await;
}

#[tokio::test]
#[ignore = "calls the Gemini API"]
async fn gemini_calls_tools() {
    check(
        ProviderKind::Gemini,
        "GEMINI_API_KEY",
        "GEMINI_MODEL",
        "gemini-2.5-flash",
    )
    .await;
}

#[tokio::test]
#[ignore = "calls the DeepSeek API"]
async fn deepseek_calls_tools() {
    check(
        ProviderKind::DeepSeek,
        "DEEPSEEK_API_KEY",
        "DEEPSEEK_MODEL",
        "deepseek-v4-pro",
    )
    .await;
}

#[tokio::test]
#[ignore = "needs a local OpenAI-compatible server, such as Ollama"]
async fn local_endpoint_calls_tools() {
    if std::env::var("COMPATIBLE_MODEL").is_err() {
        eprintln!("skipped: COMPATIBLE_MODEL isn't set");
        return;
    }
    check(
        ProviderKind::Compatible,
        "COMPATIBLE_API_KEY",
        "COMPATIBLE_MODEL",
        "",
    )
    .await;
}
