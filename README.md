# Anything-Trainer

A Windows app that uses an AI agent to build trainers (infinite health, money, ammo and so on) for single-player PC games. You point it at a game folder; it refuses games with online PvP and works on mixed games only while they are offline with their anti-cheat not running. You choose the AI provider: Anthropic, OpenAI, Google Gemini, or any OpenAI-compatible endpoint, including local models.

**Status:** Phase 2 of 7 (memory engine and runtime). Check a game folder, then attach to the running game from the Trainer page: scan for values, edit and freeze them, find code by byte pattern, apply patches that are undone on detach, and toggle entries with global hotkeys. Attaching re-runs the PvP guard, and a watchdog detaches if an anti-cheat starts or an Offline-only game goes online. AI-built trainers arrive in Phase 3. See [docs/PLAN.md](docs/PLAN.md) for the full plan and roadmap.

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
