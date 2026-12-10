//! Asking the model which running process is the game, when the file names
//! alone don't settle it. One short request, no game memory involved.

use serde_json::json;

use crate::llm::{ChatRequest, LlmError, LlmProvider, Message, Stop, ToolSpec};

/// A process the model may choose.
#[derive(Debug, Clone)]
pub struct ProcessHint {
    pub pid: u32,
    /// Path relative to the game folder.
    pub path: String,
}

/// The pid the model chose, or `None` when it said it can't tell.
pub async fn choose_process(
    provider: &dyn LlmProvider,
    game: &str,
    engine: &str,
    candidates: &[ProcessHint],
) -> Result<Option<u32>, LlmError> {
    let pids: Vec<u32> = candidates.iter().map(|c| c.pid).collect();
    let tool = ToolSpec {
        name: "choose_process",
        description: "Report which process is the game itself.",
        schema: json!({
            "type": "object",
            "properties": {
                "pid": {
                    "type": "integer",
                    "description": "The game's process id, or 0 if you can't tell which one it is."
                }
            },
            "required": ["pid"]
        }),
    };
    let list = candidates
        .iter()
        .map(|c| format!("- pid {}: {}", c.pid, c.path))
        .collect::<Vec<_>>()
        .join("\n");
    let ask = format!(
        "These processes were started from the install folder of the game \"{game}\" ({engine}). \
Which one is the game itself, the process that holds the game's state (health, money, and so on)? \
Launchers, crash handlers, web views, servers and tools are not the game.\n\n{list}\n\n\
Call choose_process with its pid. If you can't tell with confidence, call it with pid 0."
    );
    let messages = [Message::user_text(ask)];
    let req = ChatRequest {
        system: "You identify game executables for a PC game trainer. Answer only by calling the tool.",
        messages: &messages,
        tools: std::slice::from_ref(&tool),
        max_tokens: 4000,
    };
    let reply = provider.chat(req, &|_| {}).await?;
    if let Stop::Refused { .. } = reply.stop {
        return Ok(None);
    }
    let chosen = reply
        .message
        .tool_calls()
        .filter(|(_, name, _)| *name == "choose_process")
        .find_map(|(_, _, input)| input["pid"].as_u64())
        .and_then(|p| u32::try_from(p).ok())
        .filter(|p| pids.contains(p));
    Ok(chosen)
}
