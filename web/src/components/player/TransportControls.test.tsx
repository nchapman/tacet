// @vitest-environment jsdom
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ZoneSnapshot } from "@/api/types";
import { getZonePlaybackFlags, TransportButtons } from "@/components/player/TransportControls";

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

function makeZone(overrides: Partial<ZoneSnapshot> = {}): ZoneSnapshot {
  return {
    zoneId: "z1",
    revision: 1,
    renderer: {
      id: "r1",
      name: "Living Room",
      kind: "openhome",
      location: "http://127.0.0.1/desc.xml",
      host: "127.0.0.1",
      hasVolume: true,
      supportsSetNext: true,
      supportsSeek: true,
      supportsEvents: true,
    },
    state: "stopped",
    positionSec: 0,
    positionUpdatedAt: "2026-11-29T00:00:00Z",
    durationSec: 0,
    volume: 50,
    muted: false,
    repeat: "off",
    shuffle: false,
    activeQuality: "original",
    queue: [],
    currentIndex: -1,
    gaplessArmed: false,
    eventsActive: true,
    ...overrides,
  };
}

describe("getZonePlaybackFlags", () => {
  it("derives hasZone, hasPlayable, playing, buffering, shuffle, and repeat", () => {
    expect(getZonePlaybackFlags(null)).toMatchObject({
      hasZone: false,
      hasPlayable: false,
      playing: false,
      buffering: false,
      shuffle: false,
      repeat: "off",
    });

    expect(getZonePlaybackFlags(makeZone())).toMatchObject({
      hasZone: true,
      hasPlayable: false,
    });

    expect(
      getZonePlaybackFlags(makeZone({ state: "playing", shuffle: true, repeat: "one" })),
    ).toMatchObject({
      hasZone: true,
      hasPlayable: true,
      playing: true,
      shuffle: true,
      repeat: "one",
    });
  });
});

describe("TransportButtons", () => {
  it("cycles repeat off -> all -> one -> off and dispatches shuffle/transport actions", async () => {
    const onTransport = vi.fn();
    const onShuffle = vi.fn();
    const onRepeat = vi.fn();

    await render(
      <TransportButtons
        shuffle={false}
        repeat="off"
        playing={false}
        buffering={false}
        hasZone={true}
        hasPlayable={true}
        size="sm"
        onTransport={onTransport}
        onShuffle={onShuffle}
        onRepeat={onRepeat}
      />,
    );

    const shuffleBtn = container.querySelector<HTMLButtonElement>('button[aria-label="Enable shuffle"]')!;
    const prevBtn = container.querySelector<HTMLButtonElement>('button[aria-label="Previous"]')!;
    const playBtn = container.querySelector<HTMLButtonElement>('button[aria-label="Play"]')!;
    const nextBtn = container.querySelector<HTMLButtonElement>('button[aria-label="Next"]')!;
    const repeatBtn = container.querySelector<HTMLButtonElement>('button[aria-label^="Repeat Off"]')!;

    await act(() => {
      shuffleBtn.click();
      prevBtn.click();
      playBtn.click();
      nextBtn.click();
      repeatBtn.click();
    });

    expect(onShuffle).toHaveBeenCalledWith(true);
    expect(onTransport).toHaveBeenCalledWith("prev");
    expect(onTransport).toHaveBeenCalledWith("play");
    expect(onTransport).toHaveBeenCalledWith("next");
    expect(onRepeat).toHaveBeenCalledWith("all");

    // Verify all -> one -> off cycle and Pause label when playing.
    await render(
      <TransportButtons
        shuffle={true}
        repeat="all"
        playing={true}
        buffering={false}
        hasZone={true}
        hasPlayable={true}
        size="lg"
        onTransport={onTransport}
        onShuffle={onShuffle}
        onRepeat={onRepeat}
      />,
    );
    await act(() => {
      container.querySelector<HTMLButtonElement>('button[aria-label="Pause"]')!.click();
      container.querySelector<HTMLButtonElement>('button[aria-label^="Repeat All"]')!.click();
    });
    expect(onTransport).toHaveBeenLastCalledWith("pause");
    expect(onRepeat).toHaveBeenLastCalledWith("one");

    await render(
      <TransportButtons
        shuffle={true}
        repeat="one"
        playing={false}
        buffering={false}
        hasZone={true}
        hasPlayable={true}
        size="sm"
        onTransport={onTransport}
        onShuffle={onShuffle}
        onRepeat={onRepeat}
      />,
    );
    await act(() => {
      container.querySelector<HTMLButtonElement>('button[aria-label^="Repeat One"]')!.click();
    });
    expect(onRepeat).toHaveBeenLastCalledWith("off");
  });

  it("disables controls when there is no active zone or playable track", async () => {
    await render(
      <TransportButtons
        shuffle={false}
        repeat="off"
        playing={false}
        buffering={false}
        hasZone={false}
        hasPlayable={false}
        size="sm"
        onTransport={vi.fn()}
        onShuffle={vi.fn()}
        onRepeat={vi.fn()}
      />,
    );

    const buttons = Array.from(container.querySelectorAll("button"));
    expect(buttons).toHaveLength(5);
    expect(buttons.every((b) => b.disabled)).toBe(true);
  });
});
