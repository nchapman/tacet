// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { QobuzStatus } from "@/api/types";
import { useAppShortcuts, usePersistedPrefs, useServerSyncEffects } from "@/hooks/useAppEffects";
import { queryKeys } from "@/lib/query";

let root: Root;
let container: HTMLDivElement;
let queryClient: QueryClient;

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  window.localStorage.clear();
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
});

afterEach(async () => {
  await act(() => root.unmount());
  container.remove();
  queryClient.clear();
  window.localStorage.clear();
  vi.unstubAllGlobals();
});

function render(node: ReactNode) {
  return act(async () => {
    root.render(<QueryClientProvider client={queryClient}>{node}</QueryClientProvider>);
  });
}

describe("usePersistedPrefs", () => {
  it("reads defaults, tolerates corrupt storage, deduplicates genres, and persists updates", async () => {
    window.localStorage.setItem("tacet.discoverGenres", "not-json");
    let state: ReturnType<typeof usePersistedPrefs> | null = null;

    function Harness() {
      state = usePersistedPrefs();
      return null;
    }

    await render(<Harness />);
    expect(state!.groupVersions).toBe(true);
    expect(state!.discoverGenreIds).toEqual([]);

    await act(async () => {
      state!.setGroupVersions(false);
      state!.setDiscoverGenreIds([42, -1, 7, 42, 3.5, 0]);
    });
    expect(state!.groupVersions).toBe(false);
    expect(window.localStorage.getItem("tacet.groupVersions")).toBe("0");
    expect(state!.discoverGenreIds).toEqual([7, 42]);
    expect(window.localStorage.getItem("tacet.discoverGenres")).toBe("[7,42]");

    await act(async () => {
      state!.setDiscoverGenreIds([]);
    });
    expect(window.localStorage.getItem("tacet.discoverGenres")).toBeNull();
  });
});

describe("useServerSyncEffects", () => {
  it("invalidates library queries only when libraryEtag changes after initial value", async () => {
    const invalidateSpy = vi.spyOn(queryClient, "invalidateQueries");

    function Harness({ etag, qobuz }: { etag?: string; qobuz: QobuzStatus | null }) {
      useServerSyncEffects(etag, qobuz);
      return null;
    }

    await render(<Harness etag="v1" qobuz={null} />);
    expect(invalidateSpy).not.toHaveBeenCalled();

    await render(<Harness etag="v1" qobuz={null} />);
    expect(invalidateSpy).not.toHaveBeenCalled();

    await render(<Harness etag="v2" qobuz={null} />);
    expect(invalidateSpy).toHaveBeenCalledWith({ queryKey: queryKeys.library.all });
    expect(invalidateSpy).toHaveBeenCalledWith({ queryKey: queryKeys.recommendations.all });
  });

  it("clears Qobuz caches on sign-out and account switch, but not on initial hydration", async () => {
    const removeSpy = vi.spyOn(queryClient, "removeQueries");

    function Harness({ qobuz }: { qobuz: QobuzStatus | null }) {
      useServerSyncEffects(undefined, qobuz);
      return null;
    }

    const baseQobuz = { configured: true as const, maxFormatId: 27, maxQuality: "flac_24_192" as const };

    await render(<Harness qobuz={{ ...baseQobuz, authenticated: true, userName: "alice", cacheEpoch: "a" }} />);
    expect(removeSpy).not.toHaveBeenCalled();

    // Switching accounts clears cached Qobuz/discover queries.
    await render(<Harness qobuz={{ ...baseQobuz, authenticated: true, userName: "alice", cacheEpoch: "b" }} />);
    expect(removeSpy).toHaveBeenCalledWith({ queryKey: queryKeys.qobuz.all });
    expect(removeSpy).toHaveBeenCalledWith({ queryKey: queryKeys.discover.all });

    removeSpy.mockClear();
    // Signing out clears cached Qobuz/discover queries.
    await render(<Harness qobuz={{ ...baseQobuz, authenticated: false, cacheEpoch: "c" }} />);
    expect(removeSpy).toHaveBeenCalledWith({ queryKey: queryKeys.qobuz.all });
  });
});

describe("useAppShortcuts", () => {
  it("handles Cmd/Ctrl+K, '/', and Space while ignoring focused form controls", async () => {
    const onTransport = vi.fn();
    const onOpenSearch = vi.fn();

    function Harness({ state, playable }: { state: string; playable: boolean }) {
      useAppShortcuts({
        activeState: state,
        activeHasPlayable: playable,
        onTransport,
        onOpenSearch,
      });
      return (
        <div>
          <input data-testid="search-input" />
          <button type="button" data-testid="btn">
            Click
          </button>
        </div>
      );
    }

    await render(<Harness state="playing" playable={true} />);

    // Cmd+K opens search even from an input.
    const input = container.querySelector("input")!;
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "k", metaKey: true, bubbles: true }));
    expect(onOpenSearch).toHaveBeenCalledTimes(1);

    // '/' inside input is ignored, '/' on window opens search.
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "/", bubbles: true }));
    expect(onOpenSearch).toHaveBeenCalledTimes(1);
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "/", bubbles: true }));
    expect(onOpenSearch).toHaveBeenCalledTimes(2);

    // Space toggles pause when playing on window, ignored on input or button.
    input.dispatchEvent(new KeyboardEvent("keydown", { code: "Space", bubbles: true }));
    container.querySelector("button")!.dispatchEvent(new KeyboardEvent("keydown", { code: "Space", bubbles: true }));
    expect(onTransport).not.toHaveBeenCalled();

    window.dispatchEvent(new KeyboardEvent("keydown", { code: "Space", bubbles: true }));
    expect(onTransport).toHaveBeenLastCalledWith("pause");

    // Space sends play when paused, ignored when nothing is playable.
    await render(<Harness state="paused" playable={true} />);
    window.dispatchEvent(new KeyboardEvent("keydown", { code: "Space", bubbles: true }));
    expect(onTransport).toHaveBeenLastCalledWith("play");

    onTransport.mockClear();
    await render(<Harness state="stopped" playable={false} />);
    window.dispatchEvent(new KeyboardEvent("keydown", { code: "Space", bubbles: true }));
    expect(onTransport).not.toHaveBeenCalled();
  });
});
