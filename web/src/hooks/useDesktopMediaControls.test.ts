// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import { listen, type Event as TauriEvent, type UnlistenFn } from "@tauri-apps/api/event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { TransportAction, ZoneSnapshot } from "@/api/types";
import type { MediaControlCommand } from "@/lib/mediaControls";
import {
  buildMediaStateUpdate,
  resolveMediaSeekTarget,
  useDesktopMediaControls,
  type UseDesktopMediaControlsOptions,
} from "./useDesktopMediaControls";

// The hook only runs in Tacet Desktop; mock the Tauri boundary so `desktop`
// is true and no real IPC is attempted. Internal collaborators run for real.
vi.mock("@tauri-apps/api/core", () => ({
  isTauri: () => true,
  invoke: vi.fn(),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(),
}));

function makeZone(overrides: Partial<ZoneSnapshot> = {}): ZoneSnapshot {
  return {
    zoneId: "zone-1",
    renderer: {
      id: "renderer-1",
      name: "This Computer",
      location: "http://192.168.1.5:4321/desc.xml",
      host: "192.168.1.5",
      hasVolume: true,
      supportsSetNext: true,
      supportsSeek: true,
      supportsEvents: true,
    },
    revision: 1,
    state: "playing",
    positionSec: 30,
    positionUpdatedAt: "2026-01-01T00:00:10.000Z",
    durationSec: 200,
    volume: 75,
    muted: false,
    queue: [],
    currentIndex: 0,
    gaplessArmed: false,
    eventsActive: true,
    shuffle: true,
    currentTrack: {
      id: "track-1",
      source: "local",
      title: "Souvlaki Space Station",
      artist: "Slowdive",
      album: "Souvlaki",
      durationSec: 200,
      mime: "audio/flac",
      ext: ".flac",
      artworkUrl: "/media/art/abc.jpg",
    },
    ...overrides,
  };
}

describe("buildMediaStateUpdate", () => {
  it("routes versioned Qobuz covers to the selected server, never to the provider", () => {
    const zone = makeZone();
    zone.currentTrack!.artworkUrl = "/media/art/qobuz/id?v=1";
    expect(buildMediaStateUpdate(zone, 0, path => `https://nas${path}`).coverUrl)
      .toBe("https://nas/media/art/qobuz/id?v=1&w=400");
    zone.currentTrack!.artworkUrl = "https://static.qobuz.com/old";
    expect(buildMediaStateUpdate(zone).coverUrl).toBeUndefined();
  });

  it("returns stopped when there is no active zone or current track", () => {
    expect(buildMediaStateUpdate(null)).toEqual({ status: "stopped" });
    expect(buildMediaStateUpdate(makeZone({ currentTrack: undefined }))).toEqual({
      status: "stopped",
    });
    expect(buildMediaStateUpdate(makeZone({ state: "stopped" }))).toEqual({
      status: "stopped",
    });
    expect(buildMediaStateUpdate(makeZone({ state: "idle" }))).toEqual({
      status: "stopped",
    });
  });

  it("interpolates playback position and resolves cover art while playing", () => {
    const nowMs = Date.parse("2026-01-01T00:00:15.000Z");
    const update = buildMediaStateUpdate(
      makeZone(),
      nowMs,
      (url) => `http://kamek:4320${url}`,
    );

    expect(update).toEqual({
      status: "playing",
      title: "Souvlaki Space Station",
      artist: "Slowdive",
      album: "Souvlaki",
      coverUrl: "http://kamek:4320/media/art/abc.jpg",
      durationSec: 200,
      positionSec: 35,
      shuffle: true,
      volume: 0.75,
    });
  });

  it("keeps position frozen when paused or buffering", () => {
    const nowMs = Date.parse("2026-01-01T00:00:25.000Z");
    expect(buildMediaStateUpdate(makeZone({ state: "paused" }), nowMs, () => "")).toMatchObject({
      status: "paused",
      positionSec: 30,
    });
    expect(buildMediaStateUpdate(makeZone({ state: "buffering" }), nowMs, () => "")).toMatchObject({
      status: "paused",
      positionSec: 30,
    });
  });

  it("omits missing metadata and falls back to the track duration", () => {
    const base = makeZone();
    const zone = makeZone({
      durationSec: 0,
      volume: Number.NaN,
      shuffle: undefined,
      currentTrack: {
        ...base.currentTrack!,
        title: "",
        artist: "",
        album: "",
        artworkUrl: undefined,
        durationSec: 150,
      },
    });
    const update = buildMediaStateUpdate(zone, Date.parse("2026-01-01T00:00:15.000Z"), () => "");
    expect(update).toEqual({
      status: "playing",
      title: undefined,
      artist: undefined,
      album: undefined,
      coverUrl: undefined,
      durationSec: 150,
      positionSec: 35,
      shuffle: undefined,
      volume: undefined,
    });
  });
});

