// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { tacetClient } from "@/api/client";
import type { ZoneSnapshot } from "@/api/types";
import { loadKnownNativeZoneIds, type EndpointStartResult } from "@/lib/nativeAudio";
import { useNativePlayer, type NativePlayerController, type UseNativePlayerOptions } from "./useNativePlayer";

// Tacet Desktop mode: mock the Tauri IPC boundary so `desktop` is true while
// the nativeAudio lib (config persistence, lifecycle queue) runs for real.
vi.mock("@tauri-apps/api/core", () => ({
  isTauri: () => true,
  invoke: vi.fn(),
}));

const UUID = "ABC-123";
const DESC_URL = "http://127.0.0.1:9000/desc.xml";
const UPNP_URL = "http://127.0.0.1:9000/upnp.xml";

function makeZone(zoneId: string): ZoneSnapshot {
  return {
    zoneId,
    revision: 1,
    renderer: {
      id: zoneId,
      name: "Tacet Desktop",
      location: DESC_URL,
      host: "127.0.0.1",
      hasVolume: true,
      supportsSetNext: true,
      supportsSeek: true,
      supportsEvents: true,
    },
    state: "stopped",
    positionSec: 0,
    positionUpdatedAt: "2026-01-01T00:00:00Z",
    durationSec: 0,
    volume: 50,
    muted: false,
    currentIndex: -1,
    queue: [],
    gaplessArmed: false,
    eventsActive: true,
  };
}

function startResult(overrides: Partial<EndpointStartResult> = {}): EndpointStartResult {
  return {
    descriptionUrl: DESC_URL,
    upnpUrl: UPNP_URL,
    upnpUdn: "uuid:v5-derived",
    localIp: "127.0.0.1",
    controllerIp: "127.0.0.1",
    ...overrides,
  };
}

const DEVICES = [{ id: "dac1", description: "My DAC", supportsExclusive: true }];

