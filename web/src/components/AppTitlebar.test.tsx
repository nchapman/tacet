// @vitest-environment jsdom
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { BrowserRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AppTitlebar } from "./AppTitlebar";
import { MobileBottomNav, Sidebar } from "./Sidebar";
import { WindowTitlebar } from "./WindowTitlebar";

let root: Root;
let container: HTMLDivElement;
beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  window.history.replaceState({ idx: 0 }, "", "/");
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});
afterEach(async () => {
  await act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});
const button = (label: string) => container.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);
const render = (node: ReactNode) => act(() => root.render(node));

describe("desktop titlebar", () => {
  it("keeps Search in sidebar and narrow navigation, with history controls but no titlebar input", async () => {
    await render(<BrowserRouter>
      <AppTitlebar chrome={{ style: "traffic-lights" }} />
      <Sidebar activeSection="home" libraryStatus={null} />
      <MobileBottomNav activeSection="home" />
    </BrowserRouter>);
    expect(button("Close window")).toBeNull(); // AppKit supplies the real buttons.
    expect(button("Go back")?.disabled).toBe(true);
    expect(container.querySelector("header input")).toBeNull();
    const search = container.querySelector<HTMLAnchorElement>('aside a[href="/search"]')!;
    expect(container.querySelector('nav[aria-label="Mobile navigation"] a[href="/search"]')).not.toBeNull();
    await act(() => search.click());
    expect(window.location.pathname).toBe("/search");
    expect(button("Go back")?.disabled).toBe(false);
    expect(button("Home")).toBeNull(); // Home lives in the sidebar, not the titlebar.
    await act(async () => {
      const popped = new Promise(resolve => window.addEventListener("popstate", resolve, { once: true }));
      button("Go back")!.click();
      await popped;
    });
    expect(window.location.pathname).toBe("/");
    expect(button("Go forward")?.disabled).toBe(false);
    await act(() => button("Settings")!.click());
    expect(window.location.pathname).toBe("/settings");
    expect(button("Settings")?.getAttribute("aria-current")).toBe("page");
    const historyLen = window.history.length;
    await act(() => button("Settings")!.click());
    expect(window.history.length).toBe(historyLen);
  });

  it("leaves the connection screen titlebar empty on macOS", async () => {
    await render(<WindowTitlebar chrome={{ style: "traffic-lights" }} />);
    expect(container.textContent).toBe("");
    expect(container.querySelector("[data-tauri-drag-region]")).not.toBeNull();
  });

  it("keeps working window controls even before a server is selected", async () => {
    let maximized = false;
    const chrome = { style: "window-buttons" as const, minimize: vi.fn(async () => {}), close: vi.fn(async () => {}),
      toggleMaximize: vi.fn(async () => { maximized = !maximized; window.dispatchEvent(new Event("resize")); }),
      isMaximized: async () => maximized };
    await render(<WindowTitlebar chrome={chrome} />);
    await act(() => button("Minimize window")!.click());
    expect(chrome.minimize).toHaveBeenCalledOnce();
    await act(() => button("Maximize window")!.click());
    await act(() => button("Restore window")!.click());
    expect(chrome.toggleMaximize).toHaveBeenCalledTimes(2);
    await act(() => button("Close window")!.click());
    expect(chrome.close).toHaveBeenCalledOnce();
  });
});
