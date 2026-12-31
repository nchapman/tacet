import { TacetClient } from "../api/client";
import { QUERY_PERSIST_BUSTER } from "./query";
import type { QobuzStatus, ServerInfo } from "../api/types";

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

function isCompatibleInfo(info: ServerInfo | null | undefined): info is ServerInfo {
  return info?.name === "tacet" && info.apiVersion === 2 && info.contractRevision === 2;
}

/** Even a signed-out configured provider must prove its namespace. */
export function accountScope(status: QobuzStatus): string | null {
  if (typeof status?.configured !== "boolean" || typeof status.authenticated !== "boolean") return null;
  if (typeof status.cacheEpoch === "string" && status.cacheEpoch.trim()) {
    return JSON.stringify([status.configured, status.authenticated, status.cacheEpoch]);
  }
  return !status.configured && !status.authenticated ? "unconfigured" : null;
}

function requireServerId(info: ServerInfo): string {
  if (typeof info.serverId !== "string" || !info.serverId.trim()) throw new Error("Cannot verify Tacet server identity.");
  return info.serverId;
}

const identityMismatch = "This is not the selected Tacet server. Choose Change server to select a replacement.";

/** Called before mounting even the hosted app: hydration must never race verification. */
export async function verifyServerScope(client: TacetClient, knownServerId?: string) {
  const info = await client.info({ timeoutMs: 5000 });
  if (!isCompatibleInfo(info)) throw new Error("Incompatible Tacet server. API v2 contract revision 2 required.");
  const serverId = requireServerId(info);
  if (knownServerId && serverId !== knownServerId) throw new Error(identityMismatch);
  const account = accountScope(await client.qobuzStatus({ timeoutMs: 5000 }));
  if (!account) throw new Error("Cannot verify Qobuz cache epoch.");
  const buster = JSON.stringify([QUERY_PERSIST_BUSTER, serverId, account]);
  return { serverId, account, buster };
}

export async function probeServerInfo(
  baseUrl: string,
  options: { signal?: AbortSignal; timeoutMs: number },
): Promise<ServerInfo | null> {
  try {
    const info = await new TacetClient({ baseUrl }).info(options);
    return isCompatibleInfo(info) ? info : null;
  } catch (err) {
    if (options.signal?.aborted) throw err;
    return null;
  }
}

export async function connectToServer(input: string, signal: AbortSignal) {
  const baseUrl = normalizeServerUrl(input);
  const client = new TacetClient({ baseUrl });
  const info = await client.info({ signal, timeoutMs: 5000 });
  if (!isCompatibleInfo(info)) {
    throw new Error("This address did not return a compatible Tacet server (API v2, contract revision 2).");
  }
  const tailscaleUrl = normalizeTailscaleUrl(info.tailscaleUrl);
  return {
    baseUrl,
    serverId: requireServerId(info),
    tailscaleUrl: tailscaleUrl && tailscaleUrl !== baseUrl ? tailscaleUrl : null,
    client,
  };
}

export interface ServerProbeOutcome {
  url: string | null;
  serverId: string | null;
  /** True when primaryUrl responded as a different Tacet server (must not fall back to it). */
  primaryForeign?: boolean;
}

/**
 * Probes the primary (local/LAN) URL first and falls back to the remembered Tailscale URL.
 * A pinned identity takes precedence over advertised URLs. Only legacy URL-only selections
 * need the Tailscale heuristics before their first verified boot.
 */