describe("useNativePlayer (hook, desktop)", () => {
  let root: Root;
  let container: HTMLDivElement;
  let state: NativePlayerController | null;
  let onZoneConnected: ReturnType<typeof vi.fn<(zone: ZoneSnapshot) => void>>;
  let onZoneRotated: ReturnType<typeof vi.fn<(previousZoneId: string, nextZoneId: string) => void>>;
  let startCalls: number;

  function Harness({ options }: { options?: UseNativePlayerOptions }) {
    state = useNativePlayer(options);
    return null;
  }

  async function render(options?: UseNativePlayerOptions) {
    await act(async () => {
      root.render(createElement(Harness, { options }));
    });
  }

  const startRequests = () =>
    vi.mocked(invoke).mock.calls.filter(([cmd]) => cmd === "endpoint_start").map(([, args]) => args);

  beforeEach(() => {
    // invoke is a shared vi.fn() from the module mock; clear prior tests' call history so
    // negative assertions (e.g. no endpoint_stop before unmount) only see this test's calls.
    vi.mocked(invoke).mockClear();
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    window.localStorage.clear();
    window.localStorage.setItem("tacet.nativeAudioUuid", UUID);
    startCalls = 0;
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "endpoint_list_devices") return DEVICES;
      if (cmd === "endpoint_start") {
        startCalls++;
        return startResult();
      }
      return undefined;
    });
    vi.spyOn(tacetClient, "connectZone").mockResolvedValue({
      zone: makeZone("openhome:abc-123"),
      zones: [],
    });
    onZoneConnected = vi.fn<(zone: ZoneSnapshot) => void>();
    onZoneRotated = vi.fn<(previousZoneId: string, nextZoneId: string) => void>();
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
    state = null;
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
    container.remove();
    window.localStorage.clear();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it("starts the embedded endpoint on mount and connects its OpenHome zone", async () => {
    await render({ onZoneConnected, onZoneRotated });

    expect(state!.supported).toBe(true);
    expect(state!.status).toBe("connected");
    expect(state!.suppressBrowser).toBe(true);
    expect(state!.zoneId).toBe("openhome:abc-123");
    expect(state!.devices).toEqual(DEVICES);
    expect(state!.devicesLoading).toBe(false);
    expect(state!.devicesError).toBeNull();
    expect(state!.activeDeviceLabel).toBe("System Default");
    expect(startRequests()[0]).toEqual({
      req: {
        serverUrl: "/",
        device: "",
        exclusive: false,
        name: "Tacet Desktop",
        uuid: UUID,
      },
    });
    expect(tacetClient.connectZone).toHaveBeenCalledWith(DESC_URL);
    expect(onZoneConnected).toHaveBeenCalledWith(expect.objectContaining({ zoneId: "openhome:abc-123" }));
    expect(onZoneRotated).not.toHaveBeenCalled();

    // Own zone IDs cover the deterministic UUID derivations plus observed IDs.
    expect(state!.ownZoneIds).toEqual(
      expect.arrayContaining([
        "openhome:abc-123",
        "openhome:ABC-123",
        "uuid:abc-123",
        "uuid:ABC-123",
        "uuid:v5-derived",
      ]),
    );
    expect(loadKnownNativeZoneIds()).toEqual(expect.arrayContaining(["uuid:v5-derived", "openhome:abc-123"]));
  });

  it("falls back to the UPnP description when the OpenHome connect fails", async () => {
    vi.spyOn(tacetClient, "connectZone")
      .mockRejectedValueOnce(new Error("openhome refused"))
      .mockResolvedValue({ zone: makeZone("uuid:v5-derived"), zones: [] });
    await render({ onZoneConnected });

    expect(tacetClient.connectZone).toHaveBeenNthCalledWith(1, DESC_URL);
    expect(tacetClient.connectZone).toHaveBeenNthCalledWith(2, UPNP_URL);
    expect(state!.status).toBe("connected");
    expect(state!.zoneId).toBe("uuid:v5-derived");
    expect(onZoneConnected).toHaveBeenCalledWith(expect.objectContaining({ zoneId: "uuid:v5-derived" }));
  });

  it("enters fallback with a reason and stops the renderer when connect fails entirely", async () => {
    vi.spyOn(tacetClient, "connectZone").mockRejectedValue(new Error("no route to endpoint"));
    await render();

    expect(state!.status).toBe("fallback");
    expect(state!.fallbackReason).toBe("no route to endpoint");
    expect(state!.zoneId).toBeNull();
    expect(state!.suppressBrowser).toBe(false);
    expect(invoke).toHaveBeenCalledWith("endpoint_stop");
  });

  it("uses a generic fallback reason for non-Error rejections", async () => {
    vi.spyOn(tacetClient, "connectZone").mockRejectedValue({ opaque: true });
    await render();
    expect(state!.fallbackReason).toBe("Native audio renderer could not connect.");
  });

  it("retryNative re-runs the start/connect cycle after a fallback", async () => {
    vi.spyOn(tacetClient, "connectZone")
      .mockRejectedValueOnce(new Error("booting"))
      .mockRejectedValueOnce(new Error("booting"))
      .mockResolvedValue({ zone: makeZone("openhome:abc-123"), zones: [] });
    await render();
    expect(state!.status).toBe("fallback");

    await act(async () => {
      state!.retryNative();
    });
    expect(state!.status).toBe("connected");
    expect(state!.fallbackReason).toBeNull();
    expect(startCalls).toBe(2);
  });

  it("setDevice persists config, restarts the endpoint, and reports zone rotation", async () => {
    vi.spyOn(tacetClient, "connectZone")
      .mockResolvedValueOnce({ zone: makeZone("openhome:abc-123"), zones: [] })
      .mockResolvedValue({ zone: makeZone("openhome:dac1-zone"), zones: [] });
    await render({ onZoneRotated });

    await act(async () => {
      state!.setDevice("dac1");
    });
    expect(window.localStorage.getItem("tacet.nativeAudioDevice")).toBe("dac1");
    expect(startRequests().at(-1)).toEqual({
      req: expect.objectContaining({ device: "dac1", exclusive: false }),
    });
    expect(state!.zoneId).toBe("openhome:dac1-zone");
    expect(state!.activeDeviceLabel).toBe("My DAC");
    expect(onZoneRotated).toHaveBeenCalledWith("openhome:abc-123", "openhome:dac1-zone");

    // Exclusive mode only applies with an explicit device and is persisted.
    await act(async () => {
      state!.setExclusive(true);
    });
    expect(startRequests().at(-1)).toEqual({
      req: expect.objectContaining({ device: "dac1", exclusive: true }),
    });
    expect(window.localStorage.getItem("tacet.nativeAudioExclusive")).toBe("1");

    // Clearing the device forces exclusive off and falls back to the raw label.
    await act(async () => {
      state!.setDevice("");
    });
    expect(state!.config).toEqual({ device: "", exclusive: false });
    expect(state!.activeDeviceLabel).toBe("System Default");
    expect(window.localStorage.getItem("tacet.nativeAudioDevice")).toBeNull();
  });

  it("ignores exclusive mode while no device is selected and labels unknown devices by id", async () => {
    await render();
    await act(async () => {
      state!.setExclusive(true);
    });
    expect(state!.config.exclusive).toBe(false);
    expect(startCalls).toBe(1); // unchanged config never restarts the endpoint

    await act(async () => {
      state!.setDevice("mystery-device");
    });
    expect(state!.activeDeviceLabel).toBe("mystery-device");
  });

  it("throttles reconnectNow, re-attaches the description URL, and reports rotation", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(Date.parse("2026-01-01T00:00:00Z"));
    vi.spyOn(tacetClient, "connectZone")
      .mockResolvedValueOnce({ zone: makeZone("openhome:abc-123"), zones: [] })
      .mockResolvedValue({ zone: makeZone("openhome:rotated"), zones: [] });
    await render({ onZoneRotated });
    expect(tacetClient.connectZone).toHaveBeenCalledTimes(1);

    // Within the 1.5s throttle window reconnectNow is a no-op.
    await act(async () => {
      state!.reconnectNow();
    });
    expect(tacetClient.connectZone).toHaveBeenCalledTimes(1);

    await act(async () => {
      vi.advanceTimersByTime(1600);
    });
    await act(async () => {
      state!.reconnectNow();
    });
    expect(tacetClient.connectZone).toHaveBeenCalledTimes(2);
    expect(tacetClient.connectZone).toHaveBeenLastCalledWith(DESC_URL);
    expect(state!.zoneId).toBe("openhome:rotated");
    expect(onZoneRotated).toHaveBeenCalledWith("openhome:abc-123", "openhome:rotated");
    expect(state!.ownZoneIds).toContain("openhome:rotated");
  });

  it("a failed reconnectNow triggers a full restart of the endpoint", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(Date.parse("2026-01-01T00:00:00Z"));
    vi.spyOn(tacetClient, "connectZone")
      .mockResolvedValueOnce({ zone: makeZone("openhome:abc-123"), zones: [] })
      .mockRejectedValueOnce(new Error("endpoint restarted"))
      .mockResolvedValue({ zone: makeZone("openhome:fresh"), zones: [] });
    await render();

    await act(async () => {
      vi.advanceTimersByTime(1600);
    });
    await act(async () => {
      state!.reconnectNow();
    });
    expect(startCalls).toBe(2); // retryNonce bumped -> effect re-ran start+connect
    expect(state!.status).toBe("connected");
    expect(state!.zoneId).toBe("openhome:fresh");
  });

  it("refreshDevices surfaces backend errors and recovers on the next refresh", async () => {
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "endpoint_list_devices") throw new Error("audio backend down");
      if (cmd === "endpoint_start") return startResult();
      return undefined;
    });
    await render();
    expect(state!.devicesError).toBe("audio backend down");
    expect(state!.devicesLoading).toBe(false);
    expect(state!.devices).toEqual([]);

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "endpoint_list_devices") return DEVICES;
      if (cmd === "endpoint_start") return startResult();
      return undefined;
    });
    await act(async () => {
      await state!.refreshDevices();
    });
    expect(state!.devicesError).toBeNull();
    expect(state!.devices).toEqual(DEVICES);
  });

  it("serializes device switches so a stale registration never replaces the active zone", async () => {
    let resolveFirstStart!: (result: EndpointStartResult) => void;
    const firstStart = new Promise<EndpointStartResult>((resolve) => {
      resolveFirstStart = resolve;
    });
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "endpoint_list_devices") return DEVICES;
      if (cmd === "endpoint_start") {
        startCalls++;
        if (startCalls === 1) return firstStart;
        return startResult({ descriptionUrl: "http://127.0.0.1:9001/desc.xml" });
      }
      return undefined;
    });
    vi.spyOn(tacetClient, "connectZone").mockResolvedValue({
      zone: makeZone("openhome:dac1-zone"),
      zones: [],
    });
    await render();
    expect(state!.status).toBe("starting");

    // Switch devices while the first start is still in flight.
    await act(async () => {
      state!.setDevice("dac1");
    });
    await act(async () => {
      resolveFirstStart(startResult());
    });

    // The stale first start must never reach connectZone.
    expect(tacetClient.connectZone).toHaveBeenCalledTimes(1);
    expect(tacetClient.connectZone).toHaveBeenCalledWith("http://127.0.0.1:9001/desc.xml");
    expect(state!.status).toBe("connected");
    expect(state!.zoneId).toBe("openhome:dac1-zone");
  });

  it("stops the embedded renderer when the React root unmounts", async () => {
    await render();
    expect(invoke).not.toHaveBeenCalledWith("endpoint_stop");
    await act(async () => {
      root.unmount();
    });
    expect(invoke).toHaveBeenCalledWith("endpoint_stop");
    // Re-create a root so afterEach's unmount stays valid.
    root = createRoot(container);
  });
});