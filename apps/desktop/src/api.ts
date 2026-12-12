// Calls into the Rust core. Outside the desktop app (plain `npm run dev` in a
// browser) the calls return mock data, so the UI can be worked on anywhere.
import { invoke, isTauri } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";

export interface AppInfo {
  version: string;
  coreVersion: string;
  os: string;
  arch: string;
  memoryBackend: string;
}

export const inDesktopApp = isTauri();

export async function getAppInfo(): Promise<AppInfo> {
  if (!inDesktopApp) {
    return {
      version: "0.1.0",
      coreVersion: "0.1.0",
      os: "browser preview",
      arch: "n/a",
      memoryBackend: "mock",
    };
  }
  return invoke<AppInfo>("get_app_info");
}

// ---------- Game analysis (mirrors at_core::GameReport) ----------

export type Store =
  | { kind: "steam"; appId: number }
  | { kind: "epic"; namespace: string; itemId: string | null; appName: string | null }
  | { kind: "gog"; gameId: string }
  | { kind: "unknown" };

export type NameSource = "steamManifest" | "epicManifest" | "gogInfo" | "executable" | "folderName";

export interface ExeInfo {
  arch: "x86" | "x64" | "arm64" | "other";
  productName: string | null;
  productVersion: string | null;
  fileVersion: string | null;
  companyName: string | null;
  fileDescription: string | null;
}

export interface GameIdentity {
  name: string;
  nameSource: NameSource;
  root: string;
  store: Store;
  mainExe: string | null;
  exeInfo: ExeInfo | null;
}

export interface EngineInfo {
  kind: string;
  label: string;
  version: string | null;
  evidence: string[];
}

export interface LocalEvidence {
  deny: { name: string; matchedBy: string } | null;
  anticheatFiles: { anticheat: string; kernel: boolean; path: string }[];
  dataset: { name: string; anticheats: string[]; matchedBy: string } | null;
  onlineMarkers: { library: string; path: string }[];
  scanTruncated: boolean;
}

export interface StoreInfo {
  appId: number;
  name: string;
  appType: string;
  categories: { id: number; description: string }[];
  fetchedAt: number;
}

export type SteamLookup =
  | { status: "notSteam" }
  | { status: "found"; info: StoreInfo; stale: boolean }
  | { status: "unavailable"; reason: string };

export type Verdict = "allowed" | "offlineOnly" | "blocked";
export type Effect = "blocks" | "requiresOffline" | "note";

export interface GameReport {
  picked: string;
  identity: GameIdentity;
  engine: EngineInfo;
  local: LocalEvidence;
  steam: SteamLookup;
  assessment: { verdict: Verdict; reasons: { effect: Effect; text: string }[] };
}

/** Ask for a game folder. Returns null when the user cancels. */
export async function chooseGameFolder(): Promise<string | null> {
  if (!inDesktopApp) {
    mockIndex = (mockIndex + 1) % MOCK_REPORTS.length;
    return MOCK_REPORTS[mockIndex].picked;
  }
  const picked = await open({ directory: true, multiple: false, title: "Choose Game Folder" });
  return typeof picked === "string" ? picked : null;
}

export async function analyzeGameFolder(path: string): Promise<GameReport> {
  if (!inDesktopApp) {
    await new Promise((r) => setTimeout(r, 400));
    const report = MOCK_REPORTS.find((r) => r.picked === path);
    if (!report) throw "No game executable was found in this folder.";
    return report;
  }
  return invoke<GameReport>("analyze_game_folder", { path });
}

// ---------- Browser-preview samples (fictional games) ----------

let mockIndex = -1;

const exe = (productName: string, productVersion: string): ExeInfo => ({
  arch: "x64",
  productName,
  productVersion,
  fileVersion: productVersion,
  companyName: null,
  fileDescription: productName,
});

const noEvidence: LocalEvidence = {
  deny: null,
  anticheatFiles: [],
  dataset: null,
  onlineMarkers: [],
  scanTruncated: false,
};

const cats = (...pairs: [number, string][]) => pairs.map(([id, description]) => ({ id, description }));

const MOCK_REPORTS: GameReport[] = [
  {
    picked: "D:\\SteamLibrary\\steamapps\\common\\Hollow Depths",
    identity: {
      name: "Hollow Depths",
      nameSource: "steamManifest",
      root: "D:\\SteamLibrary\\steamapps\\common\\Hollow Depths",
      store: { kind: "steam", appId: 2000001 },
      mainExe: "HollowDepths.exe",
      exeInfo: exe("Hollow Depths", "2022.3.21f1"),
    },
    engine: {
      kind: "unityMono",
      label: "Unity (Mono)",
      version: "2022.3.21f1",
      evidence: ["UnityPlayer.dll", "HollowDepths_Data/Managed/Assembly-CSharp.dll"],
    },
    local: noEvidence,
    steam: {
      status: "found",
      stale: false,
      info: {
        appId: 2000001,
        name: "Hollow Depths",
        appType: "game",
        categories: cats([2, "Single-player"], [22, "Steam Achievements"]),
        fetchedAt: 0,
      },
    },
    assessment: {
      verdict: "allowed",
      reasons: [
        {
          effect: "note",
          text: "Steam lists no online modes, and no anti-cheat or online networking was found.",
        },
      ],
    },
  },
  {
    picked: "C:\\Games\\Ember Crown",
    identity: {
      name: "Ember Crown",
      nameSource: "steamManifest",
      root: "C:\\Games\\Ember Crown",
      store: { kind: "steam", appId: 2000002 },
      mainExe: "EmberCrown/Binaries/Win64/EmberCrown-Win64-Shipping.exe",
      exeInfo: exe("Ember Crown", "1.4.2"),
    },
    engine: {
      kind: "unreal",
      label: "Unreal Engine",
      version: null,
      evidence: [
        "EmberCrown/Binaries/Win64/EmberCrown-Win64-Shipping.exe",
        "EmberCrown/Content/Paks/EmberCrown-Windows.pak",
      ],
    },
    local: {
      ...noEvidence,
      anticheatFiles: [{ anticheat: "Easy Anti-Cheat", kernel: true, path: "EasyAntiCheat/" }],
    },
    steam: {
      status: "found",
      stale: false,
      info: {
        appId: 2000002,
        name: "Ember Crown",
        appType: "game",
        categories: cats([2, "Single-player"], [1, "Multi-player"], [36, "Online PvP"], [38, "Online Co-op"]),
        fetchedAt: 0,
      },
    },
    assessment: {
      verdict: "offlineOnly",
      reasons: [
        {
          effect: "requiresOffline",
          text: "Steam lists online PvP alongside single-player. Trainers work only in offline single-player.",
        },
        {
          effect: "requiresOffline",
          text: "Anti-cheat (Easy Anti-Cheat) ships with this game. It must not be running while the trainer is attached.",
        },
      ],
    },
  },
  {
    picked: "C:\\Games\\Arena Breach",
    identity: {
      name: "Arena Breach",
      nameSource: "executable",
      root: "C:\\Games\\Arena Breach",
      store: { kind: "unknown" },
      mainExe: "ArenaBreach.exe",
      exeInfo: exe("Arena Breach", "0.9.8"),
    },
    engine: { kind: "native", label: "Custom engine (native code)", version: null, evidence: ["ArenaBreach.exe"] },
    local: {
      ...noEvidence,
      anticheatFiles: [{ anticheat: "BattlEye", kernel: true, path: "BattlEye/" }],
    },
    steam: { status: "notSteam" },
    assessment: {
      verdict: "blocked",
      reasons: [
        { effect: "blocks", text: "Anti-cheat (BattlEye) ships with a game that could not be identified." },
      ],
    },
  },
];