export async function probeReachableServer(
  primaryUrl: string,
  fallbackTailscaleUrl: string | null,
  options: { signal?: AbortSignal; knownServerId?: string | null } = {},
): Promise<ServerProbeOutcome> {
  const { signal, knownServerId } = options;

  const primaryInfo = await probeServerInfo(primaryUrl, { signal, timeoutMs: 1500 });
  const hasFallback = fallbackTailscaleUrl && fallbackTailscaleUrl !== primaryUrl;
  if (knownServerId) {
    if (primaryInfo?.serverId === knownServerId) return { url: primaryUrl, serverId: knownServerId };
    const foreign = primaryInfo ? { primaryForeign: true } : {};
    if (hasFallback) {
      const fallback = await probeServerInfo(fallbackTailscaleUrl, { signal, timeoutMs: 3500 });
      if (fallback?.serverId === knownServerId) {
        return { url: fallbackTailscaleUrl, serverId: knownServerId, ...foreign };
      }
    }
    return { url: null, serverId: null, ...foreign };
  }

  if (!hasFallback) {
    return { url: primaryInfo ? primaryUrl : null, serverId: primaryInfo?.serverId ?? null };
  }

  if (primaryInfo) {
    const primaryTs = normalizeTailscaleUrl(primaryInfo.tailscaleUrl);
    // Fast path: advertised Tailscale URL matches our remembered server (survives restarts).
    if (primaryTs === fallbackTailscaleUrl) {
      return { url: primaryUrl, serverId: primaryInfo.serverId ?? null };
    }
    // Primary advertises a different Tailscale node -> definitely a different Tacet server on this LAN.
    if (primaryTs && primaryTs !== fallbackTailscaleUrl) {
      const tsInfo = await probeServerInfo(fallbackTailscaleUrl, { signal, timeoutMs: 3500 });
      return {
        url: tsInfo ? fallbackTailscaleUrl : null,
        serverId: tsInfo?.serverId ?? null,
        primaryForeign: true,
      };
    }
    // Otherwise cross-check Tailscale to make sure primary isn't a different server on another LAN.
    const tsInfo = await probeServerInfo(fallbackTailscaleUrl, { signal, timeoutMs: 3500 });
    if (tsInfo) {
      if (primaryInfo.serverId && tsInfo.serverId && primaryInfo.serverId === tsInfo.serverId) {
        return { url: primaryUrl, serverId: primaryInfo.serverId };
      }
      return { url: fallbackTailscaleUrl, serverId: tsInfo.serverId ?? null };
    }
    // Tailscale is unreachable and primary doesn't claim to be a different Tailscale node.
    return { url: primaryUrl, serverId: primaryInfo.serverId ?? null };
  }

  const tsInfo = await probeServerInfo(fallbackTailscaleUrl, { signal, timeoutMs: 3500 });
  if (tsInfo) {
    return { url: fallbackTailscaleUrl, serverId: tsInfo.serverId ?? null };
  }

  return { url: null, serverId: null };
}

/**
 * Prefers the primary (local/LAN) server URL and seamlessly falls back to the
 * remembered Tailscale URL when the local address is unreachable (e.g. off home Wi-Fi).
 * Falls back to `primaryUrl` when both are unreachable so the app boots into its reconnecting UI.
 */
export async function resolveReachableServer(
  primaryUrl: string,
  fallbackTailscaleUrl: string | null,
  signal?: AbortSignal,
  knownServerId?: string,
): Promise<string> {
  if (!fallbackTailscaleUrl || fallbackTailscaleUrl === primaryUrl) {
    return primaryUrl;
  }
  const result = await probeReachableServer(primaryUrl, fallbackTailscaleUrl, { signal, knownServerId });
  if (result.url) return result.url;
  if (knownServerId && result.primaryForeign) throw new Error(identityMismatch);
  return result.primaryForeign ? fallbackTailscaleUrl : primaryUrl;
}

/**
 * Stable per-server storage suffix shared across local/LAN and Tailscale URLs for the same server.
 * Preserves the trailing slash format used by `tacetClient.resolveUrl("/")` for existing keys.
 */
export function canonicalServerKey(activeResolvedRoot: string): string {
  const saved = rememberedServer().trim();
  if (!saved) return activeResolvedRoot;
  return saved.endsWith("/") ? saved : `${saved}/`;
}

/** Resolve the startup server from build config or a previously remembered URL; null means prompt the user. */
export function initialServer(
  mode: string,
  configuredUrl?: string,
): { baseUrl: string; tailscaleUrl: string | null; remembered: boolean; serverId?: string } | null {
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
      serverId: localStorage.getItem(identityKey) || undefined,
    };
  } catch {
    rememberServer(null);
    return null;
  }
}

const key = "tacet.serverUrl";
const identityKey = "tacet.serverId";
const tailscaleKey = "tacet.tailscaleUrl";

export function rememberedServer(): string {
  try {
    return localStorage.getItem(key) ?? "";
  } catch {
    return "";
  }
}

export function rememberServer(url: string | null, serverId?: string) {
  try {
    if (url === null) {
      localStorage.removeItem(key);
      localStorage.removeItem(identityKey);
      localStorage.removeItem(tailscaleKey);
    } else {
      if (serverId) localStorage.setItem(identityKey, serverId);
      else localStorage.removeItem(identityKey);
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
