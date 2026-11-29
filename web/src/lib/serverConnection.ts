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

function isTailscaleCgnatIp(host: string): boolean {
  const parts = host.split(".");
  if (parts.length !== 4) return false;
  const nums = parts.map((p) => (/^\d{1,3}$/.test(p) ? Number(p) : -1));
  if (nums.some((n) => n < 0 || n > 255)) return false;
  return nums[0] === 100 && (nums[1] & 0b1100_0000) === 64;
}

/** Validates an optional server-advertised Tailscale fallback URL (*.ts.net or 100.64.0.0/10, root path only). */
export function normalizeTailscaleUrl(input?: string | null): string | null {
  const trimmed = input?.trim();
  if (!trimmed || trimmed.length > 256) return null;
  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    return null;
  }
  if (
    !["http:", "https:"].includes(url.protocol) ||
    (url.pathname !== "/" && url.pathname !== "") ||
    url.username ||
    url.password ||
    url.search ||
    url.hash
  ) {
    return null;
  }
  const host = url.hostname.replace(/\.$/, "").toLowerCase();
  const validHost =
    isTailscaleCgnatIp(host) || (host.endsWith(".ts.net") && host.length > ".ts.net".length);
  if (!validHost) return null;
  return url.href.replace(/\/+$/, "");
}

export async function connectToServer(input: string, signal: AbortSignal) {
  const baseUrl = normalizeServerUrl(input);
  const client = new TacetClient({ baseUrl });
  const info = await client.info({ signal, timeoutMs: 5000 });
  if (info?.name !== "tacet" || info.apiVersion !== 1) {
    throw new Error("This address did not return a compatible Tacet server (API v1).");
  }
  const tailscaleUrl = normalizeTailscaleUrl(info.tailscaleUrl);
  return { baseUrl, tailscaleUrl: tailscaleUrl && tailscaleUrl !== baseUrl ? tailscaleUrl : null, client };
}

/**
 * Prefers the primary (local/LAN) server URL and seamlessly falls back to the
 * remembered Tailscale URL when the local address is unreachable (e.g. off home Wi-Fi).
 */
export async function resolveReachableServer(
  primaryUrl: string,
  fallbackTailscaleUrl: string | null,
  signal?: AbortSignal,
): Promise<string> {
  if (!fallbackTailscaleUrl || fallbackTailscaleUrl === primaryUrl) {
    return primaryUrl;
  }

  try {
    const primaryInfo = await new TacetClient({ baseUrl: primaryUrl }).info({
      signal,
      timeoutMs: 1500,
    });
    if (primaryInfo?.name === "tacet" && primaryInfo.apiVersion === 1) {
      const refreshed = normalizeTailscaleUrl(primaryInfo.tailscaleUrl);
      if (refreshed && refreshed !== primaryUrl) {
        rememberTailscaleServer(refreshed);
      }
      return primaryUrl;
    }
  } catch (err) {
    if (signal?.aborted) throw err;
    // Primary local/LAN server is unreachable; try Tailscale fallback next.
  }

  try {
    const tsInfo = await new TacetClient({ baseUrl: fallbackTailscaleUrl }).info({
      signal,
      timeoutMs: 3500,
    });
    if (tsInfo?.name === "tacet" && tsInfo.apiVersion === 1) {
      return fallbackTailscaleUrl;
    }
  } catch (err) {
    if (signal?.aborted) throw err;
    // Both unreachable; boot against primary so the app shows its reconnecting UI.
  }

  return primaryUrl;
}

/** Resolve the startup server from build config or a previously remembered URL; null means prompt the user. */
export function initialServer(
  mode: string,
  configuredUrl?: string,
): { baseUrl: string; tailscaleUrl: string | null; remembered: boolean } | null {
  const baked = bakedServer(mode, configuredUrl);
  if (baked !== null) return { baseUrl: baked, tailscaleUrl: null, remembered: false };
  const saved = rememberedServer();
  if (!saved) return null;
  try {
    const baseUrl = normalizeServerUrl(saved);
    const savedTs = rememberedTailscaleServer();
    const tailscaleUrl = normalizeTailscaleUrl(savedTs);
    if (savedTs && !tailscaleUrl) {
      rememberTailscaleServer(null);
    }
    return {
      baseUrl,
      tailscaleUrl: tailscaleUrl && tailscaleUrl !== baseUrl ? tailscaleUrl : null,
      remembered: true,
    };
  } catch {
    rememberServer(null);
    return null;
  }
}

const key = "tacet.serverUrl";
const tailscaleKey = "tacet.tailscaleUrl";

export function rememberedServer(): string {
  try {
    return localStorage.getItem(key) ?? "";
  } catch {
    return "";
  }
}

export function rememberServer(url: string | null) {
  try {
    if (url === null) {
      localStorage.removeItem(key);
      localStorage.removeItem(tailscaleKey);
    } else {
      localStorage.setItem(key, url);
    }
  } catch {
    // Connection still works for this session if storage is unavailable.
  }
}

export function rememberedTailscaleServer(): string {
  try {
    return localStorage.getItem(tailscaleKey) ?? "";
  } catch {
    return "";
  }
}

export function rememberTailscaleServer(url: string | null) {
  try {
    if (url === null) localStorage.removeItem(tailscaleKey);
    else localStorage.setItem(tailscaleKey, url);
  } catch {
    // Connection still works for this session if storage is unavailable.
  }
}