describe("resolveMediaSeekTarget", () => {
  it("clamps absolute and relative seeks to track bounds", () => {
    const zone = makeZone();
    const nowMs = Date.parse("2026-01-01T00:00:15.000Z"); // estimated pos = 35s

    expect(resolveMediaSeekTarget(zone, { action: "seek", positionSec: 90 }, nowMs)).toBe(90);
    expect(resolveMediaSeekTarget(zone, { action: "seek", positionSec: 999 }, nowMs)).toBe(200);
    expect(resolveMediaSeekTarget(zone, { action: "seek", positionSec: -5 }, nowMs)).toBe(0);

    expect(resolveMediaSeekTarget(zone, { action: "seekBy", deltaSec: 15 }, nowMs)).toBe(50);
    expect(resolveMediaSeekTarget(zone, { action: "seekBy", deltaSec: -60 }, nowMs)).toBe(0);
    expect(resolveMediaSeekTarget(zone, { action: "seekBy", deltaSec: 500 }, nowMs)).toBe(200);
  });

  it("treats non-finite seek targets as zero and skips the upper clamp without a known duration", () => {
    const nowMs = Date.parse("2026-01-01T00:00:15.000Z");
    expect(resolveMediaSeekTarget(makeZone(), { action: "seek", positionSec: Number.NaN }, nowMs)).toBe(0);
    const liveStream = makeZone({
      durationSec: 0,
      currentTrack: { ...makeZone().currentTrack!, durationSec: 0 },
    });
    expect(resolveMediaSeekTarget(liveStream, { action: "seek", positionSec: 999 }, nowMs)).toBe(999);
  });
});

// ---------------------------------------------------------------------------
// useDesktopMediaControls hook: OS media-key routing and state publishing.
// Tauri invoke/listen are the external boundary (mocked above); the hook,
// mediaControls lib, and playback clock all run for real.
// ---------------------------------------------------------------------------

