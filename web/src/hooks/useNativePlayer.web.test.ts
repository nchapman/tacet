// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { tacetClient } from "@/api/client";
import { useNativePlayer, type NativePlayerController } from "./useNativePlayer";

// Plain browser environment (no Tauri): the hook must stay inert so the HTTP
// browser player remains the only local renderer.
describe("useNativePlayer (hook, browser)", () => {
  let root: Root;
  let container: HTMLDivElement;
  let state: NativePlayerController | null;

  function Harness() {
    state = useNativePlayer();
    return null;
  }

  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    window.localStorage.clear();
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
  });

  it("reports unsupported and never touches the native endpoint or server", async () => {
    const connectZone = vi.spyOn(tacetClient, "connectZone");
    await act(async () => {
      root.render(createElement(Harness));
    });

    expect(state!.supported).toBe(false);
    expect(state!.status).toBe("off");
    expect(state!.suppressBrowser).toBe(false);
    expect(state!.config).toEqual({ device: "", exclusive: false, songcastSender: false });
    expect(state!.devices).toEqual([]);
    expect(state!.ownZoneIds).toEqual([]);
    expect(state!.zoneId).toBeNull();
    expect(connectZone).not.toHaveBeenCalled();

    // Controller actions are safe no-ops outside the desktop shell.
    await act(async () => {
      await state!.refreshDevices();
      state!.reconnectNow();
      state!.retryNative();
      state!.setDevice("some-device");
    });
    expect(state!.devices).toEqual([]);
    expect(state!.status).toBe("off");
    expect(state!.activeDeviceLabel).toBe("some-device");
    expect(connectZone).not.toHaveBeenCalled();
  });
});