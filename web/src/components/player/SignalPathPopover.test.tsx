// @vitest-environment jsdom
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Track, ZoneSnapshot } from "@/api/types";
import { SignalPathPopover } from "./SignalPathPopover";

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});

const render = (node: ReactNode) => act(() => root.render(node));

const sampleTrack: Track = {
  id: "trk-1",
  source: "local",
  provider: "local",
  title: "Test Song",
  artist: "Test Artist",
  album: "Test Album",
  durationSec: 210,
  sampleRate: 96000,
  bitDepth: 24,
  channels: 2,
  mime: "audio/flac",
  ext: ".flac",
};

function openHomeZone(name: string): ZoneSnapshot {
  return {
    zoneId: "zone-1",
    renderer: {
      id: "uuid:openhome-1",
      name,
      kind: "openhome",
      location: "http://127.0.0.1:4000/description.xml",
      host: "127.0.0.1",
      manufacturer: "Tacet",
      model: "Desktop",
      hasVolume: true,
      supportsSetNext: true,
      supportsSeek: true,
      supportsEvents: true,
    },
    revision: 1,
    state: "playing",
    positionSec: 10,
    positionUpdatedAt: "2026-11-29T00:00:00Z",
    durationSec: 210,
    volume: 100,
    muted: false,
    repeat: "off",
    shuffle: false,
    activeQuality: "original",
    queue: [{ itemId: "item-1", track: sampleTrack }],
    currentIndex: 0,
    gaplessArmed: true,
    eventsActive: true,
  };
}

describe("SignalPathPopover", () => {
  it("hides the OpenHome protocol when playing locally in the desktop app", async () => {
    await render(
      <SignalPathPopover
        track={sampleTrack}
        zone={openHomeZone("MacBook Pro")}
        qualLabel="FLAC 24/96"
        isBrowserActive={true}
        localOutput={{ deviceName: "Built-in Speakers", exclusive: false }}
      />,
    );

    const trigger = container.querySelector<HTMLButtonElement>("button")!;
    await act(() => trigger.click());

    const dialog = document.body.querySelector('[role="dialog"]');
    expect(dialog).not.toBeNull();
    const text = dialog?.textContent ?? "";
    expect(text).toContain("HTTP Audio Stream");
    expect(text).toContain("OS Mixer");
    expect(text).toContain("Built-in Speakers");
    expect(text).not.toContain("OpenHome");
  });

  it("still shows OpenHome Media for external network OpenHome streamers", async () => {
    await render(
      <SignalPathPopover
        track={sampleTrack}
        zone={openHomeZone("Living Room Streamer")}
        qualLabel="FLAC 24/96"
        isBrowserActive={false}
      />,
    );

    const trigger = container.querySelector<HTMLButtonElement>("button")!;
    await act(() => trigger.click());

    const dialog = document.body.querySelector('[role="dialog"]');
    expect(dialog).not.toBeNull();
    const text = dialog?.textContent ?? "";
    expect(text).toContain("OpenHome Media");
    expect(text).toContain("Living Room Streamer");
  });
});
