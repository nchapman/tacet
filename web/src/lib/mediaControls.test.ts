import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { MediaControlCommand, MediaStateUpdate } from "./mediaControls";

// Mock the external Tauri boundary; `desktop` is decided at module-eval time,
// so each scenario re-imports the module with fresh platform state.
const tauri = vi.hoisted(() => ({
  isTauri: vi.fn<() => boolean>(() => false),
  invoke: vi.fn(async () => {}),
  listen: vi.fn(),
  unlisten: vi.fn(),
}));
vi.mock("@tauri-apps/api/core", () => ({ isTauri: tauri.isTauri, invoke: tauri.invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: tauri.listen }));

async function loadModule() {
  vi.resetModules();
  return import("./mediaControls");
}

beforeEach(() => {
  tauri.isTauri.mockReturnValue(false);
  tauri.listen.mockResolvedValue(tauri.unlisten);
});

afterEach(() => {
  vi.clearAllMocks();
});

describe("updateDesktopMediaState", () => {
  it("does nothing in a plain browser", async () => {
    const { updateDesktopMediaState } = await loadModule();
    await updateDesktopMediaState({ status: "playing", title: "Song" });
    expect(tauri.invoke).not.toHaveBeenCalled();
  });

  it("pushes the full state payload to the desktop host", async () => {
    tauri.isTauri.mockReturnValue(true);
    const { updateDesktopMediaState } = await loadModule();
    const state: MediaStateUpdate = {
      status: "playing",
      title: "So What",
      artist: "Miles Davis",
      album: "Kind of Blue",
      coverUrl: "/media/art/local:1",
      durationSec: 545,
      positionSec: 12,
      shuffle: true,
      volume: 0.8,
    };
    await updateDesktopMediaState(state);
    expect(tauri.invoke).toHaveBeenCalledWith("media_update_state", { state });
  });
});

describe("subscribeDesktopMediaControls", () => {
  it("returns a no-op unlisten in a plain browser without registering a listener", async () => {
    const { subscribeDesktopMediaControls } = await loadModule();
    const unlisten = await subscribeDesktopMediaControls(vi.fn());
    expect(tauri.listen).not.toHaveBeenCalled();
    expect(() => unlisten()).not.toThrow();
  });

  it("forwards media-control event payloads to the handler and returns the host unlisten", async () => {
    tauri.isTauri.mockReturnValue(true);
    const { subscribeDesktopMediaControls } = await loadModule();
    const handler = vi.fn();

    const unlisten = await subscribeDesktopMediaControls(handler);
    expect(tauri.listen).toHaveBeenCalledWith("media-control", expect.any(Function));

    // Simulate the OS media keys / now-playing widget emitting commands.
    const listener = tauri.listen.mock.calls[0][1] as (event: { payload: MediaControlCommand }) => void;
    listener({ payload: { action: "toggle" } });
    listener({ payload: { action: "seek", positionSec: 42 } });
    expect(handler).toHaveBeenNthCalledWith(1, { action: "toggle" });
    expect(handler).toHaveBeenNthCalledWith(2, { action: "seek", positionSec: 42 });

    expect(unlisten).toBe(tauri.unlisten);
    unlisten();
    expect(tauri.unlisten).toHaveBeenCalledOnce();
  });
});
