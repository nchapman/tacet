import { describe, expect, it } from "vitest";
import type { ZoneSnapshot } from "@/api/types";
import {
  buildMediaStateUpdate,
  resolveMediaSeekTarget,
} from "./useDesktopMediaControls";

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
});
