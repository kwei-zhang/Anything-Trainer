//! AI provider settings, API keys, saved trainers and the AI trainer builder.
//!
//! API keys go straight from the Settings form into the system credential
//! store. They are never sent back to the interface, written to the
//! settings file or logged.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use at_agent::catalog::ModelInfo;
use at_agent::llm::{BoxFuture, ProviderKind};
use at_agent::providers::{self, ProviderConfig};
use at_agent::tools::{Emitter, GameAccess, GameInfo, SaveAccess};
use at_agent::{Agent, Ask, Cancel, Event, Reply, Tools, UserPort};
use at_core::guard::Verdict;
use at_core::memory::{MemorySource, Module};
use at_core::profile::{Profile, ProfileStore};
use at_mem::Writer;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter as _, Manager, State};
use tokio::sync::{Mutex as AsyncMutex, oneshot};

use crate::buildlog::BuildLog;
use crate::trainer::{BrokenCheat, EntryView, Live, TrainerState};

type Res<T> = Result<T, String>;

/// Longest wait for a model test.
const TEST_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    #[serde(default)]
    selected: Option<ProviderKind>,
    #[serde(default)]
    providers: Vec<ProviderConfig>,
}

impl Settings {
    fn config(&self, kind: ProviderKind) -> ProviderConfig {
        self.providers
            .iter()
            .find(|c| c.kind == kind)
            .cloned()
            .unwrap_or_else(|| {
                let c = ProviderConfig::new(kind, kind.default_model());
                if kind == ProviderKind::Anthropic {
                    c.with_effort("high")
                } else {
                    c
                }
            })
    }
}

pub struct AiState {
    settings_path: PathBuf,
    profiles: ProfileStore,
    settings: Mutex<Settings>,
    run: Mutex<Option<Arc<Run>>>,
}

impl AiState {
    pub fn load(config_dir: PathBuf, data_dir: PathBuf) -> Self {
        let settings_path = config_dir.join("ai-settings.json");
        let settings = std::fs::read(&settings_path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        AiState {
            settings_path,
            profiles: ProfileStore::new(data_dir.join("profiles")),
            settings: Mutex::new(settings),
            run: Mutex::new(None),
        }
    }

    fn save(&self, settings: &Settings) -> Res<()> {
        let dir = self
            .settings_path
            .parent()
            .ok_or("The settings folder is missing.")?;
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
        let tmp = self.settings_path.with_extension("json.tmp");
        let json = serde_json::to_vec_pretty(settings).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, json).map_err(|e| format!("Couldn't save the settings: {e}"))?;
        std::fs::rename(&tmp, &self.settings_path)
            .map_err(|e| format!("Couldn't save the settings: {e}"))
    }

    fn current_run(&self) -> Option<Arc<Run>> {
        self.run.lock().unwrap().clone()
    }
}

fn key(kind: ProviderKind) -> Res<Option<String>> {
    at_mem::get_secret(kind.key_name())
}

// ---------- provider settings ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderView {
    kind: ProviderKind,
    label: &'static str,
    config: ProviderConfig,
    has_key: bool,
    needs_key: bool,
    default_base_url: &'static str,
    default_model: &'static str,
    /// Suggested models, each with the effort levels it accepts.
    models: &'static [ModelInfo],
    /// Effort levels for models that aren't suggested.
    efforts: &'static [&'static str],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    selected: Option<ProviderKind>,
    providers: Vec<ProviderView>,
    /// Where keys are kept, for the Settings page.
    key_store: &'static str,
}

fn settings_view(state: &AiState) -> SettingsView {
    let settings = state.settings.lock().unwrap().clone();
    SettingsView {
        selected: settings.selected,
        providers: ProviderKind::ALL
            .iter()
            .map(|&kind| ProviderView {
                kind,
                label: kind.label(),
                config: settings.config(kind),
                has_key: key(kind).ok().flatten().is_some(),
                needs_key: kind.needs_key(),
                default_base_url: kind.default_base_url(),
                default_model: kind.default_model(),
                models: kind.models(),
                efforts: kind.efforts(""),
            })
            .collect(),
        key_store: if cfg!(windows) {
            "Windows Credential Manager"
        } else {
            "memory only (development build)"
        },
    }
}

