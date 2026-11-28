import { TacetClient } from "../api/client";

/** Empty string means use relative URLs; null means ask the user. */
export function bakedServer(mode: string, configuredUrl?: string): string | null {
  if (configuredUrl?.trim()) return normalizeServerUrl(configuredUrl);
  return mode === "standalone" ? null : "";
}

export function normalizeServerUrl(input: string): string {
  let url: URL;
  try {
    url = new URL(input.trim());
  } catch {
    throw new Error("Enter a full server URL, such as http://nas.local:4320.");
  }
  if (!["http:", "https:"].includes(url.protocol) || url.username || url.password || url.search || url.hash) {
    throw new Error("Use an HTTP or HTTPS server URL without credentials, query, or fragment.");
  }
  return url.href.replace(/\/+$/, "");
}

export async function connectToServer(input: string, signal: AbortSignal) {
  const baseUrl = normalizeServerUrl(input);
  const client = new TacetClient({ baseUrl });
  const info = await client.info({ signal, timeoutMs: 5000 });
  if (info?.name !== "tacet" || info.apiVersion !== 1) {
    throw new Error("This address did not return a compatible Tacet server (API v1).");
  }
  return { baseUrl, client };
}

/** Resolve the startup server from build config or a previously remembered URL; null means prompt the user. */
export function initialServer(mode: string, configuredUrl?: string): { baseUrl: string; remembered: boolean } | null {
  const baked = bakedServer(mode, configuredUrl);
  if (baked !== null) return { baseUrl: baked, remembered: false };
  const saved = rememberedServer();
  if (!saved) return null;
  try {
    return { baseUrl: normalizeServerUrl(saved), remembered: true };
  } catch {
    rememberServer(null);
    return null;
  }
}

const key = "tacet.serverUrl";

export function rememberedServer(): string {
  try {
    return localStorage.getItem(key) ?? "";
  } catch {
    return "";
  }
}

export function rememberServer(url: string | null) {
  try {
    if (url === null) localStorage.removeItem(key);
    else localStorage.setItem(key, url);
  } catch {
    // Connection still works for this session if storage is unavailable.
  }
}
