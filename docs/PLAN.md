# Anything-Trainer: project plan

Status: Phases 0 to 3 are built: scaffold, guard and detection, memory engine and runtime, and the AI agent with the scan route. Since then the trainer attaches to the game by itself, and the AI gets engine-specific search notes (see "Built after Phase 3"). The next phase, a hands-free hunt and FLiNG-style trainer, is proposed under "Next phase" and not started. Phases 4 to 6 are not implemented yet.

## Goal

Today a player can only use trainers that someone else built and uploaded. Anything-Trainer is a Windows app where you point at a game folder and an AI agent works out how to build a trainer for that game (infinite health, money, and so on). It refuses to do so for PvP games.

## Decisions

- Trainers are **in-app profiles** (data files the app runs), not standalone `.exe` files.
- Games that mix single-player and online play are allowed **only while offline with their anti-cheat not running**. The app never disables or evades an anti-cheat.
- The product is a normal Windows installer and `.exe`.
- The user chooses the LLM provider and model: Anthropic, OpenAI, Google Gemini, or any OpenAI-compatible endpoint including local models.
- Development happens on a Mac; real-game testing happens on a Windows PC.

## Research: existing tools

Several open-source projects already connect an LLM to Cheat Engine (cheatengine-mcp-bridge, ce-mcp, CEGM, memscope-mcp, a Frida game-hacking MCP). They show that the loop "AI calls memory tools while the player performs in-game actions" works. None of them goes from a game folder to a finished trainer, none has a PvP guard, and all need Cheat Engine installed. So this project builds its own engine and borrows their tool design.

| Tool | Used for | How |
|---|---|---|
| `windows-rs` (Rust) | Read/write game memory, list modules, debugger API | Core dependency |
| `iced-x86` (Rust) | Disassemble and assemble x86/x64 code for patches | Core dependency |
| `goblin` (Rust) | Read `.exe`/`.dll` headers to fingerprint games | Core dependency |
| Steam store `appdetails` API | Game categories: Single-player, Online PvP, MMO, co-op | PvP guard, cached |
| AreWeAntiCheatYet dataset | Which games ship which anti-cheat | PvP guard, bundled snapshot |
| PCGamingWiki API | Second source for multiplayer and anti-cheat data | PvP guard fallback (not used yet) |
| Cpp2IL / Il2CppDumper, ILSpy, dnlib (.NET) | Recover class, field and method names from Unity games | Phase 4, via a small bundled helper program |
| Dumper-7, UE4SS | Reference for reading Unreal Engine's built-in reflection data | Phase 5 |
| Frida | Alternative hooking backend | Evaluate in Phase 4 |
| Ghidra headless + pyghidra-mcp | Deep static analysis of custom-engine games | Optional, Phase 6 |
| Cheat Engine | Reference behaviour and `.CT` table import/export | Not bundled |

Licenses of anything bundled must be checked before it ships.

## Stack

**Tauri 2: a Rust core with a React + TypeScript interface.**

- Rust gives fast memory scanning and direct access to Windows APIs, and the best x86 assembler/disassembler library is native Rust.
- A web-based interface is the quickest way to a polished UI.
- Most of the logic can be compiled and unit-tested on macOS; only live memory access needs Windows.

**AI:** the user picks the LLM provider and model in Settings. The agent loop runs inside the app's Rust core and talks to the provider over HTTPS. Every tool acts on the local game process and sessions sit idle while the player acts in-game, so the loop stays local whatever the provider.

## LLM providers

### Supported providers

| Provider | API used | Notes |
|---|---|---|
| Anthropic (Claude) | Messages API | Default suggestion: `claude-opus-5-5` |
| OpenAI | Responses API | Default suggestion: `gpt-6.2-astra`. |
| Google Gemini | Gemini API | Default suggestion: `gemini-4-argon`. Effort is sent as `thinkingConfig.thinkingLevel`. |
| DeepSeek | Chat Completions | Default suggestion: `deepseek-v4-pro`. Its own entry, because thinking mode needs each reply's `reasoning_content` sent back with tool calls, which a generic endpoint drops. |
| OpenAI-compatible endpoint | Chat Completions | Covers OpenRouter, Groq, Azure OpenAI, and local servers such as Ollama and LM Studio. The user enters the base URL. |

