//! AI agent for Anything-Trainer.
//!
//! - [`llm`]: one internal format for messages, tools and replies, and the
//!   [`llm::LlmProvider`] trait.
//! - [`providers`]: adapters for Anthropic, OpenAI, Google Gemini and any
//!   OpenAI-compatible endpoint, built from the user's settings.
//! - [`tools`]: what the model can do to the attached game.
//! - [`agent`]: the loop that runs the model and its tools.
//!
//! The agent never decides what may be trained: it only ever gets a game
//! that the PvP guard allowed and the app attached to.

pub mod agent;
pub mod catalog;
pub mod http;
pub mod llm;
pub mod pick;
pub mod prompt;
pub mod providers;
pub mod tools;

pub use agent::{Agent, Cancel, Event, FinishReason, Trace, Tracer};
pub use tools::{Ask, GameAccess, GameInfo, Reply, Tools, UserPort};
