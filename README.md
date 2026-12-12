# Anything-Trainer

A Windows app that uses an AI agent to build trainers (infinite health, money, ammo and so on) for single-player PC games. You point it at a game folder; it refuses games with online PvP and works on mixed games only while they are offline with their anti-cheat not running. You choose the AI provider: Anthropic, OpenAI, Google Gemini, or any OpenAI-compatible endpoint, including local models.

**Status:** Phases 4 and 5 (Mode 1: Unity and Unreal) and Phase 6 (Mode 2: script and dynamic engines) are built; Phase 7 (hardening and reach) is built: 32-bit games, auto-repair after game updates, Cheat Engine table import and export, and an in-game overlay. Choose an AI provider (Anthropic, OpenAI, Google Gemini, DeepSeek, or any OpenAI-compatible endpoint, including a local Ollama or LM Studio server) and attach to a game: the AI builds cheats with you. In any game it can run a guided hunt: it scans for the value while you change it in game, finds the instruction that writes it with a hardware breakpoint, tests a code patch, and saves the cheat once you confirm it works; saved code patches find their code again by byte signature after the game restarts, also in 32-bit games. After a game update, a code patch whose signature no longer matches is found again by comparing the old code with the new, and you keep it once you've checked it works; if that fails, the AI can find it again and replace the old cheat. Cheat Engine tables (`.CT`) can be imported and exported from the Trainer page: values at module addresses, pointer chains and simple byte-patch scripts come across, and nothing in a table is ever run; scripts with code caves or Lua are listed as skipped. While you play, a small click-through overlay in the game's corner lists your cheats, their hotkeys and whether they're on (Ctrl+Shift+O hides it; it needs borderless or windowed mode). In Unity games (Mono and IL2CPP, 64-bit) it asks the game's own scripting runtime for its C# classes instead, so it can find `Player.gold` or `TakeDamage` by name, hold the field or make the method return early, and save cheats that find them by name every time. In Unreal games (UE4 and UE5, 64-bit) it reads the engine's reflection data the same way, finds properties like `HeroCharacter.Health` by name, and saves cheats that follow a path from the game world to them, so they survive level loads and restarts. For script engines (Godot, GameMaker, RPG Maker, Ren'Py, .NET) it edits save files instead: it finds the saves, reads JSON, RPG Maker MV/MZ/XP/VX/Ace, INI, Godot and Ren'Py saves as named values, sees what changed after you save, and changes gold or items with a backup; saved edits apply to your newest save from the Trainer page. Values to hold while playing are saved as values to find again: next time, you type the number the game shows and the trainer finds it with scans that know Godot's and GameMaker's number tags. All of this is tested against simulated engines and hand-built save files and still needs trying with real games. The Trainer page attaches to the game by itself once it's running. The manual scanner, cheat table and hotkeys are still there. Every attach re-runs the PvP guard, and the AI only ever sees games the guard allowed. See [docs/PLAN.md](docs/PLAN.md) for the full plan and roadmap.

## Repository layout

| Path | What it is |
|---|---|
| `crates/at-core` | Platform-neutral logic: PvP guard, game identification, profiles, scanning, Unity runtime calls, Unreal reflection reading, save-file formats |
| `crates/at-mem` | Windows process-memory backend and trainer runtime |
| `crates/at-agent` | LLM provider adapters and the agent loop |
| `apps/desktop` | Tauri 2 desktop app: React UI in `src/`, Rust side in `src-tauri/` |
| `tools/dummy-game` | Small stand-in game used to test the trainer end to end |
| `data` | Guard reference data: anti-cheat signatures and dataset, deny list, online-library markers (see [data/README.md](data/README.md)) |
| `docs/PLAN.md` | Project plan |

## Development

Requirements: [Rust](https://rustup.rs) (stable), Node.js 22 with npm, and on Windows the WebView2 runtime (already part of Windows 10/11).

```bash
npm --prefix apps/desktop install
```

Run the desktop app in development mode:

```bash
npm --prefix apps/desktop run tauri dev
```

Work on the UI in a plain browser with mock data:

```bash
npm --prefix apps/desktop run dev
```

Checks (the same ones CI runs). The frontend must be built once before cargo, because the app embeds it:

```bash
npm --prefix apps/desktop run build
```

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
```

Build the Windows installer (on Windows):

```bash
npm --prefix apps/desktop run tauri -- build --bundles nsis
```

Checks against real AI providers cost a little, so they run only on request, and each skips itself when its key isn't set (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY`, `DEEPSEEK_API_KEY`, or `COMPATIBLE_MODEL` with `COMPATIBLE_BASE_URL` for a local server):

```bash
cargo test -p at-agent --test live -- --ignored
```

Live memory access works only on Windows. On macOS and Linux everything compiles and the platform-neutral tests run, with a stub memory backend.

### The test game

`dummy-game` keeps health, gold, ammo and stamina the way real games do, reachable through a static pointer chain, and reads one command per line:

```bash
cargo run -p dummy-game
```

Commands: `status`, `damage N`, `heal`, `spend N`, `earn N`, `shoot`, `reload`, `run`, `rest`, `addr` (prints the addresses and offsets of each value, to check what the trainer finds), `help`, `quit`.

## CI

Every push to `main` and every pull request runs formatting, clippy and tests on a Windows runner, then builds the NSIS installer. The installer and `dummy-game.exe` are uploaded as the `anything-trainer-windows` artifact on the workflow run.

## License

MIT
