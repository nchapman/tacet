// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { MemoryRouter, useNavigate, type NavigateFunction } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ScrollStore, scrollStore, useScrollRestoration } from "./scroll";

type ScrollRestorationOptions = NonNullable<Parameters<typeof useScrollRestoration>[1]>;

describe("ScrollStore", () => {
  it("stores, rounds, clamps, and evicts least-recently-used scroll positions", () => {
    const store = new ScrollStore(2);
    store.save("a", 412.6);
    store.save("b", -15);
    expect(store.get("a")).toBe(413);
    expect(store.get("b")).toBe(0);

    // Access 'a' again so 'b' is evicted when 'c' is added.
    store.get("a");
    store.save("c", 900);

    expect(store.get("a")).toBe(413);
    expect(store.get("b")).toBeUndefined();
    expect(store.get("c")).toBe(900);
    expect(store.size()).toBe(2);
  });
});

// ---------------------------------------------------------------------------
// useScrollRestoration (jsdom): real MemoryRouter navigations against a scroll
// container whose scrollTop clamps to a controllable max, like a real browser.
// ---------------------------------------------------------------------------

describe("ScrollStore lifecycle", () => {
  it("re-saving an existing key refreshes its recency", () => {
    const store = new ScrollStore(2);
    store.save("a", 100);
    store.save("b", 200);
    store.save("a", 150); // 'a' is now most-recently-used
    store.save("c", 300); // evicts 'b', not 'a'
    expect(store.get("a")).toBe(150);
    expect(store.get("b")).toBeUndefined();
    expect(store.get("c")).toBe(300);
  });

  it("clear() drops every saved position", () => {
    const store = new ScrollStore();
    store.save("a", 100);
    store.save("b", 200);
    store.clear();
    expect(store.size()).toBe(0);
    expect(store.get("a")).toBeUndefined();
  });
});

