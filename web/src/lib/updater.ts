import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { desktop } from "./platform";

export interface UpdateInfo {
  version: string;
  currentVersion: string;
  body?: string | null;
  date?: string | null;
}

export interface UpdateCheckResult {
  configured: boolean;
  currentVersion: string;
  update: UpdateInfo | null;
}

export interface UpdateProgress {
  downloaded: number;
  total?: number | null;
}

export async function checkForDesktopUpdate(): Promise<UpdateCheckResult | null> {
  if (!desktop) return null;
  return invoke<UpdateCheckResult>("desktop_check_update");
}

export async function installDesktopUpdate(
  onProgress?: (progress: UpdateProgress) => void,
): Promise<void> {
  if (!desktop) return;
  let unlisten: (() => void) | undefined;
  if (onProgress) {
    unlisten = await listen<UpdateProgress>("desktop:update-progress", (event) => {
      onProgress(event.payload);
    });
  }
  try {
    await invoke("desktop_install_update");
  } finally {
    unlisten?.();
  }
}
