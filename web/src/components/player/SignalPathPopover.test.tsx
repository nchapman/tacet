// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Track, ZoneSnapshot } from "@/api/types";
import { SignalPathPopover } from "./SignalPathPopover";

let client: QueryClient;
let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  client = new QueryClient();
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(() => root.unmount());
  client.clear();
  vi.useRealTimers();
  container.remove();
  vi.unstubAllGlobals();
});

const render = (node: ReactNode) => act(() => root.render(<QueryClientProvider client={client}>{node}</QueryClientProvider>));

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
  it("polls only the open radio trace, dropping unavailable or superseded facts", async () => {
    vi.useFakeTimers();
    let resolveLate!: (response: Response) => void;
    const late = new Promise<Response>((resolve) => { resolveLate = resolve; });
    const fetch = vi.fn()
      .mockResolvedValueOnce(new Response(null, { status: 404 }))
      .mockResolvedValueOnce(Response.json({ delivery: "hls", profile: "AAC-LC" }))
      .mockResolvedValueOnce(Response.json({ delivery: "playlist", codec: "mp3" }))
      .mockResolvedValueOnce(new Response(null, { status: 404 }))
      .mockResolvedValueOnce(Response.json({ delivery: "direct", codec: "flac" }))
      .mockReturnValueOnce(late)
      .mockResolvedValueOnce(Response.json({ delivery: "direct", codec: "mp3" }));
    vi.stubGlobal("fetch", fetch);
    const draw = (radioStreamTrace?: string, source = "radio", state: ZoneSnapshot["state"] = "playing") => render(
      <SignalPathPopover track={{ ...sampleTrack, source, mime: "audio/mpeg" }}
        zone={{ ...openHomeZone("Speaker"), state, radioStreamTrace }} qualLabel="Live" isBrowserActive={false} />,
    );
    const tick = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
    const dialog = () => document.body.querySelector('[role="dialog"]')?.textContent;
    const toggle = () => act(() => container.querySelector("button")!.click());

    await draw("station/A");
    await tick(5000);
    await draw();
    await toggle();
    await tick(5000);
    expect(fetch).not.toHaveBeenCalled();
    await draw("station/A");
    await tick(10);
    expect(fetch.mock.calls[0][0]).toBe("/api/v1/radio/streams/station%2FA");
    expect(dialog()).toContain("MPEG audio");
    await tick(2000);
    expect(dialog()).toContain("AAC-LC");
    await tick(2000);
    expect(dialog()).toContain("Playlist resolved");
    expect(dialog()).not.toContain("AAC-LC");
    await tick(2000);
    expect(dialog()).not.toContain("Playlist resolved");
    expect(dialog()).toContain("MPEG audio");
    await draw("B");
    await tick(10);
    expect(fetch.mock.calls.at(-1)?.[0]).toBe("/api/v1/radio/streams/B");
    expect(dialog()).toContain("FLAC");
    await draw("C");
    expect(dialog()).not.toContain("FLAC");
    const pendingSignal = fetch.mock.calls.at(-1)?.[1].signal;
    await draw("D");
    expect(pendingSignal.aborted).toBe(true);
    resolveLate(Response.json({ delivery: "direct", codec: "flac" }));
    await tick(10);
    expect(dialog()).toContain("MP3");
    expect(dialog()).not.toContain("FLAC");
    await toggle();
    await tick(5000);
    expect(fetch).toHaveBeenCalledTimes(7);
    await draw("C", "radio", "stopped");
    await toggle();
    await tick(5000);
    expect(dialog()).not.toContain("FLAC");
    await draw("C", "local");
    await tick(5000);
    expect(dialog()).not.toContain("Internet Radio");
    await toggle();
    await draw("D");
    await tick(5000);
    expect(fetch).toHaveBeenCalledTimes(7);
  });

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