describe("useDesktopMediaControls (hook)", () => {
  const NOW = Date.parse("2026-01-01T00:00:15.000Z");
  let root: Root;
  let container: HTMLDivElement;
  let dispatch: (cmd: MediaControlCommand) => void;
  let unlisten: ReturnType<typeof vi.fn<() => void>>;
  let callbacks: {
    onTransport: ReturnType<typeof vi.fn<(action: TransportAction) => void>>;
    onSeek: ReturnType<typeof vi.fn<(sec: number) => void>>;
    onVolume: ReturnType<typeof vi.fn<(vol: number) => void>>;
    onShuffle: ReturnType<typeof vi.fn<(enabled: boolean) => void>>;
  };

  function Harness(props: UseDesktopMediaControlsOptions) {
    useDesktopMediaControls(props);
    return null;
  }

  function makeProps(zone: ZoneSnapshot | null): UseDesktopMediaControlsOptions {
    return { activeZone: zone, ...callbacks };
  }

  async function render(props: UseDesktopMediaControlsOptions) {
    await act(async () => {
      root.render(createElement(Harness, props));
    });
  }

  async function send(cmd: MediaControlCommand) {
    await act(async () => {
      dispatch(cmd);
    });
  }

  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    vi.useFakeTimers();
    vi.setSystemTime(NOW);
    vi.mocked(invoke).mockResolvedValue(undefined);
    unlisten = vi.fn<() => void>();
    dispatch = () => {
      throw new Error("media-control subscription not established");
    };
    vi.mocked(listen).mockImplementation(async (_event, handler) => {
      dispatch = (cmd) => handler({ event: "media-control", id: 0, payload: cmd } as TauriEvent<unknown>);
      return unlisten as UnlistenFn;
    });
    callbacks = {
      onTransport: vi.fn<(action: TransportAction) => void>(),
      onSeek: vi.fn<(sec: number) => void>(),
      onVolume: vi.fn<(vol: number) => void>(),
      onShuffle: vi.fn<(enabled: boolean) => void>(),
    };
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
    container.remove();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it("publishes interpolated media state on mount and whenever playback facts change", async () => {
    await render(makeProps(makeZone()));
    expect(invoke).toHaveBeenCalledWith("media_update_state", {
      state: {
        status: "playing",
        title: "Souvlaki Space Station",
        artist: "Slowdive",
        album: "Souvlaki",
        coverUrl: "/media/art/abc.jpg",
        durationSec: 200,
        positionSec: 35,
        shuffle: true,
        volume: 0.75,
      },
    });

    // Re-render with identical facts must not spam the OS media overlay.
    await render(makeProps(makeZone()));
    expect(invoke).toHaveBeenCalledTimes(1);

    // Position jump (seek) republishes with the new interpolated position.
    await render(makeProps(makeZone({ positionSec: 60 })));
    expect(invoke).toHaveBeenCalledTimes(2);
    expect(vi.mocked(invoke).mock.calls.at(-1)?.[1]).toMatchObject({
      state: { positionSec: 65 },
    });

    // Losing the zone publishes a stopped state.
    await render(makeProps(null));
    expect(vi.mocked(invoke).mock.calls.at(-1)?.[1]).toEqual({ state: { status: "stopped" } });
  });

  it("routes OS transport, seek, volume, and shuffle commands to the active zone", async () => {
    await render(makeProps(makeZone()));

    await send({ action: "play" });
    expect(callbacks.onTransport).toHaveBeenCalledWith("play");
    await send({ action: "pause" });
    expect(callbacks.onTransport).toHaveBeenCalledWith("pause");
    await send({ action: "next" });
    expect(callbacks.onTransport).toHaveBeenCalledWith("next");
    await send({ action: "prev" });
    expect(callbacks.onTransport).toHaveBeenCalledWith("prev");
    await send({ action: "stop" });
    expect(callbacks.onTransport).toHaveBeenCalledWith("stop");

    // toggle flips based on the current zone state.
    await send({ action: "toggle" });
    expect(callbacks.onTransport).toHaveBeenLastCalledWith("pause");
    await render(makeProps(makeZone({ state: "paused" })));
    await send({ action: "toggle" });
    expect(callbacks.onTransport).toHaveBeenLastCalledWith("play");

    await send({ action: "seek", positionSec: 90 });
    expect(callbacks.onSeek).toHaveBeenCalledWith(90);
    // seekBy interpolates from the estimated live position (30s + 5s elapsed).
    await render(makeProps(makeZone()));
    await send({ action: "seekBy", deltaSec: 10 });
    expect(callbacks.onSeek).toHaveBeenLastCalledWith(45);

    await send({ action: "setVolume", volume: 0.555 });
    expect(callbacks.onVolume).toHaveBeenCalledWith(56);
    await send({ action: "setVolume", volume: 1.5 });
    expect(callbacks.onVolume).toHaveBeenLastCalledWith(100);
    await send({ action: "setVolume", volume: -1 });
    expect(callbacks.onVolume).toHaveBeenLastCalledWith(0);
    callbacks.onVolume.mockClear();
    await send({ action: "setVolume", volume: Number.NaN });
    expect(callbacks.onVolume).not.toHaveBeenCalled();

    await send({ action: "setShuffle", enabled: false });
    expect(callbacks.onShuffle).toHaveBeenCalledWith(false);
  });

  it("applies the server clock offset when resolving relative seeks", async () => {
    await render({ ...makeProps(makeZone()), getClockOffsetMs: () => 2000 });
    // now + offset = 00:00:17 -> estimated pos 37s; +10s delta = 47s.
    await send({ action: "seekBy", deltaSec: 10 });
    expect(callbacks.onSeek).toHaveBeenCalledWith(47);
  });

  it("ignores media commands while no zone is active", async () => {
    await render(makeProps(null));
    await send({ action: "play" });
    await send({ action: "seekBy", deltaSec: 10 });
    await send({ action: "setVolume", volume: 0.5 });
    expect(callbacks.onTransport).not.toHaveBeenCalled();
    expect(callbacks.onSeek).not.toHaveBeenCalled();
    expect(callbacks.onVolume).not.toHaveBeenCalled();
  });

  it("retries the media-control subscription with exponential backoff, then gives up", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    vi.mocked(listen).mockRejectedValue(new Error("ipc not ready"));
    await render(makeProps(makeZone()));
    expect(listen).toHaveBeenCalledTimes(1);

    await act(async () => {
      vi.advanceTimersByTime(1000);
    });
    expect(listen).toHaveBeenCalledTimes(2);
    await act(async () => {
      vi.advanceTimersByTime(2000);
    });
    expect(listen).toHaveBeenCalledTimes(3);
    await act(async () => {
      vi.advanceTimersByTime(4000);
    });
    expect(listen).toHaveBeenCalledTimes(4);

    // MAX_RETRIES exhausted: no further attempts.
    await act(async () => {
      vi.advanceTimersByTime(60000);
    });
    expect(listen).toHaveBeenCalledTimes(4);
    expect(warn).toHaveBeenCalled();
  });

  it("unsubscribes on unmount and cancels a pending retry", async () => {
    await render(makeProps(makeZone()));
    await act(async () => {
      root.unmount();
    });
    expect(unlisten).toHaveBeenCalledTimes(1);

    // Pending retry timer must not fire after unmount.
    vi.mocked(listen).mockRejectedValueOnce(new Error("ipc not ready"));
    root = createRoot(container);
    await render(makeProps(makeZone()));
    expect(listen).toHaveBeenCalledTimes(2);
    await act(async () => {
      root.unmount();
    });
    await act(async () => {
      vi.advanceTimersByTime(10000);
    });
    expect(listen).toHaveBeenCalledTimes(2);
  });

  it("releases a subscription that resolves after unmount", async () => {
    let resolveListen!: (fn: UnlistenFn) => void;
    vi.mocked(listen).mockImplementation(
      () => new Promise<UnlistenFn>((resolve) => {
        resolveListen = resolve;
      }),
    );
    await render(makeProps(makeZone()));
    await act(async () => {
      root.unmount();
    });
    const lateUnlisten = vi.fn<() => void>();
    await act(async () => {
      resolveListen(lateUnlisten as UnlistenFn);
    });
    expect(lateUnlisten).toHaveBeenCalledTimes(1);
  });

  it("warns instead of crashing when publishing media state fails", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    vi.mocked(invoke).mockRejectedValue(new Error("window gone"));
    await render(makeProps(makeZone()));
    expect(warn).toHaveBeenCalledWith("Failed to update desktop media state:", expect.any(Error));
  });
});
