# Anything-Trainer: project plan

Status: Phases 0 to 6 are built: scaffold, guard and detection, memory engine and runtime, the AI agent with the scan route, the Unity route (Mono and IL2CPP), the Unreal route (UE4 and UE5), and Mode 2 for script engines (save-file editing and values found again each session). Phases 4 and 5 together are Mode 1 and Phase 6 is Mode 2 (see [Two modes](#two-modes)). They are tested against simulated engines and hand-built save files only, and still need a try on Windows with real games. Phase 7 (hardening and reach) is built, one piece per pull request: 7a (32-bit games), 7b (auto-repair after game updates), 7c (`.CT` import and export) and 7d (in-game overlay); code signing is still a TODO. Phase 8 (a shared trainer library) is designed below but not started.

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
| Cpp2IL / Il2CppDumper, ILSpy, dnlib (.NET) | Recover class, field and method names from Unity games | Not needed: Phase 4 asks the game's own Mono or IL2CPP runtime instead |
| Dumper-7, UE4SS | Reference for reading Unreal Engine's built-in reflection data | Phase 5 (reference only) |
| Frida | Alternative hooking backend | Not needed so far |
| Ghidra headless + pyghidra-mcp | Deep static analysis of custom-engine games | Optional, Phase 7 |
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

## Two modes

Games fall into two groups by how much the engine tells us about the game's data.

- **Mode 1: engines that name their data (Unity, Unreal).** The engine keeps the names of the game's classes and fields in memory, so the AI finds values by name (`Player.gold`, `HeroCharacter.Health`), reads them through the engine's own data, and saves cheats that find them by name again after restarts and updates. The scan route covers what names can't, such as stopping damage with a code patch. Built in Phases 4 and 5.
- **Mode 2: script and dynamic engines (Godot, GameMaker, RPG Maker, Ren'Py, .NET/XNA and other interpreted or JIT-compiled games).** Values live in the script runtime's own objects, often move around in memory, and the code that writes them is the interpreter's, shared by the whole game, so code patches can't be made or saved. Two approaches instead, built in Phase 6:
  - **CE-style value changes:** scan, write and freeze values during a session, as Cheat Engine does, with scans that know how the engine tags its numbers. Saved value cheats are found again each session: the trainer asks the player what the game shows and scans for it.
  - **Save-file editing:** find the game's save files and change the values there (gold, items, stats) before a load, with a backup of every file changed. Saved edits are applied to the newest save from the Trainer page.

## How a trainer gets generated

1. The player picks the game folder. The guard gives its verdict and the engine is fingerprinted (Unity Mono, Unity IL2CPP, Unreal, Godot, GameMaker, RPG Maker, Ren'Py, or custom native).
2. The AI proposes a cheat list suited to the game.
3. Each cheat is resolved by one of two routes:
   - **Symbol route** (Mode 1: Unity, Unreal): these engines keep class and field names in memory. The AI searches them (for example `PlayerStats.health`), follows a path of fields to the value, and holds it, or patches the method that changes it. Mostly automatic.
   - **Scan route** (any game): a guided hunt. The AI asks the player to change a value in game ("spend some gold, then press Continue"), narrows the candidates, finds the instruction that writes the value, and turns it into a byte-pattern patch that survives restarts.
4. Each cheat is applied, read back, and confirmed by the player in game before it is saved.
5. The trainer panel shows toggles, sliders and hotkeys. Every change is journaled and reverted on exit.

**AI tools:** `game_info`, `scan_start` / `scan_next` / `scan_results`, `read_memory`, `write_value`, `find_writers`, `disassemble`, `make_signature`, `aob_scan`, `patch_code` / `revert_patch`, `ask_user`, `save_cheat` (built in Phase 3). Unity games also get `unity_search`, `unity_class`, `unity_objects`, `unity_field`, `unity_method`, `patch_method`, `save_unity_field` and `save_unity_method` (Phase 4). Unreal games get `ue_search`, `ue_class`, `ue_objects`, `ue_field` and `save_ue_field` (Phase 5). Changes go through the patch journal and are undone on detach, and the first change per session needs the player's confirmation.

**Phase 3 as built:**
- `find_writers` attaches the Windows debugger for the length of one watch, sets a hardware write breakpoint (DR0 to DR3) on every thread, and decodes the instruction before each hit with `iced-x86`. 64-bit games only for now.
- `make_signature` grows a pattern one instruction at a time until it matches once in its module, with relative addresses and absolute pointers wildcarded.
- Saved trainers are JSON files in the app's data folder, one per game, with `aob_patch` cheats only. A cheat is checked against the game's current bytes before it is saved and every time it is loaded.
- Settings offers each provider's models in a dropdown with "Other model id…" for anything else, saves the key to Windows Credential Manager, and runs the tool-call self-test before a model is used. Model tags from the agent test set and a second, cheaper model for light tasks are not built yet.

**Phase 4 as built (Unity route):**
- **Calling the runtime.** Both Unity backends export a C API: `mono_*` from `mono-2.0-bdwgc.dll` (or `mono.dll`), `il2cpp_*` from `GameAssembly.dll`. The trainer reads the export table from the game's memory, writes a small x64 routine and a list of calls into the game, and runs it on a thread it starts there (`CreateRemoteThread`). The routine attaches the thread to the runtime, makes the calls in order and detaches (`at_core::unity::batch`). Thousands of calls go in one thread, so reading a game's scripts takes a few seconds. No DLL is injected and nothing stays behind; this needs the extra `PROCESS_CREATE_THREAD` access right on attach.
- **What it reads** (`at_core::unity`): assemblies, classes (nested ones as `Outer+Inner`), fields with type, offset and static flag, and methods with parameter count and return type. Offsets come from the runtime, so they are right for every game version. Only the game's own assemblies are indexed, not .NET or Unity's.
- **Finding values.** A field path starts at a static field (`GameManager.Instance → player → gold`) or at the only live object of a class. Static data comes from `mono_vtable_get_static_field_data` or `il2cpp_class_get_static_field_data`; where IL2CPP doesn't export the latter, the path starts from the object the static field holds now. Objects are found by scanning writable memory for the class pointer (IL2CPP) or vtable (Mono); destroyed Unity objects (`m_CachedPtr` = 0) are left out. Struct fields are followed inline.
- **Finding code.** A method's compiled code is `methodPointer` (IL2CPP) or `mono_compile_method` (Mono, which compiles it if needed).
- **Saved cheats.** Two new profile types: `unity_field` holds a value at a field path (the address is followed again on every write, and writes stop if the object's class pointer changes), and `unity_method` replaces a method's start with `ret`, `return int` or `return float`. Both find their field or method by name each time the trainer loads, so Mono games, whose code is JIT-compiled outside any module, can now have saved cheats too.
- The AI's system prompt for Unity games starts with the Unity route and falls back to the scan route.
- 64-bit games only. Tested with a simulated runtime that answers the same calls for both backends; not yet tried with a real Unity game.

**Phase 5 as built (Unreal route):**
- **Reading, not calling.** Unreal keeps its reflection data (names, objects, classes and their properties) in plain memory, so the trainer only reads it (`at_core::unreal`). Nothing runs in the game and no extra access right is needed.
- **Finding the globals.** The name table (GNames), object array (GUObjectArray) and world pointer (GWorld) are found by their shape in the game executable's data, not by byte signatures: the name table is the one whose first entries are `None` and `ByteProperty`, the object array the one whose first objects know their own index, and GWorld the variable holding the live `World` object. Both name tables are read: FNamePool (UE 4.23 and later) and TNameEntryArray (earlier), as are chunked and flat object arrays.
- **Working out the layout.** Where a class keeps its parent and properties, and where a property keeps its name, offset, size and type, differ between engine versions and builds. The trainer works them out from objects every game has: `Class` (whose parent is `Struct`), and CoreUObject's `Vector` (properties `X`, `Y`, `Z` at offsets 0, 4, 8, or 0, 8, 16 in UE5) and `Transform` (whose `Translation` is a `Vector`). Properties as FFields (UE 4.25 and later) and as UObjects (earlier) both work. The layout is worked out once per session and reused.
- **What it reads:** every class and struct with its package (`/Script/MyGame`, `/Game/Blueprints/BP_Hero`), parent and properties: numbers, whole-byte and bitfield bools, enums, strings, object pointers, inline structs and arrays. Searches cover the game's own C++ modules, blueprints and content plugins; the engine's classes are included on request. Blueprint struct members are shown without their `_N_GUID` suffix.
- **Finding values.** A path starts at the current world (`World.OwningGameInstance.LocalPlayers[0].PlayerController.Pawn.Health`) or at the only live object of a class (class defaults, templates and destroyed objects are left out; subclasses count). Object pointers are followed, structs are stepped into, and `[i]` picks an item from an array. Each object on the way is checked to still be of the class it had when the path was found, so the trainer stops writing when, say, the player is in a vehicle instead of the character.
- **Saved cheats.** `unreal_field` holds a value at such a path and finds it again by name each time the trainer loads. Stopping actions (damage, spending) uses the scan route's code patches: the AI reads the address with `ue_field` and takes it to `find_writers`.
- 64-bit games only. Tested with simulated UE 4.22, 4.27 and 5.3 games; not yet tried with a real Unreal game.

**Phase 6 as built (Mode 2):**
- **Save files** (`at_core::saves`). A save is read as a list of values with paths (`party._gold`, `[1].party.@gold`, `store.money`) and the place of each value's bytes. An edit re-encodes only the changed values and splices them in, so the rest of the file stays as the game wrote it, then re-reads the result to check every changed value and that the file's structure is unchanged; nothing is written otherwise. Formats:
  - JSON, and JSON in base64;
  - RPG Maker MV `.rpgsave` (LZString in base64) and MZ `.rmmzsave` (zlib, raw or written as a string);
  - RPG Maker XP, VX and VX Ace (Ruby Marshal 4.8, several dumps per file; numbers, floats, strings, bools, bignums; Ruby's inline number range is checked);
  - INI and `key = value` text (GameMaker ini, Godot ConfigFile), keeping quotes and decimals as written;
  - Godot binary variants (`store_var`, with its length prefixes kept right, and `var_to_bytes`), Godot 3 and 4 numbering, typed containers, packed int and float arrays;
  - Ren'Py saves: the zip's `log` pickle is read without running anything; only the roots (`store.*`) are listed, not the rollback log. Signed saves are noted: Ren'Py asks the player to trust an edited save.
  - Anything else is shown as bytes and text and edited by offset (`@0x1C:i32`). Encrypted Godot files are recognised and left alone.
- **Finding saves** (`at_core::saves::locate`): the game folder (files in `save` folders or with save-like names), and folders named like the game under AppData (Roaming, Local, LocalLow), Documents and Saved Games, down to Godot's `Godot/app_userdata/<project>`. A saved edit records the folder relative to one of these roots and a file pattern (`file*.rpgsave`), and is applied to the newest matching file. Backups go to the app's data folder (`save-backups/<game>`), 20 per file; restoring backs up the current file too.
- **Engine-aware scans** (`scanner::Encoding`): `godot_variant` matches only 64-bit values whose Variant type tag says int or float; `gamemaker_real` only doubles whose RValue kind is a number. Results drop a lot compared with plain scans.
- **Saved cheats:** `save_edit` (root, folder, pattern, path and value list) and `find_value` (value type, encoding, what the player reads on screen, value to hold). Neither is applied in memory at load: the Trainer page lists save edits with Apply and Undo, and values to find with a box for the number the game shows; narrowing continues until one place is left, which goes into the cheat table with its hotkey. A value the AI found this session goes straight into the table.
- **AI tools:** `find_saves`, `read_save` (with a search), `save_changes` (what changed since the last read, after the player saved), `edit_save` (asks once per session, then backs up), `restore_save`, `save_save_edit` and `save_find_value`; `scan_start` takes an encoding. Save tools are offered for every game. The prompt has a script-engine route for Mode 2 games, and the engine notes say where each engine keeps saves and which encoding to scan with.
- Not handled: encrypted saves, Ruby's tagged integers in memory (RGSS games use save edits), Python objects in memory (Ren'Py uses save edits).

**Phase 7a as built (32-bit games):**
- Find what writes works in 32-bit games. The trainer is 64-bit and the game runs under WOW64, so the debugger sets the game's threads' debug registers through their WOW64 context and accepts the WX86 breakpoint and single-step codes. Addresses above 4 GB are refused for such games. Disassembly, writer decoding and signatures already handled 32-bit code, so patches made in a 32-bit game are saved and found again as `aob_patch` cheats.
- Pointer chains (`Locator`) read 4-byte pointers in 32-bit games (`pointer_size`). 7c's pointer cheats use this.
- Calls into the game, and with them the Unity and Unreal routes, stay 64-bit only. The prompt tells the AI to use the scan route in 32-bit games.
- CI builds a 32-bit `dummy-game` and runs the full hunt against it: find what writes, signature, NOP patch.

**Phase 7b as built (auto-repair after game updates):**
- **What is recorded.** When the AI saves a code patch, the cheat also records where it was in its module (`rva`), the code around it (32 bytes before and 48 bytes of whole instructions from the patch on, with the parts that change between builds made wild: RIP-relative and absolute addresses, branch offsets) and the patched instructions as text (`repair` in `aob_patch`, optional, so older trainers still load).
- **Found again by comparison** (`at_core::repair::find_again`). When a saved code patch's signature no longer matches, or the bytes at the patch differ, the trainer compares the old code with the new: every place within 64 KB of the old address, and every place where runs of the old bytes appear. A place is taken only when it matches at least 75% of the old code's known bytes, beats the runner-up by 10 points, and the instructions at the patch have the same shape as the ones it replaced. Patches that jump or refer to other code are never moved. Older cheats without recorded code fall back to their signature as the old code, if it has at least 16 known bytes.
- **The player decides.** A patch found again goes into the cheat table marked with how alike the code is, but the saved trainer keeps the old one until the player switches it on, checks it in game and presses **Keep**. Keep saves the new signature, bytes and recorded code, and the game's new exe size, after copying the trainer to `<id>.json.bak`.
- **The AI tries next.** Patches that can't be found by comparison are listed under "Stopped Working After an Update", with **Ask AI to Find It Again**. The AI gets what was saved (instructions, old code, old address, bytes, signature) and saves the fixed cheat with `save_cheat` `replaces`, which keeps the cheat's id and hotkey. The agent re-reads the trainer from disk before saving, so a repair the player kept meanwhile isn't lost.
- Unity and Unreal cheats already find their values by name after updates, so only code patches are repaired this way.

**Phase 7c as built (Cheat Engine `.CT` import and export):**
- **Nothing in a table is run.** `at_core::ct` reads the table's XML (`quick-xml`) and converts what it can into script-free cheats; Lua and Auto Assembler are never executed or stored. The converted cheats still go through `Profile::validate`, and applying them still needs a guarded attach.
- **New cheat type `pointer_value`:** a value at `module+offset`, optionally behind a chain of pointers (`offsets`, in the order they're applied). It reads 4-byte pointers in 32-bit games. An empty pointer along the way doesn't fail the load: the entry follows the chain again on every read, so values that appear once a level loads still work.
- **Import.** Entries are walked with their groups (group names become a prefix, like "Player / Health"). Byte, 2, 4 and 8 Bytes (signed if the table shows them signed), Float and Double at a module address become `pointer_value` cheats; offsets are reversed from Cheat Engine's last-applied-first order. Scripts become `aob_patch` cheats only in their simplest form: one `aobscanmodule` (`$process` is the game's exe), then `db` bytes or `nop` at the scanned place or an offset from it, in one run, with `[DISABLE]` writing the original bytes back (or the pattern holding them). The first "Toggle Activation" hotkey is kept when it's a key the trainer knows. Everything else is listed as skipped with its reason: code caves (`alloc`), assembled instructions, Lua, `aobscan` over the whole game, fixed addresses, symbol addresses, strings and arrays, the table's own Lua script.
- **Export.** `aob_patch` becomes an Auto Assembler script (`aobscanmodule`, `registersymbol`, `db` patched, `db` original) and `pointer_value` an address entry with offsets, each with its hotkey. Unity, Unreal, save-edit and find-again cheats can't be expressed in a table and are listed as left out. Exporting and importing again gives back the same cheats (tested).
- **Trainer page.** "Cheat Engine Tables" has **Import .CT…** (shows what can be added, ticked unless already in the cheat table, and what can't, with reasons; the picked cheats are added to the game's trainer, made if it has none, and loaded into the cheat table) and **Export .CT…** (saves the game's trainer through a save dialog). The agent gets no new tools.

**Phase 7d as built (in-game overlay):**
- **A window, not a hook.** The overlay is a second app window (`overlay`, loading `index.html#overlay`): see-through, without a frame, always on top, left out of the taskbar, never focused, and click-through (`set_ignore_cursor_events`). Nothing is injected into the game and no graphics calls are hooked, so the guard and the anti-cheat picture are the same as without it.
- **Following the game** (`at_mem::game_window`). The game's main window is its largest visible top-level window on screen (launchers and splash screens are smaller). A thread in the app checks it 4 times a second: the overlay sits 16 px inside the game's top-left corner (scaled for the display), shows only while one of the game's windows is in front and not minimized, and hides otherwise, including when the player switches to the trainer. It is made when first needed and closed 4 seconds after the session ends, so the last note can be read. Closing the main window quits the app even while the overlay exists.
- **What it shows** (`OverlayView.tsx`): the game's name and up to 12 cheats with their hotkeys and whether they're on, and a short note when a hotkey switches a cheat ("Infinite Gold: on") or the watchdog stops the session.
- **Controls.** "In-Game Overlay" on the Trainer page has a switch and the overlay's hotkey (Ctrl+Shift+O by default), saved in `overlay.json` in the app's config folder. The hotkey works from inside the game and is registered with the session's cheat hotkeys; a cheat can't take it. Games in exclusive fullscreen cover the overlay; the page says to use borderless or windowed mode.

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

**Trainer profile:** a JSON file with the game identity (name, Steam app id, exe hash, engine) and a list of cheats. Each cheat has one declarative implementation type (an `aob_patch` also records the code around it, to be found again after updates): `aob_patch`, `pointer_value` (a module address with an optional pointer chain, from Cheat Engine tables), `unity_field`, `unity_method`, `unreal_field`, `save_edit` and `find_value` are built; `code_hook` is planned. Profiles contain no free-form scripts, which keeps them auditable and keeps the guard in control.

## Repo layout

```
Cargo.toml                 Rust workspace
crates/at-core/            guard, game identification, engine detection, profile schema,
                           scan algorithms, signature builder, Unity runtime calls,
                           Unreal reflection reading, save-file formats (platform-neutral)
crates/at-mem/             Windows process backend, patch journal, runtime, hotkeys, watchdog
crates/at-agent/           provider trait and adapters (anthropic, openai, gemini,
                           openai_compat), tool registry, agent loop, transcripts
apps/desktop/              Tauri app: src-tauri/ (commands) and src/ (React UI)
tools/dummy-game/          small test game with health, gold, ammo and pointer chains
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
| 4. Unity route (Mode 1) | Mono and IL2CPP: find fields and methods by name through the game's runtime; saved field and method cheats (built) |
| 5. Unreal route (Mode 1) | UE4 and UE5: find properties by name in the game's reflection data; saved property cheats (built) |
| 6. Script and dynamic engines (Mode 2) | Godot, GameMaker, RPG Maker, Ren'Py, .NET/XNA: values found again each session with engine-aware scans, and save-file editing with backups (built) |
| 7. Hardening and reach | One pull request each: 7a 32-bit code patches (built), 7b auto-repair after game updates (built), 7c `.CT` import/export (built), 7d in-game overlay (built). Code signing: TODO (no certificate or Azure Trusted Signing chosen yet) |
| 8. Shared trainer library | Players upload trainers and download the ones for their game (see [Shared trainer library](#shared-trainer-library-phase-8)). Designed, not started |

Work starts with Phases 0 to 2, with a stop at the end of each phase to try the build on Windows.

### Shared trainer library (Phase 8)

Design only; nothing is built yet.
- **Hosting:** Vercel functions with a Neon Postgres database.
- **Accounts:** GitHub sign-in to upload; downloading needs no account.
- **Matching:** trainers are looked up by Steam app id, or by exe name when there is none, and by exe size, so players see which game version a trainer was made for.
- **What is stored:** only the app's script-free profile JSON. A `.CT` table is converted on the player's computer first (7c), and only the cheats it could convert are uploaded. Raw Lua or Auto Assembler scripts are never stored.
- **Checks on upload:** the server validates each profile with the same rules as `Profile::validate`, and refuses games the PvP guard blocks (the Steam categories and the anti-cheat list). The app still runs the guard on every attach, whatever the server says.
- **Trust:** players report whether a trainer works on their version, and can report a trainer for removal. Players share only tables they made themselves.

### Ideas for later

Proposed after Phase 3 and kept for after Mode 1. (Reading values from screenshots of the game and probing candidates by test writes were dropped.)
- **Find what accesses:** a variant of `find_writers` with read/write breakpoints. HUD code reads a value every frame, so no action in game is needed.
- **Capture hooks:** a `capture_hook` cheat type: a code cave stores the address the hooked instruction uses, so the trainer can hold that value or set it once, and it survives restarts like `aob_patch`.
- **FLiNG-style trainer page:** one sentence box and the saved options on Num1 onward, with the scanner, cheat table and patch editor in a collapsed Advanced section. Multipliers ("Damage ×2") come after capture hooks.

## Verification

- **On macOS:** `cargo test` for `at-core` (guard rule tables, fixture game folders, scanner on byte buffers, signature matching, profile round-trip); `cargo check --target x86_64-pc-windows-msvc` for the Windows-only crates; the UI previewed in a browser against a mocked backend. Requires Rust and Node.js with npm.
- **GitHub Actions (Windows runner):** full test suite including integration tests that launch `dummy-game`, attach, scan for a known value, patch it, confirm the effect from the game's output, and confirm the revert. Guard tests use a fake game folder containing `EasyAntiCheat/` and expect attach to be refused. The job uploads the installer.
- **Agent tests:** recorded responses from each provider replayed through its adapter and the loop, so tests cost nothing. Adapter tests check that tool schemas, tool calls, tool results and stop reasons translate correctly in both directions. One live smoke test per provider runs only when that provider's key is set (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY`, `DEEPSEEK_API_KEY`), plus one against a local Ollama if it is running.
- **Agent test set:** `dummy-game` hunts (find gold, find health, patch the writer) run against each candidate model to score how well it handles the agent. The scores feed the model tags in Settings.
- **On a Windows PC:** install the CI-built installer (WebView2 is already on Windows 10/11).
  - Phase 1: point it at a PvP title (expect Blocked), a single-player title (Allowed) and a mixed title (Offline-only).
  - Phase 2: run a manual scan on a single-player game.
  - Phase 3: let the AI build a trainer for one.
  - Phase 4: one Unity Mono game and one Unity IL2CPP game: `unity_search` finds the gold or health field, `unity_field` reads the value shown in game, a saved `unity_field` cheat holds it after a scene change and after restarting the game, and a saved `unity_method` cheat (such as skipping TakeDamage) works after a restart.
  - Phase 6: real saves of an RPG Maker MV or MZ game, an RPG Maker VX Ace game, a Godot game, a GameMaker game and a Ren'Py game: `find_saves` lists the save, `read_save` shows gold or a variable, an edit loads in game, Undo puts the file back, and a saved `save_edit` applies to a newer save another day. A `find_value` cheat in a Godot or GameMaker game is found again after a restart with one or two numbers typed.
  - Phase 7a: a 32-bit single-player game: the AI finds what writes a value, the NOP patch works, and the saved cheat works after a restart.
  - Phase 7b: a game saved before an update (Steam's beta branches, or an older build from the depot): a saved code patch that stops matching after the update is found again and works after Keep; one that isn't is fixed by the AI with `replaces`.
  - Phase 7c: import a real community `.CT` for an allowed single-player game: its pointer entries and simple byte-patch scripts work, scripts with code caves and Lua are listed as skipped; export the trainer and open the table in Cheat Engine.
  - Phase 7d: a game in borderless mode: the overlay sits in its corner, follows the window when moved, hides when the trainer or another app is in front, shows a note on hotkey presses, and lets clicks through; Ctrl+Shift+O hides and shows it; on a 150% display it stays inside the game; an exclusive-fullscreen game covers it.
  - Phase 5: one UE4 game and one UE5 game: the trainer finds the name table, object array and GWorld (`ue_search` answers within a few seconds), `ue_field` reads a value shown in game through a path from the world, and a saved `unreal_field` cheat holds it after a level load, after respawning and after restarting the game.

## Limits and risks

- "All kinds of games" arrives in stages. From Phase 3 the scan route covers most unprotected games but needs the player's help in game; fully automatic generation depends on the engine adapters.
- Games protected by Denuvo or VMProtect may resist code patches; value edits usually still work.
- The Unity route depends on the runtime's exported API. IL2CPP builds before Unity 2018.3 lack `il2cpp_image_get_class` and fall back to the scan route; obfuscated games have meaningless names. The Mono JIT may inline small methods into their callers, so patching those has no effect, and IL2CPP may share one compiled body between identical methods, so patching one patches all of them.
- The Unreal route reads the engine's data directly. Games that encrypt their names or object array (some with custom anti-tamper), heavily modified engines, 32-bit games and Unreal Engine 3 or earlier fall back to the scan route. GWorld is taken to be the first variable in the executable's data that holds the live world. Bools that share a byte with other flags can't be held. Blueprint and C++ functions aren't patched by name; actions are stopped through the scan route's code patches. Reading every object takes a few seconds in a big game, on every Unreal tool call.
- Save edits depend on reading each format exactly. The readers are checked against the published formats and hand-built files, not yet real saves; every edit is re-read before writing and backed up, so a wrong read fails safely. A game running with the save loaded may save over an edit, so edits are meant for the title screen. LZString, Ruby Marshal and pickle variants beyond what's listed are read as unknown binary.
- Antivirus tools often flag memory editors. Code signing would reduce this; it is a TODO until a certificate (or Azure Trusted Signing) is chosen.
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
