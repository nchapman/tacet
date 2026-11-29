import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { desktop } from "./platform";

export type DiscoverySource = "local" | "lan" | "tailscale";
export type SourceStatus = "ok" | "unavailable";
export type TailscaleState = "scanned" | "stopped" | "unavailable";

export interface DiscoveredServer {
  url: string;
  name: string;
  host: string;
  version: string;
  source: DiscoverySource;
  tls: boolean;
  serverId?: string | null;
  localLibrary: boolean;
  qobuz: boolean;
}

export interface DiscoverySummary {
  scanId: number;
  servers: DiscoveredServer[];
  mdnsStatus: SourceStatus;
  tailscaleStatus: TailscaleState;
  tailscalePeersChecked: number;
}

type DiscoveryEvent =
  | { type: "started"; scanId: number }
  | { type: "found"; scanId: number; server: DiscoveredServer }
  | { type: "finished"; scanId: number; summary: DiscoverySummary };

const SOURCE_ORDER: Record<DiscoverySource, number> = {
  local: 0,
  lan: 1,
  tailscale: 2,
};

export function mergeDiscoveredServers(
  existing: readonly DiscoveredServer[],
  incoming: readonly DiscoveredServer[],
): DiscoveredServer[] {
  const byUrl = new Map<string, DiscoveredServer>();
  for (const srv of [...existing, ...incoming]) {
    byUrl.set(srv.url.toLowerCase(), srv);
  }
  const sorted = Array.from(byUrl.values()).sort((a, b) => {
    const srcDiff = SOURCE_ORDER[a.source] - SOURCE_ORDER[b.source];
    if (srcDiff !== 0) return srcDiff;
    const nameDiff = a.name.toLowerCase().localeCompare(b.name.toLowerCase());
    if (nameDiff !== 0) return nameDiff;
    return a.url.localeCompare(b.url);
  });
  const localIds = new Set(
    sorted
      .filter((s) => s.source === "local" && s.serverId)
      .map((s) => s.serverId as string),
  );
  const seenLanIds = new Set<string>();
  return sorted.filter((s) => {
    if (s.source === "lan" && s.serverId) {
      if (localIds.has(s.serverId) || seenLanIds.has(s.serverId)) {
        return false;
      }
      seenLanIds.add(s.serverId);
    }
    return true;
  });
}

export interface DiscoverServersOptions {
  onServerFound?: (server: DiscoveredServer) => void;
  signal?: AbortSignal;
}

export async function discoverDesktopServers(
  options?: DiscoverServersOptions,
): Promise<DiscoverySummary> {
  if (!desktop) {
    return {
      scanId: 0,
      servers: [],
      mdnsStatus: "unavailable",
      tailscaleStatus: "unavailable",
      tailscalePeersChecked: 0,
    };
  }

  let activeScanId: number | null = null;
  let unlisten: (() => void) | null = null;
  const detach = () => {
    const fn = unlisten;
    unlisten = null;
    fn?.();
  };
  const onAbort = () => {
    detach();
    void invoke("cancel_server_discovery").catch(() => {});
  };

  if (options?.signal) {
    if (options.signal.aborted) {
      return {
        scanId: 0,
        servers: [],
        mdnsStatus: "unavailable",
        tailscaleStatus: "unavailable",
        tailscalePeersChecked: 0,
      };
    }
    options.signal.addEventListener("abort", onAbort, { once: true });
  }

  try {
    unlisten = await listen<DiscoveryEvent>("server-discovery", (event) => {
      if (options?.signal?.aborted) return;
      const payload = event.payload;
      if (payload.type === "started") {
        activeScanId = payload.scanId;
      } else if (payload.type === "found") {
        if (activeScanId !== null && payload.scanId === activeScanId) {
          options?.onServerFound?.(payload.server);
        }
      }
    });

    if (options?.signal?.aborted) {
      detach();
      return {
        scanId: 0,
        servers: [],
        mdnsStatus: "unavailable",
        tailscaleStatus: "unavailable",
        tailscalePeersChecked: 0,
      };
    }

    const summary = await invoke<DiscoverySummary>("discover_servers");
    return {
      ...summary,
      servers: mergeDiscoveredServers([], summary.servers),
    };
  } finally {
    options?.signal?.removeEventListener("abort", onAbort);
    detach();
  }
}

export function formatDiscoveryHint(summary: DiscoverySummary | null): string {
  if (!summary) return "Checked local network and Tailscale.";
  const parts: string[] = [];
  if (summary.mdnsStatus === "ok") {
    parts.push("local network");
  }
  if (summary.tailscaleStatus === "scanned") {
    const n = summary.tailscalePeersChecked;
    parts.push(n === 1 ? "1 Tailscale device" : `${n} Tailscale devices`);
  } else if (summary.tailscaleStatus === "stopped") {
    parts.push("Tailscale paused");
  }
  if (parts.length === 0) {
    return "Enter your server URL below to connect.";
  }
  return `Checked ${parts.join(" · ")}.`;
}