// ---------- Trainer (mirrors src-tauri/src/trainer.rs) ----------

export type ValueType = "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64" | "f32" | "f64";

export const VALUE_TYPES: { id: ValueType; label: string }[] = [
  { id: "i32", label: "Int32" },
  { id: "u32", label: "UInt32" },
  { id: "f32", label: "Float" },
  { id: "f64", label: "Double" },
  { id: "i64", label: "Int64" },
  { id: "u64", label: "UInt64" },
  { id: "i16", label: "Int16" },
  { id: "u16", label: "UInt16" },
  { id: "i8", label: "Int8" },
  { id: "u8", label: "UInt8" },
];

export type Condition =
  | { kind: "exact"; value: string }
  | { kind: "between"; min: string; max: string }
  | { kind: "unknown" }
  | { kind: "increased" }
  | { kind: "decreased" }
  | { kind: "changed" }
  | { kind: "unchanged" }
  | { kind: "increasedBy"; value: string }
  | { kind: "decreasedBy"; value: string };

export interface ProcessInfo {
  pid: number;
  name: string;
  path: string;
}

/** What the app found when it looked for the running game. */
export type GameSearch =
  | { status: "notRunning" }
  | { status: "found"; process: ProcessInfo }
  | { status: "unsure"; processes: ProcessInfo[] };

export interface AiPick {
  pid: number | null;
  note: string;
}

export interface SessionView {
  pid: number;
  name: string;
  path: string;
  arch: string;
  game: string;
  verdict: Verdict;
  root: string;
}

export interface ScanView {
  count: number;
  scans: number;
  snapshot: boolean;
  valueType: ValueType;
}

export interface ScanRow {
  address: string;
  location: string;
  value: string | null;
  previous: string;
}

export interface EntryView {
  id: number;
  label: string;
  address: string;
  location: string;
  kind: "value" | "patch";
  valueType: ValueType | null;
  bytes: string | null;
  active: boolean;
  hotkey: string | null;
  current: string | null;
  /** The value a saved cheat holds while on. */
  held: string | null;
  /**
   * A code patch found again after a game update: how alike the new code
   * is to the old, in percent, until the player keeps it.
   */
  repaired: number | null;
}

export interface MatchView {
  address: string;
  location: string;
}

export interface SessionEnded {
  reason: { kind: string };
  message: string;
}

function call<T>(command: string, args: Record<string, unknown>, mock: () => T | Promise<T>): Promise<T> {
  if (!inDesktopApp) {
    try {
      return Promise.resolve(mock());
    } catch (e) {
      return Promise.reject(e);
    }
  }
  return invoke<T>(command, args);
}

export const trainer = {
  processes: (root: string) =>
    call<ProcessInfo[]>("list_game_processes", { root }, () => mock.processes(root)),
  findGame: (root: string, mainExe: string | null) =>
    call<GameSearch>("find_game_process", { root, mainExe }, () => mock.findGame(root)),
  attach: (root: string, pid: number) =>
    call<SessionView>("attach_to_process", { root, pid }, () => mock.attach(root, pid)),
  detach: () => call<string[]>("detach_session", {}, () => mock.detach()),
  session: () => call<SessionView | null>("session_state", {}, () => mock.session),
  scanFirst: (valueType: ValueType, condition: Condition) =>
    call<ScanView>("scan_first", { options: { valueType }, condition }, () => mock.scanFirst(valueType, condition)),
  scanNext: (condition: Condition) => call<ScanView>("scan_next", { condition }, () => mock.scanNext(condition)),
  scanReset: () => call<void>("scan_reset", {}, () => mock.scanReset()),
  scanResults: (offset: number, limit: number) =>
    call<ScanRow[]>("scan_results", { offset, limit }, () => mock.scanResults(offset, limit)),
  writeValue: (address: string, valueType: ValueType, value: string) =>
    call<void>("write_value", { address, valueType, value }, () => mock.write(address, value)),
  readBytes: (address: string, len: number) =>
    call<string>("read_bytes", { address, len }, () => mock.readBytes(len)),
  table: () => call<EntryView[]>("table_list", {}, () => mock.tableView()),
  addValue: (label: string, address: string, valueType: ValueType) =>
    call<EntryView[]>("table_add_value", { label, address, valueType }, () => mock.add(label, address, "value", valueType, null)),
  addPatch: (label: string, address: string, bytes: string) =>
    call<EntryView[]>("table_add_patch", { label, address, bytes }, () => mock.add(label, address, "patch", null, bytes)),
  rename: (id: number, label: string) =>
    call<EntryView[]>("table_rename", { id, label }, () => mock.update(id, (e) => (e.label = label))),
  remove: (id: number) => call<EntryView[]>("table_remove", { id }, () => mock.remove(id)),
  setActive: (id: number, active: boolean) =>
    call<EntryView[]>("table_set_active", { id, active }, () => mock.update(id, (e) => (e.active = active))),
  setHotkey: (id: number, hotkey: string | null) =>
    call<EntryView[]>("table_set_hotkey", { id, hotkey }, () => mock.update(id, (e) => (e.hotkey = hotkey))),
  modules: () => call<string[]>("list_modules", {}, () => mock.modules()),
  patternScan: (pattern: string, module: string | null) =>
    call<MatchView[]>("pattern_scan", { pattern, module }, () => mock.patternScan(pattern)),
  offlineLock: (exe: string) => call<boolean>("offline_lock_status", { exe }, () => mock.locked),
  setOfflineLock: (exe: string, locked: boolean) =>
    call<boolean>("set_offline_lock", { exe, locked }, () => (mock.locked = locked)),
};

