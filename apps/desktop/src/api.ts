// Calls into the Rust core. Outside the desktop app (plain `npm run dev` in a
// browser) the calls return mock data, so the UI can be worked on anywhere.
import { invoke, isTauri } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";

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

/** Subscribe to a backend event. Returns an unsubscribe function. */
export async function onEvent<T>(name: string, handler: (payload: T) => void): Promise<() => void> {
  if (!inDesktopApp) return () => {};
  const { listen } = await import("@tauri-apps/api/event");
  return listen<T>(name, (e) => handler(e.payload));
}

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
