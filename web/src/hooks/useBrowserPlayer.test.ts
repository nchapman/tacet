// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { tacetClient, TacetAPIError, type TacetClient } from "@/api/client";
import type { PlayerCommand, PlayerRegistration, ZoneSnapshot } from "@/api/types";
import { defaultBrowserPlayerName } from "@/player/browserPlayer";
import {
  useBrowserPlayer,
  type BrowserPlayerController,
  type UseBrowserPlayerOptions,
} from "./useBrowserPlayer";

// The API client singleton is the external boundary (spied below); the real
// BrowserAudioEngine runs against stubbed HTMLMediaElement playback methods so
// no real audio hardware or network is touched.

const ENABLED_KEY = "tacet.browserPlayerEnabled";
const TOKEN_KEY = "tacet.browserPlayerToken";
const ID_KEY = "tacet.browserPlayerId";
const NAME_KEY = "tacet.browserPlayerName";

function registration(zoneId: string, token: string): PlayerRegistration {
  return {
    zoneId,
    token,
    renderer: {
      id: zoneId,
      kind: "player",
      name: "Browser",
      location: "",
      host: "127.0.0.1",
      hasVolume: true,
      supportsSetNext: true,
      supportsSeek: true,
      supportsEvents: true,
    },
  };
}

function makeZone(zoneId: string): ZoneSnapshot {
  return {
    zoneId,
    revision: 1,
    renderer: registration(zoneId, "").renderer,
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

function setUriCommand(id: string): PlayerCommand {
  return {
    id,
    type: "set_uri",
    media: {
      id: "local:t1",
      url: "/media/local/local:t1.flac",
      title: "Track 1",
      artist: "Artist",
      album: "Album",
      mime: "audio/flac",
      durationSec: 180,
    },
  };
}

type CommandHandlers = Parameters<TacetClient["subscribePlayerCommands"]>[1];

describe("useBrowserPlayer (hook)", () => {
  let root: Root;
  let container: HTMLDivElement;
  let state: BrowserPlayerController | null;
  let cmdHandlers: CommandHandlers;
  let unsub: ReturnType<typeof vi.fn<() => void>>;
  let playCalls: number;
  let zoneApi: { transport: ReturnType<typeof vi.fn>; seek: ReturnType<typeof vi.fn> };
  let onZoneRegistered: ReturnType<typeof vi.fn<(zoneId: string) => void>>;
  let onZoneRotated: ReturnType<typeof vi.fn<(previousZoneId: string, nextZoneId: string) => void>>;

  function Harness({ options }: { options?: UseBrowserPlayerOptions }) {
    state = useBrowserPlayer(options);
    return null;
  }

  async function render(options?: UseBrowserPlayerOptions) {
    await act(async () => {
      root.render(createElement(Harness, { options }));
    });
  }

  async function connectSession() {
    await act(async () => {
      cmdHandlers.onConnected?.({ zoneId: state!.zoneId!, streamId: 1 });
    });
  }

  async function sendCommand(cmd: PlayerCommand) {
    await act(async () => {
      cmdHandlers.onCommand?.(cmd);
    });
  }

  function mockRegister(zoneId = "player:abc", token = "tok-1") {
    return vi.spyOn(tacetClient, "registerPlayer").mockResolvedValue(registration(zoneId, token));
  }

  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    vi.useFakeTimers();
    vi.setSystemTime(Date.parse("2026-01-01T00:00:00Z"));
    window.localStorage.clear();
    window.sessionStorage.clear();
    playCalls = 0;
    vi.spyOn(HTMLMediaElement.prototype, "play").mockImplementation(() => {
      playCalls++;
      return Promise.resolve();
    });
    vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
    vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(() => {});

    cmdHandlers = {};
    unsub = vi.fn<() => void>();
    vi.spyOn(tacetClient, "subscribePlayerCommands").mockImplementation((_zoneId, handlers) => {
      cmdHandlers = handlers;
      return unsub;
    });
    mockRegister();
    vi.spyOn(tacetClient, "unregisterPlayer").mockResolvedValue({ unregistered: true, zoneId: "player:abc" });
    vi.spyOn(tacetClient, "updatePlayer").mockResolvedValue({
      zoneId: "player:abc",
      renderer: registration("player:abc", "").renderer,
    });
    vi.spyOn(tacetClient, "reportPlayerState").mockResolvedValue(undefined);
    zoneApi = {
      transport: vi.fn().mockResolvedValue(makeZone("player:abc")),
      seek: vi.fn().mockResolvedValue(makeZone("player:abc")),
    };
    vi.spyOn(tacetClient, "zone").mockReturnValue(zoneApi as unknown as ReturnType<TacetClient["zone"]>);
    onZoneRegistered = vi.fn<(zoneId: string) => void>();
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
    window.sessionStorage.clear();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it("auto-registers on mount, persists the token, and reaches connected on SSE open", async () => {
    await render();
    expect(state!.enabled).toBe(true);
    expect(state!.status).toBe("connecting");
    expect(tacetClient.registerPlayer).toHaveBeenCalledWith(
      expect.objectContaining({
        playerId: expect.any(String),
        name: defaultBrowserPlayerName(),
        model: "Web Browser",
        preferRelativeMedia: true,
        qobuzDelivery: "force",
      }),
      undefined,
    );
    expect(state!.zoneId).toBe("player:abc");
    expect(state!.expectedZoneId).toBe("player:abc");
    expect(window.localStorage.getItem(TOKEN_KEY)).toBe("tok-1");
    expect(window.localStorage.getItem(ID_KEY)).toBeTruthy();

    await connectSession();
    expect(state!.status).toBe("connected");
    expect(state!.error).toBeNull();

    // First user gesture unlocks the audio elements for later remote Play.
    const before = playCalls;
    await act(async () => {
      window.dispatchEvent(new Event("pointerdown"));
    });
    expect(playCalls).toBeGreaterThan(before);
  });

  it("stays off when the user explicitly disabled the browser player", async () => {
    window.localStorage.setItem(ENABLED_KEY, "0");
    await render();
    expect(state!.enabled).toBe(false);
    expect(state!.status).toBe("off");
    expect(tacetClient.registerPlayer).not.toHaveBeenCalled();
  });

  it("enable() unlocks audio inside the gesture and selects the freshly registered zone", async () => {
    window.localStorage.setItem(ENABLED_KEY, "0");
    await render({ onZoneRegistered });
    expect(tacetClient.registerPlayer).not.toHaveBeenCalled();

    await act(async () => {
      const zoneId = await state!.enable();
      expect(zoneId).toBe("player:abc");
    });
    expect(playCalls).toBeGreaterThanOrEqual(2); // both <audio> elements unlocked
    expect(onZoneRegistered).toHaveBeenCalledWith("player:abc");
    expect(window.localStorage.getItem(ENABLED_KEY)).toBe("1");
    expect(state!.enabled).toBe(true);
  });

  it("enable(false) registers without changing the selected zone", async () => {
    window.localStorage.setItem(ENABLED_KEY, "0");
    await render({ onZoneRegistered });
    await act(async () => {
      await state!.enable(false);
    });
    expect(tacetClient.registerPlayer).toHaveBeenCalled();
    expect(onZoneRegistered).not.toHaveBeenCalled();
  });

  it("disable() unregisters the zone, clears the token, and persists the off preference", async () => {
    await render();
    await connectSession();
    await act(async () => {
      await state!.disable();
    });
    expect(tacetClient.unregisterPlayer).toHaveBeenCalledWith("player:abc", "tok-1");
    expect(unsub).toHaveBeenCalled();
    expect(state!.enabled).toBe(false);
    expect(state!.status).toBe("off");
    expect(state!.zoneId).toBeNull();
    expect(window.localStorage.getItem(ENABLED_KEY)).toBe("0");
    expect(window.localStorage.getItem(TOKEN_KEY)).toBeNull();
  });

  it("rename trims and persists the name, updates the server, and ignores blank names", async () => {
    await render();
    await connectSession();
    await act(async () => {
      await state!.rename("  Night Shift  ");
    });
    expect(state!.name).toBe("Night Shift");
    expect(window.localStorage.getItem(NAME_KEY)).toBe("Night Shift");
    expect(tacetClient.updatePlayer).toHaveBeenCalledWith("player:abc", { name: "Night Shift" }, "tok-1");

    await act(async () => {
      await state!.rename("   ");
    });
    expect(state!.name).toBe("Night Shift");
    expect(tacetClient.updatePlayer).toHaveBeenCalledTimes(1);
  });

  it("rename while disabled only updates the local name", async () => {
    window.localStorage.setItem(ENABLED_KEY, "0");
    await render();
    await act(async () => {
      await state!.rename("Offline Name");
    });
    expect(state!.name).toBe("Offline Name");
    expect(tacetClient.updatePlayer).not.toHaveBeenCalled();
  });

  it("forwards engine command acks to the server with the session token", async () => {
    await render();
    await connectSession();
    await sendCommand(setUriCommand("cmd_1"));
    expect(tacetClient.reportPlayerState).toHaveBeenCalledWith(
      "player:abc",
      expect.objectContaining({ streamId: 1, cmdId: "cmd_1", ok: true, state: "buffering" }),
      "tok-1",
    );
    await sendCommand({ id: "cmd_2", type: "play" });
    expect(tacetClient.reportPlayerState).toHaveBeenCalledWith(
      "player:abc",
      expect.objectContaining({ cmdId: "cmd_2", ok: true, state: "playing" }),
      "tok-1",
    );
  });

  it("never retags a late play ack on EventSource reconnect", async () => {
    await render();
    await sendCommand(setUriCommand("before"));
    expect(tacetClient.reportPlayerState).not.toHaveBeenCalled();
    await connectSession();
    await sendCommand(setUriCommand("first"));
    let finish!: () => void;
    vi.mocked(HTMLMediaElement.prototype.play).mockImplementationOnce(
      () => new Promise<void>((resolve) => {
        finish = resolve;
      }),
    );
    await sendCommand({ id: "pending", type: "play" });
    await act(async () => {
      cmdHandlers.onError?.();
      cmdHandlers.onConnected?.({ zoneId: "player:abc", streamId: 2 });
      finish();
    });
    await sendCommand(setUriCommand("second"));
    expect(tacetClient.reportPlayerState).toHaveBeenCalledTimes(2);
    expect(tacetClient.reportPlayerState).toHaveBeenLastCalledWith(
      "player:abc",
      expect.objectContaining({ streamId: 2, cmdId: "second" }),
      "tok-1",
    );
  });

  it("routes OS media session actions through the zone transport API", async () => {
    const handlers = new Map<string, ((details: { seekTime?: number }) => void) | null>();
    Object.defineProperty(window.navigator, "mediaSession", {
      configurable: true,
      value: {
        metadata: null,
        playbackState: "none",
        setActionHandler: (action: string, handler: ((details: { seekTime?: number }) => void) | null) => {
          handlers.set(action, handler);
        },
      },
    });
    vi.stubGlobal(
      "MediaMetadata",
      class {
        constructor(public init: unknown) {}
      },
    );
    try {
      await render();
      await connectSession();
      await act(async () => {
        handlers.get("play")!({});
        handlers.get("pause")!({});
        handlers.get("previoustrack")!({});
        handlers.get("nexttrack")!({});
        handlers.get("seekto")!({ seekTime: 42 });
      });
      expect(zoneApi.transport).toHaveBeenCalledWith("play");
      expect(zoneApi.transport).toHaveBeenCalledWith("pause");
      expect(zoneApi.transport).toHaveBeenCalledWith("prev");
      expect(zoneApi.transport).toHaveBeenCalledWith("next");
      expect(zoneApi.seek).toHaveBeenCalledWith(42);
    } finally {
      delete (window.navigator as { mediaSession?: unknown }).mediaSession;
    }
  });

  it("retries transient registration failures with backoff and recovers", async () => {
    vi.spyOn(tacetClient, "registerPlayer")
      .mockRejectedValueOnce(new TacetAPIError(503, { code: "UNAVAILABLE", message: "booting", retryable: false }))
      .mockRejectedValueOnce(new TypeError("Failed to fetch"))
      .mockResolvedValue(registration("player:abc", "tok-1"));
    await render();
    expect(state!.status).toBe("reconnecting");
    expect(state!.error).toBe("booting");
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(1);

    await act(async () => {
      vi.advanceTimersByTime(500);
    });
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(2);
    expect(state!.status).toBe("reconnecting");

    await act(async () => {
      vi.advanceTimersByTime(1000);
    });
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(3);
    await connectSession();
    expect(state!.status).toBe("connected");
    expect(state!.error).toBeNull();
  });

  it("stops on permanent registration errors without retrying", async () => {
    vi.spyOn(tacetClient, "registerPlayer").mockRejectedValue(
      new TacetAPIError(403, { code: "CSRF_REJECTED", message: "blocked", retryable: false }),
    );
    await render();
    expect(state!.status).toBe("off");
    expect(state!.enabled).toBe(false);
    expect(state!.error).toBe("blocked");
    await act(async () => {
      vi.advanceTimersByTime(60000);
    });
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(1);
  });

  it("recovers via syncWithServerZones after the retry budget ran out during an outage", async () => {
    const register = vi
      .spyOn(tacetClient, "registerPlayer")
      .mockRejectedValue(new TacetAPIError(503, { code: "UNAVAILABLE", message: "down", retryable: false }));
    const setToken = vi.spyOn(tacetClient, "setPlayerToken");
    await render();
    // Exhaust the budget: initial attempt + 6 retries (500/1000/2000/4000/4000/4000ms).
    for (const delay of [500, 1000, 2000, 4000, 4000, 4000]) {
      await act(async () => {
        vi.advanceTimersByTime(delay);
      });
    }
    expect(register).toHaveBeenCalledTimes(7);
    expect(state!.status).toBe("off");
    expect(state!.enabled).toBe(false);
    // The off-transition must clear the ambient token, like every other teardown path.
    expect(setToken).toHaveBeenLastCalledWith("");

    // Fresh SSE snapshot too soon after the last attempt: still rate-limited.
    await act(async () => {
      state!.syncWithServerZones!(new Set());
    });
    expect(register).toHaveBeenCalledTimes(7);

    register.mockResolvedValue(registration("player:abc", "tok-2"));
    await act(async () => {
      vi.advanceTimersByTime(5000);
    });
    await act(async () => {
      state!.syncWithServerZones!(new Set());
    });
    expect(register).toHaveBeenCalledTimes(8);
    expect(state!.enabled).toBe(true);
    // Recovery re-seeds the freshly issued token onto the client.
    expect(setToken).toHaveBeenLastCalledWith("tok-2");
    await connectSession();
    expect(state!.status).toBe("connected");
  });

  it("rotates the playerId and retries once when the server rejects a stale token with 401", async () => {
    window.localStorage.setItem(ID_KEY, "oldpid");
    window.localStorage.setItem(TOKEN_KEY, "stale-token");
    const register = vi
      .spyOn(tacetClient, "registerPlayer")
      .mockRejectedValueOnce(new TacetAPIError(401, { code: "UNAUTHORIZED", message: "bad token", retryable: false }))
      .mockResolvedValue(registration("player:newpid", "tok-fresh"));
    await render({ onZoneRotated });

    expect(register).toHaveBeenCalledTimes(2);
    expect(register.mock.calls[0][0].playerId).toBe("oldpid");
    expect(register.mock.calls[0][1]).toBe("stale-token");
    expect(register.mock.calls[1][1]).toBeUndefined();
    expect(register.mock.calls[1][0].playerId).not.toBe("oldpid");
    expect(window.localStorage.getItem(ID_KEY)).toBe(register.mock.calls[1][0].playerId);
    expect(onZoneRotated).toHaveBeenCalledWith("player:oldpid", "player:newpid");
    expect(state!.zoneId).toBe("player:newpid");
    expect(window.localStorage.getItem(TOKEN_KEY)).toBe("tok-fresh");
  });

  it("re-registers after an SSE error and resets the backoff once reopened", async () => {
    await render();
    await connectSession();
    await act(async () => {
      cmdHandlers.onError?.();
    });
    expect(state!.status).toBe("reconnecting");
    await act(async () => {
      vi.advanceTimersByTime(500);
    });
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(2);
    await connectSession();
    expect(state!.status).toBe("connected");
  });

  it("steps down when another tab replaces the session without persisting the off preference", async () => {
    await render();
    await connectSession();
    await act(async () => {
      cmdHandlers.onReplaced?.("another tab");
    });
    expect(state!.enabled).toBe(false);
    expect(state!.status).toBe("off");
    expect(state!.zoneId).toBeNull();
    expect(unsub).toHaveBeenCalled();
    // The active tab must stay enabled: no "0" written to localStorage.
    expect(window.localStorage.getItem(ENABLED_KEY)).not.toBe("0");
  });

  it("becomes a viewer when another tab owns an actively playing engine", async () => {
    await render();
    await connectSession();
    await act(async () => {
      cmdHandlers.onViewer?.({ zoneId: "player:abc" });
    });
    expect(state!.status).toBe("viewer");
    // The zone stays registered so the tab can still control it…
    expect(state!.zoneId).toBe("player:abc");
    expect(state!.enabled).toBe(true);
    // …but no local engine session is kept, and reconnect logic must not fight
    // the server's deferral.
    expect(unsub).toHaveBeenCalled();
    await act(async () => {
      state!.reconnectNow();
    });
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(1);
  });

  it("drops reports and cancels the pending reconnect when deferred to another tab", async () => {
    await render();
    await connectSession();
    await act(async () => {
      cmdHandlers.onError?.();
      cmdHandlers.onViewer?.({ zoneId: "player:abc" });
      cmdHandlers.onConnected?.({ zoneId: "player:abc", streamId: 2 });
      await vi.advanceTimersByTimeAsync(1000);
    });
    await sendCommand(setUriCommand("late"));
    expect(state!.status).toBe("viewer");
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(1);
    expect(tacetClient.reportPlayerState).not.toHaveBeenCalled();
  });

  it("promote() re-attaches the engine from viewer state", async () => {
    await render();
    await connectSession();
    await act(async () => {
      cmdHandlers.onViewer?.({ zoneId: "player:abc" });
    });
    expect(state!.status).toBe("viewer");
    // promote() only resolves once its command stream attaches, so a caller
    // retrying a failed action is not fired before the server can route it.
    let promoted: string | null = null;
    let settled = false;
    await act(async () => {
      const pending = state!.promote().then((zid) => {
        promoted = zid;
        settled = true;
      });
      await vi.advanceTimersByTimeAsync(1000);
      expect(settled).toBe(false);
      cmdHandlers.onConnected?.({ zoneId: "player:abc", streamId: 2 });
      await pending;
    });
    expect(promoted).toBe("player:abc");
    expect(settled).toBe(true);
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(2);
    expect(state!.status).toBe("connected");
  });

  it("viewer re-checks ownership after the retry interval and takes over on success", async () => {
    await render();
    await connectSession();
    await act(async () => {
      cmdHandlers.onViewer?.({ zoneId: "player:abc" });
    });
    expect(state!.status).toBe("viewer");
    await act(async () => {
      await vi.advanceTimersByTimeAsync(15000);
    });
    // The retry re-registers and re-subscribes; once it connects the tab is
    // the engine owner again.
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(2);
    await connectSession();
    expect(state!.status).toBe("connected");
  });

  it("viewer re-registers when the server no longer knows its zone", async () => {
    await render();
    await connectSession();
    await act(async () => {
      cmdHandlers.onViewer?.({ zoneId: "player:abc" });
    });
    await act(async () => {
      state!.syncWithServerZones?.(new Set(["player:someone-else"]));
    });
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(2);
    await connectSession();
    expect(state!.status).toBe("connected");
  });

  it("suppressed mode keeps the player unregistered and unregisters when native audio takes over", async () => {
    await render({ suppressed: true });
    expect(tacetClient.registerPlayer).not.toHaveBeenCalled();
    expect(state!.enabled).toBe(false);
    expect(state!.status).toBe("off");

    // Native audio falls back -> browser player auto-attaches.
    await render({ suppressed: false });
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(1);
    await connectSession();
    expect(state!.status).toBe("connected");

    // Native audio comes back -> browser session is handed off and unregistered.
    await render({ suppressed: true });
    expect(tacetClient.unregisterPlayer).toHaveBeenCalledWith("player:abc", "tok-1");
    expect(state!.enabled).toBe(false);
    expect(state!.status).toBe("off");
    expect(state!.zoneId).toBeNull();
  });

  it("reconnectNow is throttled after registration and while connecting", async () => {
    await render();
    // Move the clock past the 1s post-registration throttle (without firing timers, which
    // would trigger backoff reconnects) so only the connecting-status guard can block.
    await act(async () => {
      vi.setSystemTime(Date.now() + 1100);
    });
    // While connecting, reconnectNow and zone-sync recovery are no-ops.
    await act(async () => {
      state!.reconnectNow();
      state!.syncWithServerZones!(new Set());
    });
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(1);

    await connectSession();
    // Registration timestamp predates the clock jump; restore it so the <1s throttle applies.
    await act(async () => {
      vi.setSystemTime(Date.now() - 1100);
    });
    // Freshly registered (<1s ago): throttled.
    await act(async () => {
      state!.reconnectNow();
    });
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(1);

    await act(async () => {
      vi.advanceTimersByTime(1100);
    });
    await act(async () => {
      state!.reconnectNow();
    });
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(2);
  });

  it("syncWithServerZones re-attaches only when the server snapshot is missing our zone", async () => {
    await render();
    await connectSession();
    await act(async () => {
      vi.advanceTimersByTime(1100);
    });

    await act(async () => {
      state!.syncWithServerZones!(new Set(["player:abc"]));
    });
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(1);

    await act(async () => {
      state!.syncWithServerZones!(new Set(["uuid:wiim"]));
    });
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(2);
  });

  it("surfaces autoplay blocks and clears them via unlockAudio", async () => {
    await render();
    await connectSession();
    await sendCommand(setUriCommand("cmd_1"));
    const err = new Error("user gesture required");
    err.name = "NotAllowedError";
    vi.mocked(HTMLMediaElement.prototype.play).mockRejectedValueOnce(err);
    await sendCommand({ id: "cmd_2", type: "play" });
    expect(state!.needsUnlock).toBe(true);
    expect(tacetClient.reportPlayerState).toHaveBeenCalledWith(
      "player:abc",
      expect.objectContaining({ cmdId: "cmd_2", ok: false, errorCode: "PLAYBACK_BLOCKED" }),
      "tok-1",
    );

    await act(async () => {
      await state!.unlockAudio();
    });
    expect(state!.needsUnlock).toBe(false);
  });

  it("still registers with defaults when localStorage is unavailable", async () => {
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("storage denied");
    });
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("storage denied");
    });
    await render();
    expect(tacetClient.registerPlayer).toHaveBeenCalledWith(
      expect.objectContaining({ playerId: expect.any(String), name: defaultBrowserPlayerName() }),
      undefined,
    );
    await connectSession();
    expect(state!.status).toBe("connected");
    expect(state!.name).toBe(defaultBrowserPlayerName());
  });

  it("falls back to a Math.random player id when crypto entropy is unavailable", async () => {
    vi.spyOn(window.crypto, "getRandomValues").mockImplementation(() => {
      throw new Error("no entropy source");
    });
    await render();
    expect(vi.mocked(tacetClient.registerPlayer).mock.calls[0][0].playerId).toMatch(/^web-/);
  });

  it("disable during backoff cancels the scheduled registration retry", async () => {
    vi.spyOn(tacetClient, "registerPlayer")
      .mockRejectedValueOnce(new TacetAPIError(503, { code: "UNAVAILABLE", message: "down", retryable: false }))
      .mockResolvedValue(registration("player:abc", "tok-1"));
    await render();
    expect(state!.status).toBe("reconnecting");

    await act(async () => {
      await state!.disable();
    });
    await act(async () => {
      vi.advanceTimersByTime(60000);
    });
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(1);
    expect(state!.status).toBe("off");
  });

  it("SSE recovery cancels a pending re-register backoff timer", async () => {
    await render();
    await connectSession();
    await act(async () => {
      cmdHandlers.onError?.();
    });
    expect(state!.status).toBe("reconnecting");

    // The same stream recovers before the backoff fires.
    await connectSession();
    expect(state!.status).toBe("connected");
    await act(async () => {
      vi.advanceTimersByTime(10000);
    });
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(1);
  });

  it("seeds the client's player token from the persisted session before registration completes", async () => {
    // Regression: with browser zones private-by-default, a control click during the
    // reload/grace window (before re-registration resolves) must already carry the
    // persisted token on the API client, or the tab's own zone rejects it with 403.
    window.localStorage.setItem(TOKEN_KEY, "persisted-token");
    const setToken = vi.spyOn(tacetClient, "setPlayerToken");
    let resolveReg!: (reg: PlayerRegistration) => void;
    vi.spyOn(tacetClient, "registerPlayer").mockImplementation(
      () =>
        new Promise<PlayerRegistration>((resolve) => {
          resolveReg = resolve;
        }),
    );

    await render();
    expect(state!.status).toBe("connecting");
    // Seeded from the persisted token at connect start, independent of the pending call…
    expect(setToken).toHaveBeenCalledWith("persisted-token");
    // …and not yet overwritten, since registration hasn't resolved.
    expect(setToken).not.toHaveBeenCalledWith("tok-new");

    await act(async () => {
      resolveReg(registration("player:abc", "tok-new"));
    });
    // On success the client is refreshed with the newly issued token.
    expect(setToken).toHaveBeenCalledWith("tok-new");
  });

  it("discards a successful registration that was superseded by disable", async () => {
    let resolveReg!: (reg: PlayerRegistration) => void;
    vi.spyOn(tacetClient, "registerPlayer").mockImplementation(
      () => new Promise<PlayerRegistration>((resolve) => {
        resolveReg = resolve;
      }),
    );
    await render();
    expect(state!.status).toBe("connecting");

    await act(async () => {
      await state!.disable();
    });
    await act(async () => {
      resolveReg(registration("player:abc", "tok-1"));
    });
    // The stale session must never subscribe or flip state back on.
    expect(tacetClient.subscribePlayerCommands).not.toHaveBeenCalled();
    expect(state!.status).toBe("off");
    expect(state!.zoneId).toBeNull();
    expect(window.localStorage.getItem(TOKEN_KEY)).toBeNull();
  });

  it("ignores a failed registration that was superseded by disable", async () => {
    let rejectReg!: (err: unknown) => void;
    vi.spyOn(tacetClient, "registerPlayer").mockImplementation(
      () => new Promise<PlayerRegistration>((_resolve, reject) => {
        rejectReg = reject;
      }),
    );
    await render();
    await act(async () => {
      await state!.disable();
    });
    await act(async () => {
      rejectReg(new TacetAPIError(503, { code: "UNAVAILABLE", message: "down", retryable: false }));
    });
    await act(async () => {
      vi.advanceTimersByTime(60000);
    });
    // No retry loop or error surfacing from the dead generation.
    expect(tacetClient.registerPlayer).toHaveBeenCalledTimes(1);
    expect(state!.status).toBe("off");
    expect(state!.error).toBeNull();
  });
});