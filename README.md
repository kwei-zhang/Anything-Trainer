# Anything-Trainer

A Windows app that uses an AI agent to build trainers (infinite health, money, ammo and so on) for single-player PC games. You point it at a game folder; it refuses games with online PvP and works on mixed games only while they are offline with their anti-cheat not running. You choose the AI provider: Anthropic, OpenAI, Google Gemini, or any OpenAI-compatible endpoint, including local models.

**Status:** Phase 3 of 7 (AI agent, scan route). Choose an AI provider (Anthropic, OpenAI, Google Gemini, DeepSeek, or any OpenAI-compatible endpoint, including a local Ollama or LM Studio server) and attach to a game: the AI builds cheats with you through a guided hunt. It scans for the value while you change it in game, finds the instruction that writes it with a hardware breakpoint, tests a code patch, and saves the cheat to the game's trainer once you confirm it works. Saved trainers find their code again by byte signature after the game restarts. The Trainer page attaches to the game by itself once it's running, and the AI follows search notes for the game's engine. The manual scanner, cheat table and hotkeys from Phase 2 are still there. Every attach re-runs the PvP guard, and the AI only ever sees games the guard allowed. See [docs/PLAN.md](docs/PLAN.md) for the full plan and roadmap.

## Repository layout

| Path | What it is |
|---|---|
| `crates/at-core` | Platform-neutral logic: PvP guard, game identification, profiles, scanning |
| `crates/at-mem` | Windows process-memory backend and trainer runtime |
| `crates/at-engines` | Unity and Unreal adapters |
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
