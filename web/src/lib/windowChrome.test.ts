// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// Mock the external Tauri boundary; windowChrome decides at module-eval time,
// so each scenario re-imports the module with fresh platform state.
const tauri = vi.hoisted(() => ({
  isTauri: vi.fn<() => boolean>(() => false),
  win: {
    minimize: vi.fn(async () => {}),
    toggleMaximize: vi.fn(async () => {}),
    isMaximized: vi.fn(async () => false),
    close: vi.fn(async () => {}),
  },
}));
vi.mock("@tauri-apps/api/core", () => ({ isTauri: tauri.isTauri }));
vi.mock("@tauri-apps/api/window", () => ({ getCurrentWindow: () => tauri.win }));

function setTitlebar(style?: string) {
  if (style === undefined) {
    delete (window as unknown as Record<string, unknown>).__TACET_TITLEBAR__;
  } else {
    Object.defineProperty(window, "__TACET_TITLEBAR__", { value: style, configurable: true });
  }
}

async function loadChrome() {
  vi.resetModules();
  return (await import("./windowChrome")).windowChrome;
}

beforeEach(() => {
  tauri.isTauri.mockReturnValue(false);
  setTitlebar(undefined);
});

afterEach(() => {
  vi.clearAllMocks();
  setTitlebar(undefined);
});

describe("windowChrome", () => {
  it("is absent in a plain browser", async () => {
    tauri.isTauri.mockReturnValue(false);
    setTitlebar("window-buttons");
    expect(await loadChrome()).toBeUndefined();
  });

  it("is absent on desktop when the host uses the stock OS frame", async () => {
    tauri.isTauri.mockReturnValue(true);
    setTitlebar(undefined);
    expect(await loadChrome()).toBeUndefined();
  });

  it("reports traffic-lights without touching the Tauri window API", async () => {
    tauri.isTauri.mockReturnValue(true);
    setTitlebar("traffic-lights");
    expect(await loadChrome()).toEqual({ style: "traffic-lights" });
    expect(tauri.win.minimize).not.toHaveBeenCalled();
    expect(tauri.win.close).not.toHaveBeenCalled();
  });

  it("delegates window-button actions to the current Tauri window", async () => {
    tauri.isTauri.mockReturnValue(true);
    setTitlebar("window-buttons");
    tauri.win.isMaximized.mockResolvedValue(true);

    const chrome = await loadChrome();
    expect(chrome?.style).toBe("window-buttons");
    if (chrome?.style !== "window-buttons") throw new Error("expected window-buttons chrome");

    await chrome.minimize();
    expect(tauri.win.minimize).toHaveBeenCalledOnce();

    await chrome.toggleMaximize();
    expect(tauri.win.toggleMaximize).toHaveBeenCalledOnce();

    await expect(chrome.isMaximized()).resolves.toBe(true);

    await chrome.close();
    expect(tauri.win.close).toHaveBeenCalledOnce();
  });
});