fn clean(mut config: ProviderConfig) -> Res<ProviderConfig> {
    config.model = config.model.trim().to_string();
    config.base_url = config
        .base_url
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty());
    if let Some(url) = &config.base_url
        && !(url.starts_with("https://") || url.starts_with("http://"))
    {
        return Err("The address must start with https:// or http://.".into());
    }
    config.effort = config.effort.filter(|e| !e.is_empty());
    let allowed = config.kind.efforts(&config.model);
    if let Some(e) = &config.effort
        && !allowed.contains(&e.as_str())
    {
        return Err(if allowed.is_empty() {
            format!("{} has no effort setting.", config.model)
        } else {
            format!("{} takes effort {}.", config.model, allowed.join(", "))
        });
    }
    Ok(config)
}

#[tauri::command]
pub fn ai_settings(state: State<'_, AiState>) -> SettingsView {
    settings_view(&state)
}

/// Save one provider's settings, and make it the one in use if `select`.
#[tauri::command]
pub fn ai_save_provider(
    state: State<'_, AiState>,
    config: ProviderConfig,
    select: bool,
) -> Res<SettingsView> {
    let config = clean(config)?;
    if config.kind == ProviderKind::Compatible && config.base_url.is_none() {
        return Err("Enter the endpoint's address, like http://localhost:11434/v1.".into());
    }
    {
        let mut settings = state.settings.lock().unwrap();
        let mut next = settings.clone();
        next.providers.retain(|c| c.kind != config.kind);
        if select {
            next.selected = Some(config.kind);
        }
        next.providers.push(config);
        state.save(&next)?;
        *settings = next;
    }
    Ok(settings_view(&state))
}

#[tauri::command]
pub fn ai_set_key(state: State<'_, AiState>, kind: ProviderKind, key: String) -> Res<SettingsView> {
    let key = key.trim();
    if key.is_empty() {
        return Err("Paste a key first.".into());
    }
    if key.chars().any(char::is_whitespace) {
        return Err("That doesn't look like a key: it contains spaces.".into());
    }
    at_mem::set_secret(kind.key_name(), key)?;
    Ok(settings_view(&state))
}

#[tauri::command]
pub fn ai_delete_key(state: State<'_, AiState>, kind: ProviderKind) -> Res<SettingsView> {
    at_mem::delete_secret(kind.key_name())?;
    Ok(settings_view(&state))
}

/// The models a provider offers, using the form's (maybe unsaved) address.
#[tauri::command]
pub async fn ai_list_models(config: ProviderConfig) -> Res<Vec<String>> {
    let config = clean(config)?;
    providers::list_models(&config, key(config.kind)?)
        .await
        .map_err(|e| e.message)
}

/// Check the model can call tools, which the trainer builder needs.
#[tauri::command]
pub async fn ai_test_model(config: ProviderConfig) -> Res<String> {
    let config = clean(config)?;
    let provider = providers::build(&config, key(config.kind)?).map_err(|e| e.message)?;
    match tokio::time::timeout(TEST_TIMEOUT, providers::self_test(&*provider)).await {
        Err(_) => Err("The model didn't answer within two minutes.".into()),
        Ok(Err(e)) => Err(e.message),
        Ok(Ok(())) => Ok(format!(
            "{} called a tool correctly. It's ready to build trainers.",
            config.model
        )),
    }
}

// ---------- picking the game's process ----------

/// Longest wait for the AI to pick the game's process.
const PICK_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiPick {
    /// The process the AI chose, if it chose one.
    pid: Option<u32>,
    /// Why there is no choice, for the player.
    note: String,
}

