import { afterEach, describe, expect, it, vi } from "vitest";
import {
  formatDiscoveryHint,
  mergeDiscoveredServers,
  type DiscoveredServer,
  type DiscoverySummary,
} from "./serverDiscovery";

// External Tauri boundaries only; platform/discovery internals run for real.
vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  isTauri: vi.fn(() => false),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(),
}));

/** Reloads the module graph so `desktop` reflects the requested runtime. */
async function loadDiscovery(desktop: boolean) {
  vi.resetModules();
  const core = await import("@tauri-apps/api/core");
  const event = await import("@tauri-apps/api/event");
  vi.mocked(core.isTauri).mockReturnValue(desktop);
  const mod = await import("./serverDiscovery");
  return { mod, invoke: vi.mocked(core.invoke), listen: vi.mocked(event.listen) };
}

/** Routes `listen("server-discovery", cb)` payloads through a test-controlled emitter. */
function captureDiscoveryEvents(listen: ReturnType<typeof vi.fn>) {
  const unlisten = vi.fn();
  let emit: (payload: unknown) => void = () => {};
  listen.mockImplementation(async (_name: string, handler: (e: { event: string; id: number; payload: unknown }) => void) => {
    emit = (payload) => handler({ event: "server-discovery", id: 1, payload });
    return unlisten;
  });
  return { unlisten, emit: (payload: unknown) => emit(payload) };
}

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
  it("sorts Local -> LAN and deduplicates same-process LAN against Local", () => {
    const merged = mergeDiscoveredServers(
      [
        makeServer({ url: "http://192.168.1.5:4320", name: "mac-studio", source: "lan", serverId: "srv-local" }),
      ],
      [
        makeServer({ url: "http://127.0.0.1:4320", name: "mac-studio", source: "local", serverId: "srv-local" }),
        makeServer({ url: "http://192.168.1.9:4320", name: "music-nas", source: "lan", serverId: "srv-nas" }),
      ],
    );

    expect(merged.map((s) => `${s.source}:${s.name}`)).toEqual([
      "local:mac-studio",
      "lan:music-nas",
    ]);
  });

  it("collapses multi-homed LAN entries sharing the same serverId deterministically", () => {
    const merged = mergeDiscoveredServers(
      [
        makeServer({ url: "http://192.168.1.20:4320", name: "studio", source: "lan", serverId: "srv-1" }),
      ],
      [
        makeServer({ url: "http://192.168.1.10:4320", name: "studio", source: "lan", serverId: "srv-1" }),
      ],
    );

    expect(merged.map((s) => s.url)).toEqual(["http://192.168.1.10:4320"]);
  });
});

