// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { tacetClient } from "@/api/client";
import type { LibrarySearchResult, QobuzSearchResult } from "@/api/types";
import { useUnifiedSearch } from "@/components/search/useUnifiedSearch";

let root: Root;
let container: HTMLDivElement;
let queryClient: QueryClient;

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
});

afterEach(async () => {
  await act(() => root.unmount());
  container.remove();
  queryClient.clear();
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

function render(node: ReactNode) {
  return act(async () => {
    root.render(<QueryClientProvider client={queryClient}>{node}</QueryClientProvider>);
  });
}

const sampleLibResult: LibrarySearchResult = {
  query: "miles",
  topResult: {
    type: "artist",
    score: 100,
    artist: { name: "Miles Davis", albumCount: 4, trackCount: 25, providers: ["local"] },
  },
  artists: [{ name: "Miles Davis", albumCount: 4, trackCount: 25, providers: ["local"] }],
  albums: [
    {
      id: "alb-local-1",
      source: "local",
      provider: "local",
      title: "Kind of Blue",
      artist: "Miles Davis",
      trackCount: 5,
      durationSec: 2700,
    },
  ],
  tracks: [
    {
      id: "tr-local-1",
      source: "local",
      provider: "local",
      title: "So What",
      artist: "Miles Davis",
      album: "Kind of Blue",
      durationSec: 562,
      mime: "audio/flac",
      ext: ".flac",
    },
  ],
};

const sampleQobuzResult: QobuzSearchResult = {
  artists: [
    { id: 1, name: "Miles Davis!" }, // Similar names need not represent the same artist.
    { id: 2, name: "Bill Evans" },
  ],
  albums: [
    {
      id: "qobuz:999",
      source: "qobuz",
      provider: "qobuz",
      title: "Kind of Blue",
      artist: "Miles Davis",
      trackCount: 5,
      durationSec: 2700,
    },
    {
      id: "qobuz:1000",
      source: "qobuz",
      provider: "qobuz",
      title: "In a Silent Way",
      artist: "Miles Davis",
      trackCount: 2,
      durationSec: 2300,
    },
  ],
  tracks: [
    {
      id: "qobuz:tr-1",
      source: "qobuz",
      provider: "qobuz",
      title: "So What",
      artist: "Miles Davis",
      album: "Kind of Blue",
      durationSec: 562,
      mime: "audio/flac",
      ext: ".flac",
    },
    {
      id: "qobuz:tr-2",
      source: "qobuz",
      provider: "qobuz",
      title: "Blue in Green",
      artist: "Miles Davis",
      album: "Kind of Blue",
      durationSec: 327,
      mime: "audio/flac",
      ext: ".flac",
    },
  ],
};

describe("useUnifiedSearch", () => {
  let result: ReturnType<typeof useUnifiedSearch>;
  function Harness({ q, connected = true }: { q: string; connected?: boolean }) {
    result = useUnifiedSearch(q, connected);
    return null;
  }

  async function advance(ms: number) {
    await act(async () => { await vi.advanceTimersByTimeAsync(ms); });
    await act(async () => { await vi.advanceTimersByTimeAsync(1); });
  }

  it("paints the fast tier first and renders the server's additional results without filtering by title", async () => {
    const spy = vi.spyOn(tacetClient, "getUnifiedSearch")
      .mockResolvedValueOnce({ library: sampleLibResult, remote: null })
      .mockResolvedValueOnce({ library: sampleLibResult, remote: sampleQobuzResult });
    await render(<Harness q="" />);
    await render(<Harness q="miles" />);
    expect(result.libLoading).toBe(true);
    expect(result.qobuzLoading).toBe(true);
    expect(spy).not.toHaveBeenCalled();

    await advance(60);
    expect(spy).toHaveBeenCalledExactlyOnceWith("miles", "library", 8, { signal: expect.anything() });
    expect(result.hasLibMatches).toBe(true);
    expect(result.visibleLibArtists).toEqual([]);
    expect(result.visibleLibAlbums).toHaveLength(1);
    expect(result.dedupedQobuz).toBeNull();

    await advance(220);
    expect(spy).toHaveBeenLastCalledWith("miles", "all", 8, { signal: expect.anything() });
    expect(result.dedupedQobuz).toEqual({ ...sampleQobuzResult, playlists: [] });
    expect(result.hasQobuzMatches).toBe(true);

    await render(<Harness q="other" />);
    expect(result.dedupedQobuz).toBeNull();
    await render(<Harness q="" />);
    expect(result.libRes).toBeNull();
    expect(result.libLoading).toBe(false);
  });

  it("skips the all tier when disconnected", async () => {
    const spy = vi.spyOn(tacetClient, "getUnifiedSearch").mockResolvedValue({ library: sampleLibResult, remote: null });
    await render(<Harness q="miles" connected={false} />);
    await advance(400);
    expect(spy).toHaveBeenCalledExactlyOnceWith("miles", "library", 8, { signal: expect.anything() });
    expect(result.qobuzLoading).toBe(false);
    expect(result.dedupedQobuz).toBeNull();
  });

  it("keeps the library and shows a remote failure independently", async () => {
    vi.spyOn(tacetClient, "getUnifiedSearch").mockResolvedValue({
      library: sampleLibResult, remote: null, remoteError: "Qobuz unavailable",
    });
    await render(<Harness q="miles" />);
    await advance(1);
    expect(result.qobuzErr).toBe("Qobuz unavailable");
    expect(result.libErr).toBe("");
    expect(result.hasLibMatches).toBe(true);
  });
});