/// Ask the selected AI provider which running process is the game, when
/// the file names alone leave more than one. The guard checks the folder
/// first, so the AI never hears about a blocked game.
#[tauri::command]
pub async fn ai_pick_process(
    ai: State<'_, AiState>,
    steam: State<'_, at_core::steam::SteamClient>,
    root: PathBuf,
    main_exe: Option<PathBuf>,
) -> Res<AiPick> {
    let none = |note: &str| {
        Ok(AiPick {
            pid: None,
            note: note.into(),
        })
    };
    let selected = ai.settings.lock().unwrap().selected;
    let Some(kind) = selected else {
        return none("No AI provider is set up, so choose the game yourself.");
    };
    let (report, token) =
        at_core::authorize(&root, crate::epic_manifest_dir().as_deref(), &steam).await?;
    if token.is_none() {
        return Err(format!(
            "The guard blocked {}.",
            report.findings.identity.name
        ));
    }
    let crate::trainer::GameSearch::Unsure { processes } =
        crate::trainer::search_game(&root, main_exe.as_deref())
    else {
        return none("The game's processes changed. Choose Refresh.");
    };
    let config = ai.settings.lock().unwrap().config(kind);
    let provider = match providers::build(&config, key(kind)?) {
        Ok(p) => p,
        Err(e) => return none(&format!("The AI couldn't be asked: {}", e.message)),
    };
    let hints: Vec<at_agent::pick::ProcessHint> = processes
        .iter()
        .map(|p| at_agent::pick::ProcessHint {
            pid: p.pid,
            path: crate::trainer::relative_to(&p.path, &root)
                .to_string_lossy()
                .into_owned(),
        })
        .collect();
    let identity = &report.findings.identity;
    let ask = at_agent::pick::choose_process(
        &*provider,
        &identity.name,
        report.findings.engine.label,
        &hints,
    );
    match tokio::time::timeout(PICK_TIMEOUT, ask).await {
        Err(_) => none("The AI didn't answer in time, so choose the game yourself."),
        Ok(Err(e)) => none(&format!("The AI couldn't be asked: {}", e.message)),
        Ok(Ok(None)) => {
            none("The AI couldn't tell which one is the game either, so choose it yourself.")
        }
        Ok(Ok(Some(pid))) => Ok(AiPick {
            pid: Some(pid),
            note: String::new(),
        }),
    }
}

// ---------- the trainer builder ----------

/// The attached game, for the AI's tools.
struct LiveGame {
    live: Arc<Live>,
    info: GameInfo,
    /// Where save edits keep backups.
    backups: Option<PathBuf>,
}

impl GameAccess for LiveGame {
    fn info(&self) -> GameInfo {
        self.info.clone()
    }

    fn memory(&self) -> &dyn MemorySource {
        &self.live.session
    }

    fn saves(&self) -> Option<SaveAccess> {
        Some(SaveAccess {
            places: self.live.places(),
            backups: self.backups.clone()?,
        })
    }

    fn modules(&self) -> Res<Vec<Module>> {
        let modules = self.live.session.modules()?;
        *self.live.modules.lock().unwrap() = modules.clone();
        Ok(modules)
    }

    fn apply_patch(&self, addr: u64, bytes: &[u8], label: &str) -> Res<u32> {
        self.live.session.apply_patch(addr, bytes, label)
    }

    fn revert_patch(&self, id: u32) -> Res<()> {
        self.live.session.revert_patch(id)
    }

    fn find_writers(
        &self,
        addr: u64,
        size: usize,
        duration: Duration,
        cancel: &AtomicBool,
    ) -> Res<Vec<Writer>> {
        self.live.session.find_writers(addr, size, duration, cancel)
    }

    fn executor(&self) -> Option<&dyn at_core::unity::batch::Executor> {
        Some(&self.live.session)
    }
}

fn game_info(live: &Live) -> GameInfo {
    let info = live.session.info();
    GameInfo {
        name: live.game.name.clone(),
        exe: info.name.clone(),
        arch: info.arch.clone(),
        engine: live.game.engine.clone().unwrap_or_else(|| "Unknown".into()),
        verdict: match info.verdict {
            Verdict::Allowed => "Allowed (single-player, no anti-cheat)".into(),
            Verdict::OfflineOnly => {
                "Offline-only (has online modes; it is cut off from the internet and its anti-cheat isn't running)".into()
            }
            Verdict::Blocked => "Blocked".into(),
        },
    }
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct AskEvent {
    id: u32,
    #[serde(flatten)]
    ask: Ask,
}

#[derive(Serialize, Clone)]
struct AskClosed {
    id: u32,
}

/// Questions to the player travel as events; answers come back through
/// `agent_answer`.
struct Port {
    app: AppHandle,
    next: AtomicU32,
    pending: Mutex<HashMap<u32, oneshot::Sender<Reply>>>,
    log: Option<Arc<BuildLog>>,
}

impl Port {
    /// Withdraw every open question; each one gets `Cancelled`.
    fn cancel_all(&self) {
        self.pending.lock().unwrap().clear();
    }
}

/// Removes the question when its future ends or is dropped.
struct Withdraw<'a> {
    port: &'a Port,
    id: u32,
}

