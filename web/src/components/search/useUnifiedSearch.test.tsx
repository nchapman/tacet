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
    { id: 1, name: "Miles Davis!" }, // duplicate after normalization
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
  it("debounces library and Qobuz searches, deduplicates Qobuz overlaps, and hides singleton topResult", async () => {
    const searchLibrarySpy = vi
      .spyOn(tacetClient, "searchLibrary")
      .mockResolvedValue(sampleLibResult);
    const qobuzSearchSpy = vi
      .spyOn(tacetClient, "qobuzSearch")
      .mockResolvedValue(sampleQobuzResult);

    let result: ReturnType<typeof useUnifiedSearch> | null = null;
    function Harness({ q, connected }: { q: string; connected: boolean }) {
      result = useUnifiedSearch(q, connected);
      return null;
    }

    // Start empty, then type "miles" so both 60ms and 280ms debounces are exercised.
    await render(<Harness q="" connected={true} />);
    await render(<Harness q="miles" connected={true} />);
    expect(result!.libLoading).toBe(true);
    expect(result!.qobuzLoading).toBe(true);
    expect(searchLibrarySpy).not.toHaveBeenCalled();

    // After 60ms, library fires while Qobuz is still debouncing.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(60);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1);
    });
    expect(searchLibrarySpy).toHaveBeenCalledTimes(1);
    expect(qobuzSearchSpy).not.toHaveBeenCalled();
    expect(result!.hasLibMatches).toBe(true);
    // Singleton artist promoted to topResult is omitted from the artists shelf.
    expect(result!.visibleLibArtists).toEqual([]);
    expect(result!.visibleLibAlbums).toHaveLength(1);

    // After 280ms total, Qobuz fires and deduplicates overlapping artist/album/track.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(220);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1);
    });
    expect(qobuzSearchSpy).toHaveBeenCalledTimes(1);
    expect(result!.dedupedQobuz!.artists.map((a) => a.name)).toEqual(["Bill Evans"]);
    expect(result!.dedupedQobuz!.albums.map((a) => a.title)).toEqual(["In a Silent Way"]);
    expect(result!.dedupedQobuz!.tracks.map((t) => t.title)).toEqual(["Blue in Green"]);
    expect(result!.hasQobuzMatches).toBe(true);

    // Clearing the query clears visible results immediately.
    await render(<Harness q="" connected={true} />);
    expect(result!.libRes).toBeNull();
    expect(result!.dedupedQobuz).toBeNull();
    expect(result!.libLoading).toBe(false);
  });

  it("skips Qobuz search completely when disconnected", async () => {
    vi.spyOn(tacetClient, "searchLibrary").mockResolvedValue(sampleLibResult);
    const qobuzSearchSpy = vi.spyOn(tacetClient, "qobuzSearch").mockResolvedValue(sampleQobuzResult);

    let result: ReturnType<typeof useUnifiedSearch> | null = null;
    function Harness() {
      result = useUnifiedSearch("miles", false);
      return null;
    }

    await render(<Harness />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(400);
    });
    expect(qobuzSearchSpy).not.toHaveBeenCalled();
    expect(result!.qobuzLoading).toBe(false);
    expect(result!.dedupedQobuz).toBeNull();
  });

  it("deduplicates Qobuz playlists already synced into the library", async () => {
    vi.spyOn(tacetClient, "searchLibrary").mockResolvedValue({
      ...sampleLibResult,
      playlists: [
        {
          id: "qobuz:555",
          source: "qobuz",
          isReadOnly: true,
          name: "Jazz Classics",
          mosaicArtworkUrls: [],
          trackCount: 20,
          durationSec: 4200,
          createdAt: "2024-01-01T00:00:00Z",
          updatedAt: "2024-01-01T00:00:00Z",
        },
        {
          id: "local:imp",
          source: "local",
          externalId: "888",
          isReadOnly: false,
          name: "Imported Mix",
          mosaicArtworkUrls: [],
          trackCount: 9,
          durationSec: 2100,
          createdAt: "2024-01-01T00:00:00Z",
          updatedAt: "2024-01-01T00:00:00Z",
        },
        {
          id: "local:abc",
          source: "local",
          isReadOnly: false,
          name: "Road Trip Jazz",
          mosaicArtworkUrls: [],
          trackCount: 12,
          durationSec: 3000,
          createdAt: "2024-01-01T00:00:00Z",
          updatedAt: "2024-01-01T00:00:00Z",
        },
      ],
    });
    vi.spyOn(tacetClient, "qobuzSearch").mockResolvedValue({
      artists: [],
      albums: [],
      tracks: [],
      playlists: [
        { playlistId: 555, name: "Jazz Classics", trackCount: 20 }, // synced already
        { playlistId: 888, name: "Imported Mix", trackCount: 9 }, // imported already
        { playlistId: 777, name: "Focus Mix", trackCount: 33 },
      ],
    });

    let result: ReturnType<typeof useUnifiedSearch> | null = null;
    function Harness() {
      result = useUnifiedSearch("miles", true);
      return null;
    }

    await render(<Harness />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(400);
    });
    expect(result!.visibleLibPlaylists.map((p) => p.id)).toEqual([
      "qobuz:555",
      "local:imp",
      "local:abc",
    ]);
    expect(result!.dedupedQobuz?.playlists.map((p) => p.playlistId)).toEqual([777]);
    expect(result!.hasQobuzMatches).toBe(true);
  });

  it("preserves distinct non-Latin (CJK) Qobuz results instead of collapsing them to empty keys", async () => {
    vi.spyOn(tacetClient, "searchLibrary").mockResolvedValue({
      query: "坂本",
      artists: [{ name: "坂本龍一", albumCount: 2, trackCount: 15, providers: ["local"] }],
      albums: [],
      tracks: [],
    });
    vi.spyOn(tacetClient, "qobuzSearch").mockResolvedValue({
      artists: [
        { id: 10, name: "坂本龍一" }, // exact CJK duplicate
        { id: 11, name: "久石譲" }, // distinct CJK artist
        { id: 12, name: "!!!" }, // punctuation-only edge case
      ],
      albums: [],
      tracks: [],
    });

    let result: ReturnType<typeof useUnifiedSearch> | null = null;
    function Harness() {
      result = useUnifiedSearch("坂本", true);
      return null;
    }

    await render(<Harness />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1);
    });
    expect(result!.dedupedQobuz?.artists.map((a) => a.name)).toEqual(["久石譲", "!!!"]);
  });
});
