// @vitest-environment jsdom
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { BrowserRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// Stable window handle so the drag listener and the test assert the same spies.
const api = vi.hoisted(() => ({
  startDragging: vi.fn(async () => {}),
  toggleMaximize: vi.fn(async () => {}),
  isMaximized: vi.fn(async () => false),
  minimize: vi.fn(async () => {}),
  close: vi.fn(async () => {}),
}));
vi.mock("@tauri-apps/api/window", () => ({ getCurrentWindow: () => api }));
import { AppTitlebar } from "./AppTitlebar";
import { MobileBottomNav, Sidebar } from "./Sidebar";
import { WindowTitlebar } from "./WindowTitlebar";

let root: Root;
let container: HTMLDivElement;
beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  api.startDragging.mockClear();
  api.toggleMaximize.mockClear();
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
// jsdom doesn't apply `buttons`/`detail` from the MouseEvent constructor, so set them explicitly.
// Note `button` (0=left, 1=middle, 2=right) differs from the `buttons` bitmask
// (1=left, 2=right, 4=middle), so derive one from the other when not given.
const pressDrag = (el: Node, init: MouseEventInit) => {
  // Real mousedowns bubble; the drag listener lives on document, so the synthetic one must too.
  const e = new MouseEvent("mousedown", { bubbles: true, ...init });
  if (init.button === undefined) {
    const buttons = init.buttons ?? 1;
    const button = buttons & 1 ? 0 : buttons & 4 ? 1 : buttons & 2 ? 2 : -1;
    Object.defineProperty(e, "button", { value: button });
  }
  if (init.buttons !== undefined) Object.defineProperty(e, "buttons", { value: init.buttons });
  if (init.detail !== undefined) Object.defineProperty(e, "detail", { value: init.detail });
  return act(() => el.dispatchEvent(e));
};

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
    expect(container.querySelector("header")).not.toBeNull();
  });

  it("drags from non-interactive content in the titlebar band, not just the titlebar itself", async () => {
    await render(<WindowTitlebar chrome={{ style: "traffic-lights" }} />);
    // Stands in for a page header sitting under the pointer-events:none overlay.
    const pageContent = document.createElement("div");
    container.append(pageContent);
    await pressDrag(pageContent, { buttons: 1, detail: 1, clientY: 0 });
    expect(api.startDragging).toHaveBeenCalledOnce();
  });

  it("leaves clicks on controls in the titlebar band to the app", async () => {
    await render(<WindowTitlebar chrome={{ style: "traffic-lights" }} />);
    const chip = document.createElement("button");
    container.append(chip);
    await pressDrag(chip, { buttons: 1, detail: 1, clientY: 0 });
    expect(api.startDragging).not.toHaveBeenCalled();
  });

  it("shows the drag cursor over draggable band spots, not over controls or below the band", async () => {
    await render(<WindowTitlebar chrome={{ style: "traffic-lights" }} />);
    const pageContent = document.createElement("div");
    const chip = document.createElement("button");
    container.append(pageContent, chip);
    const move = (el: Node, clientY = 0) =>
      act(() => el.dispatchEvent(new MouseEvent("mousemove", { bubbles: true, clientY })));
    await move(pageContent);
    expect(document.documentElement.style.cursor).toBe("default");
    await move(chip);
    expect(document.documentElement.style.cursor).toBe("");
    await move(pageContent, 100);
    expect(document.documentElement.style.cursor).toBe("");
  });

  it("drags the window from the overlay titlebar on left-button mousedown", async () => {
    await render(<WindowTitlebar chrome={{ style: "traffic-lights" }} />);
    const header = container.querySelector("header") as HTMLElement;
    await pressDrag(header, { buttons: 1, detail: 1 });
    expect(api.startDragging).toHaveBeenCalledOnce();
  });

  it("ignores right-clicks and clicks on window controls so those buttons still work", async () => {
    await render(<WindowTitlebar chrome={{ style: "window-buttons", minimize: vi.fn(async () => {}), toggleMaximize: vi.fn(async () => {}), isMaximized: vi.fn(async () => false), close: vi.fn(async () => {}) }} />);
    const header = container.querySelector("header") as HTMLElement;
    // Right-click: never a drag.
    await pressDrag(header, { buttons: 2 });
    // Left-click on a window-control button: drag is skipped so the button works.
    const close = container.querySelector<HTMLButtonElement>('button[aria-label="Close window"]')!;
    await pressDrag(close, { buttons: 1, detail: 1 });
    expect(api.startDragging).not.toHaveBeenCalled();
  });

  it("maximizes on double-click instead of dragging", async () => {
    await render(<WindowTitlebar chrome={{ style: "window-buttons", minimize: vi.fn(async () => {}), toggleMaximize: vi.fn(async () => {}), isMaximized: vi.fn(async () => false), close: vi.fn(async () => {}) }} />);
    const header = container.querySelector("header") as HTMLElement;
    await pressDrag(header, { buttons: 1, detail: 2 });
    expect(api.toggleMaximize).toHaveBeenCalledOnce();
    expect(api.startDragging).not.toHaveBeenCalled();
  });

  it("handles the full double-click sequence: drag starts on the first press and ends before the second press maximizes", async () => {
    await render(<WindowTitlebar chrome={{ style: "window-buttons", minimize: vi.fn(async () => {}), toggleMaximize: vi.fn(async () => {}), isMaximized: vi.fn(async () => false), close: vi.fn(async () => {}) }} />);
    const header = container.querySelector("header") as HTMLElement;
    // First press of the double click starts a drag; the mouse is released
    // before the second press, so the native drag session is over by then.
    await pressDrag(header, { buttons: 1, detail: 1 });
    await pressDrag(header, { buttons: 1, detail: 2 });
    expect(api.startDragging).toHaveBeenCalledOnce();
    expect(api.toggleMaximize).toHaveBeenCalledOnce();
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