// In the browser preview, mocks emit events on this bus instead.
const mockBus = new Map<string, Set<(payload: unknown) => void>>();

function mockEmit(name: string, payload: unknown) {
  mockBus.get(name)?.forEach((h) => h(payload));
}

/** Subscribe to a backend event. Returns an unsubscribe function. */
export async function onEvent<T>(name: string, handler: (payload: T) => void): Promise<() => void> {
  if (!inDesktopApp) {
    const h = handler as (payload: unknown) => void;
    if (!mockBus.has(name)) mockBus.set(name, new Set());
    mockBus.get(name)!.add(h);
    return () => mockBus.get(name)?.delete(h);
  }
  const { listen } = await import("@tauri-apps/api/event");
  return listen<T>(name, (e) => handler(e.payload));
}

// ---------- In-game overlay (src-tauri/src/overlay.rs) ----------

export interface OverlaySettings {
  enabled: boolean;
  /** Shows or hides the overlay, like "Ctrl+Shift+KeyO". */
  hotkey: string;
}

let overlayMock: OverlaySettings = { enabled: true, hotkey: "Ctrl+Shift+KeyO" };

export const overlay = {
  settings: () => call<OverlaySettings>("overlay_settings", {}, () => overlayMock),
  set: (enabled: boolean, hotkey: string) =>
    call<OverlaySettings>("overlay_set", { enabled, hotkey }, () => {
      overlayMock = { enabled, hotkey };
      mockEmit("overlay-changed", overlayMock);
      return overlayMock;
    }),
};

/** Browser preview of the overlay page: a game with a few cheats. */
export function seedOverlayDemo() {
  if (inDesktopApp || mock.session) return;
  const root = MOCK_REPORTS[0].identity.root;
  mock.attach(root, mock.processes(root)[0].pid);
  const cheats: [string, string, "value" | "patch", string][] = [
    ["Infinite Gold", "Ctrl+F1", "patch", ""],
    ["Health", "Ctrl+F2", "value", "f32"],
    ["No Reload", "Alt+Numpad1", "patch", ""],
    ["Move Speed", "", "value", "f32"],
  ];
  for (const [label, hotkey, kind, type] of cheats) {
    const table =
      kind === "value"
        ? mock.add(label, "0x1E4A2C40", "value", type as ValueType, null)
        : mock.add(label, "0x7FF6A01A2B30", "patch", null, "90 90 90");
    const e = table[table.length - 1];
    mock.update(e.id, (x) => {
      x.hotkey = hotkey || null;
      x.active = label !== "Move Speed";
    });
  }
}

// ---------- AI providers, the trainer builder and saved trainers (src-tauri/src/ai.rs) ----------

export type ProviderKind = "anthropic" | "openAi" | "gemini" | "deepSeek" | "compatible";

export interface ProviderConfig {
  kind: ProviderKind;
  model: string;
  baseUrl: string | null;
  effort: string | null;
}

export interface ProviderView {
  kind: ProviderKind;
  label: string;
  config: ProviderConfig;
  hasKey: boolean;
  needsKey: boolean;
  defaultBaseUrl: string;
  defaultModel: string;
  /** Suggested models, each with the effort levels it accepts. */
  models: ModelInfo[];
  /** Effort levels for models that aren't suggested. */
  efforts: string[];
}

export interface AiSettings {
  selected: ProviderKind | null;
  providers: ProviderView[];
  keyStore: string;
}

export interface ModelInfo {
  id: string;
  label: string;
  efforts: string[];
}

/** Effort levels a model accepts: its own if suggested, else the provider's usual ones. */
export function effortsFor(p: ProviderView, model: string): string[] {
  return p.models.find((m) => m.id === model)?.efforts ?? p.efforts;
}

export interface AgentView {
  provider: string;
  model: string;
  profileId: string;
  cheats: number;
  /** The full debug log of this run, if it could be written. */
  logPath: string | null;
}

export type Ask =
  | { kind: "action"; message: string }
  | { kind: "question"; message: string }
  | { kind: "consent"; message: string }
  | { kind: "watching"; message: string; seconds: number }
  | { kind: "saveCheat"; name: string; description: string };

export type AskEvent = Ask & { id: number };

export type Answer = { kind: "done" } | { kind: "yes" } | { kind: "no" } | { kind: "text"; text: string } | { kind: "cancel" };

export interface Usage {
  inputTokens: number;
  outputTokens: number;
  cachedTokens: number;
}

export type FinishReason = "done" | "stopped" | "refused" | "limit" | "error";

export type AgentEvent =
  | { type: "text"; text: string }
  | { type: "toolStarted"; id: string; name: string; summary: string }
  | { type: "toolFinished"; id: string; ok: boolean; summary: string }
  | { type: "cheatSaved"; profileId: string; name: string }
  | { type: "usage"; total: Usage }
  | { type: "finished"; reason: FinishReason; message: string | null };