impl Drop for Withdraw<'_> {
    fn drop(&mut self) {
        self.port.pending.lock().unwrap().remove(&self.id);
        let _ = self
            .port
            .app
            .emit("agent-ask-closed", AskClosed { id: self.id });
    }
}

impl UserPort for Port {
    fn ask(&self, ask: Ask) -> BoxFuture<'_, Reply> {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        if let Some(log) = &self.log {
            log.write(serde_json::json!({ "type": "ask", "id": id, "ask": &ask }));
        }
        let _ = self.app.emit("agent-ask", AskEvent { id, ask });
        Box::pin(async move {
            let _withdraw = Withdraw { port: self, id };
            rx.await.unwrap_or(Reply::Cancelled)
        })
    }
}

struct Run {
    generation: u64,
    agent: Arc<AsyncMutex<Agent>>,
    tools: Arc<Tools>,
    cancel: Arc<Cancel>,
    port: Arc<Port>,
    view: AgentView,
    log: Option<Arc<BuildLog>>,
}

impl Run {
    fn log(&self, entry: serde_json::Value) {
        if let Some(log) = &self.log {
            log.write(entry);
        }
    }

    fn stop(&self) {
        self.cancel.cancel();
        self.port.cancel_all();
    }

    /// Run one message from the player in the background.
    fn spawn(self: &Arc<Self>, text: String) -> Res<()> {
        let mut agent = Arc::clone(&self.agent)
            .try_lock_owned()
            .map_err(|_| "The AI is still working. Wait for it, or press Stop.".to_string())?;
        self.cancel.reset();
        let cancel = Arc::clone(&self.cancel);
        tauri::async_runtime::spawn(async move {
            agent.send(text, &cancel).await;
        });
        Ok(())
    }
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct AgentView {
    provider: &'static str,
    model: String,
    /// The saved trainer new cheats go into.
    profile_id: String,
    cheats: usize,
    /// The full debug log of this run, if it could be written.
    log_path: Option<String>,
}

/// The game ended or was detached: stop the AI and forget its session.
pub(crate) fn session_ended(app: &AppHandle) {
    let run = app.state::<AiState>().run.lock().unwrap().take();
    if let Some(run) = run {
        run.log(serde_json::json!({ "type": "gameDetached" }));
        run.stop();
    }
}

fn run_for(ai: &AiState, trainer: &TrainerState) -> Res<Arc<Run>> {
    let live = trainer.live()?;
    ai.current_run()
        .filter(|r| r.generation == live.generation)
        .ok_or_else(|| "Start the AI builder first.".to_string())
}

/// Start a new hunt on the attached game, replacing any earlier one.
/// A saved cheat for the AI to find again after a game update.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairTarget {
    profile_id: String,
    cheat_id: String,
}

