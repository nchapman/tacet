// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  computeGridColumns,
  computeRequiredPages,
  computeVirtualGridRange,
  computeVirtualRange,
  useVirtualGrid,
  useVirtualWindow,
  type VirtualGridState,
  type VirtualWindowState,
} from "./virtualWindow";

describe("computeVirtualRange", () => {
  it("handles empty datasets cleanly", () => {
    expect(computeVirtualRange(0, 800, 0, 56)).toEqual({
      startIndex: 0,
      endIndex: -1,
      offsetY: 0,
      totalHeight: 0,
    });
  });

  it("treats a zero rowHeight as an empty window instead of dividing by zero", () => {
    expect(computeVirtualRange(0, 800, 50, 0)).toEqual({
      startIndex: 0,
      endIndex: -1,
      offsetY: 0,
      totalHeight: 0,
    });
  });

  it("mounts at least one row when the viewport is smaller than a row", () => {
    const range = computeVirtualRange(0, 10, 50, 56, 0, 0);
    expect(range.startIndex).toBe(0);
    expect(range.endIndex).toBe(0);
  });

  it("sizes totalHeight to the full list and mounts only the visible window plus overscan", () => {
    // 20,000 songs at 56px = 1,120,000px total height.
    // Viewport 560px (10 rows), scrolled to row 5,000 (280,000px), overscan 10.
    const range = computeVirtualRange(5000 * 56, 560, 20_000, 56, 10, 0);
    expect(range.totalHeight).toBe(20_000 * 56);
    expect(range.startIndex).toBe(4990);
    expect(range.endIndex).toBe(5019);
    expect(range.offsetY).toBe(4990 * 56);
  });

  it("clamps cleanly at the top and bottom of the list", () => {
    const top = computeVirtualRange(0, 560, 50, 56, 10, 12);
    expect(top.startIndex).toBe(0);
    expect(top.endIndex).toBe(19);
    expect(top.offsetY).toBe(0);

    // Overscrolling past the bottom (e.g. macOS rubber-band bounce) still keeps the
    // full bottom viewport + overscan mounted instead of collapsing to a single row.
    const bottom = computeVirtualRange(70 * 56, 560, 50, 56, 10, 0);
    expect(bottom.startIndex).toBe(30);
    expect(bottom.endIndex).toBe(49);
    expect(bottom.offsetY).toBe(30 * 56);
  });
});

describe("computeGridColumns", () => {
  it("maps container widths across mobile to wide desktop cleanly", () => {
    expect(computeGridColumns(360)).toBe(2);
    expect(computeGridColumns(480)).toBe(3);
    expect(computeGridColumns(640)).toBe(4);
    expect(computeGridColumns(820)).toBe(5);
    expect(computeGridColumns(1100)).toBe(6);
  });
});

describe("computeVirtualGridRange", () => {
  it("handles empty grids cleanly", () => {
    expect(computeVirtualGridRange(0, 800, 0, 6, 260, 28)).toEqual({
      startRow: 0,
      endRow: -1,
      startIndex: 0,
      endIndex: -1,
      offsetY: 0,
      totalHeight: 0,
    });
  });

  it("handles degenerate column counts and row strides cleanly", () => {
    const empty = { startRow: 0, endRow: -1, startIndex: 0, endIndex: -1, offsetY: 0, totalHeight: 0 };
    expect(computeVirtualGridRange(0, 800, 100, 0, 260)).toEqual(empty);
    expect(computeVirtualGridRange(0, 800, 100, 6, 0)).toEqual(empty);
  });

  it("virtualizes a huge 10,000-album 6-column grid by row stride", () => {
    // 10,000 albums / 6 cols = 1,667 rows (last row has 4 albums).
    // Row stride 260px (232px card + 28px gap), viewport 780px (3 rows), scrolled to row 500.
    const range = computeVirtualGridRange(500 * 260, 780, 10_000, 6, 260, 28, 2, 0);
    expect(range.totalHeight).toBe(1667 * 260 - 28);
    expect(range.startRow).toBe(498);
    expect(range.endRow).toBe(504);
    expect(range.startIndex).toBe(498 * 6);
    expect(range.endIndex).toBe(505 * 6 - 1);
    expect(range.offsetY).toBe(498 * 260);
  });

  it("clamps endIndex cleanly on a partial final row", () => {
    // 14 albums / 6 cols = 3 rows (last row has indices 12..13).
    const range = computeVirtualGridRange(0, 800, 14, 6, 260, 28, 2, 0);
    expect(range.startRow).toBe(0);
    expect(range.endRow).toBe(2);
    expect(range.startIndex).toBe(0);
    expect(range.endIndex).toBe(13);
    expect(range.totalHeight).toBe(3 * 260 - 28);
  });
});

