import { afterEach, describe, expect, it } from "vitest";
import type { ZoneSnapshot } from "../api/types";
import { selectTacetClient, TacetAPIError, TacetClient } from "../api/client";
import {
  isRetryableRegistrationError,
  loadPlayerToken,
  savePlayerToken,
  shouldEnableBrowserPlayer,
} from "./useBrowserPlayer";
import { loadKnownNativeZoneIds, rememberNativeZoneIds } from "../lib/nativeAudio";
import { expectedNativeZoneIds } from "./useNativePlayer";
import { readSavedZoneId, resolveActiveZone, saveZoneId } from "./useTacet";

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
    delete (globalThis as { window?: unknown }).window;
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
    expect(expectedNativeZoneIds("abc-123")).toEqual(["openhome:abc-123", "uuid:abc-123"]);
    expect(expectedNativeZoneIds("uuid:ABC-123")).toEqual([
      "openhome:abc-123",
      "openhome:ABC-123",
      "uuid:abc-123",
      "uuid:ABC-123",
    ]);
    expect(expectedNativeZoneIds("  ")).toEqual([]);
  });

  afterEach(() => {
    delete (globalThis as { window?: unknown }).window;
  });

  it("persists and deduplicates observed native zone IDs (including derived UPnP UDN)", () => {
    const localStorage = makeStorage();
    (globalThis as { window?: unknown }).window = { localStorage, sessionStorage: makeStorage() };

    expect(loadKnownNativeZoneIds()).toEqual([]);
    rememberNativeZoneIds(["openhome:abc-123", "uuid:v5-derived"]);
    expect(rememberNativeZoneIds(["openhome:abc-123"])).toEqual(["openhome:abc-123", "uuid:v5-derived"]);
    expect(loadKnownNativeZoneIds()).toEqual(["openhome:abc-123", "uuid:v5-derived"]);
  });
});
