//! The models Settings suggests for each provider, and the effort levels
//! each accepts. Providers also list their own models at runtime, and any
//! other model id can be typed in; this list only sets the defaults.
//!
//! Checked against each provider's documentation in December 2026.

use serde::Serialize;

use crate::llm::ProviderKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub id: &'static str,
    pub label: &'static str,
    /// Effort levels the model accepts; empty when it has no effort setting.
    pub efforts: &'static [&'static str],
}

const CLAUDE: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const GPT: &[&str] = &["low", "medium", "high"];
const GEMINI: &[&str] = &["low", "medium", "high"];
const GEMINI_X: &[&str] = &["low", "medium", "high", "xhigh"];
const DEEPSEEK: &[&str] = &["low", "high", "max"];

const fn m(id: &'static str, label: &'static str, efforts: &'static [&'static str]) -> ModelInfo {
    ModelInfo { id, label, efforts }
}

const ANTHROPIC_MODELS: &[ModelInfo] = &[
    m("claude-opus-5-5", "Claude Opus 5.5", CLAUDE),
    m("claude-fable-5-2", "Claude Fable 5.2", CLAUDE),
    m("claude-sonnet-5-5", "Claude Sonnet 5.5", CLAUDE),
    m("claude-haiku-5-5", "Claude Haiku 5.5", &[]),
];

const OPENAI_MODELS: &[ModelInfo] = &[
    m("gpt-6.2-astra", "GPT-6.2 Astra", GPT),
    m("gpt-6.2-sol", "GPT-6.2 Sol", GPT),
    m("gpt-6.1-terra", "GPT-6.1 Terra", GPT),
    m("gpt-6-luna", "GPT-6 Luna", GPT),
];

const GEMINI_MODELS: &[ModelInfo] = &[
    m("gemini-4-argon", "Gemini 4 Argon", GEMINI),
    m("gemini-4-carbon", "Gemini 4 Carbon", GEMINI),
    m("gemini-4-neon", "Gemini 4 Neon", GEMINI_X),
    m("gemini-4-hydrogen", "Gemini 4 Hydrogen", GEMINI_X),
];

const DEEPSEEK_MODELS: &[ModelInfo] = &[
    m("deepseek-v4-pro", "DeepSeek V4 Pro", DEEPSEEK),
    m("deepseek-flash", "DeepSeek V4.1 Flash", DEEPSEEK),
];

impl ProviderKind {
    /// Suggested models, the default first. Empty for compatible endpoints,
    /// whose models depend on the server.
    pub fn models(self) -> &'static [ModelInfo] {
        match self {
            ProviderKind::Anthropic => ANTHROPIC_MODELS,
            ProviderKind::OpenAi => OPENAI_MODELS,
            ProviderKind::Gemini => GEMINI_MODELS,
            ProviderKind::DeepSeek => DEEPSEEK_MODELS,
            ProviderKind::Compatible => &[],
        }
    }

    /// The model suggested when none is chosen yet.
    pub fn default_model(self) -> &'static str {
        self.models().first().map_or("", |m| m.id)
    }

    /// Effort levels for a model: its own if it's a suggested model,
    /// otherwise the provider's usual levels.
    pub fn efforts(self, model: &str) -> &'static [&'static str] {
        if let Some(m) = self.models().iter().find(|m| m.id == model) {
            return m.efforts;
        }
        match self {
            ProviderKind::Anthropic => CLAUDE,
            ProviderKind::OpenAi => GPT,
            ProviderKind::Gemini => GEMINI,
            ProviderKind::DeepSeek => DEEPSEEK,
            ProviderKind::Compatible => &[],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_provider_with_a_list_has_a_default() {
        for kind in ProviderKind::ALL {
            assert_eq!(
                kind.models().is_empty(),
                kind.default_model().is_empty(),
                "{kind:?}"
            );
            assert_eq!(kind.needs_key(), !kind.models().is_empty(), "{kind:?}");
        }
        assert_eq!(ProviderKind::Gemini.default_model(), "gemini-4-argon");
    }

    #[test]
    fn efforts_follow_the_model() {
        assert!(
            ProviderKind::Gemini
                .efforts("gemini-4-neon")
                .contains(&"xhigh")
        );
        assert!(
            !ProviderKind::Gemini
                .efforts("gemini-4-argon")
                .contains(&"xhigh")
        );
        assert!(
            ProviderKind::Anthropic
                .efforts("claude-haiku-5-5")
                .is_empty()
        );
        // A model the list doesn't know gets the provider's usual levels.
        assert_eq!(ProviderKind::DeepSeek.efforts("deepseek-v5"), DEEPSEEK);
        assert!(ProviderKind::Compatible.efforts("llama").is_empty());
    }
}