#[tauri::command]
pub fn agent_start(
    app: AppHandle,
    ai: State<'_, AiState>,
    trainer: State<'_, TrainerState>,
    goal: String,
    repair: Option<RepairTarget>,
) -> Res<AgentView> {
    let live = trainer.live()?;
    if goal.trim().is_empty() {
        return Err("Say which cheat you want first.".into());
    }
    // Repairing a cheat works on the trainer it is saved in.
    let repairing = match &repair {
        Some(r) => {
            let profile = ai.profiles.load(&r.profile_id)?;
            let cheat = profile
                .cheats
                .iter()
                .find(|c| c.id == r.cheat_id)
                .ok_or("That cheat is no longer in the trainer.")?;
            let kickoff = at_agent::prompt::repair_kickoff(cheat)
                .ok_or("Only code patches can be found again by the AI.")?;
            Some((profile, kickoff))
        }
        None => None,
    };
    let kind = ai
        .settings
        .lock()
        .unwrap()
        .selected
        .ok_or("Choose an AI provider in AI Provider settings first.")?;
    let config = ai.settings.lock().unwrap().config(kind);
    let provider = providers::build(&config, key(kind)?).map_err(|e| e.message)?;

    if let Some(old) = ai.run.lock().unwrap().take() {
        old.stop();
        old.tools.revert_test_patches();
    }
    // New cheats join the game's saved trainer, if it has one.
    let (profile, kickoff) = match repairing {
        Some((p, k)) => (Some(p), Some(k)),
        None => (None, None),
    };
    let profile = profile
        .or_else(|| {
            ai.profiles
                .list()
                .into_iter()
                .find(|p| p.matches(&live.identity))
        })
        .unwrap_or_else(|| {
            Profile::new(
                live.game.clone(),
                Some(format!("{}/{}", kind.key_name(), config.model)),
            )
        });
    let info = game_info(&live);
    let log = app
        .path()
        .app_log_dir()
        .ok()
        .and_then(|dir| BuildLog::create(&dir.join("ai-builder"), &info.name))
        .map(Arc::new);
    let view = AgentView {
        provider: kind.label(),
        model: config.model.clone(),
        profile_id: profile.id.clone(),
        cheats: profile.cheats.len(),
        log_path: log.as_ref().map(|l| l.path().display().to_string()),
    };
    if let Some(log) = &log {
        log.write(serde_json::json!({
            "type": "start",
            "game": &info.name,
            "exe": &info.exe,
            "arch": &info.arch,
            "engine": &info.engine,
            "verdict": &info.verdict,
            "provider": kind.label(),
            "model": &config.model,
            "profileId": &profile.id,
            "savedCheats": profile.cheats.len(),
            "goal": goal.trim(),
        }));
    }
    let handle = app.clone();
    let event_log = log.clone();
    let emit: Emitter = Arc::new(move |e: Event| {
        if let Some(log) = &event_log {
            log.event(&e);
        }
        let _ = handle.emit("agent-event", e);
    });
    let port = Arc::new(Port {
        app: app.clone(),
        next: AtomicU32::new(0),
        pending: Mutex::new(HashMap::new()),
        log: log.clone(),
    });
    let game = Arc::new(LiveGame {
        live: Arc::clone(&live),
        info: info.clone(),
        backups: crate::trainer::backup_dir(&app, &live).ok(),
    });
    let tools = Arc::new(Tools::new(
        game,
        port.clone(),
        ProfileStore::new(ai.profiles.dir()),
        profile,
        Arc::clone(&emit),
    ));
    let mut agent = Agent::new(provider, Arc::clone(&tools), &info, emit);
    if let Some(log) = &log {
        let log = Arc::clone(log);
        agent = agent.with_trace(Arc::new(move |t| log.trace(&t)));
    }
    let run = Arc::new(Run {
        generation: live.generation,
        agent: Arc::new(AsyncMutex::new(agent)),
        tools,
        cancel: Arc::new(Cancel::default()),
        port,
        view: view.clone(),
        log,
    });
    *ai.run.lock().unwrap() = Some(Arc::clone(&run));
    run.spawn(kickoff.unwrap_or_else(|| at_agent::prompt::kickoff(&goal)))?;
    Ok(view)
}

/// Code patches the trainer couldn't find again after a game update.
#[tauri::command]
pub fn repair_broken(trainer: State<'_, TrainerState>) -> Res<Vec<BrokenCheat>> {
    Ok(trainer.live()?.broken.lock().unwrap().clone())
}

/// Keep a code patch that was found again after a game update: save it in
/// the trainer in place of the old one, after backing the trainer up.
#[tauri::command]
pub fn repair_keep(
    ai: State<'_, AiState>,
    trainer: State<'_, TrainerState>,
    entry: u32,
) -> Res<Vec<EntryView>> {
    let live = trainer.live()?;
    let pending = live
        .repairs
        .lock()
        .unwrap()
        .iter()
        .find(|r| r.entry == entry)
        .cloned()
        .ok_or("That cheat has no repair waiting.")?;
    let mut profile = ai.profiles.load(&pending.profile_id)?;
    let old = profile
        .cheats
        .iter()
        .find(|c| c.id == pending.cheat_id)
        .cloned()
        .ok_or("That cheat is no longer in the trainer.")?;
    let new = at_core::profile::Cheat {
        implementation: pending.implementation.clone(),
        ..old
    };
    profile.replace_cheat(&pending.cheat_id, new)?;
    // The trainer now matches this version of the game.
    if live.game.exe_size.is_some() {
        profile.game.exe_size = live.game.exe_size;
    }
    ai.profiles.backup(&profile.id)?;
    ai.profiles.save(&profile)?;
    live.repairs.lock().unwrap().retain(|r| r.entry != entry);
    live.forget_note(entry);
    Ok(live.table_view())
}