describe("computeRequiredPages", () => {
  it("returns no pages for empty datasets, zero page size, or inverted ranges", () => {
    const empty = { visiblePages: [], prefetchPages: [] };
    expect(computeRequiredPages(0, 10, 0, 100)).toEqual(empty);
    expect(computeRequiredPages(0, 10, 500, 0)).toEqual(empty);
    expect(computeRequiredPages(5, 2, 500, 100)).toEqual(empty);
  });

  it("returns only the pages intersecting the visible window without over-fetching", () => {
    expect(computeRequiredPages(0, 25, 2500, 100, 25)).toEqual({
      visiblePages: [0],
      prefetchPages: [],
    });
  });

  it("prefetches the next page when approaching a page boundary", () => {
    expect(computeRequiredPages(60, 85, 2500, 100, 25)).toEqual({
      visiblePages: [0],
      prefetchPages: [1],
    });
  });

  it("fetches directly at an arbitrary jumped offset without touching intermediate pages", () => {
    // Jumped straight to tracks 14,510..14,540 in a 20,000-track library
    expect(computeRequiredPages(14_510, 14_540, 20_000, 100, 25)).toEqual({
      visiblePages: [145],
      prefetchPages: [144],
    });
  });

  it("spans two pages across a boundary and clamps at the final page", () => {
    expect(computeRequiredPages(640, 668, 669, 100, 25)).toEqual({
      visiblePages: [6],
      prefetchPages: [],
    });

    expect(computeRequiredPages(585, 615, 669, 100, 25)).toEqual({
      visiblePages: [5, 6],
      prefetchPages: [],
    });
  });
});

// ---------------------------------------------------------------------------
// Hook tests (jsdom): drive real DOM scroll/resize events through the hooks.
// ---------------------------------------------------------------------------

/** jsdom does no layout, so give the element a fixed clientHeight. */
function setClientHeight(el: HTMLElement, value: number) {
  Object.defineProperty(el, "clientHeight", { value, configurable: true });
}

function setClientWidth(el: HTMLElement, value: number) {
  Object.defineProperty(el, "clientWidth", { value, configurable: true });
}

function dispatchScroll(el: HTMLElement, top: number) {
  el.scrollTop = top;
  act(() => {
    el.dispatchEvent(new Event("scroll"));
  });
}

