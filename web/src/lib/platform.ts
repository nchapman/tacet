import { isTauri } from "@tauri-apps/api/core";

export const desktop = isTauri();
export const localPlayerLabel = desktop ? "This Computer" : "This Browser";
export const localPlayerModel = desktop ? "Tacet Desktop" : "Web Browser";
