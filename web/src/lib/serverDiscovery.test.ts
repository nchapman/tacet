import { describe, expect, it } from "vitest";
import {
  formatDiscoveryHint,
  mergeDiscoveredServers,
  type DiscoveredServer,
  type DiscoverySummary,
} from "./serverDiscovery";

function makeServer(overrides: Partial<DiscoveredServer> & Pick<DiscoveredServer, "url" | "name" | "source">): DiscoveredServer {
  return {
    host: overrides.url.replace(/^https?:\/\//, ""),
    version: "0.11.0",
    tls: overrides.url.startsWith("https://"),
    serverId: null,
    localLibrary: true,
    qobuz: false,
    ...overrides,
  };
}

describe("mergeDiscoveredServers", () => {
  it("sorts Local -> LAN -> Tailscale and deduplicates same-process LAN against Local while keeping Tailscale", () => {
    const merged = mergeDiscoveredServers(
      [
        makeServer({ url: "https://music-nas.tail123.ts.net", name: "music-nas", source: "tailscale", serverId: "srv-nas" }),
        makeServer({ url: "http://192.168.1.5:4320", name: "mac-studio", source: "lan", serverId: "srv-local" }),
      ],
      [
        makeServer({ url: "http://127.0.0.1:4320", name: "mac-studio", source: "local", serverId: "srv-local" }),
        makeServer({ url: "http://192.168.1.9:4320", name: "music-nas", source: "lan", serverId: "srv-nas" }),
        makeServer({ url: "HTTPS://MUSIC-NAS.TAIL123.TS.NET", name: "music-nas", source: "tailscale", serverId: "srv-nas" }),
      ],
    );

    expect(merged.map((s) => `${s.source}:${s.name}`)).toEqual([
      "local:mac-studio",
      "lan:music-nas",
      "tailscale:music-nas",
    ]);
  });

  it("collapses multi-homed LAN entries sharing the same serverId deterministically", () => {
    const merged = mergeDiscoveredServers(
      [
        makeServer({ url: "http://192.168.1.20:4320", name: "studio", source: "lan", serverId: "srv-1" }),
      ],
      [
        makeServer({ url: "http://192.168.1.10:4320", name: "studio", source: "lan", serverId: "srv-1" }),
        makeServer({ url: "https://studio.tail123.ts.net", name: "studio", source: "tailscale", serverId: "srv-1" }),
      ],
    );

    expect(merged.map((s) => s.url)).toEqual([
      "http://192.168.1.10:4320",
      "https://studio.tail123.ts.net",
    ]);
  });
});

describe("formatDiscoveryHint", () => {
  it("summarizes checked local network and Tailscale peer counts cleanly", () => {
    const scanned: DiscoverySummary = {
      scanId: 1,
      servers: [],
      mdnsStatus: "ok",
      tailscaleStatus: "scanned",
      tailscalePeersChecked: 4,
    };
    expect(formatDiscoveryHint(scanned)).toBe("Checked local network · 4 Tailscale devices.");

    const paused: DiscoverySummary = {
      scanId: 2,
      servers: [],
      mdnsStatus: "ok",
      tailscaleStatus: "stopped",
      tailscalePeersChecked: 0,
    };
    expect(formatDiscoveryHint(paused)).toBe("Checked local network · Tailscale paused.");

    const none: DiscoverySummary = {
      scanId: 3,
      servers: [],
      mdnsStatus: "unavailable",
      tailscaleStatus: "unavailable",
      tailscalePeersChecked: 0,
    };
    expect(formatDiscoveryHint(none)).toBe("Enter your server URL below to connect.");
  });
});