describe("useVirtualWindow", () => {
  let root: Root;
  let container: HTMLDivElement;
  let el: HTMLElement;
  let scrollRef: { current: HTMLElement };
  let state: VirtualWindowState;

  const opts = {
    totalCount: 20_000,
    rowHeight: 56,
    pageSize: 100,
    overscan: 10,
    enabled: true,
  };

  function Harness() {
    state = useVirtualWindow({ scrollRef, ...opts });
    return null;
  }

  const render = () => act(() => root.render(createElement(Harness)));

  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    vi.useFakeTimers();
    // Route rAF through fake timers so scroll-driven re-measures are deterministic.
    vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => window.setTimeout(() => cb(0), 0));
    vi.stubGlobal("cancelAnimationFrame", (id: number) => window.clearTimeout(id));
    el = document.createElement("div");
    setClientHeight(el, 560);
    scrollRef = { current: el };
    opts.enabled = true;
    document.body.append(el);
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => root.unmount());
    container.remove();
    el.remove();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("reads a restored scrollTop synchronously on mount, before paint", () => {
    el.scrollTop = 5000 * 56; // position restored by useScrollRestoration
    render();
    expect(state.startIndex).toBe(4990);
    expect(state.endIndex).toBe(5019);
    expect(state.visiblePages).toEqual([49, 50]);
    expect(state.settled).toBe(true);
  });

  it("updates the mounted window on scroll after the next animation frame", () => {
    render();
    expect(state.startIndex).toBe(0);

    dispatchScroll(el, 1000 * 56);
    // Coalesced into a rAF: not re-measured until the frame runs.
    expect(state.startIndex).toBe(0);
    act(() => vi.advanceTimersByTime(1));
    expect(state.startIndex).toBe(990);
    expect(state.endIndex).toBe(1019);
  });

  it("stays settled for small scrolls but marks large scrollbar jumps unsettled until they stop", () => {
    render();
    // Small scroll: well under the jump threshold (viewport * 2 = 1120px).
    dispatchScroll(el, 100);
    act(() => vi.advanceTimersByTime(1));
    expect(state.settled).toBe(true);

    // Large jump: scrollbar scrub far beyond the threshold.
    dispatchScroll(el, 60_000);
    expect(state.settled).toBe(false);
    act(() => vi.advanceTimersByTime(80));
    expect(state.settled).toBe(true);
  });

  it("restarts the settle debounce when another large jump lands mid-scrub", () => {
    render();
    dispatchScroll(el, 60_000);
    expect(state.settled).toBe(false);
    act(() => vi.advanceTimersByTime(50));
    dispatchScroll(el, 120_000);
    act(() => vi.advanceTimersByTime(50));
    // The first timer would have fired by now, but the second jump reset it.
    expect(state.settled).toBe(false);
    act(() => vi.advanceTimersByTime(30));
    expect(state.settled).toBe(true);
  });

  it("ignores metrics while the container is hidden (clientHeight 0)", () => {
    render();
    expect(state.startIndex).toBe(0);

    setClientHeight(el, 0); // e.g. mobile master/detail display:none toggle
    dispatchScroll(el, 99_999);
    act(() => vi.advanceTimersByTime(1));
    expect(state.startIndex).toBe(0);
    expect(state.totalHeight).toBe(20_000 * 56);
  });

  it("does not track scroll when disabled, and picks up position once enabled", () => {
    opts.enabled = false;
    el.scrollTop = 5000 * 56;
    render();
    expect(state.startIndex).toBe(0); // default metrics, listener never attached

    dispatchScroll(el, 6000 * 56);
    act(() => vi.advanceTimersByTime(1));
    expect(state.startIndex).toBe(0);

    opts.enabled = true;
    render();
    expect(state.startIndex).toBe(5990);
  });

  it("re-measures on window resize when ResizeObserver is unavailable", () => {
    render();
    expect(state.endIndex).toBe(19); // 560px viewport = 10 rows + 10 overscan - 1

    setClientHeight(el, 1120);
    act(() => window.dispatchEvent(new Event("resize")));
    expect(state.endIndex).toBe(29); // 20 rows + 10 overscan - 1
  });

  it("re-measures via ResizeObserver when available and disconnects on unmount", () => {
    const observers: Array<{ cb: ResizeObserverCallback; disconnected: boolean }> = [];
    class FakeResizeObserver {
      private entry: { cb: ResizeObserverCallback; disconnected: boolean };
      constructor(cb: ResizeObserverCallback) {
        this.entry = { cb, disconnected: false };
        observers.push(this.entry);
      }
      observe() {}
      disconnect() {
        this.entry.disconnected = true;
      }
    }
    vi.stubGlobal("ResizeObserver", FakeResizeObserver);

    render();
    expect(observers).toHaveLength(1);

    setClientHeight(el, 1120);
    act(() => observers[0].cb([], {} as ResizeObserver));
    expect(state.endIndex).toBe(29);

    act(() => root.unmount());
    expect(observers[0].disconnected).toBe(true);
    root = createRoot(container); // keep afterEach unmount valid
  });

  it("stops listening after unmount", () => {
    render();
    // Assert the cleanup directly: stale component state can't reveal a leaked listener
    // because React ignores setState on an unmounted root.
    const remove = vi.spyOn(el, "removeEventListener");
    act(() => root.unmount());
    root = createRoot(container);
    expect(remove).toHaveBeenCalledWith("scroll", expect.any(Function));
  });
});

