//! A whole scan-route hunt, replayed: a scripted model drives the real
//! tools against a fake game, from finding gold to saving the cheat.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use at_agent::llm::{
    BoxFuture, ChatRequest, ChatResponse, LlmError, LlmProvider, Message, Part, ProviderKind, Role,
    Stop, TextSink, Usage,
};
use at_agent::{
    Agent, Ask, Cancel, Event, FinishReason, GameAccess, GameInfo, Reply, Tools, UserPort,
};
use at_core::code;
use at_core::memory::{FakeMemory, MemorySource, Module};
use at_core::patch::Journal;
use at_core::profile::{Engines, Implementation, Profile, ProfileGame, ProfileStore};
use at_mem::Writer;
use serde_json::{Value, json};

const BASE: u64 = 0x1_4000_0000;
const CODE: u64 = BASE + 0x100;
const GOLD: u64 = 0x2000_0010;

struct FakeGame {
    mem: Arc<FakeMemory>,
    journal: Mutex<Journal>,
}

impl FakeGame {
    fn new() -> Self {
        let mem = FakeMemory::new();
        let mut code = vec![0xCCu8; 0x1000];
        code[0x100..0x104].copy_from_slice(&[0x29, 0x41, 0x10, 0xC3]); // sub [rcx+0x10], eax ; ret
        mem.add_region(BASE, code, false, true);
        let mut heap = vec![0u8; 0x100];
        heap[0x10..0x14].copy_from_slice(&500u32.to_le_bytes());
        heap[0x40..0x44].copy_from_slice(&500u32.to_le_bytes()); // a decoy that stays 500
        mem.add_region(GOLD - 0x10, heap, true, false);
        FakeGame {
            mem: Arc::new(mem),
            journal: Mutex::new(Journal::new()),
        }
    }
}

impl GameAccess for FakeGame {
    fn info(&self) -> GameInfo {
        GameInfo {
            name: "Dummy".into(),
            exe: "dummy.exe".into(),
            arch: "x64".into(),
            engine: "Native".into(),
            verdict: "Allowed".into(),
        }
    }
    fn memory(&self) -> &dyn MemorySource {
        &*self.mem
    }
    fn modules(&self) -> Result<Vec<Module>, String> {
        Ok(vec![Module {
            name: "dummy.exe".into(),
            base: BASE,
            size: 0x1000,
            path: "C:\\Games\\Dummy\\dummy.exe".into(),
        }])
    }
    fn apply_patch(&self, addr: u64, bytes: &[u8], label: &str) -> Result<u32, String> {
        self.journal
            .lock()
            .unwrap()
            .apply(&*self.mem, addr, bytes, label)
    }
    fn revert_patch(&self, id: u32) -> Result<(), String> {
        self.journal.lock().unwrap().revert(&*self.mem, id)
    }
    fn find_writers(
        &self,
        addr: u64,
        _: usize,
        _: Duration,
        _: &AtomicBool,
    ) -> Result<Vec<Writer>, String> {
        assert_eq!(addr, GOLD);
        let mut bytes = [0u8; 3];
        self.mem.read(CODE, &mut bytes).unwrap();
        Ok(vec![Writer {
            address: CODE,
            location: "dummy.exe+0x100".into(),
            count: 2,
            instruction: code::disassemble(&bytes, CODE, "x64", 1).pop(),
        }])
    }
}

/// Plays the player: spends gold when asked, agrees to everything.
struct Player {
    mem: Arc<FakeMemory>,
    consents: AtomicUsize,
    asks: Mutex<Vec<Ask>>,
}

impl UserPort for Player {
    fn ask(&self, ask: Ask) -> BoxFuture<'_, Reply> {
        self.asks.lock().unwrap().push(ask.clone());
        Box::pin(async move {
            match ask {
                Ask::Action { .. } => {
                    self.mem.poke(GOLD, &480u32.to_le_bytes());
                    Reply::Done
                }
                Ask::Consent { .. } => {
                    self.consents.fetch_add(1, Ordering::SeqCst);
                    Reply::Yes
                }
                Ask::Question { .. } => Reply::Text("500".into()),
                Ask::Watching { .. } => Reply::Done,
                Ask::SaveCheat { .. } => Reply::Yes,
            }
        })
    }
}

/// Replies from a script, and records what it was sent.
struct Script {
    replies: Mutex<VecDeque<ChatResponse>>,
    seen: Mutex<Vec<Vec<Message>>>,
}