export interface SavedCheat {
  id: string;
  name: string;
  description: string;
  hotkey: string | null;
}

export interface SavedTrainer {
  id: string;
  game: string;
  engine: string | null;
  cheats: SavedCheat[];
  createdWith: string | null;
  createdAt: number;
  forAttached: boolean;
}

export interface ApplyView {
  table: EntryView[];
  problems: string[];
}

export const ai = {
  settings: () => call<AiSettings>("ai_settings", {}, () => aiMock.view()),
  saveProvider: (config: ProviderConfig, select: boolean) =>
    call<AiSettings>("ai_save_provider", { config, select }, () => aiMock.save(config, select)),
  setKey: (kind: ProviderKind, key: string) => call<AiSettings>("ai_set_key", { kind, key }, () => aiMock.setKey(kind, key)),
  deleteKey: (kind: ProviderKind) => call<AiSettings>("ai_delete_key", { kind }, () => aiMock.setKey(kind, null)),
  listModels: (config: ProviderConfig) => call<string[]>("ai_list_models", { config }, () => aiMock.models(config)),
  testModel: (config: ProviderConfig) => call<string>("ai_test_model", { config }, () => aiMock.test(config)),
  pickProcess: (root: string, mainExe: string | null) =>
    call<AiPick>("ai_pick_process", { root, mainExe }, () => mock.aiPick(root)),
};

/** A saved cheat for the AI to find again after a game update. */
export interface RepairTarget {
  profileId: string;
  cheatId: string;
}

/** A saved code patch the trainer couldn't find after a game update. */
export interface BrokenCheat {
  profileId: string;
  cheatId: string;
  name: string;
  reason: string;
}

export const agent = {
  start: (goal: string, repair: RepairTarget | null = null) =>
    call<AgentView>("agent_start", { goal, repair }, () => aiMock.start(goal)),
  send: (text: string) => call<void>("agent_send", { text }, () => aiMock.send(text)),
  answer: (id: number, answer: Answer) => call<void>("agent_answer", { id, answer }, () => aiMock.answer(id, answer)),
  stop: () => call<void>("agent_stop", {}, () => aiMock.stop()),
  reset: () => call<void>("agent_reset", {}, () => aiMock.reset()),
  state: () => call<AgentView | null>("agent_state", {}, () => aiMock.agentView),
};

/** A saved edit of the game's save file, applied when the player asks. */
export interface SaveEditView {
  key: string;
  name: string;
  description: string;
  file: string;
  changes: string[];
  canUndo: boolean;
}

/** A saved value that moves between sessions: the player helps find it. */
export interface FindView {
  key: string;
  name: string;
  description: string;
  ask: string;
  valueType: ValueType;
  count: number | null;
}

export interface PendingView {
  saves: SaveEditView[];
  finds: FindView[];
}

export interface FindResult {
  done: boolean;
  message: string;
  table: EntryView[];
}

export const pending = {
  list: () => call<PendingView>("pending_list", {}, () => pendingMock.view()),
  applySave: (key: string) => call<string>("save_edit_apply", { key }, () => pendingMock.apply(key)),
  undoSave: (key: string) => call<string>("save_edit_undo", { key }, () => pendingMock.undo(key)),
  find: (key: string, value: string) =>
    call<FindResult>("find_value_scan", { key, value }, () => pendingMock.find(key, value)),
  resetFind: (key: string) => call<void>("find_value_reset", { key }, () => pendingMock.reset(key)),
};

export const repairs = {
  broken: () => call<BrokenCheat[]>("repair_broken", {}, () => aiMock.broken()),
  keep: (entry: number) => call<EntryView[]>("repair_keep", { entry }, () => aiMock.keep(entry)),
};

/** A cheat as saved in a trainer. Its implementation is passed back untouched. */
export interface TrainerCheat {
  id: string;
  name: string;
  description: string;
  hotkey: string | null;
  implementation: { type: string } & Record<string, unknown>;
}

/** A cheat read from a Cheat Engine table, with what it changes. */
export interface CtFound {
  cheat: TrainerCheat;
  detail: string;
}

/** A table entry that didn't become a cheat, or a cheat a table can't hold. */
export interface CtSkipped {
  name: string;
  reason: string;
}

export interface CtImport {
  found: CtFound[];
  skipped: CtSkipped[];
}

const CT_FILTERS = [{ name: "Cheat Engine Table", extensions: ["CT", "ct"] }];

/** Ask for a Cheat Engine table to open. Returns null when the user cancels. */
export async function chooseCheatTable(): Promise<string | null> {
  if (!inDesktopApp) return "C:\\Users\\Player\\Downloads\\Hollow Knight.CT";
  const picked = await open({ multiple: false, directory: false, filters: CT_FILTERS, title: "Import Cheat Engine Table" });
  return typeof picked === "string" ? picked : null;
}