describe("useVirtualGrid", () => {
  let root: Root;
  let container: HTMLDivElement;
  let scrollEl: HTMLElement;
  let gridEl: HTMLElement;
  let scrollRef: { current: HTMLElement };
  let gridRef: { current: HTMLElement };
  let state: VirtualGridState;

  function Harness() {
    state = useVirtualGrid({
      scrollRef,
      gridRef,
      totalCount: 10_000,
      pageSize: 100,
    });
    return null;
  }

  const render = () => act(() => root.render(createElement(Harness)));

  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    vi.useFakeTimers();
    vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => window.setTimeout(() => cb(0), 0));
    vi.stubGlobal("cancelAnimationFrame", (id: number) => window.clearTimeout(id));
    scrollEl = document.createElement("div");
    gridEl = document.createElement("div");
    scrollEl.append(gridEl);
    document.body.append(scrollEl);
    scrollRef = { current: scrollEl };
    gridRef = { current: gridEl };
    setClientHeight(scrollEl, 780);
    setClientWidth(gridEl, 1024);
    // Grid sits 24px below the scroll container's top edge; its rect moves up as we scroll.
    vi.spyOn(scrollEl, "getBoundingClientRect").mockReturnValue({ top: 100 } as DOMRect);
    vi.spyOn(gridEl, "getBoundingClientRect").mockImplementation(
      () => ({ top: 124 - scrollEl.scrollTop }) as DOMRect,
    );
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => root.unmount());
    container.remove();
    scrollEl.remove();
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it("derives columns, card height, and row stride from the measured grid width", () => {
    render();
    // 1024px / 6 cols with 20px gaps = 154px card + 48px footer = 202px; stride 230px.
    expect(state.columns).toBe(6);
    expect(state.cardHeight).toBe(202);
    expect(state.totalHeight).toBe(Math.ceil(10_000 / 6) * 230 - 28);
    expect(state.startRow).toBe(0);
    expect(state.startIndex).toBe(0);
    // 780px viewport = 4 rows, +3 overscan rows, partial-row clamp not needed here.
    expect(state.endRow).toBe(6);
    expect(state.endIndex).toBe(41);
  });

  it("accounts for the grid's offset below the scroll container top when scrolling", () => {
    render();
    // Row 500 lives at 500 * 230 + 24px of paddingTop.
    dispatchScroll(scrollEl, 500 * 230 + 24);
    act(() => vi.advanceTimersByTime(1));
    expect(state.startRow).toBe(497);
    expect(state.endRow).toBe(506);
    expect(state.startIndex).toBe(497 * 6);
    expect(state.offsetY).toBe(497 * 230);
  });

  it("marks large scrollbar jumps unsettled until scrolling stops", () => {
    render();
    // Jump threshold is max(780 * 2, 1200) = 1560px.
    dispatchScroll(scrollEl, 5000);
    expect(state.settled).toBe(false);
    act(() => vi.advanceTimersByTime(80));
    expect(state.settled).toBe(true);
  });

  it("recomputes columns when the grid resizes", () => {
    render();
    expect(state.columns).toBe(6);

    setClientWidth(gridEl, 480);
    act(() => window.dispatchEvent(new Event("resize")));
    expect(state.columns).toBe(3);
    // (480 - 2 * 20) / 3 = 146.67 -> 147px card + 48px footer.
    expect(state.cardHeight).toBe(195);
  });
});

describe("useVirtualGrid ResizeObserver", () => {
  let root: Root;
  let container: HTMLDivElement;
  let scrollEl: HTMLElement;
  let gridEl: HTMLElement;
  let scrollRef: { current: HTMLElement };
  let gridRef: { current: HTMLElement };
  let state: VirtualGridState;

  function Harness() {
    state = useVirtualGrid({
      scrollRef,
      gridRef,
      totalCount: 1000,
      pageSize: 100,
    });
    return null;
  }

  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    scrollEl = document.createElement("div");
    gridEl = document.createElement("div");
    scrollEl.append(gridEl);
    document.body.append(scrollEl);
    scrollRef = { current: scrollEl };
    gridRef = { current: gridEl };
    setClientHeight(scrollEl, 780);
    setClientWidth(gridEl, 1024);
    vi.spyOn(scrollEl, "getBoundingClientRect").mockReturnValue({ top: 0 } as DOMRect);
    vi.spyOn(gridEl, "getBoundingClientRect").mockReturnValue({ top: 0 } as DOMRect);
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => root.unmount());
    container.remove();
    scrollEl.remove();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it("observes both containers, re-measures on resize, and disconnects on unmount", () => {
    const observed: Element[] = [];
    let callback: ResizeObserverCallback | null = null;
    let disconnected = false;
    class FakeResizeObserver {
      constructor(cb: ResizeObserverCallback) {
        callback = cb;
      }
      observe(target: Element) {
        observed.push(target);
      }
      disconnect() {
        disconnected = true;
      }
    }
    vi.stubGlobal("ResizeObserver", FakeResizeObserver);

    act(() => root.render(createElement(Harness)));
    expect(observed).toEqual([scrollEl, gridEl]);
    expect(state.columns).toBe(6);

    setClientWidth(gridEl, 640);
    act(() => callback?.([], {} as ResizeObserver));
    expect(state.columns).toBe(4);

    act(() => root.unmount());
    expect(disconnected).toBe(true);
    root = createRoot(container); // keep afterEach unmount valid
  });
});