/// A follow-up message from the player.
#[tauri::command]
pub fn agent_send(
    ai: State<'_, AiState>,
    trainer: State<'_, TrainerState>,
    text: String,
) -> Res<()> {
    if text.trim().is_empty() {
        return Ok(());
    }
    let run = run_for(&ai, &trainer)?;
    run.spawn(text.trim().to_string())?;
    run.log(serde_json::json!({ "type": "user", "text": text.trim() }));
    Ok(())
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Answer {
    Done,
    Yes,
    No,
    Text { text: String },
    Cancel,
}

#[tauri::command]
pub fn agent_answer(ai: State<'_, AiState>, id: u32, answer: Answer) -> Res<()> {
    let run = ai.current_run().ok_or("The AI isn't running.")?;
    let tx = run
        .port
        .pending
        .lock()
        .unwrap()
        .remove(&id)
        .ok_or("That question was already answered.")?;
    run.log(serde_json::json!({ "type": "answer", "id": id, "answer": &answer }));
    let reply = match answer {
        Answer::Done => Reply::Done,
        Answer::Yes => Reply::Yes,
        Answer::No => Reply::No,
        Answer::Text { text } => Reply::Text(text.trim().to_string()),
        Answer::Cancel => Reply::Cancelled,
    };
    let _ = tx.send(reply);
    Ok(())
}

#[tauri::command]
pub fn agent_stop(ai: State<'_, AiState>) {
    if let Some(run) = ai.current_run() {
        run.log(serde_json::json!({ "type": "stopPressed" }));
        run.stop();
    }
}

/// Forget the conversation and undo the AI's test patches.
#[tauri::command]
pub fn agent_reset(ai: State<'_, AiState>) {
    if let Some(run) = ai.run.lock().unwrap().take() {
        run.log(serde_json::json!({ "type": "newHunt" }));
        run.stop();
        run.tools.revert_test_patches();
    }
}

/// The hunt on the attached game, if one was started.
#[tauri::command]
pub fn agent_state(ai: State<'_, AiState>, trainer: State<'_, TrainerState>) -> Option<AgentView> {
    run_for(&ai, &trainer).ok().map(|r| AgentView {
        cheats: r.tools.profile().cheats.len(),
        ..r.view.clone()
    })
}

// ---------- saved trainers ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheatView {
    id: String,
    name: String,
    description: String,
    hotkey: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileView {
    id: String,
    game: String,
    engine: Option<String>,
    cheats: Vec<CheatView>,
    created_with: Option<String>,
    created_at: u64,
    /// Made for the attached game.
    for_attached: bool,
}

#[tauri::command]
pub fn profiles_list(ai: State<'_, AiState>, trainer: State<'_, TrainerState>) -> Vec<ProfileView> {
    let live = trainer.live().ok();
    ai.profiles
        .list()
        .into_iter()
        .map(|p| ProfileView {
            for_attached: live.as_ref().is_some_and(|l| p.matches(&l.identity)),
            id: p.id,
            game: p.game.name,
            engine: p.game.engine,
            cheats: p
                .cheats
                .into_iter()
                .map(|c| CheatView {
                    id: c.id,
                    name: c.name,
                    description: c.description,
                    hotkey: c.hotkey,
                })
                .collect(),
            created_with: p.created_with,
            created_at: p.created_at,
        })
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyView {
    table: Vec<EntryView>,
    problems: Vec<String>,
}

/// Put a saved trainer's cheats into the cheat table of the attached game.
#[tauri::command]
pub async fn profile_apply(
    app: AppHandle,
    ai: State<'_, AiState>,
    trainer: State<'_, TrainerState>,
    id: String,
) -> Res<ApplyView> {
    let live = trainer.live()?;
    let profile = ai.profiles.load(&id)?;
    if !profile.matches(&live.identity) {
        return Err(format!(
            "This trainer was made for {}, not the attached game.",
            profile.game.name
        ));
    }
    // Values the AI found this session don't need finding again.
    let run = ai.run.lock().unwrap().clone();
    let found = run
        .as_ref()
        .map(|r| r.tools.found_values())
        .unwrap_or_default();
    let problems = tauri::async_runtime::spawn_blocking({
        let (app, live) = (app.clone(), Arc::clone(&live));
        move || crate::trainer::apply_profile(&app, &live, &profile, &found)
    })
    .await
    .map_err(|e| format!("The task stopped unexpectedly: {e}"))?;
    if let Some(run) = &run {
        run.log(
            serde_json::json!({ "type": "trainerLoaded", "profileId": &id, "problems": &problems }),
        );
    }
    Ok(ApplyView {
        table: live.table_view(),
        problems,
    })
}

#[tauri::command]
pub fn profile_delete(ai: State<'_, AiState>, id: String) -> Res<()> {
    ai.profiles.delete(&id)
}

// ---------- Cheat Engine tables ----------

/// Read a Cheat Engine table for the attached game. Nothing in it is run;
/// the player picks which cheats to add.
#[tauri::command]
pub async fn ct_read(
    trainer: State<'_, TrainerState>,
    path: PathBuf,
) -> Res<at_core::ct::Imported> {
    let live = trainer.live()?;
    let exe = live.game.exe.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let size = std::fs::metadata(&path)
            .map_err(|e| format!("Couldn't read {}: {e}", path.display()))?
            .len();
        if size > at_core::ct::MAX_TABLE as u64 {
            return Err("The table is too large.".to_string());
        }
        let bytes =
            std::fs::read(&path).map_err(|e| format!("Couldn't read {}: {e}", path.display()))?;
        at_core::ct::import(&String::from_utf8_lossy(&bytes), &exe)
    })
    .await
    .map_err(|e| format!("The task stopped unexpectedly: {e}"))?
}

