// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  DiscoverZonesResponse,
  EnrichmentStatus,
  PlaybackEvent,
  PlaylistsUpdatedEvent,
  RecommendStatus,
  Settings,
  SnapshotEvent,
  Track,
  ZoneSnapshot,
} from "../api/types";
import { type EventHandlers, selectTacetClient, tacetClient, TacetAPIError, TacetClient } from "../api/client";
import { queryKeys } from "../lib/query";
import {
  isRetryableRegistrationError,
  loadPlayerToken,
  savePlayerToken,
  shouldEnableBrowserPlayer,
} from "./useBrowserPlayer";
import { loadKnownNativeZoneIds, rememberNativeZoneIds } from "../lib/nativeAudio";
import { expectedNativeZoneIds } from "./useNativePlayer";
import { readSavedZoneId, resolveActiveZone, saveZoneId, type UseTacetOptions, useTacet } from "./useTacet";

// The pure-helper tests below swap in a fake `window`; remember the jsdom one so
// hook tests (and any later describe) always get the real DOM back.
const originalWindow = globalThis.window;
function restoreWindow() {
  (globalThis as { window?: unknown }).window = originalWindow;
}

function makeZone(zoneId: string, name: string, kind: "upnp" | "player" = "upnp"): ZoneSnapshot {
  return {
    zoneId,
    revision: 1,
    renderer: {
      id: zoneId,
      kind,
      name,
      model: kind === "player" ? "Web Browser" : "WiiM Ultra",
      host: "192.168.1.10",
      location: "",
      supportsSetNext: true,
      supportsEvents: true,
      hasVolume: true,
      supportsSeek: true,
      sinkProtocols: [],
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

describe("resolveActiveZone", () => {
  const wiim = makeZone("uuid:wiim", "Living Room Wiim", "upnp");
  const xbox = makeZone("uuid:xbox", "XBOX", "upnp");
  const local = makeZone("player:abc123", "Mac Chrome", "player");

  it("returns null when no zones exist", () => {
    expect(resolveActiveZone([], "", local.zoneId)).toBeNull();
  });

  it("defaults to the local browser player when nothing has been selected yet", () => {
    expect(resolveActiveZone([wiim, xbox, local], "", local.zoneId)?.zoneId).toBe(local.zoneId);
  });

  it("remembers and selects the saved UPnP zone over the local browser player", () => {
    expect(resolveActiveZone([xbox, local, wiim], wiim.zoneId, local.zoneId)?.zoneId).toBe(wiim.zoneId);
  });

  it("falls back to the local browser player when the saved zone is temporarily offline, then snaps back", () => {
    // Saved zone missing while SSDP rediscovers it -> falls back to local browser player.
    expect(resolveActiveZone([xbox, local], wiim.zoneId, local.zoneId)?.zoneId).toBe(local.zoneId);
    // Saved zone reappears -> snaps back without losing preference.
    expect(resolveActiveZone([xbox, local, wiim], wiim.zoneId, local.zoneId)?.zoneId).toBe(wiim.zoneId);
  });

  it("never defaults to a network speaker when local player is unavailable and nothing is saved", () => {
    expect(resolveActiveZone([wiim, xbox], "", null)).toBeNull();
  });

  it("never jumps to an arbitrary network speaker while waiting for the local player or when local player is absent", () => {
    // Nothing saved + local player not registered yet -> returns null instead of selecting wiim.
    expect(resolveActiveZone([wiim, xbox], "", null)).toBeNull();
    // Saved local player not registered yet -> returns null instead of selecting wiim.
    expect(resolveActiveZone([wiim, xbox], local.zoneId, null)).toBeNull();
    // Local player registered but SSE zone snapshot hasn't arrived yet -> returns null instead of wiim.
    expect(resolveActiveZone([wiim, xbox], "", local.zoneId)).toBeNull();
    // Saved network speaker offline and local player not in zones -> returns null instead of jumping to xbox.
    expect(resolveActiveZone([xbox], wiim.zoneId, local.zoneId)).toBeNull();
    // Once local browser appears in zones -> selects local immediately.
    expect(resolveActiveZone([wiim, xbox, local], "", local.zoneId)?.zoneId).toBe(local.zoneId);
  });

  it("still selects an explicitly saved online UPnP speaker immediately even while browser player is connecting", () => {
    expect(resolveActiveZone([xbox, wiim], wiim.zoneId, null)?.zoneId).toBe(wiim.zoneId);
  });
});

const makeStorage = () => {
  const store = new Map<string, string>();
  return {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => {
      store.set(k, v);
    },
    removeItem: (k: string) => {
      store.delete(k);
    },
  };
};

describe("player token persistence", () => {

  afterEach(() => {
    selectTacetClient(new TacetClient());
    restoreWindow();
  });

  it("never reuses a player token from another selected server", () => {
    (globalThis as { window?: unknown }).window = { localStorage: makeStorage(), sessionStorage: makeStorage() };
    const first = new TacetClient({ baseUrl: "http://first.local:4320" });
    selectTacetClient(first);
    savePlayerToken("first-token");
    selectTacetClient(new TacetClient({ baseUrl: "http://second.local:4320" }));
    expect(loadPlayerToken()).toBe("");
    selectTacetClient(first);
    expect(loadPlayerToken()).toBe("first-token");
  });

  it("stores the player token in localStorage and migrates any legacy sessionStorage token", () => {
    const localStorage = makeStorage();
    const sessionStorage = makeStorage();
    (globalThis as { window?: unknown }).window = { localStorage, sessionStorage };

    // Legacy tab had token in sessionStorage -> migrates cleanly to localStorage.
    sessionStorage.setItem("tacet.browserPlayerToken", "tok-legacy");
    expect(loadPlayerToken()).toBe("tok-legacy");
    expect(localStorage.getItem("tacet.browserPlayerToken")).toBe("tok-legacy");
    expect(sessionStorage.getItem("tacet.browserPlayerToken")).toBeNull();

    // New writes persist in localStorage so new tabs share the auth token.
    savePlayerToken("tok-fresh");
    expect(localStorage.getItem("tacet.browserPlayerToken")).toBe("tok-fresh");
    expect(loadPlayerToken()).toBe("tok-fresh");

    // Clearing removes from both storages.
    savePlayerToken("");
    expect(loadPlayerToken()).toBe("");
    expect(localStorage.getItem("tacet.browserPlayerToken")).toBeNull();
  });
  it("scopes saved zone preference per server URL so switching servers never inherits a remote speaker", () => {
    const localStorage = makeStorage();
    (globalThis as { window?: unknown }).window = { localStorage, sessionStorage: makeStorage() };

    selectTacetClient(new TacetClient({ baseUrl: "http://nas.local:4320" }));
    saveZoneId("uuid:living-room");
    expect(readSavedZoneId()).toBe("uuid:living-room");

    // Clearing the preference removes the stored key entirely.
    saveZoneId("");
    expect(readSavedZoneId()).toBe("");
    saveZoneId("uuid:living-room");

    selectTacetClient(new TacetClient({ baseUrl: "http://127.0.0.1:4321" }));
    expect(readSavedZoneId()).toBe("");
  });

  it("ignores stale own local zone IDs so desktop fallback never sticks to a dead native endpoint", () => {
    const zones = [
      makeZone("uuid:wiim", "WiiM Ultra"),
      makeZone("openhome:abc-123", "Tacet Desktop"),
      makeZone("player:fallback-1", "Tacet Desktop"),
    ];
    // Saved zone is yesterday's stale desktop OpenHome zone; live fallback is player:fallback-1.
    expect(resolveActiveZone(zones, "openhome:abc-123", "player:fallback-1", ["openhome:abc-123"])?.zoneId).toBe(
      "player:fallback-1",
    );
    // If browser fallback is also off/connecting, returns null (never dead OpenHome or WiiM).
    expect(resolveActiveZone(zones, "openhome:abc-123", null, ["openhome:abc-123"])).toBeNull();
    // Explicitly saved remote speaker is unaffected by local ignoredZoneIds.
    expect(resolveActiveZone(zones, "uuid:wiim", "player:fallback-1", ["openhome:abc-123"])?.zoneId).toBe("uuid:wiim");
  });
});

describe("shouldEnableBrowserPlayer", () => {
  it("defaults to enabled for first-time visitors", () => {
    expect(shouldEnableBrowserPlayer(null)).toBe(true);
    expect(shouldEnableBrowserPlayer("1")).toBe(true);
  });

  it("stays off only when explicitly disabled", () => {
    expect(shouldEnableBrowserPlayer("0")).toBe(false);
  });
});

describe("isRetryableRegistrationError", () => {
  it("retries network and 5xx/retryable API errors, but stops on permanent 4xx or unexpected errors", () => {
    expect(isRetryableRegistrationError(new TypeError("Failed to fetch"))).toBe(true);
    expect(
      isRetryableRegistrationError(new TacetAPIError(503, { code: "UNAVAILABLE", message: "booting", retryable: false })),
    ).toBe(true);
    expect(
      isRetryableRegistrationError(new TacetAPIError(429, { code: "RATE_LIMITED", message: "slow down", retryable: true })),
    ).toBe(true);
    expect(
      isRetryableRegistrationError(new TacetAPIError(403, { code: "CSRF_REJECTED", message: "blocked", retryable: false })),
    ).toBe(false);
    expect(isRetryableRegistrationError(new Error("unexpected bug"))).toBe(false);
  });
});

describe("expectedNativeZoneIds", () => {
  it("matches src/openhome/mod.rs normalization (openhome:<udn>)", () => {
    expect(expectedNativeZoneIds("abc-123")).toEqual(["openhome:abc-123"]);
    expect(expectedNativeZoneIds("uuid:ABC-123")).toEqual(["openhome:abc-123"]);
    expect(expectedNativeZoneIds("  ")).toEqual([]);
  });

  afterEach(() => {
    restoreWindow();
  });

  it("persists and deduplicates observed native zone IDs across rotations", () => {
    const localStorage = makeStorage();
    (globalThis as { window?: unknown }).window = { localStorage, sessionStorage: makeStorage() };

    expect(loadKnownNativeZoneIds()).toEqual([]);
    rememberNativeZoneIds(["openhome:abc-123", "openhome:rotated"]);
    expect(rememberNativeZoneIds(["openhome:abc-123"])).toEqual([
      "openhome:abc-123",
      "openhome:rotated",
    ]);
    expect(loadKnownNativeZoneIds()).toEqual(["openhome:abc-123", "openhome:rotated"]);
  });
});

// ---------------------------------------------------------------------------
// useTacet hook: live connection, zone selection, and playback state via SSE.
// The API client singleton is the external boundary: we spy on it (same style
// as PlaylistView.test.tsx) so no real fetch/EventSource is ever created.
// ---------------------------------------------------------------------------

function makeTrack(id: string, title: string): Track {
  return {
    id,
    source: "local",
    title,
    artist: "Miles Davis",
    album: "Kind of Blue",
    durationSec: 200,
    mime: "audio/flac",
    ext: ".flac",
  };
}

const baseSettings: Settings = {
  streamMode: "relay",
  qobuzMaxQuality: "flac_24_192",
  libraryWatchEnabled: true,
  libraryScanIntervalMin: 60,
};

function makeSnapshot(zones: ZoneSnapshot[], overrides: Partial<SnapshotEvent> = {}): SnapshotEvent {
  return {
    serverTime: "2026-01-01T00:00:00Z",
    zones,
    settings: { ...baseSettings, streamMode: "direct", libraryScanIntervalMin: 30 },
    qobuz: { configured: true, cacheEpoch: "epoch", authenticated: true, maxFormatId: 27, maxQuality: "flac_24_192" },
    library: { configured: true, scanning: false, tracks: 120, albums: 12, etag: "e1" },
    ...overrides,
  };
}

function makePlaybackEvent(zoneId: string, revision: number, overrides: Partial<PlaybackEvent> = {}): PlaybackEvent {
  return {
    zoneId,
    revision,
    state: "playing",
    positionSec: 42,
    positionUpdatedAt: "2026-01-01T00:00:42Z",
    durationSec: 200,
    currentIndex: 0,
    currentItemId: "qi-1",
    currentTrack: makeTrack("t1", "Nardis"),
    gaplessArmed: false,
    eventsActive: true,
    ...overrides,
  };
}

function makeRecommendStatus(loaded: boolean): RecommendStatus {
  return {
    enabled: true,
    variant: "mini",
    approxSizeMb: 12,
    bundleReady: true,
    loaded,
    loading: false,
    downloading: false,
    hasVibe: false,
    hasAcarec: false,
  };
}

describe("useTacet (hook)", () => {
  const LOCAL_ID = "player:local";
  const WIIM_ID = "uuid:wiim";
  const local = makeZone(LOCAL_ID, "Mac Chrome", "player");
  const wiim = makeZone(WIIM_ID, "Living Room WiiM");

  let root: Root;
  let container: HTMLDivElement;
  let queryClient: QueryClient;
  let handlers: EventHandlers;
  let unsubscribe: ReturnType<typeof vi.fn<() => void>>;
  let zoneApi: Record<string, ReturnType<typeof vi.fn>>;
  let state: ReturnType<typeof useTacet> | null;

  function Harness({ options }: { options?: UseTacetOptions | string | null }) {
    state = useTacet(options);
    return null;
  }

  async function render(options?: UseTacetOptions | string | null) {
    await act(async () => {
      root.render(createElement(QueryClientProvider, { client: queryClient }, createElement(Harness, { options })));
    });
  }

  async function emit(fn: () => void) {
    await act(async () => {
      fn();
    });
  }

  async function renderWithZones(options?: UseTacetOptions | string | null) {
    await render(options);
    await emit(() => handlers.onSnapshot?.(makeSnapshot([wiim, local])));
  }

  const zoneById = (id: string) => state!.zones.find((z) => z.zoneId === id)!;

  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    window.localStorage.clear();
    selectTacetClient(new TacetClient());
    queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
    state = null;
    handlers = {};
    unsubscribe = vi.fn<() => void>();
    vi.spyOn(tacetClient, "subscribeEvents").mockImplementation((h) => {
      handlers = h;
      return unsubscribe;
    });
    const ok = makeZone(LOCAL_ID, "Mac Chrome", "player");
    zoneApi = {};
    for (const method of [
      "play",
      "addItems",
      "jump",
      "removeItem",
      "clearQueue",
      "transport",
      "transfer",
      "seek",
      "setVolume",
      "setMute",
      "setQuality",
      "setShuffle",
      "setRepeat",
    ]) {
      zoneApi[method] = vi.fn().mockResolvedValue(ok);
    }
    zoneApi.startRadio = vi.fn().mockResolvedValue({
      zone: ok,
      station: { seedKind: "track", seedLabel: "Nardis Radio", trackCount: 10, sourceCounts: { local: 10 } },
    });
    vi.spyOn(tacetClient, "zone").mockReturnValue(zoneApi as unknown as ReturnType<TacetClient["zone"]>);
    vi.spyOn(tacetClient, "listZones").mockResolvedValue({ zones: [] });
    vi.spyOn(tacetClient, "listSavedRenderers").mockResolvedValue({ savedRenderers: [] });
    vi.spyOn(tacetClient, "discoverZones").mockResolvedValue({ discovered: 0, zones: [] });
    vi.spyOn(tacetClient, "patchSettings").mockImplementation(async (patch) => ({ ...baseSettings, ...patch }));
  });

  afterEach(async () => {
    await act(() => root.unmount());
    container.remove();
    queryClient.clear();
    window.localStorage.clear();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    selectTacetClient(new TacetClient());
  });

  it("uses the stream snapshot on open and fetches only the host-only renderer list", async () => {
    await render();
    await emit(() => handlers.onOpen?.());
    expect(tacetClient.listSavedRenderers).toHaveBeenCalledTimes(1);
    expect(tacetClient.listZones).not.toHaveBeenCalled();
  });

  function delayZoneList() {
    let finish!: (zones: ZoneSnapshot[]) => void;
    vi.mocked(tacetClient.listZones).mockImplementationOnce(() => new Promise((resolve) => {
      finish = (zones) => resolve({ zones });
    }));
    return (zones: ZoneSnapshot[]) => emit(() => finish(zones));
  }

  it("keeps a newer queue revision when a delayed zone resync completes", async () => {
    await render();
    await emit(() => handlers.onSnapshot?.(makeSnapshot([{ ...local, revision: 2 }])));
    const finish = delayZoneList();
    await emit(() => handlers.onResync?.());
    await emit(() => handlers.onQueue?.({ zoneId: LOCAL_ID, revision: 3, currentIndex: -1, items: [] }));
    await finish([local]);
    expect(zoneById(LOCAL_ID).revision).toBe(3);
  });

  it("ignores a pre-reconnect zone GET even when its revisions exceed the reset snapshot", async () => {
    await renderWithZones();
    const finish = delayZoneList();
    await emit(() => handlers.onResync?.());
    await emit(() => handlers.onError?.());
    await emit(() => handlers.onOpen?.());
    await emit(() => handlers.onSnapshot?.(makeSnapshot([local])));
    await finish([{ ...local, revision: 99 }, wiim]);
    expect(state!.zones).toEqual([local]);
  });

  it("aborts pending zone resyncs on supersession and unmount", async () => {
    await render();
    const first = delayZoneList();
    const second = delayZoneList();
    await emit(() => handlers.onResync?.());
    await emit(() => handlers.onResync?.());
    const calls = vi.mocked(tacetClient.listZones).mock.calls;
    expect(calls[0][0]?.signal?.aborted).toBe(true);
    expect(calls[1][0]?.signal?.aborted).toBe(false);
    await act(() => root.unmount());
    expect(calls[1][0]?.signal?.aborted).toBe(true);
    expect(vi.mocked(tacetClient.listSavedRenderers).mock.lastCall?.[0]?.signal?.aborted).toBe(true);
    await first([]);
    await second([]);
  });

  it("reports connecting → live → reconnecting and unsubscribes on unmount", async () => {
    await render();
    expect(state!.connection).toBe("connecting");
    await emit(() => handlers.onOpen?.());
    expect(state!.connection).toBe("live");
    await emit(() => handlers.onError?.());
    expect(state!.connection).toBe("reconnecting");
    await emit(() => handlers.onOpen?.());
    expect(state!.connection).toBe("live");
    expect(unsubscribe).not.toHaveBeenCalled();
    await act(() => root.unmount());
    expect(unsubscribe).toHaveBeenCalledTimes(1);
  });

  it("applies the initial snapshot to zones, settings, statuses, and query caches", async () => {
    const onSnapshotZones = vi.fn();
    const enrichment: EnrichmentStatus = {
      enabled: true,
      running: false,
      totalAlbums: 12,
      matchedAlbums: 8,
      partialAlbums: 1,
      unmatchedAlbums: 2,
      failedAlbums: 1,
      pendingAlbums: 0,
    };
    const recommendations = makeRecommendStatus(false);
    await render({ defaultZoneId: LOCAL_ID, onSnapshotZones });
    await emit(() => handlers.onSnapshot?.(makeSnapshot([wiim, local], { enrichment, recommendations })));

    expect(state!.zones.map((z) => z.zoneId)).toEqual([WIIM_ID, LOCAL_ID]);
    expect(state!.activeZone?.zoneId).toBe(LOCAL_ID);
    expect(state!.settings.streamMode).toBe("direct");
    expect(state!.settings.libraryScanIntervalMin).toBe(30);
    expect(state!.qobuzStatus?.authenticated).toBe(true);
    expect(state!.libraryStatus?.tracks).toBe(120);
    expect(onSnapshotZones).toHaveBeenCalledWith([wiim, local]);
    expect(queryClient.getQueryData(queryKeys.enrichment.status)).toEqual(enrichment);
    expect(queryClient.getQueryData(queryKeys.recommendations.status)).toEqual(recommendations);
  });

  it("prefers the persisted zone over the default local device", async () => {
    window.localStorage.setItem("tacet.selectedZoneId", WIIM_ID);
    await renderWithZones({ defaultZoneId: LOCAL_ID });
    expect(state!.activeZone?.zoneId).toBe(WIIM_ID);
  });

  it("accepts a plain string option as the default zone id", async () => {
    await renderWithZones(LOCAL_ID);
    expect(state!.activeZone?.zoneId).toBe(LOCAL_ID);
  });

  it("skips ignored stale zones when resolving the active device", async () => {
    window.localStorage.setItem("tacet.selectedZoneId", "openhome:stale");
    const stale = makeZone("openhome:stale", "Tacet Desktop");
    await render({ defaultZoneId: LOCAL_ID, ignoredZoneIds: ["openhome:stale"] });
    await emit(() => handlers.onSnapshot?.(makeSnapshot([stale, wiim, local])));
    expect(state!.activeZone?.zoneId).toBe(LOCAL_ID);
  });

  it("selectZone persists the choice and snaps back when a temporarily absent zone returns", async () => {
    await renderWithZones({ defaultZoneId: LOCAL_ID });
    await emit(() => state!.selectZone(WIIM_ID));
    expect(state!.activeZone?.zoneId).toBe(WIIM_ID);
    expect(readSavedZoneId()).toBe(WIIM_ID);

    // Speaker drops off the network: fall back to local without losing the preference.
    await emit(() => handlers.onZonesUpdated?.({ zones: [local] }));
    expect(state!.activeZone?.zoneId).toBe(LOCAL_ID);
    expect(readSavedZoneId()).toBe(WIIM_ID);

    // Speaker rediscovered: snap back automatically.
    await emit(() => handlers.onZonesUpdated?.({ zones: [wiim, local] }));
    expect(state!.activeZone?.zoneId).toBe(WIIM_ID);
  });

  it("updates playback state from events and ignores stale or unknown-zone revisions", async () => {
    await renderWithZones({ defaultZoneId: LOCAL_ID });
    await emit(() => handlers.onPlayback?.(makePlaybackEvent(LOCAL_ID, 2, { radioStreamTrace: "trace-2" })));
    expect(zoneById(LOCAL_ID)).toMatchObject({
      revision: 2,
      state: "playing",
      positionSec: 42,
      currentIndex: 0,
      currentItemId: "qi-1",
      radioStreamTrace: "trace-2",
    });
    expect(zoneById(LOCAL_ID).currentTrack?.title).toBe("Nardis");

    await emit(() => handlers.onPlayback?.(makePlaybackEvent(LOCAL_ID, 1, { state: "paused" })));
    expect(zoneById(LOCAL_ID).state).toBe("playing");

    expect(zoneById(LOCAL_ID).radioStreamTrace).toBe("trace-2");
    await emit(() => handlers.onPlayback?.(makePlaybackEvent(LOCAL_ID, 3)));
    expect(zoneById(LOCAL_ID).radioStreamTrace).toBeUndefined();

    await emit(() => handlers.onPlayback?.(makePlaybackEvent("uuid:ghost", 9)));
    expect(state!.zones.map((z) => z.zoneId)).toEqual([WIIM_ID, LOCAL_ID]);
  });

  it("applies volume events with revision guarding", async () => {
    await renderWithZones({ defaultZoneId: LOCAL_ID });
    await emit(() => handlers.onVolume?.({ zoneId: LOCAL_ID, revision: 2, volume: 80, muted: true }));
    expect(zoneById(LOCAL_ID)).toMatchObject({ revision: 2, volume: 80, muted: true });
    await emit(() => handlers.onVolume?.({ zoneId: LOCAL_ID, revision: 1, volume: 10, muted: false }));
    expect(zoneById(LOCAL_ID)).toMatchObject({ volume: 80, muted: true });
  });

  it("replaces the queue from queue events and ignores stale revisions", async () => {
    await renderWithZones({ defaultZoneId: LOCAL_ID });
    const track = makeTrack("t9", "So What");
    await emit(() =>
      handlers.onQueue?.({
        zoneId: LOCAL_ID,
        revision: 3,
        currentIndex: 0,
        currentItemId: "qi-9",
        currentTrack: track,
        items: [{ itemId: "qi-9", track }],
      }),
    );
    expect(zoneById(LOCAL_ID).revision).toBe(3);
    expect(zoneById(LOCAL_ID).queue).toEqual([{ itemId: "qi-9", track }]);
    expect(zoneById(LOCAL_ID).currentTrack?.title).toBe("So What");

    await emit(() =>
      handlers.onQueue?.({ zoneId: LOCAL_ID, revision: 2, currentIndex: -1, items: [] }),
    );
    expect(zoneById(LOCAL_ID).queue).toHaveLength(1);
  });

  it("keeps newer local revisions on zonesUpdated and drops departed zones", async () => {
    await render();
    await emit(() => handlers.onSnapshot?.(makeSnapshot([{ ...local, revision: 5 }])));
    await emit(() => handlers.onZonesUpdated?.({ zones: [{ ...local, revision: 2 }] }));
    expect(zoneById(LOCAL_ID).revision).toBe(5);

    await emit(() => handlers.onZonesUpdated?.({ zones: [{ ...local, revision: 6 }, wiim] }));
    expect(state!.zones.map((z) => [z.zoneId, z.revision])).toEqual([
      [LOCAL_ID, 6],
      [WIIM_ID, 1],
    ]);

    await emit(() => handlers.onZonesUpdated?.({ zones: [wiim] }));
    expect(state!.zones.map((z) => z.zoneId)).toEqual([WIIM_ID]);
  });

  it("force-replaces zones on a fresh snapshot even when server revisions reset", async () => {
    await render();
    await emit(() => handlers.onSnapshot?.(makeSnapshot([{ ...local, revision: 5 }])));
    // Server restarted: revision counter reset, but the snapshot is authoritative.
    await emit(() => handlers.onSnapshot?.(makeSnapshot([{ ...local, revision: 1 }])));
    expect(zoneById(LOCAL_ID).revision).toBe(1);
  });

  it("resyncs zones from listZones on demand and swallows resync failures", async () => {
    await render();
    await emit(() => handlers.onSnapshot?.(makeSnapshot([{ ...local, revision: 5 }])));
    vi.spyOn(tacetClient, "listZones").mockResolvedValue({ zones: [{ ...local, revision: 1 }] });
    await emit(() => handlers.onResync?.());
    expect(zoneById(LOCAL_ID).revision).toBe(1);

    vi.spyOn(tacetClient, "listZones").mockRejectedValue(new Error("offline"));
    await emit(() => handlers.onResync?.());
    expect(state!.error).toBe("");
    expect(zoneById(LOCAL_ID).revision).toBe(1);
  });

  it("upsertZone ignores older revisions and inserts new zones", async () => {
    await render();
    await emit(() => handlers.onSnapshot?.(makeSnapshot([{ ...local, revision: 5 }])));
    await emit(() => state!.upsertZone({ ...local, revision: 3, state: "playing" }));
    expect(zoneById(LOCAL_ID).revision).toBe(5);
    expect(zoneById(LOCAL_ID).state).toBe("stopped");
    await emit(() => state!.upsertZone(wiim));
    expect(state!.zones.map((z) => z.zoneId)).toEqual([LOCAL_ID, WIIM_ID]);
  });

  it("surfaces zone errors only for the active zone and clears them on demand", async () => {
    await renderWithZones({ defaultZoneId: LOCAL_ID });
    const zoneError = (zoneId: string) => ({
      id: "err-1",
      zoneId,
      error: { code: "RENDERER_LOST", message: "renderer lost", retryable: true },
      occurredAt: "2026-01-01T00:00:00Z",
    });
    await emit(() => handlers.onZoneError?.(zoneError(WIIM_ID)));
    expect(state!.error).toBe("");
    await emit(() => handlers.onZoneError?.(zoneError(LOCAL_ID)));
    expect(state!.error).toBe("renderer lost");
    await emit(() => state!.clearError());
    expect(state!.error).toBe("");
    await emit(() => handlers.onZoneError?.(zoneError(LOCAL_ID)));
    await emit(() => state!.selectZone(WIIM_ID));
    expect(state!.error).toBe("");
  });

  it("applies settings, qobuz, and library status events", async () => {
    await render();
    await emit(() => handlers.onSettingsUpdated?.({ ...baseSettings, streamMode: "direct" }));
    expect(state!.settings.streamMode).toBe("direct");
    await emit(() =>
      handlers.onQobuzStatus?.({ configured: false, authenticated: false, cacheEpoch: "", maxFormatId: 0, maxQuality: "mp3_320" }),
    );
    expect(state!.qobuzStatus?.configured).toBe(false);
    await emit(() =>
      handlers.onLibraryUpdated?.({ configured: true, scanning: true, tracks: 130, albums: 13, etag: "e2" }),
    );
    expect(state!.libraryStatus).toMatchObject({ scanning: true, tracks: 130, etag: "e2" });
  });

  it("mirrors enrichment status events into the query cache", async () => {
    await render();
    const enrichment = { enabled: false, running: true } as EnrichmentStatus;
    await emit(() => handlers.onEnrichmentStatus?.(enrichment));
    expect(queryClient.getQueryData(queryKeys.enrichment.status)).toEqual(enrichment);
  });

  it("patches settings through the client and reflects the server response", async () => {
    await render();
    await act(async () => {
      await state!.setStreamMode("direct");
    });
    expect(tacetClient.patchSettings).toHaveBeenCalledWith({ streamMode: "direct" });
    expect(state!.settings.streamMode).toBe("direct");

    await act(async () => {
      await state!.setLibraryAutoScan({ libraryWatchEnabled: false });
    });
    expect(tacetClient.patchSettings).toHaveBeenCalledWith({ libraryWatchEnabled: false });
    expect(state!.settings.libraryWatchEnabled).toBe(false);
  });

  it("surfaces action failures as error state and clears them on the next success", async () => {
    await render();
    vi.spyOn(tacetClient, "patchSettings").mockRejectedValue(new Error("server said no"));
    await act(async () => {
      await state!.setQobuzMaxQuality("mp3_320");
    });
    expect(state!.error).toBe("server said no");

    vi.spyOn(tacetClient, "patchSettings").mockImplementation(async (patch) => ({ ...baseSettings, ...patch }));
    await act(async () => {
      await state!.setStreamMode("relay");
    });
    expect(state!.error).toBe("");
  });

  it("refuses playback actions with a helpful error when no device is active", async () => {
    await render();
    await act(async () => {
      expect(await state!.playSource({ type: "album", albumId: "a1" })).toBeUndefined();
    });
    expect(state!.error).toBe("No playback device selected — choose a device in the player bar");
    await act(async () => {
      expect(await state!.addSource({ type: "tracks", trackIds: ["t1"] })).toBeUndefined();
      expect(await state!.startRadio("track", "t1")).toBeUndefined();
      expect(await state!.transport("play")).toBeUndefined();
      expect(await state!.seek(10)).toBeUndefined();
    });
    expect(tacetClient.zone).not.toHaveBeenCalled();
  });

  it.each(["play", "addItems"] as const)("refreshes on a %s conflict without replaying the stale selection", async command => {
    await renderWithZones({ defaultZoneId: LOCAL_ID });
    const source = { type: "qobuzPlaylist", playlistId: 7, snapshotRevision: "before" } as const;
    const key = ["qobuz", "playlist", 7];
    queryClient.setQueryData(key, source);
    zoneApi[command].mockRejectedValue(new TacetAPIError(409, { code: "PLAYLIST_CHANGED", message: "changed", retryable: false }));
    await act(async () => {
      if (command === "play") await state!.playSource(source, 3);
      else await state!.addSource(source);
    });
    expect(zoneApi[command]).toHaveBeenCalledTimes(1);
    expect(queryClient.getQueryState(key)?.isInvalidated).toBe(true);
    expect(state!.error).toContain("select again");
  });

  it("plays and enqueues on the active zone and upserts the returned snapshot", async () => {
    await renderWithZones({ defaultZoneId: LOCAL_ID });
    zoneApi.play.mockResolvedValue({ ...local, revision: 2, state: "playing" });
    const source = { type: "album", albumId: "a1" } as const;
    await act(async () => {
      await state!.playSource(source, 3);
    });
    expect(tacetClient.zone).toHaveBeenCalledWith(LOCAL_ID);
    expect(zoneApi.play).toHaveBeenCalledWith(source, 3);
    expect(state!.activeZone).toMatchObject({ revision: 2, state: "playing" });

    zoneApi.addItems.mockResolvedValue({ ...local, revision: 3 });
    await act(async () => {
      await state!.addSource(source);
    });
    expect(zoneApi.addItems).toHaveBeenCalledWith(source, { position: "end", autoplay: true });
    await act(async () => {
      await state!.addSource(source, "next", false);
    });
    expect(zoneApi.addItems).toHaveBeenCalledWith(source, { position: "next", autoplay: false });
    expect(state!.activeZone?.revision).toBe(3);
  });

  it("forwards queue and transport controls to the active zone", async () => {
    await renderWithZones({ defaultZoneId: LOCAL_ID });
    await act(async () => {
      await state!.transport("pause");
      await state!.jumpItem("qi-1");
      await state!.removeItem("qi-2");
      await state!.clearQueue();
      await state!.setMute(true);
      await state!.setShuffle(true);
      await state!.setRepeat("one");
    });
    expect(zoneApi.transport).toHaveBeenCalledWith("pause");
    expect(zoneApi.jump).toHaveBeenCalledWith("qi-1");
    expect(zoneApi.removeItem).toHaveBeenCalledWith("qi-2");
    expect(zoneApi.clearQueue).toHaveBeenCalled();
    expect(zoneApi.setMute).toHaveBeenCalledWith(true);
    expect(zoneApi.setShuffle).toHaveBeenCalledWith(true);
    expect(zoneApi.setRepeat).toHaveBeenCalledWith("one");
  });

  it("shows no error when a transfer leaves the source playing its own newer track", async () => {
    await renderWithZones({ defaultZoneId: LOCAL_ID });
    // The transfer success path refetches zones as a safety net; return real zones.
    vi.spyOn(tacetClient, "listZones").mockResolvedValue({ zones: [wiim, local] });
    zoneApi.transfer.mockResolvedValue({
      zone: wiim,
      fromZoneId: LOCAL_ID,
      toZoneId: WIIM_ID,
      sourceStopped: false,
      sourceMovedOn: true,
    });
    await act(async () => {
      expect(await state!.transferTo(WIIM_ID)).toBe(true);
    });
    expect(zoneApi.transfer).toHaveBeenCalledWith(WIIM_ID);
    expect(state!.error).toBe("");
    expect(state!.activeZone?.zoneId).toBe(WIIM_ID);
  });

  it("raises an error when a transfer genuinely fails to stop the previous device", async () => {
    await renderWithZones({ defaultZoneId: LOCAL_ID });
    zoneApi.transfer.mockResolvedValue({
      zone: wiim,
      fromZoneId: LOCAL_ID,
      toZoneId: WIIM_ID,
      sourceStopped: false,
    });
    await act(async () => {
      await state!.transferTo(WIIM_ID);
    });
    expect(state!.error).toBe("Playback moved, but the previous device could not be stopped.");
  });

  it("clamps and rounds seek and volume targets", async () => {
    await renderWithZones({ defaultZoneId: LOCAL_ID });
    await act(async () => {
      await state!.seek(-4.6);
      await state!.setVolume(150);
    });
    expect(zoneApi.seek).toHaveBeenCalledWith(0);
    expect(zoneApi.setVolume).toHaveBeenCalledWith(100);
    await act(async () => {
      await state!.seek(12.6);
      await state!.setVolume(-2);
    });
    expect(zoneApi.seek).toHaveBeenCalledWith(13);
    expect(zoneApi.setVolume).toHaveBeenCalledWith(0);
    await act(async () => {
      await state!.setVolume(33.4);
    });
    expect(zoneApi.setVolume).toHaveBeenCalledWith(33);
  });

  it("sets quality on an explicit zone even without an active selection", async () => {
    await render();
    await act(async () => {
      await state!.setZoneQuality(WIIM_ID, "opus_128");
    });
    expect(tacetClient.zone).toHaveBeenCalledWith(WIIM_ID);
    expect(zoneApi.setQuality).toHaveBeenCalledWith("opus_128");
  });

  it("startRadio exposes a loading key, ignores concurrent starts, and clears on completion", async () => {
    await renderWithZones({ defaultZoneId: LOCAL_ID });
    let resolveRadio!: (value: unknown) => void;
    zoneApi.startRadio.mockImplementation(() => new Promise((resolve) => {
      resolveRadio = resolve;
    }));

    let first!: Promise<unknown>;
    await act(async () => {
      first = state!.startRadio("track", "t1", { keySuffix: "x", candidateAlbumIds: ["a1"] }) as Promise<unknown>;
    });
    expect(state!.radioLoadingKey).toBe("track:t1:x");
    expect(zoneApi.startRadio).toHaveBeenCalledWith({ kind: "track", id: "t1", candidateAlbumIds: ["a1"] });

    let second!: Promise<unknown>;
    await act(async () => {
      second = state!.startRadio("track", "t2") as Promise<unknown>;
    });
    expect(zoneApi.startRadio).toHaveBeenCalledTimes(1);
    expect(await second).toBeUndefined();

    await act(async () => {
      resolveRadio({
        zone: { ...local, revision: 2 },
        station: { seedKind: "track", seedLabel: "Nardis Radio", trackCount: 10, sourceCounts: {} },
      });
      await first;
    });
    expect(state!.radioLoadingKey).toBeNull();
    expect(state!.activeZone?.revision).toBe(2);
  });

  it("clears the radio loading key early when a queue event passes the start revision", async () => {
    await renderWithZones({ defaultZoneId: LOCAL_ID });
    let resolveRadio!: (value: unknown) => void;
    zoneApi.startRadio.mockImplementation(() => new Promise((resolve) => {
      resolveRadio = resolve;
    }));
    let pending!: Promise<unknown>;
    await act(async () => {
      pending = state!.startRadio("track", "t1") as Promise<unknown>;
    });
    expect(state!.radioLoadingKey).toBe("track:t1");

    // Same revision as at start: not proof the radio queue landed yet.
    await emit(() => handlers.onQueue?.({ zoneId: LOCAL_ID, revision: 1, currentIndex: 0, items: [] }));
    expect(state!.radioLoadingKey).toBe("track:t1");
    // Newer revision on the active zone: the radio queue has landed.
    await emit(() => handlers.onQueue?.({ zoneId: LOCAL_ID, revision: 2, currentIndex: 0, items: [] }));
    expect(state!.radioLoadingKey).toBeNull();

    await act(async () => {
      resolveRadio({
        zone: { ...local, revision: 3 },
        station: { seedKind: "track", seedLabel: "s", trackCount: 1, sourceCounts: {} },
      });
      await pending;
    });
    expect(state!.radioLoadingKey).toBeNull();
  });

  it("startRadio failure surfaces the error and clears the loading key", async () => {
    await renderWithZones({ defaultZoneId: LOCAL_ID });
    zoneApi.startRadio.mockRejectedValue(new Error("radio failed"));
    await act(async () => {
      await state!.startRadio("track", "t1");
    });
    expect(state!.error).toBe("radio failed");
    expect(state!.radioLoadingKey).toBeNull();
    // A subsequent start is allowed once the previous one finished.
    zoneApi.startRadio.mockResolvedValue({
      zone: local,
      station: { seedKind: "track", seedLabel: "s", trackCount: 1, sourceCounts: {} },
    });
    await act(async () => {
      await state!.startRadio("track", "t2");
    });
    expect(zoneApi.startRadio).toHaveBeenCalledTimes(2);
  });

  it("exposes discovering while discovery runs and adopts discovered zones", async () => {
    let resolveDiscovery!: (value: DiscoverZonesResponse) => void;
    vi.spyOn(tacetClient, "discoverZones").mockImplementation(() => new Promise((resolve) => {
      resolveDiscovery = resolve;
    }));
    await render();
    let pending!: Promise<unknown>;
    await act(async () => {
      pending = state!.discoverZones();
    });
    expect(state!.discovering).toBe(true);
    await act(async () => {
      resolveDiscovery({ discovered: 1, zones: [wiim] });
      await pending;
    });
    expect(state!.discovering).toBe(false);
    expect(state!.zones.map((z) => z.zoneId)).toEqual([WIIM_ID]);
  });

  it("connectZone selects and persists the new zone; failures return false with an error", async () => {
    await renderWithZones({ defaultZoneId: LOCAL_ID });
    vi.spyOn(tacetClient, "connectZone").mockResolvedValue({ zone: wiim, zones: [wiim, local] });
    let ok!: boolean;
    await act(async () => {
      ok = await state!.connectZone("http://192.168.1.50:49152/");
    });
    expect(ok).toBe(true);
    expect(state!.activeZone?.zoneId).toBe(WIIM_ID);
    expect(readSavedZoneId()).toBe(WIIM_ID);

    vi.spyOn(tacetClient, "connectZone").mockRejectedValue(new Error("unreachable"));
    await act(async () => {
      ok = await state!.connectZone("http://192.168.1.99:49152/");
    });
    expect(ok).toBe(false);
    expect(state!.error).toBe("unreachable");
  });

  it("replaces the selected zone only when it matches, persisting the swap", async () => {
    const newLocal = makeZone("player:new", "Mac Chrome", "player");
    await render({ defaultZoneId: LOCAL_ID });
    await emit(() => handlers.onSnapshot?.(makeSnapshot([wiim, local, newLocal])));
    await emit(() => state!.selectZone(WIIM_ID));

    await emit(() => state!.replaceSelectedZoneIfMatches(LOCAL_ID, "player:new"));
    expect(state!.activeZone?.zoneId).toBe(WIIM_ID);
    expect(readSavedZoneId()).toBe(WIIM_ID);

    await emit(() => state!.replaceSelectedZoneIfMatches(WIIM_ID, "player:new"));
    expect(state!.activeZone?.zoneId).toBe("player:new");
    expect(readSavedZoneId()).toBe("player:new");
  });

  it("invalidates playlist caches on playlist events and removes deleted details", async () => {
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");
    const remove = vi.spyOn(queryClient, "removeQueries");
    await render();
    await emit(() => handlers.onPlaylistsUpdated?.({ playlistId: "p1" }));
    expect(invalidate).toHaveBeenCalledWith({ queryKey: queryKeys.playlists.list() });
    expect(invalidate).toHaveBeenCalledWith({ queryKey: queryKeys.playlists.detail("p1") });

    await emit(() => handlers.onPlaylistsUpdated?.({ playlistId: "p2", deleted: true }));
    expect(remove).toHaveBeenCalledWith({ queryKey: queryKeys.playlists.detail("p2") });

    await emit(() => handlers.onPlaylistsUpdated?.(undefined as unknown as PlaylistsUpdatedEvent));
    expect(invalidate).toHaveBeenCalledWith({ queryKey: queryKeys.playlists.all });
  });

  it("targets Home updates and fences pending first reads without touching live feeds", async () => {
    await render();
    const popular = queryKeys.popularReleases("popular", "epoch");
    const picks = queryKeys.dailyPicks(24);
    const unrelated = [queryKeys.recentReleases("new", "epoch"), queryKeys.mixes.list(), queryKeys.library.history(10)];
    for (const key of [popular, ...unrelated]) queryClient.setQueryData(key, []);
    let finish!: (items: string[]) => void;
    const pending = queryClient.fetchQuery({
      queryKey: picks, queryFn: () => new Promise<string[]>(resolve => { finish = resolve; }),
    }).catch(() => undefined);
    await emit(() => handlers.onHomeUpdated?.({ sections: ["popular", "daily-picks", "unknown"] }));
    finish([]);
    await pending;
    expect(queryClient.getQueryData(picks)).toBeUndefined();
    expect(queryClient.getQueryState(popular)?.isInvalidated).toBe(true);
    for (const key of unrelated) expect(queryClient.getQueryState(key)?.isInvalidated).toBe(false);
  });

  it("drops mix details and shelves across rejection, engine changes, resync and reconnect", async () => {
    await render();
    const status = { ...makeSnapshot([]).qobuz, authenticated: true, cacheEpoch: "same", authGen: 3 };
    const ready = makeRecommendStatus(true);
    await emit(() => handlers.onSnapshot?.(makeSnapshot([], { qobuz: status, recommendations: ready })));
    const keys = [queryKeys.mixes.detail("one"), queryKeys.mixes.list(), queryKeys.dailyPicks(6), queryKeys.home(null)];
    for (const change of [
      () => handlers.onQobuzStatus?.({ ...status, authenticated: false }),
      () => handlers.onRecommendationsStatus?.({ ...ready, modelVersion: "next" }),
      () => handlers.onRecommendationsStatus?.({ ...ready, enabled: false }),
      () => handlers.onResync?.(),
      () => { handlers.onError?.(); handlers.onOpen?.(); },
    ]) {
      for (const key of keys) queryClient.setQueryData(key, ["old"]);
      await emit(change);
      for (const key of keys) expect(queryClient.getQueryData(key)).toBeUndefined();
    }
  });

  it.each(["snapshot", "status"])("refreshes Home once on a first ready %s", async (source) => {
    await render();
    const personalized = [
      queryKeys.dailyPicks(8),
      queryKeys.dailyPicks(20),
      queryKeys.recentReleases("/api/v2/releases/for-you?limit=12"),
      queryKeys.popularReleases("/api/v2/releases/popular?limit=12"),
      queryKeys.mixes.list(),
    ];
    const unrelated = queryKeys.library.history(10);
    for (const key of [...personalized, unrelated]) queryClient.setQueryData(key, []);
    const ready = makeRecommendStatus(true);
    const snapshot = () => handlers.onSnapshot?.(makeSnapshot([], { recommendations: ready }));
    await emit(source === "snapshot" ? snapshot : () => handlers.onRecommendationsStatus?.(ready));
    for (const key of personalized) expect(queryClient.getQueryState(key)?.isInvalidated).toBe(true);
    expect(queryClient.getQueryState(unrelated)?.isInvalidated).toBe(false);

    const invalidate = vi.spyOn(queryClient, "invalidateQueries");
    await emit(snapshot);
    await emit(() => handlers.onRecommendationsStatus?.({ ...ready, approxSizeMb: 13 }));
    expect(invalidate).not.toHaveBeenCalled();
  });

  it("does not cache an in-flight cold shelf response after readiness changes", async () => {
    await render();
    const key = queryKeys.mixes.list();
    let complete!: (value: string[]) => void;
    const pending = queryClient.fetchQuery({
      queryKey: key, queryFn: () => new Promise<string[]>((resolve) => { complete = resolve; }),
    }).catch(() => undefined);
    await emit(() => handlers.onRecommendationsStatus?.(makeRecommendStatus(true)));
    complete([]);
    await pending;
    expect(queryClient.getQueryData(key)).toBeUndefined();
  });

  it("refreshes Home when a reconnect snapshot reveals a new taste profile", async () => {
    await render();
    const ready = makeRecommendStatus(true);
    await emit(() => handlers.onRecommendationsStatus?.(ready));
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");
    const keys = [queryKeys.dailyPicks(24), queryKeys.popularReleases("popular"), queryKeys.mixes.detail("1")];
    for (const key of keys) queryClient.setQueryData(key, []);
    const tasteProfile = { itemCount: 4, clusters: [{ weight: 1, itemCount: 4, topGenres: [] }] };
    await emit(() => handlers.onSnapshot?.(makeSnapshot([], { recommendations: { ...ready, tasteProfile } })));
    for (const key of keys) expect(queryClient.getQueryData(key)).toBeUndefined();
    invalidate.mockClear();
    await emit(() => handlers.onRecommendationsStatus?.({ ...ready, tasteProfile: { ...tasteProfile, itemCount: 5 } }));
    expect(invalidate).not.toHaveBeenCalled();
  });

  it("invalidates discover and recommendation feeds only when the engine key changes", async () => {
    await render();
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");
    // A cold first status establishes the baseline without refetching.
    await emit(() => handlers.onRecommendationsStatus?.(makeRecommendStatus(false)));
    expect(invalidate).not.toHaveBeenCalled();

    await emit(() => handlers.onSnapshot?.(makeSnapshot([], { recommendations: makeRecommendStatus(false) })));
    invalidate.mockClear();
    // Same engine key: nothing to refresh.
    await emit(() => handlers.onRecommendationsStatus?.(makeRecommendStatus(false)));
    expect(invalidate).not.toHaveBeenCalled();
    // Engine finished loading: refresh recommendation-driven feeds.
    queryClient.setQueryData(queryKeys.dailyPicks(6), []);
    await emit(() => handlers.onRecommendationsStatus?.(makeRecommendStatus(true)));
    expect(queryClient.getQueryData(queryKeys.dailyPicks(6))).toBeUndefined();
    expect(invalidate).toHaveBeenCalledWith({ queryKey: queryKeys.discover.all });
    expect(invalidate).toHaveBeenCalledWith({ queryKey: ["playlists", "suggestions"] });
    expect(queryClient.getQueryData(queryKeys.recommendations.status)).toEqual(makeRecommendStatus(true));
  });

  it("tolerates unavailable localStorage when reading or saving the zone preference", async () => {
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("storage blocked");
    });
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("storage blocked");
    });
    expect(readSavedZoneId()).toBe("");
    expect(() => saveZoneId(WIIM_ID)).not.toThrow();
    await renderWithZones({ defaultZoneId: LOCAL_ID });
    expect(state!.activeZone?.zoneId).toBe(LOCAL_ID);
    await emit(() => state!.selectZone(WIIM_ID));
    expect(state!.activeZone?.zoneId).toBe(WIIM_ID);
  });

  it("tracks the server clock offset from snapshot and playback serverTime", async () => {
    await render();
    expect(state!.getClockOffsetMs()).toBe(0);
    vi.useFakeTimers({ toFake: ["Date"] });
    try {
      vi.setSystemTime(new Date("2026-01-01T00:00:10Z"));
      await emit(() => handlers.onSnapshot?.(makeSnapshot([], { serverTime: "2026-01-01T00:00:05Z" })));
      expect(state!.getClockOffsetMs()).toBe(5000);
      vi.setSystemTime(new Date("2026-01-01T00:00:20Z"));
      await emit(() =>
        handlers.onPlayback?.(makePlaybackEvent(LOCAL_ID, 2, { serverTime: "2026-01-01T00:00:18Z" })),
      );
      expect(state!.getClockOffsetMs()).toBe(2000);
    } finally {
      vi.useRealTimers();
    }
  });
});
