import { isTauri, invoke } from "@tauri-apps/api/core";

export const desktop = isTauri();
export const localPlayerLabel = desktop ? "This Computer" : "This Browser";
export const localPlayerModel = desktop ? "Tacet Desktop" : "Web Browser";

let cachedHostname: string | null | undefined;
/**
 * OS hostname of the desktop machine (via the Tauri `hostname()` command), for the
 * server to use as a stable device name. Returns null in the browser (no hostname to
 * read) and is cached after the first call so registration retries stay cheap.
 */
export async function desktopHostname(): Promise<string | null> {
  if (!desktop) return null;
  if (cachedHostname !== undefined) return cachedHostname;
  try {
    const h = await invoke<string>("hostname");
    cachedHostname = h && h.trim() ? h.trim() : null;
  } catch {
    cachedHostname = null;
  }
  return cachedHostname;
}