/// The attached game's saved trainer, if it has one.
fn trainer_for(ai: &AiState, live: &Live) -> Option<Profile> {
    ai.profiles
        .list()
        .into_iter()
        .find(|p| p.matches(&live.identity))
}

/// Add cheats read from a table to the attached game's trainer (made if it
/// has none), save it, and put them in the cheat table.
#[tauri::command]
pub async fn ct_add(
    app: AppHandle,
    ai: State<'_, AiState>,
    trainer: State<'_, TrainerState>,
    cheats: Vec<at_core::profile::Cheat>,
) -> Res<ApplyView> {
    let live = trainer.live()?;
    if cheats.is_empty() {
        return Err("Pick at least one cheat to add.".into());
    }
    let mut profile = trainer_for(&ai, &live)
        .unwrap_or_else(|| Profile::new(live.game.clone(), Some("Cheat Engine table".into())));
    for mut cheat in cheats {
        // A hotkey the trainer already uses stays with the cheat that has it.
        let taken = |h: &String| {
            profile
                .cheats
                .iter()
                .any(|c| c.hotkey.as_ref().is_some_and(|k| k.eq_ignore_ascii_case(h)))
        };
        if cheat.hotkey.as_ref().is_some_and(taken) {
            cheat.hotkey = None;
        }
        profile.add_cheat(cheat)?;
    }
    ai.profiles.save(&profile)?;
    let problems = tauri::async_runtime::spawn_blocking({
        let live = Arc::clone(&live);
        move || crate::trainer::apply_profile(&app, &live, &profile, &HashMap::new())
    })
    .await
    .map_err(|e| format!("The task stopped unexpectedly: {e}"))?;
    Ok(ApplyView {
        table: live.table_view(),
        problems,
    })
}

/// Write the attached game's trainer as a Cheat Engine table. Returns the
/// cheats a table can't hold.
#[tauri::command]
pub fn ct_export(
    ai: State<'_, AiState>,
    trainer: State<'_, TrainerState>,
    path: PathBuf,
) -> Res<Vec<at_core::ct::Skipped>> {
    let live = trainer.live()?;
    let profile = trainer_for(&ai, &live).ok_or("This game has no saved trainer to export yet.")?;
    let out = at_core::ct::export(&profile);
    if out.skipped.len() == profile.cheats.len() {
        return Err("None of this trainer's cheats can be written to a Cheat Engine table.".into());
    }
    std::fs::write(&path, out.xml).map_err(|e| format!("Couldn't save {}: {e}", path.display()))?;
    Ok(out.skipped)
}
