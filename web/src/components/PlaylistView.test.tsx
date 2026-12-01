// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { tacetClient } from "@/api/client";
import type { PlaylistDetail, PlaylistSuggestionsResponse, Track } from "@/api/types";
import { PlaylistView } from "@/components/PlaylistView";
import { TooltipProvider } from "@/components/ui/tooltip";

let root: Root;
let container: HTMLDivElement;

function mkTrack(overrides: Partial<Track> = {}): Track {
  return {
    id: "local:t1",
    source: "local",
    sourceType: "local",
    provider: "local",
    externalId: "",
    title: "Neon Skyline",
    artist: "Andy Shauf",
    album: "The Neon Skyline",
    albumId: "local:a1",
    durationSec: 210,
    mime: "audio/flac",
    ext: ".flac",
    artworkUrl: "",
    ...overrides,
  };
}

function mkPlaylist(overrides: Partial<PlaylistDetail> = {}): PlaylistDetail {
  const localTrack = mkTrack();
  const qobuzTrack = mkTrack({
    id: "qobuz:200",
    source: "qobuz",
    sourceType: "remote",
    provider: "qobuz",
    title: "English Harbour",
    artist: "The Barr Brothers",
  });
  return {
    id: "local:p1",
    name: "Neon",
    description: "",
    source: "local",
    isReadOnly: false,
    trackCount: 2,
    durationSec: 420,
    mosaicArtworkUrls: [],
    createdAt: "2026-01-01T00:00:00Z",
    updatedAt: "2026-01-01T00:00:00Z",
    items: [
      {
        id: "pli:1",
        position: 0,
        trackId: localTrack.id,
        addedAt: "2026-01-01T00:00:00Z",
        available: true,
        track: localTrack,
      },
      {
        id: "pli:2",
        position: 1,
        trackId: qobuzTrack.id,
        addedAt: "2026-01-01T00:00:00Z",
        available: true,
        track: qobuzTrack,
      },
    ],
    ...overrides,
  };
}

function makeQueryClient() {
  return new QueryClient({
    defaultOptions: {
      queries: { retry: false, gcTime: 0 },
    },
  });
}

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await new Promise((r) => setTimeout(r, 0));
  });
}

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function renderView(node: ReactNode, qc: QueryClient) {
  await act(async () => {
    root.render(
      <QueryClientProvider client={qc}>
        <TooltipProvider>{node}</TooltipProvider>
      </QueryClientProvider>,
    );
  });
  await flush();
  await flush();
}

describe("PlaylistView", () => {
  it("defaults local playlists to local suggestions, marks Qobuz rows with Cloud, and confirms enabling Qobuz sync", async () => {
    const qc = makeQueryClient();
    const playlist = mkPlaylist();
    const suggestions: PlaylistSuggestionsResponse = {
      tracks: [
        mkTrack({
          id: "qobuz:999",
          source: "qobuz",
          sourceType: "remote",
          provider: "qobuz",
          title: "Rose Petals",
          artist: "S. Carey",
        }),
      ],
      sourceCounts: { qobuz_dynamic: 1 },
      signalsUsed: ["recommender", "qobuz"],
    };

    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(playlist);
    const suggSpy = vi.spyOn(tacetClient, "getPlaylistSuggestions").mockResolvedValue(suggestions);
    const syncSpy = vi
      .spyOn(tacetClient, "updatePlaylist")
      .mockResolvedValue({ ...playlist, source: "qobuz" });

    await renderView(
      <PlaylistView
        playlistId="local:p1"
        qobuzConnected
        onBack={vi.fn()}
        onPlay={vi.fn()}
        onAdd={vi.fn()}
        onOpenAlbumId={vi.fn()}
        onOpenArtist={vi.fn()}
        onOpenPlaylist={vi.fn()}
      />,
      qc,
    );

    // Local playlists default suggestions to scope=local.
    expect(suggSpy).toHaveBeenCalledWith(
      "local:p1",
      expect.objectContaining({ scope: "local" }),
      expect.any(Object),
    );

    // Both the Qobuz playlist row and the Qobuz suggested track show the Cloud marker.
    const cloudMarkers = container.querySelectorAll('[aria-label="Qobuz track"]');
    expect(cloudMarkers.length).toBe(2);

    // Clicking Sync to Qobuz opens the inline confirmation pill before calling the API.
    const syncBtn = container.querySelector<HTMLButtonElement>('button[aria-label="Sync to Qobuz"]');
    expect(syncBtn).not.toBeNull();
    await act(async () => {
      syncBtn!.click();
    });
    expect(syncSpy).not.toHaveBeenCalled();
    expect(container.textContent).toContain("Sync this playlist to Qobuz?");

    // Confirming triggers updatePlaylist(id, { syncToQobuz: true }).
    const confirmBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Sync",
    );
    expect(confirmBtn).toBeDefined();
    await act(async () => {
      confirmBtn!.click();
    });
    expect(syncSpy).toHaveBeenCalledWith("local:p1", { syncToQobuz: true });
  });

  it("defaults Qobuz playlists to qobuz suggestions and shows CloudOff on unsynced local tracks", async () => {
    const qc = makeQueryClient();
    const base = mkPlaylist({ id: "qobuz:3346384", source: "qobuz" });
    base.items[0] = { ...base.items[0], notSynced: true };

    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(base);
    const suggSpy = vi.spyOn(tacetClient, "getPlaylistSuggestions").mockResolvedValue({
      tracks: [],
      sourceCounts: {},
      signalsUsed: [],
    });

    await renderView(
      <PlaylistView
        playlistId="qobuz:3346384"
        qobuzConnected
        onBack={vi.fn()}
        onPlay={vi.fn()}
        onAdd={vi.fn()}
        onOpenAlbumId={vi.fn()}
        onOpenArtist={vi.fn()}
        onOpenPlaylist={vi.fn()}
      />,
      qc,
    );

    expect(suggSpy).toHaveBeenCalledWith(
      "qobuz:3346384",
      expect.objectContaining({ scope: "qobuz" }),
      expect.any(Object),
    );
    expect(container.querySelectorAll('[aria-label="Local only, not synced to Qobuz"]').length).toBe(1);
    expect(container.querySelectorAll('[aria-label="Qobuz track"]').length).toBe(1);
  });
});