describe("discoverDesktopServers", () => {
  afterEach(() => {
    vi.clearAllMocks();
  });

  it("returns an unavailable summary on the web without touching Tauri APIs", async () => {
    const { mod, invoke, listen } = await loadDiscovery(false);
    const onServerFound = vi.fn();

    const summary = await mod.discoverDesktopServers({ onServerFound });

    expect(summary).toEqual({ scanId: 0, servers: [], mdnsStatus: "unavailable" });
    expect(invoke).not.toHaveBeenCalled();
    expect(listen).not.toHaveBeenCalled();
    expect(onServerFound).not.toHaveBeenCalled();
  });

  it("streams found events for the active scan and returns merged, sorted servers", async () => {
    const { mod, invoke, listen } = await loadDiscovery(true);
    const { unlisten, emit } = captureDiscoveryEvents(listen);
    const local = makeServer({ url: "http://127.0.0.1:4320", name: "studio", source: "local", serverId: "srv-1" });
    const lanDup = makeServer({ url: "http://192.168.1.5:4320", name: "studio", source: "lan", serverId: "srv-1" });
    const nas = makeServer({ url: "http://192.168.1.9:4320", name: "nas", source: "lan", serverId: "srv-2" });

    invoke.mockImplementation(async (cmd: string) => {
      if (cmd !== "discover_servers") throw new Error(`unexpected invoke: ${cmd}`);
      // A stale event from a previous scan and one arriving before "started" are both ignored.
      emit({ type: "found", scanId: 6, server: nas });
      emit({ type: "started", scanId: 7 });
      emit({ type: "found", scanId: 6, server: nas });
      emit({ type: "found", scanId: 7, server: nas });
      emit({ type: "finished", scanId: 7, summary: { scanId: 7, servers: [], mdnsStatus: "ok" } });
      return { scanId: 7, servers: [lanDup, nas, local], mdnsStatus: "ok" } satisfies DiscoverySummary;
    });
    const onServerFound = vi.fn();

    const summary = await mod.discoverDesktopServers({ onServerFound });

    expect(onServerFound).toHaveBeenCalledTimes(1);
    expect(onServerFound).toHaveBeenCalledWith(nas);
    // Same-process LAN duplicate collapses into the Local entry; Local sorts first.
    expect(summary.servers.map((s) => `${s.source}:${s.name}`)).toEqual(["local:studio", "lan:nas"]);
    expect(summary.mdnsStatus).toBe("ok");
    expect(unlisten).toHaveBeenCalledTimes(1);
  });

  it("skips scanning entirely when the signal is already aborted", async () => {
    const { mod, invoke, listen } = await loadDiscovery(true);
    const controller = new AbortController();
    controller.abort();

    const summary = await mod.discoverDesktopServers({ signal: controller.signal });

    expect(summary).toEqual({ scanId: 0, servers: [], mdnsStatus: "unavailable" });
    expect(invoke).not.toHaveBeenCalled();
    expect(listen).not.toHaveBeenCalled();
  });

  it("detaches the listener and cancels the backend scan on abort, ignoring later events", async () => {
    const { mod, invoke, listen } = await loadDiscovery(true);
    const { unlisten, emit } = captureDiscoveryEvents(listen);
    const server = makeServer({ url: "http://192.168.1.9:4320", name: "nas", source: "lan" });
    let resolveScan!: (s: DiscoverySummary) => void;
    invoke.mockImplementation((cmd: string) => {
      if (cmd === "discover_servers") {
        return new Promise<DiscoverySummary>((resolve) => {
          resolveScan = resolve;
        });
      }
      // Backend cancel races teardown; a rejection must be swallowed.
      return Promise.reject(new Error("cancel raced completion"));
    });
    const controller = new AbortController();
    const onServerFound = vi.fn();

    const pending = mod.discoverDesktopServers({ onServerFound, signal: controller.signal });
    await vi.waitFor(() => expect(listen).toHaveBeenCalled());
    emit({ type: "started", scanId: 3 });

    controller.abort();
    expect(invoke).toHaveBeenCalledWith("cancel_server_discovery");
    expect(unlisten).toHaveBeenCalledTimes(1);

    emit({ type: "found", scanId: 3, server });
    expect(onServerFound).not.toHaveBeenCalled();

    resolveScan({ scanId: 3, servers: [server], mdnsStatus: "ok" });
    const summary = await pending;
    expect(summary.servers).toEqual([server]);
    // The abort listener is removed once the call settles.
    expect(unlisten).toHaveBeenCalledTimes(1);
  });

  it("bails out when aborted while the event listener is still attaching", async () => {
    const { mod, invoke, listen } = await loadDiscovery(true);
    const unlisten = vi.fn();
    let resolveListen!: (fn: () => void) => void;
    listen.mockImplementation(
      () =>
        new Promise<() => void>((resolve) => {
          resolveListen = resolve;
        }),
    );
    const controller = new AbortController();
    invoke.mockResolvedValue(undefined);

    const pending = mod.discoverDesktopServers({ signal: controller.signal });
    await vi.waitFor(() => expect(listen).toHaveBeenCalled());
    controller.abort();
    resolveListen(unlisten);

    const summary = await pending;
    expect(summary).toEqual({ scanId: 0, servers: [], mdnsStatus: "unavailable" });
    expect(unlisten).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith("cancel_server_discovery");
    expect(invoke).not.toHaveBeenCalledWith("discover_servers");
  });

  it("propagates scan failures but still detaches the event listener", async () => {
    const { mod, invoke, listen } = await loadDiscovery(true);
    const { unlisten } = captureDiscoveryEvents(listen);
    invoke.mockRejectedValue(new Error("mdns socket failed"));

    await expect(mod.discoverDesktopServers()).rejects.toThrow("mdns socket failed");
    expect(unlisten).toHaveBeenCalledTimes(1);
  });
});

describe("formatDiscoveryHint", () => {
  it("summarizes local network scan status cleanly", () => {
    const scanned: DiscoverySummary = {
      scanId: 1,
      servers: [],
      mdnsStatus: "ok",
    };
    expect(formatDiscoveryHint(scanned)).toBe(
      "Checked your local network. Make sure your server is running and on the same Wi-Fi.",
    );

    const none: DiscoverySummary = {
      scanId: 2,
      servers: [],
      mdnsStatus: "unavailable",
    };
    expect(formatDiscoveryHint(none)).toBe("Enter your server URL below to connect.");
  });
});