describe("useScrollRestoration", () => {
  let root: Root;
  let mountPoint: HTMLDivElement;
  let el: HTMLDivElement;
  let maxScroll: number;
  let navigate: NavigateFunction;
  let options: ScrollRestorationOptions | undefined;

  function Harness() {
    navigate = useNavigate();
    useScrollRestoration({ current: el }, options);
    return null;
  }

  const render = () =>
    act(() => root.render(createElement(MemoryRouter, { initialEntries: ["/a"] }, createElement(Harness))));

  /** Set scrollTop and fire the passive scroll listener, like a user scroll. */
  const scrollTo = (top: number) =>
    act(() => {
      el.scrollTop = top;
      el.dispatchEvent(new Event("scroll"));
    });

  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    scrollStore.clear();
    options = undefined;
    maxScroll = 10_000;
    el = document.createElement("div");
    let top = 0;
    Object.defineProperty(el, "scrollTop", {
      configurable: true,
      get: () => top,
      set: (v: number) => {
        top = Math.max(0, Math.min(v, maxScroll));
      },
    });
    document.body.append(el);
    mountPoint = document.createElement("div");
    document.body.append(mountPoint);
    root = createRoot(mountPoint);
  });

  afterEach(async () => {
    await act(async () => root.unmount());
    mountPoint.remove();
    el.remove();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it("saves scroll positions under both location and route keys", () => {
    render();
    scrollTo(300);
    expect(scrollStore.get("route:stage:/a")).toBe(300);
    expect(scrollStore.size()).toBe(2); // loc: + route: entries
  });

  it("resets scrollTop to 0 on PUSH navigations by default", () => {
    render();
    scrollTo(300);
    act(() => navigate("/b"));
    expect(el.scrollTop).toBe(0);
  });

  it("keeps scrollTop on PUSH when resetOnPush is false (persistent split-pane rails)", () => {
    options = { resetOnPush: false };
    render();
    scrollTo(300);
    act(() => navigate("/b"));
    expect(el.scrollTop).toBe(300);
  });

  it("restores the exact saved pixel synchronously on Back and Forward", () => {
    render();
    scrollTo(300);
    act(() => navigate("/b"));
    scrollTo(50);
    act(() => navigate(-1)); // POP back to /a
    expect(el.scrollTop).toBe(300);
    act(() => navigate(1)); // POP forward to /b
    expect(el.scrollTop).toBe(50);
  });

  it("falls back to the route key when the location key has no saved position", () => {
    scrollStore.save("route:stage:/a", 250);
    render(); // initial navigationType is POP
    expect(el.scrollTop).toBe(250);
  });

  it("prefers the location-key position over the route-key position", () => {
    render();
    scrollTo(300); // saves loc + route keys for this exact history entry
    act(() => root.unmount());
    scrollStore.save("route:stage:/a", 999); // stale route-level fallback
    root = createRoot(mountPoint);
    render(); // fresh POP to the same location key
    expect(el.scrollTop).toBe(300);
  });

  it("resets to 0 on POP when nothing was ever saved", () => {
    el.scrollTop = 400;
    render();
    expect(el.scrollTop).toBe(0);
  });

  it("keeps the current scrollTop on REPLACE navigations", () => {
    render();
    scrollTo(300);
    act(() => navigate("/a?canonical=1", { replace: true }));
    expect(el.scrollTop).toBe(300);
  });

  it("isolates namespaces into independent stores", () => {
    options = { namespace: "artists-rail" };
    render();
    scrollTo(200);
    expect(scrollStore.get("route:artists-rail:/a")).toBe(200);
    expect(scrollStore.get("route:stage:/a")).toBeUndefined();
  });

  it("honors a custom routeKey override", () => {
    options = { routeKey: "albums-grid" };
    render();
    scrollTo(120);
    expect(scrollStore.get("route:stage:albums-grid")).toBe(120);
  });

  it("does nothing when disabled: no restore and no save", () => {
    options = { enabled: false };
    scrollStore.save("route:stage:/a", 250);
    render();
    expect(el.scrollTop).toBe(0);
    scrollTo(400);
    expect(scrollStore.get("route:stage:/a")).toBe(250); // untouched
  });

  describe("cold-cache async restore", () => {
    let roCallbacks: Array<() => void>;
    let roTargets: Element[];
    let disconnected: number;

    beforeEach(() => {
      vi.useFakeTimers();
      roCallbacks = [];
      roTargets = [];
      disconnected = 0;
      class FakeResizeObserver {
        constructor(cb: () => void) {
          roCallbacks.push(cb);
        }
        observe(target: Element) {
          roTargets.push(target);
        }
        disconnect() {
          disconnected += 1;
        }
      }
      vi.stubGlobal("ResizeObserver", FakeResizeObserver);
    });

    afterEach(() => {
      vi.useRealTimers();
    });

    it("retries until async content grows tall enough, without saving the clamped position", () => {
      const content = document.createElement("div");
      el.append(content);
      maxScroll = 100; // content not loaded yet: browser clamps the restore
      scrollStore.save("route:stage:/a", 500);
      render();
      expect(el.scrollTop).toBe(100);
      // Watches both the container and its content for the async height growth.
      expect(roTargets).toEqual([el, content]);

      // The clamped position must not clobber the saved 500 while restoring.
      act(() => el.dispatchEvent(new Event("scroll")));
      expect(scrollStore.get("route:stage:/a")).toBe(500);

      maxScroll = 10_000; // data arrived; content grew
      act(() => roCallbacks.forEach((cb) => cb()));
      expect(el.scrollTop).toBe(500);

      // Restore finished: further resizes don't re-apply, and scrolling saves again.
      scrollTo(600);
      expect(scrollStore.get("route:stage:/a")).toBe(600);
      act(() => roCallbacks.forEach((cb) => cb()));
      expect(el.scrollTop).toBe(600);
    });

    it("cancels the pending restore when the user scrolls with the wheel", () => {
      maxScroll = 100;
      scrollStore.save("route:stage:/a", 500);
      render();
      act(() => el.dispatchEvent(new Event("wheel")));
      maxScroll = 10_000;
      act(() => roCallbacks.forEach((cb) => cb()));
      expect(el.scrollTop).toBe(100); // user took over; no snap back to 500
      expect(disconnected).toBeGreaterThan(0);
    });

    it("gives up after the restore timeout", () => {
      maxScroll = 100;
      scrollStore.save("route:stage:/a", 500);
      render();
      act(() => vi.advanceTimersByTime(1500));
      maxScroll = 10_000;
      act(() => roCallbacks.forEach((cb) => cb()));
      expect(el.scrollTop).toBe(100);
    });
  });
});