Each provider is called through its own native API, not through another provider's compatibility layer, so provider-specific features keep working. The fourth row is the catch-all for anything else.

### Design

- `at-agent` defines one internal format for messages, tool definitions, tool calls and tool results, plus an `LlmProvider` trait with a streaming `chat` method. Each provider is an adapter that translates to and from that format.
- The agent loop, tool registry, system prompt and transcripts are written once against the trait and know nothing about any one provider.
- Tool schemas are written once as JSON Schema; each adapter converts them to its provider's shape.
- Each adapter maps its provider's stop signals to common outcomes: tool call, finished, output limit hit, refused, error. Refusals show in the UI the same way for every provider.
- Provider-specific options are used where available and skipped elsewhere: Anthropic prompt caching, effort and server-side fallbacks; OpenAI reasoning effort; strict tool schemas where supported.

### Choosing a model

- Settings offers a model dropdown: suggested current models for each provider (kept in `at-agent/src/catalog.rs`, checked against the providers' docs in December 2026), then the models the provider itself reports, then "Other model id…" for anything else. The Effort menu lists only the levels the chosen model accepts.
- A model must support tool calling. The app runs a short tool-call self-test when a model is selected and refuses models that fail it.
- Models are tagged by how well they handled the agent test set (see Verification). The UI warns that small local models are likely to struggle with the scan route.
- Users can pick a separate, cheaper model for light tasks such as naming cheats, while the main model runs the hunt.

### Keys and privacy

- API keys are stored per provider in Windows Credential Manager and never reach the web layer or logs.
- Local endpoints such as Ollama need no key, and no game data leaves the PC when one is used.
- Settings shows which provider receives the data: file names, symbol names, disassembly and memory values from the game.

### Guard independence

The PvP Guard is plain code and runs before any provider is called. The choice of provider or model has no effect on what is blocked; a local or uncensored model cannot unlock a blocked game.

## PvP Guard

The guard is ordinary code with fixed rules. The AI's opinion is never what unlocks a game.

**Step 1: identify the game** from the folder: Steam `appmanifest_*.acf` / `steam_appid.txt`, Epic and GOG manifests, then the exe's embedded product name.

**Step 2: gather evidence**: Steam categories, the anti-cheat dataset, anti-cheat files in the folder (EasyAntiCheat, BattlEye, Vanguard, GameGuard, XIGNCODE, EA AntiCheat, PunkBuster, ACE, mhyprot), online-multiplayer SDK markers, and a curated deny list of competitive and live-service titles.

**Step 3: verdict**

| Verdict | When | Effect |
|---|---|---|
| Blocked | On the deny list, or MMO, or online multiplayer (PvP or co-op) with no single-player mode, or anti-cheat present when the game is unidentified or no single-player mode can be confirmed | Nothing runs. The AI never sees the game. |
| Offline-only | Has a single-player mode plus any online mode, Valve Anti-Cheat or other anti-cheat; or, without store data, ships an online networking library | Works only while the anti-cheat is not running and the game has no internet connections |
| Allowed | No online modes and no anti-cheat | Works normally |

The deny list always wins over other evidence.

**Enforcement points**

1. At folder selection, before any analysis.
2. Inside the memory engine: opening a process requires a `GuardToken` that only the guard can create, so no code path (including AI tool calls) can touch a blocked game.
3. At profile load: profiles are tied to the game's identity and the verdict is re-evaluated on every attach.
4. A watchdog while attached: if an anti-cheat module or service appears, all cheats are reverted and the app detaches.
5. Offline lock for Offline-only games. Enforcement is the watchdog: attaching is refused, and an attached session ends, while the game holds any non-loopback TCP connection (checked every second). To make that easy to satisfy, the Trainer page offers a Windows Firewall rule blocking the game's outbound traffic, which the user turns on and off (one administrator prompt each). The rule stays until turned off, because a rule added mid-session does not reliably drop connections the game already holds: turn it on, then restart the game. To validate on Windows: with the rule on, the game's online features fail and attach succeeds; with it off and the game online, attach is refused.

**Never built:** anti-cheat bypass or hiding, kernel drivers, network packet tampering, aimbot / ESP / wallhack-style features, edits to paid or server-stored currencies.

## How a trainer gets generated

1. The player picks the game folder. The guard gives its verdict and the engine is fingerprinted (Unity Mono, Unity IL2CPP, Unreal, Godot, GameMaker, RPG Maker, Ren'Py, or custom native).
2. The AI proposes a cheat list suited to the game.
3. Each cheat is resolved by one of two routes:
   - **Symbol route** (Unity, Unreal): these engines keep class and field names in the game files. The AI searches them (for example `PlayerStats.health`), reads the relevant code, and picks a field to write or a function to patch. Mostly automatic.
   - **Scan route** (any game): a guided hunt. The AI asks the player to change a value in game ("spend some gold, then press Continue"), narrows the candidates, finds the instruction that writes the value, and turns it into a byte-pattern patch that survives restarts.
4. Each cheat is applied, read back, and confirmed by the player in game before it is saved.
5. The trainer panel shows toggles, sliders and hotkeys. Every change is journaled and reverted on exit.

**AI tools:** `game_info`, `scan_start` / `scan_next` / `scan_results`, `read_memory`, `write_value`, `find_writers`, `disassemble`, `make_signature`, `aob_scan`, `patch_code` / `revert_patch`, `ask_user`, `save_cheat` (built in Phase 3). The symbol route adds `list_game_files`, `symbols_search` and `decompile_method` in Phases 4 and 5. Changes go through the patch journal and are undone on detach, and the first change per session needs the player's confirmation.

**Phase 3 as built:**
- `find_writers` attaches the Windows debugger for the length of one watch, sets a hardware write breakpoint (DR0 to DR3) on every thread, and decodes the instruction before each hit with `iced-x86`. 64-bit games only for now.
- `make_signature` grows a pattern one instruction at a time until it matches once in its module, with relative addresses and absolute pointers wildcarded.
- Saved trainers are JSON files in the app's data folder, one per game, with `aob_patch` cheats only. A cheat is checked against the game's current bytes before it is saved and every time it is loaded.
- Settings offers each provider's models in a dropdown with "Other model id…" for anything else, saves the key to Windows Credential Manager, and runs the tool-call self-test before a model is used. Model tags from the agent test set and a second, cheaper model for light tasks are not built yet.

**Built after Phase 3:**
- The Games page shows the verdict, its reasons and the game's facts, but no longer lists the guard's raw evidence. The guard still gathers and uses it.
- The Trainer page waits for the game and attaches by itself, like a stand-alone trainer. It finds the game's process in three steps:
  1. **By file name** (`at_core::pick`): crash handlers, installers and anti-cheat services are left out. If the main executable is running, or only one possible game process is left, that's the game.
  2. **By AI** (`at_agent::pick`): when more than one process is left, the selected provider is asked once, after a fresh guard check.
  3. **By the player:** when there's no provider, or the AI can't tell, the player chooses.

  It doesn't re-attach to a process it detached from; a restarted game is picked up again.
- The AI's system prompt carries notes for the game's engine (`at_agent::prompt::engine_notes`):
  - which value types to scan first: 64-bit numbers in Godot, doubles in GameMaker and RPG Maker MV/MZ, Ruby's 2n+1 integers in RGSS games;
  - which engines move values in memory: V8, .NET, Python;
  - where code patches can't be saved, or must never be made: JIT code outside any module (Unity Mono, .NET, V8), and script interpreters (GDScript, GML, Ruby, Python).

  A general section covers values that don't match the screen: other types, values stored times 10, 100 or 1000, rounded floats, bars, encrypted values, and writers shared by the player and enemies.

**Trainer profile:** a JSON file with the game identity (name, Steam app id, exe hash, engine) and a list of cheats. Each cheat has one declarative implementation type: `aob_patch`, `code_hook`, `pointer_path`, `unity_field` or `ue_property`. Profiles contain no free-form scripts, which keeps them auditable and keeps the guard in control.

## Repo layout

```
Cargo.toml                 Rust workspace
crates/at-core/            guard, game identification, engine detection, profile schema,
                           scan algorithms, signature builder (platform-neutral)
crates/at-mem/             Windows process backend, patch journal, runtime, hotkeys, watchdog
crates/at-engines/         unity_mono, unity_il2cpp, unreal adapters
crates/at-agent/           provider trait and adapters (anthropic, openai, gemini,
                           openai_compat), tool registry, agent loop, transcripts
apps/desktop/              Tauri app: src-tauri/ (commands) and src/ (React UI)
tools/dummy-game/          small test game with health, gold, ammo and pointer chains
tools/unity-helper/        .NET helper for Unity metadata (Phase 4)
data/                      anti-cheat signatures and dataset, deny list, online-library markers
.github/workflows/ci.yml   Windows build, tests, installer artifact
```

## Build order

Each phase ends in something that runs on a Windows PC.

| Phase | Delivers |
|---|---|
| 0. Scaffold | Workspace, app shell, CI producing an installer, `dummy-game` |
| 1. Guard and detection | Pick a folder, see the game identified, the verdict with its reasons, and the engine |
| 2. Memory engine and runtime | Guard-gated attach, value scan and next-scan, read / write / freeze, pattern scan, patches with rollback, hotkeys, a manual scan panel and trainer panel |
| 3. AI agent, scan route | Provider adapters (Anthropic and OpenAI-compatible first, then OpenAI and Gemini), provider settings, agent loop with tools, guided-hunt UI, find-what-writes debugger, saved profiles. First AI-built trainer. |
| 4. Unity route | Mono first, then IL2CPP, using symbol names |
| 5. Unreal route | Reflection-based property access |
| 6. Hardening and reach | Auto-repair after game updates, 32-bit code patches, script-engine games, `.CT` import/export, in-game overlay, code signing |

Work starts with Phases 0 to 2, with a stop at the end of each phase to try the build on Windows.

### Next phase (proposed, not started)

Goal: the player types one sentence ("infinite money") and the AI builds the cheat without asking them to spend gold or take damage. The result is a trainer in the style of FLiNG's: options on hotkeys rather than a cheat table.

FLiNG builds each trainer by hand, with Cheat Engine-style hunting. What ships is a set of code hooks found by byte signature, a list of options on Num / Ctrl+Num / Alt+Num hotkeys, and automatic attach to the game. The option kinds are toggles, multipliers, "Edit" values and one-shot actions. This app has the automatic attach; the rest is this phase.

Proposed pieces:
1. **Seeing the game.** A tool that captures the game window, so a vision-capable model can read values from the HUD itself. Messages gain image parts in every provider adapter. Providers without vision fall back to asking the player.
2. **Narrowing without the player.** A probe tool that writes a test value to a group of candidate addresses, captures the screen, and restores the originals. The AI halves the candidates until the HUD shows the test value. Scans for unchanged values over time prune the rest.
3. **Finding code without the player.** A "find what accesses" variant of `find_writers`, using read/write breakpoints. HUD code reads the value every frame, so no action in game is needed.
4. **Capture hooks.** A new `capture_hook` cheat type: a code cave stores the address the hooked instruction uses. The trainer then holds that value ("Infinite Gold") or sets it once ("Edit Gold"). It survives restarts like `aob_patch`. A first version of the cave builder was written and tested, then set aside until this phase is agreed.
5. **FLiNG-style trainer page.** One sentence box and the saved options with hotkeys, Num1 onward by default. The scanner, cheat table and patch editor move to a collapsed Advanced section. Multipliers ("Damage ×2") come after capture hooks.
6. **Engine symbol routes** (today's Phases 4 and 5) remove scanning altogether: IL2CPP metadata gives method addresses and field offsets with nothing injected, Mono needs calls into the Mono runtime, and Unreal uses reflection. These are also the only way to save cheats for the engines whose code lives outside any module (see the engine notes above).

Open decisions before starting:
- Which comes first: screen reading and probing (pieces 1 to 4, any engine), or the engine symbol routes (piece 6).
- Whether screenshots of the game may be sent to the AI provider, and whether test writes need the per-session permission prompt.
- Which engines matter most for the first test games.

## Verification

- **On macOS:** `cargo test` for `at-core` (guard rule tables, fixture game folders, scanner on byte buffers, signature matching, profile round-trip); `cargo check --target x86_64-pc-windows-msvc` for the Windows-only crates; the UI previewed in a browser against a mocked backend. Requires Rust and Node.js with npm.
- **GitHub Actions (Windows runner):** full test suite including integration tests that launch `dummy-game`, attach, scan for a known value, patch it, confirm the effect from the game's output, and confirm the revert. Guard tests use a fake game folder containing `EasyAntiCheat/` and expect attach to be refused. The job uploads the installer.
- **Agent tests:** recorded responses from each provider replayed through its adapter and the loop, so tests cost nothing. Adapter tests check that tool schemas, tool calls, tool results and stop reasons translate correctly in both directions. One live smoke test per provider runs only when that provider's key is set (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY`, `DEEPSEEK_API_KEY`), plus one against a local Ollama if it is running.
- **Agent test set:** `dummy-game` hunts (find gold, find health, patch the writer) run against each candidate model to score how well it handles the agent. The scores feed the model tags in Settings.
- **On a Windows PC:** install the CI-built installer (WebView2 is already on Windows 10/11).
  - Phase 1: point it at a PvP title (expect Blocked), a single-player title (Allowed) and a mixed title (Offline-only).
  - Phase 2: run a manual scan on a single-player game.
  - Phase 3: let the AI build a trainer for one.

## Limits and risks

- "All kinds of games" arrives in stages. From Phase 3 the scan route covers most unprotected games but needs the player's help in game; fully automatic generation depends on the engine adapters.
- Games protected by Denuvo or VMProtect may resist code patches; value edits usually still work.
- Antivirus tools often flag memory editors. Code signing in Phase 6 reduces this.
- Providers' safety systems may decline some reverse-engineering steps. The app reports this instead of failing silently, and the user can switch model or provider.
- Agent quality varies widely between models. Small local models will often fail the scan route; the app warns about this rather than blocking them.
- Each provider's API changes over time. Adapters are isolated so one can be fixed without touching the agent loop.
- Steam category ids (1 Multi-player, 2 Single-player, 8 VAC, 20 MMO, 36 Online PvP, 38 Online Co-op, 47 LAN PvP, 49 PvP) and the anti-cheat dataset (`games.json` at the root of the AreWeAntiCheatYet repo, MIT) were confirmed against live data in Phase 1. Steam can change category ids without notice; the live test in `at-core` (`cargo test -p at-core -- --ignored`) catches that.
- The code is open source, so a fork could remove the guard. Official builds will not produce PvP cheats, and profiles are useless outside the app's runtime.

## References

- [cheatengine-mcp-bridge listing](https://mcpmarket.com/server/cheat-engine-bridge)
- [ce-mcp](https://github.com/crain99/ce-mcp)
- [CEGM](https://mcpmarket.com/server/cegm)
- [memscope-mcp](https://pypi.org/project/memscope-mcp/)
- [Frida game-hacking MCP](https://pypi.org/project/iflow-mcp-0xhackerfren-frida-game-hacking-mcp/)
- [When AI helps you hack game memory](https://korben.info/en/ai-hack-game-memory-cheat-engine-mcp.html)
- [AreWeAntiCheatYet](https://github.com/AreWeAntiCheatYet)
- [Steam appdetails example](https://store.steampowered.com/api/appdetails?appids=730)
- [PCGamingWiki API](https://github.com/PCGamingWiki/api)
- [Dumper-7](https://github.com/Encryqed/Dumper-7)
- [RE-UE4SS](https://github.com/UE4SS-RE/RE-UE4SS)
- [BepInEx](https://github.com/bbepis/BepInEx)
- [MelonLoader changelog](https://www.Github.com/LavaGang/MelonLoader/blob/master/CHANGELOG.md)
- [frida-rust](https://www.github.com/frida/frida-rust)
- [pyghidra-mcp](https://pypi.org/p/pyghidra-mcp)
- [GhidraMCP](https://mcpservers.org/servers/LaurieWired/GhidraMCP)
