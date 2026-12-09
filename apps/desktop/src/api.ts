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