impl LlmProvider for Script {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Anthropic
    }
    fn model(&self) -> &str {
        "scripted"
    }
    fn chat<'a>(
        &'a self,
        req: ChatRequest<'a>,
        on_text: TextSink<'a>,
    ) -> BoxFuture<'a, Result<ChatResponse, LlmError>> {
        self.seen.lock().unwrap().push(req.messages.to_vec());
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("script ran out");
        on_text(&reply.message.text());
        Box::pin(async move { Ok(reply) })
    }
}

fn call(n: usize, name: &str, input: Value) -> ChatResponse {
    ChatResponse {
        message: Message {
            role: Role::Assistant,
            parts: vec![Part::ToolCall {
                id: format!("call_{n}"),
                name: name.into(),
                input,
            }],
            raw: None,
        },
        stop: Stop::ToolUse,
        usage: Usage {
            input_tokens: 100,
            output_tokens: 10,
            cached_tokens: 0,
        },
    }
}

fn say(text: &str) -> ChatResponse {
    ChatResponse {
        message: Message {
            role: Role::Assistant,
            parts: vec![Part::Text { text: text.into() }],
            raw: None,
        },
        stop: Stop::End,
        usage: Usage::default(),
    }
}

fn results(m: &Message) -> Vec<(String, bool)> {
    m.parts
        .iter()
        .filter_map(|p| match p {
            Part::ToolResult {
                content, is_error, ..
            } => Some((content.clone(), *is_error)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_scripted_hunt_saves_a_working_cheat() {
    let game = Arc::new(FakeGame::new());
    let player = Arc::new(Player {
        mem: Arc::clone(&game.mem),
        consents: AtomicUsize::new(0),
        asks: Mutex::new(Vec::new()),
    });
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path());
    let profile = Profile::new(
        ProfileGame {
            name: "Dummy".into(),
            steam_app_id: None,
            exe: "dummy.exe".into(),
            exe_size: None,
            engine: Some("Native".into()),
        },
        Some("anthropic/scripted".into()),
    );
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let emit: at_agent::tools::Emitter = Arc::new(move |e: Event| sink.lock().unwrap().push(e));
    let tools = Arc::new(Tools::new(
        game.clone(),
        player.clone(),
        ProfileStore::new(dir.path()),
        profile,
        Arc::clone(&emit),
    ));
    let gold = format!("0x{GOLD:X}");
    let code_at = format!("0x{CODE:X}");
    let script = Arc::new(Script {
        replies: Mutex::new(VecDeque::from(vec![
            call(1, "game_info", json!({})),
            call(
                2,
                "scan_start",
                json!({"value_type": "i32", "kind": "exact", "value": 500}),
            ),
            call(
                3,
                "ask_user",
                json!({"message": "Spend some gold, then press Done.", "expects": "action"}),
            ),
            call(4, "scan_next", json!({"kind": "decreased"})),
            call(
                5,
                "write_value",
                json!({"address": gold, "value_type": "i32", "value": "777"}),
            ),
            call(
                6,
                "find_writers",
                json!({"address": gold, "size": 4, "action": "Spend some gold."}),
            ),
            call(
                7,
                "patch_code",
                json!({"address": code_at, "bytes": "90 90 90", "label": "infinite gold"}),
            ),
            call(8, "make_signature", json!({"address": code_at})),
            call(
                9,
                "save_cheat",
                json!({
                    "name": "Infinite Gold", "description": "Spending gold costs nothing.",
                    "module": "dummy.exe", "pattern": "29 41 10 C3 CC", "offset": 0, "patched_bytes": "90 90 90"
                }),
            ),
            call(10, "scan_start", Value::String("{oops".into())),
            say("Saved Infinite Gold."),
        ])),
        seen: Mutex::new(Vec::new()),
    });
    let mut agent = Agent::new(script.clone(), tools, &game.info(), emit);
    let cancel = Cancel::default();
    let reason = agent
        .send(at_agent::prompt::kickoff("infinite gold"), &cancel)
        .await;
    assert_eq!(reason, FinishReason::Done);

    // Each tool's result went back to the model in order.
    let m = agent.messages();
    let r = |i: usize| results(&m[2 * i]);
    assert!(
        r(1)[0].0.contains("Game: Dummy") && r(1)[0].0.contains("dummy.exe at 0x140000000"),
        "{:?}",
        r(1)
    );
    assert!(r(2)[0].0.starts_with("2 results = 500"), "{:?}", r(2));
    assert_eq!(r(3)[0].0, "The player pressed Done.");
    assert!(r(4)[0].0.starts_with("1 result decreased"), "{:?}", r(4));
    assert!(r(4)[0].0.contains("now 480, was 480"), "{:?}", r(4));
    assert!(r(5)[0].0.starts_with("Wrote 777"));
    assert!(r(6)[0].0.contains("sub [rcx+0x10], eax"), "{:?}", r(6));
    assert!(r(7)[0].0.contains("29 41 10 -> 90 90 90"), "{:?}", r(7));
    // The signature is of the original code, not the test patch.
    assert!(r(8)[0].0.contains("pattern: 29 41 10 C3 CC"), "{:?}", r(8));
    assert!(r(8)[0].0.contains("Test patch 1 was undone"), "{:?}", r(8));
    assert!(r(9)[0].0.starts_with("Saved “Infinite Gold”"), "{:?}", r(9));
    let (bad, is_error) = &r(10)[0];
    assert!(*is_error && bad.contains("INVALID_JSON"), "{bad}");

    // Permission was asked once, for the first change only.
    assert_eq!(player.consents.load(Ordering::SeqCst), 1);
    // The test patch is undone, so the game's code is original again.
    let mut now = [0u8; 3];
    game.mem.read(CODE, &mut now).unwrap();
    assert_eq!(now, [0x29, 0x41, 0x10]);

    // The trainer on disk holds the cheat with the right bytes.
    let saved = store.list();
    assert_eq!(saved.len(), 1);
    let cheat = &saved[0].cheats[0];
    assert_eq!(cheat.id, "infinite-gold");
    let Implementation::AobPatch {
        original,
        patched,
        repair,
        ..
    } = &cheat.implementation
    else {
        panic!("not a code patch");
    };
    assert_eq!(
        (original.as_str(), patched.as_str()),
        ("29 41 10", "90 90 90")
    );
    // What it needs to be found again after an update is recorded too.
    let repair = repair.as_ref().expect("repair info");
    assert_eq!(repair.rva, CODE - BASE);
    assert_eq!(repair.instruction, "sub [rcx+0x10], eax");
    assert_eq!(
        cheat
            .resolve(&*game.mem, &game.modules().unwrap(), &Engines::default())
            .unwrap()
            .address(),
        CODE
    );

    let ev = events.lock().unwrap();
    assert!(
        ev.iter()
            .any(|e| matches!(e, Event::CheatSaved { name, .. } if name == "Infinite Gold"))
    );
    assert!(matches!(
        ev.last(),
        Some(Event::Finished {
            reason: FinishReason::Done,
            ..
        })
    ));
    assert!(
        ev.iter()
            .any(|e| matches!(e, Event::Text { text } if text == "Saved Infinite Gold."))
    );
    // The model saw the whole history on every call.
    assert_eq!(script.seen.lock().unwrap().last().unwrap().len(), 21);
}

#[tokio::test]
async fn refusals_run_no_tools_and_stay_out_of_history() {
    let game = Arc::new(FakeGame::new());
    let player = Arc::new(Player {
        mem: Arc::clone(&game.mem),
        consents: AtomicUsize::new(0),
        asks: Mutex::new(Vec::new()),
    });
    let dir = tempfile::tempdir().unwrap();
    let profile = Profile::new(
        ProfileGame {
            name: "Dummy".into(),
            steam_app_id: None,
            exe: "dummy.exe".into(),
            exe_size: None,
            engine: None,
        },
        None,
    );
    let emit: at_agent::tools::Emitter = Arc::new(|_| {});
    let tools = Arc::new(Tools::new(
        game.clone(),
        player.clone(),
        ProfileStore::new(dir.path()),
        profile,
        emit.clone(),
    ));
    let mut refused = call(
        1,
        "patch_code",
        json!({"address": "0x140000100", "bytes": "90", "label": "x"}),
    );
    refused.stop = Stop::Refused { detail: None };
    let script = Arc::new(Script {
        replies: Mutex::new(VecDeque::from(vec![refused, say("OK.")])),
        seen: Mutex::new(Vec::new()),
    });
    let mut agent = Agent::new(script.clone(), tools, &game.info(), emit);
    let cancel = Cancel::default();
    assert_eq!(
        agent.send("patch it".into(), &cancel).await,
        FinishReason::Refused
    );
    assert!(player.asks.lock().unwrap().is_empty(), "no tool ran");
    assert_eq!(agent.messages().len(), 1);
    // The next message joins the unanswered one, keeping roles alternating.
    assert_eq!(
        agent.send("try again".into(), &cancel).await,
        FinishReason::Done
    );
    assert_eq!(agent.messages()[0].parts.len(), 2);
    assert_eq!(agent.messages()[1].role, Role::Assistant);

    cancel.cancel();
    assert_eq!(
        agent.send("more".into(), &cancel).await,
        FinishReason::Stopped
    );
}

/// After a game update the trainer couldn't find a saved patch: the AI gets
/// the repair brief, finds the code again and saves the fixed cheat in the
/// old one's place, keeping its id and hotkey.
#[tokio::test]
async fn a_scripted_repair_replaces_the_broken_cheat() {
    let game = Arc::new(FakeGame::new());
    let player = Arc::new(Player {
        mem: Arc::clone(&game.mem),
        consents: AtomicUsize::new(0),
        asks: Mutex::new(Vec::new()),
    });
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path());
    let mut profile = Profile::new(
        ProfileGame {
            name: "Dummy".into(),
            steam_app_id: None,
            exe: "dummy.exe".into(),
            exe_size: None,
            engine: Some("Native".into()),
        },
        Some("anthropic/scripted".into()),
    );
    // Saved against the old build: its signature matches nothing now.
    profile
        .add_cheat(at_core::profile::Cheat {
            id: String::new(),
            name: "Infinite Gold".into(),
            description: "Spending gold costs nothing.".into(),
            hotkey: Some("Ctrl+F1".into()),
            implementation: Implementation::AobPatch {
                module: "dummy.exe".into(),
                pattern: "29 41 18 C3 CC".into(),
                offset: 0,
                original: "29 41 18".into(),
                patched: "90 90 90".into(),
                repair: None,
            },
        })
        .unwrap();
    store.save(&profile).unwrap();
    let old = profile.cheats[0].clone();
    assert!(
        old.resolve(&*game.mem, &game.modules().unwrap(), &Engines::default())
            .is_err()
    );

    let emit: at_agent::tools::Emitter = Arc::new(|_| {});
    let tools = Arc::new(Tools::new(
        game.clone(),
        player.clone(),
        ProfileStore::new(dir.path()),
        profile,
        Arc::clone(&emit),
    ));
    let code_at = format!("0x{CODE:X}");
    let fixed = json!({
        "name": "Infinite Gold", "module": "dummy.exe", "pattern": "29 41 10 C3 CC",
        "offset": 0, "patched_bytes": "90 90 90", "replaces": "infinite-gold"
    });
    let mut wrong = fixed.clone();
    wrong["replaces"] = json!("no-such-cheat");
    let script = Arc::new(Script {
        replies: Mutex::new(VecDeque::from(vec![
            call(
                1,
                "aob_scan",
                json!({"pattern": "29 41 ??", "module": "dummy.exe"}),
            ),
            call(2, "make_signature", json!({"address": code_at})),
            call(3, "save_cheat", wrong),
            call(4, "save_cheat", fixed),
            say("Infinite Gold works again."),
        ])),
        seen: Mutex::new(Vec::new()),
    });
    let kickoff = at_agent::prompt::repair_kickoff(&old).unwrap();
    assert!(kickoff.contains("replaces \"infinite-gold\""));
    let mut agent = Agent::new(script.clone(), tools, &game.info(), emit);
    let reason = agent.send(kickoff, &Cancel::default()).await;
    assert_eq!(reason, FinishReason::Done);

    let m = agent.messages();
    let r = |i: usize| results(&m[2 * i]);
    assert!(r(1)[0].0.contains("dummy.exe+0x100"), "{:?}", r(1));
    let (bad, is_error) = &r(3)[0];
    assert!(*is_error && bad.contains("no-such-cheat"), "{bad}");
    assert!(r(4)[0].0.starts_with("Saved “Infinite Gold”"), "{:?}", r(4));

    // Still one cheat, with its id and hotkey, and it applies in the new build.
    let saved = store.load(&old_profile_id(&store)).unwrap();
    assert_eq!(saved.cheats.len(), 1);
    let cheat = &saved.cheats[0];
    assert_eq!(cheat.id, "infinite-gold");
    assert_eq!(cheat.hotkey.as_deref(), Some("Ctrl+F1"));
    assert_eq!(
        cheat
            .resolve(&*game.mem, &game.modules().unwrap(), &Engines::default())
            .unwrap()
            .address(),
        CODE
    );
}

fn old_profile_id(store: &ProfileStore) -> String {
    store.list()[0].id.clone()
}
