// Calls into the Rust core. Outside the desktop app (plain `npm run dev` in a
// browser) the calls return mock data, so the UI can be worked on anywhere.
import { invoke, isTauri } from "@tauri-apps/api/core";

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