/** Ask where to save a Cheat Engine table. Returns null when the user cancels. */
export async function chooseCheatTableDestination(game: string): Promise<string | null> {
  if (!inDesktopApp) return `C:\\Users\\Player\\Documents\\${game}.CT`;
  const name = game.replace(/[\\/:*?"<>|]/g, "").trim() || "Trainer";
  return save({ defaultPath: `${name}.CT`, filters: CT_FILTERS, title: "Export Cheat Engine Table" });
}

/** Cheat Engine tables. Nothing in a table is ever run. */
export const cheatTables = {
  read: (path: string) => call<CtImport>("ct_read", { path }, () => ctMock.read()),
  add: (cheats: TrainerCheat[]) => call<ApplyView>("ct_add", { cheats }, () => ctMock.add(cheats)),
  export: (path: string) => call<CtSkipped[]>("ct_export", { path }, () => ctMock.export()),
};

export const profiles = {
  list: () => call<SavedTrainer[]>("profiles_list", {}, () => aiMock.profiles()),
  apply: (id: string) => call<ApplyView>("profile_apply", { id }, () => aiMock.apply(id)),
  remove: (id: string) => call<void>("profile_delete", { id }, () => aiMock.removeProfile(id)),
};

// ---------- Browser-preview trainer: a tiny fake game ----------

const mock = (() => {
  const hex = (n: number) => "0x" + n.toString(16).toUpperCase();
  const memory = new Map<number, number>([
    [0x1e4a2c40, 500],
    [0x1e4a2c44, 3],
    [0x1e4a2d10, 100],
    [0x1e4a3000, 500],
    [0x2a01b200, 30],
  ]);
  let hits: { addr: number; prev: number }[] | null = null;
  let scans = 0;
  let table: EntryView[] = [];
  let nextId = 1;
  const state = {
    session: null as SessionView | null,
    locked: false,
  };
  const matches = (c: Condition, v: number, prev: number) => {
    const n = (s: string) => Number(s);
    switch (c.kind) {
      case "exact":
        return v === n(c.value);
      case "between":
        return v >= n(c.min) && v <= n(c.max);
      case "unknown":
        return true;
      case "increased":
        return v > prev;
      case "decreased":
        return v < prev;
      case "changed":
        return v !== prev;
      case "unchanged":
        return v === prev;
      case "increasedBy":
        return v - prev === n(c.value);
      case "decreasedBy":
        return prev - v === n(c.value);
    }
  };
  const need = () => {
    if (!state.session) throw "Not attached to a game.";
  };
  const view = (): ScanView => ({ count: hits?.length ?? 0, scans, snapshot: false, valueType: "i32" });
  return {
    get session() {
      return state.session;
    },
    get locked() {
      return state.locked;
    },
    set locked(v: boolean) {
      state.locked = v;
    },
    processes(root: string): ProcessInfo[] {
      const report = MOCK_REPORTS.find((r) => r.identity.root === root);
      const exeName = (report?.identity.mainExe ?? "Game.exe").split("/").pop()!;
      return [{ pid: 4242, name: exeName, path: `${root}\\${exeName}` }];
    },
    // The preview's game runs beside a launcher, so the AI step is shown.
    findGame(root: string): GameSearch {
      const game = this.processes(root)[0];
      const launcher = { pid: 4100, name: "Launcher.exe", path: `${root}\\Launcher.exe` };
      return { status: "unsure", processes: [game, launcher] };
    },
    async aiPick(root: string): Promise<AiPick> {
      await new Promise((r) => setTimeout(r, 900));
      return { pid: this.processes(root)[0].pid, note: "" };
    },
    attach(root: string, pid: number): SessionView {
      const report = MOCK_REPORTS.find((r) => r.identity.root === root);
      if (!report || report.assessment.verdict === "blocked") throw "The guard blocked this game.";
      state.session = {
        pid,
        name: this.processes(root)[0].name,
        path: this.processes(root)[0].path,
        arch: "x64",
        game: report.identity.name,
        verdict: report.assessment.verdict,
        root,
      };
      return state.session;
    },
    detach(): string[] {
      state.session = null;
      hits = null;
      table = [];
      return [];
    },
    scanFirst(_t: ValueType, c: Condition): ScanView {
      need();
      if (["increased", "decreased", "changed", "unchanged", "increasedBy", "decreasedBy"].includes(c.kind))
        throw "A first scan needs a value.";
      hits = [...memory].filter(([, v]) => matches(c, v, v)).map(([addr, v]) => ({ addr, prev: v }));
      scans = 1;
      // Pretend the game spent some gold since.
      memory.set(0x1e4a2c40, (memory.get(0x1e4a2c40) ?? 0) + 7);
      return view();
    },
    scanNext(c: Condition): ScanView {
      need();
      if (!hits) throw "Run a first scan before a next scan.";
      hits = hits
        .filter((h) => matches(c, memory.get(h.addr) ?? 0, h.prev))
        .map((h) => ({ addr: h.addr, prev: memory.get(h.addr) ?? 0 }));
      scans++;
      return view();
    },
    scanReset() {
      hits = null;
      scans = 0;
    },
    scanResults(offset: number, limit: number): ScanRow[] {
      return (hits ?? []).slice(offset, offset + limit).map((h) => ({
        address: hex(h.addr),
        location: hex(h.addr),
        value: String(memory.get(h.addr) ?? 0),
        previous: String(h.prev),
      }));
    },
    write(address: string, value: string) {
      need();
      memory.set(parseInt(address, 16), Number(value));
    },
    readBytes(len: number) {
      return ["29", "C8", "89", "01", "C3", "90", "90", "90"].slice(0, len).join(" ");
    },
    tableView(): EntryView[] {
      return table.map((e) => ({
        ...e,
        current: e.kind === "value" ? String(memory.get(parseInt(e.address, 16)) ?? 0) : e.active ? e.bytes : "29 C8",
      }));
    },
    add(label: string, address: string, kind: "value" | "patch", valueType: ValueType | null, bytes: string | null) {
      need();
      const id = nextId++;
      table.push({
        id,
        label: label.trim() || `Entry ${id}`,
        address: hex(parseInt(address, 16)),
        location: kind === "patch" ? "Game.exe+0x1A2B30" : hex(parseInt(address, 16)),
        kind,
        valueType,
        bytes,
        active: false,
        hotkey: null,
        current: null,
        held: null,
        repaired: null,
      });
      return this.tableView();
    },
    update(id: number, f: (e: EntryView) => void) {
      const e = table.find((x) => x.id === id);
      if (e) f(e);
      return this.tableView();
    },
    remove(id: number) {
      table = table.filter((e) => e.id !== id);
      return this.tableView();
    },
    modules: () => ["Game.exe", "UnityPlayer.dll", "GameAssembly.dll", "KERNEL32.DLL"],
    patternScan(pattern: string): MatchView[] {
      if (!pattern.trim()) throw "Enter a pattern, like 48 8B 05 ?? ?? ?? ??.";
      return [
        { address: "0x7FF6A01A2B30", location: "Game.exe+0x1A2B30" },
        { address: "0x7FF6A01C0410", location: "Game.exe+0x1C0410" },
      ];
    },
  };
})();

// ---------- Browser-preview AI: settings in memory and a scripted hunt ----------

const aiMock = (() => {
  // Mirrors at_agent::catalog.
  const CLAUDE = ["low", "medium", "high", "xhigh", "max"];
  const GPT = ["low", "medium", "high"];
  const DEEPSEEK = ["low", "high", "max"];
  const CATALOG: Record<ProviderKind, [ModelInfo[], string[]]> = {
    anthropic: [
      [
        { id: "claude-opus-5-5", label: "Claude Opus 5.5", efforts: CLAUDE },
        { id: "claude-fable-5-2", label: "Claude Fable 5.2", efforts: CLAUDE },
        { id: "claude-sonnet-5-5", label: "Claude Sonnet 5.5", efforts: CLAUDE },
        { id: "claude-haiku-5-5", label: "Claude Haiku 5.5", efforts: [] },
      ],
      CLAUDE,
    ],
    openAi: [
      [
        { id: "gpt-6.2-astra", label: "GPT-6.2 Astra", efforts: GPT },
        { id: "gpt-6.2-sol", label: "GPT-6.2 Sol", efforts: GPT },
        { id: "gpt-6.1-terra", label: "GPT-6.1 Terra", efforts: GPT },
        { id: "gpt-6-luna", label: "GPT-6 Luna", efforts: GPT },
      ],
      GPT,
    ],
    gemini: [
      [
        { id: "gemini-4-argon", label: "Gemini 4 Argon", efforts: GPT },
        { id: "gemini-4-carbon", label: "Gemini 4 Carbon", efforts: GPT },
        { id: "gemini-4-neon", label: "Gemini 4 Neon", efforts: [...GPT, "xhigh"] },
        { id: "gemini-4-hydrogen", label: "Gemini 4 Hydrogen", efforts: [...GPT, "xhigh"] },
      ],
      GPT,
    ],
    deepSeek: [
      [
        { id: "deepseek-v4-pro", label: "DeepSeek V4 Pro", efforts: DEEPSEEK },
        { id: "deepseek-flash", label: "DeepSeek V4.1 Flash", efforts: DEEPSEEK },
      ],
      DEEPSEEK,
    ],
    compatible: [[], []],
  };
  const LABELS: Record<ProviderKind, [string, string, string, boolean]> = {
    anthropic: ["Anthropic", "https://api.anthropic.com/v1", "claude-opus-5-5", true],
    openAi: ["OpenAI", "https://api.openai.com/v1", "gpt-6.2-astra", true],
    gemini: ["Google Gemini", "https://generativelanguage.googleapis.com/v1beta", "gemini-4-argon", true],
    deepSeek: ["DeepSeek", "https://api.deepseek.com", "deepseek-v4-pro", true],
    compatible: ["OpenAI-compatible endpoint", "http://localhost:11434/v1", "", false],
  };
  const kinds = Object.keys(LABELS) as ProviderKind[];
  let selected: ProviderKind | null = null;
  const configs = new Map<ProviderKind, ProviderConfig>();
  const keys = new Set<ProviderKind>();
  const config = (kind: ProviderKind): ProviderConfig =>
    configs.get(kind) ?? { kind, model: LABELS[kind][2], baseUrl: null, effort: kind === "anthropic" ? "high" : null };
  const view = (): AiSettings => ({
    selected,
    keyStore: "memory only (browser preview)",
    providers: kinds.map((kind) => ({
      kind,
      label: LABELS[kind][0],
      config: config(kind),
      hasKey: keys.has(kind),
      needsKey: LABELS[kind][3],
      defaultBaseUrl: LABELS[kind][1],
      defaultModel: LABELS[kind][2],
      models: CATALOG[kind][0],
      efforts: CATALOG[kind][1],
    })),
  });
  const needKey = (c: ProviderConfig) => {
    if (LABELS[c.kind][3] && !keys.has(c.kind)) throw `Add your ${LABELS[c.kind][0]} API key first.`;
  };

  // The scripted hunt.
  const pending = new Map<number, (a: Answer) => void>();
  let askId = 0;
  let stopped = false;
  let agentView: AgentView | null = null;
  const saved: SavedTrainer[] = [];
  // Preview with ?updated: the game was updated since its trainer was saved.
  const updated = typeof location !== "undefined" && new URLSearchParams(location.search).has("updated");
  let broken: BrokenCheat[] = [];
  const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
  const emit = (e: AgentEvent) => mockEmit("agent-event", e);
  const say = async (text: string) => {
    for (const word of text.split(/(?<= )/)) {
      if (stopped) throw "stopped";
      emit({ type: "text", text: word });
      await wait(25);
    }
  };
  let toolId = 0;
  const tool = async (name: string, summary: string, result: string) => {
    if (stopped) throw "stopped";
    const id = `call_${++toolId}`;
    emit({ type: "toolStarted", id, name, summary });
    await wait(500);
    emit({ type: "toolFinished", id, ok: true, summary: result });
  };
  const ask = (a: Ask) =>
    new Promise<Answer>((resolve, reject) => {
      if (stopped) return reject("stopped");
      const id = ++askId;
      pending.set(id, (answer) => {
        pending.delete(id);
        mockEmit("agent-ask-closed", { id });
        if (answer.kind === "cancel") reject("stopped");
        else resolve(answer);
      });
      mockEmit("agent-ask", { ...a, id });
    });
  const finish = (reason: FinishReason, message: string | null = null) => emit({ type: "finished", reason, message });
  let usage = 0;
  const bill = () => {
    usage += 1;
    emit({ type: "usage", total: { inputTokens: 5200 * usage, outputTokens: 310 * usage, cachedTokens: 4100 * usage } });
  };

  async function hunt(goal: string) {
    try {
      bill();
      await say(`I'll find the value for “${goal}” first. `);
      await tool("game_info", "Looking at the game", `${mock.session?.game ?? "Game"} · x64`);
      const now = await ask({ kind: "question", message: "How much gold do you have right now?" });
      const value = now.kind === "text" && now.text ? now.text : "500";
      bill();
      await tool("scan_start", `Scanning for ${value} (i32)`, "4,812 results");
      await ask({ kind: "action", message: "Spend some gold (buy anything), then press Done." });
      await tool("scan_next", "Narrowing the scan: decreased", "2 results");
      bill();
      const consent = await ask({
        kind: "consent",
        message: "The AI wants to change the game's memory (write 777 at 0x1E4A2C40). Allow changes for this session? Everything is undone when you detach.",
      });
      if (consent.kind !== "yes") {
        await say("Without changes I can't confirm the address. Tell me how you'd like to continue.");
        return finish("done");
      }
      await tool("write_value", "Writing 777 to 0x1E4A2C40", "Wrote 777");
      await ask({ kind: "action", message: "Does your gold now show 777? Press Done if it does." });
      bill();
      await tool("find_writers", "Watching what writes 0x1E4A2C40", "1 writer");
      await ask({ kind: "watching", message: "Spend some gold again.", seconds: 60 });
      await tool("patch_code", "Testing a patch: infinite gold", "Patch 1 applied");
      await ask({ kind: "action", message: "Try spending gold now. It should stay the same. Press Done once you've checked." });
      await tool("make_signature", "Making a signature for 0x7FF6A01A2B30", `Signature in ${mock.session?.name ?? "Game.exe"}`);
      bill();
      const save = await ask({ kind: "saveCheat", name: "Infinite Gold", description: "Spending gold costs nothing." });
      if (save.kind !== "yes") {
        await say("Not saved. What was wrong with it?");
        return finish("done");
      }
      await tool("save_cheat", "Saving “Infinite Gold”", "Saved “Infinite Gold”");
      let p = saved.find((t) => t.forAttached);
      if (!p) {
        p = {
          id: "mock-trainer-1765280000",
          game: mock.session?.game ?? "Game",
          engine: null,
          cheats: [],
          createdWith: "anthropic/claude-opus-5-5",
          createdAt: Math.floor(Date.now() / 1000),
          forAttached: true,
        };
        saved.push(p);
      }
      p.cheats.push({ id: "infinite-gold", name: "Infinite Gold", description: "Spending gold costs nothing.", hotkey: "Ctrl+F1" });
      emit({ type: "cheatSaved", profileId: p.id, name: "Infinite Gold" });
      await say("Saved **Infinite Gold** to this game's trainer. Turn it on in the cheat table, or press Ctrl+F1.");
      finish("done");
    } catch {
      finish("stopped");
    }
  }

  return {
    view,
    save(c: ProviderConfig, select: boolean) {
      if (c.kind === "compatible" && !c.baseUrl?.trim()) throw "Enter the endpoint's address, like http://localhost:11434/v1.";
      configs.set(c.kind, { ...c, baseUrl: c.baseUrl?.trim() || null, effort: c.effort || null });
      if (select) selected = c.kind;
      return view();
    },
    setKey(kind: ProviderKind, key: string | null) {
      if (key === null) keys.delete(kind);
      else if (!key.trim()) throw "Paste a key first.";
      else keys.add(kind);
      return view();
    },
    async models(c: ProviderConfig) {
      needKey(c);
      await wait(400);
      return {
        anthropic: ["claude-fable-5-2", "claude-haiku-5-5", "claude-opus-4-8", "claude-opus-5-5", "claude-sonnet-5-5"],
        openAi: ["gpt-5.6-sol", "gpt-6-luna", "gpt-6.1-terra", "gpt-6.2-astra", "gpt-6.2-sol"],
        gemini: ["gemini-3.5-flash", "gemini-4-argon", "gemini-4-carbon", "gemini-4-hydrogen", "gemini-4-neon"],
        deepSeek: ["deepseek-flash", "deepseek-v4-pro"],
        compatible: ["llama3.1:8b", "qwen2.5-coder:14b"],
      }[c.kind];
    },
    async test(c: ProviderConfig) {
      needKey(c);
      if (!c.model.trim()) throw "Choose a model in AI Provider settings.";
      await wait(900);
      return `${c.model} called a tool correctly. It's ready to build trainers.`;
    },
    get agentView() {
      return agentView;
    },
    start(goal: string): AgentView {
      if (!mock.session) throw "Not attached to a game.";
      if (!selected) throw "Choose an AI provider in AI Provider settings first.";
      needKey(config(selected));
      this.reset();
      stopped = false;
      const c = config(selected);
      agentView = { provider: LABELS[selected][0], model: c.model, profileId: "mock-trainer-1765280000", cheats: 0, logPath: null };
      hunt(goal);
      return agentView;
    },
    async send(text: string) {
      stopped = false;
      try {
        bill();
        await say(`Got it: “${text}”. In the browser preview I can only replay the sample hunt, so there's nothing more to do here.`);
        finish("done");
      } catch {
        finish("stopped");
      }
    },
    answer(id: number, answer: Answer) {
      const resolve = pending.get(id);
      if (!resolve) throw "That question was already answered.";
      resolve(answer);
    },
    stop() {
      stopped = true;
      [...pending.values()].forEach((r) => r({ kind: "cancel" }));
    },
    reset() {
      this.stop();
      agentView = null;
    },
    profiles() {
      if (updated && mock.session && saved.length === 0) {
        saved.push({
          id: "mock-trainer-1765280000",
          game: mock.session.game,
          engine: null,
          cheats: [
            { id: "infinite-gold", name: "Infinite Gold", description: "Spending gold costs nothing.", hotkey: "Ctrl+F1" },
            { id: "no-reload", name: "No Reload", description: "Firing doesn't use ammo.", hotkey: "Ctrl+F2" },
          ],
          createdWith: "anthropic/claude-opus-5-5",
          createdAt: 1765280000,
          forAttached: true,
        });
      }
      return saved.map((p) => ({ ...p, forAttached: !!mock.session && p.game === mock.session.game }));
    },
    apply(id: string): ApplyView {
      const p = saved.find((t) => t.id === id);
      if (!p) throw "That trainer no longer exists.";
      if (updated && !mock.tableView().some((e) => e.label === "Infinite Gold")) {
        const table = mock.add("Infinite Gold", "0x7FF6A01A3F10", "patch", null, "90 90 90");
        const e = table.find((x) => x.label === "Infinite Gold")!;
        mock.update(e.id, (x) => {
          x.repaired = 86;
          x.hotkey = "Ctrl+F1";
          x.location = "Found again after a game update";
        });
        broken = [
          {
            profileId: p.id,
            cheatId: "no-reload",
            name: "No Reload",
            reason: "“No Reload” wasn't found in Game.exe. The game may have been updated since the trainer was made.",
          },
        ];
        return {
          table: mock.tableView(),
          problems: [
            "Infinite Gold: found again after a game update (86% alike). Switch it on, check it works in game, then press Keep.",
            "No Reload: “No Reload” wasn't found in Game.exe. It couldn't be found again by comparing the code: The closest code matches only 52% of the old code.",
          ],
        };
      }
      const table = mock.tableView();
      for (const c of p.cheats) {
        if (!table.some((e) => e.label === c.name)) mock.add(c.name, "0x7FF6A01A2B30", "patch", null, "90 90 90");
      }
      for (const c of p.cheats) {
        const e = mock.tableView().find((x) => x.label === c.name);
        if (e && c.hotkey) mock.update(e.id, (x) => (x.hotkey = c.hotkey));
      }
      return { table: mock.tableView(), problems: [] };
    },
    broken: () => broken,
    keep(entry: number) {
      return mock.update(entry, (x) => {
        x.repaired = null;
        x.location = "Game.exe+0x1A3F10";
      });
    },
    removeProfile(id: string) {
      const i = saved.findIndex((t) => t.id === id);
      if (i >= 0) saved.splice(i, 1);
    },
  };
})();

// ---------- Browser-preview Cheat Engine tables ----------

const ctMock = (() => {
  const value = (name: string, detail: string, type: string, offsets: number[], hotkey: string | null = null): CtFound => ({
    cheat: {
      id: "",
      name,
      description: "",
      hotkey,
      implementation: { type: "pointer_value", module: "Game.exe", offset: 0x1a2b30, offsets, valueType: type, value: null },
    },
    detail,
  });
  const patch = (name: string, n: number, hotkey: string | null = null): CtFound => ({
    cheat: {
      id: "",
      name,
      description: "",
      hotkey,
      implementation: { type: "aob_patch", module: "Game.exe", pattern: "29 41 10", offset: 0, original: "29 41 10", patched: "90 90 90" },
    },
    detail: `Changes ${n} bytes of code in Game.exe`,
  });
  return {
    read(): CtImport {
      if (!mock.session) throw "Attach to the game first.";
      return {
        found: [
          value("Player / Health", "Float at [[Game.exe+0x1A2B30]+0x28]+0x10", "f32", [0x28, 0x10]),
          value("Player / Gold", "Int32 at Game.exe+0x1A2C00", "i32", [], "Ctrl+F1"),
          patch("Infinite Ammo", 3, "Alt+Numpad1"),
          patch("No Cooldown", 3),
        ],
        skipped: [
          { name: "God Mode", reason: "It uses a code cave (alloc), which isn't supported." },
          { name: "Teleport", reason: "It runs Lua, which is never run." },
          { name: "Old Address", reason: "It has a fixed address, which changes every time the game starts." },
        ],
      };
    },
    add(cheats: TrainerCheat[]): ApplyView {
      if (cheats.length === 0) throw "Pick at least one cheat to add.";
      for (const c of cheats) {
        const impl = c.implementation;
        const table =
          impl.type === "pointer_value"
            ? mock.add(c.name, "0x1E4A2C40", "value", impl.valueType as ValueType, null)
            : mock.add(c.name, "0x7FF6A01A2B30", "patch", null, "90 90 90");
        const e = table[table.length - 1];
        if (c.hotkey) mock.update(e.id, (x) => (x.hotkey = c.hotkey));
      }
      return { table: mock.tableView(), problems: [] };
    },
    export(): CtSkipped[] {
      if (!mock.session) throw "Attach to the game first.";
      return [{ name: "Unlimited Stamina", reason: "It's found by name through the game's Unity runtime, which a table can't do." }];
    },
  };
})();

// ---------- Browser-preview save edits and values to find ----------

const pendingMock = (() => {
  const saves: SaveEditView[] = [
    {
      key: "demo/1",
      name: "99999 Gold",
      description: "Sets the party's gold in your newest save.",
      file: "www/save/file*.rpgsave in the game folder",
      changes: ["party._gold = 99999"],
      canUndo: false,
    },
  ];
  const finds: FindView[] = [
    {
      key: "demo/2",
      name: "Infinite Mana",
      description: "Holds mana at 999.",
      ask: "your mana",
      valueType: "f64",
      count: null,
    },
  ];
  return {
    view: (): PendingView => ({ saves: saves.map((s) => ({ ...s })), finds: finds.map((f) => ({ ...f })) }),
    apply(key: string) {
      const s = saves.find((x) => x.key === key);
      if (!s) throw "That save edit is no longer loaded.";
      s.canUndo = true;
      return "Changed file1.rpgsave: party._gold: 450 → 99999. Load this save in the game to see it. A backup was kept.";
    },
    undo(key: string) {
      const s = saves.find((x) => x.key === key);
      if (s) s.canUndo = false;
      return "Put back file1.rpgsave as it was. Load it again in the game.";
    },
    find(key: string, value: string): FindResult {
      const f = finds.find((x) => x.key === key);
      if (!f) throw "That value is no longer waiting to be found.";
      if (f.count === null) {
        f.count = 3;
        return {
          done: false,
          message: `3 places hold ${value}. Change it in the game (spend or earn some), then enter the new number.`,
          table: mock.tableView(),
        };
      }
      finds.splice(finds.indexOf(f), 1);
      mock.add(f.name, "0x1E4A2C48", "value", f.valueType, null);
      return { done: true, message: `Found “${f.name}”. It is in the cheat table now.`, table: mock.tableView() };
    },
    reset(key: string) {
      const f = finds.find((x) => x.key === key);
      if (f) f.count = null;
    },
  };
})();
