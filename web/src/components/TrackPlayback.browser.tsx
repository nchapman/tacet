import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { MemoryRouter } from "react-router";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import type { MixDetail, PlaylistDetail, Track } from "@/api/types";
import { tacetClient } from "@/api/client";
import { AlbumView } from "@/components/AlbumView";
import type { CollectionZone } from "@/components/TrackPlayback";
import { MixView } from "@/components/MixView";
import { PlaylistView } from "@/components/PlaylistView";
import { TooltipProvider } from "@/components/ui/tooltip";
import { queryKeys } from "@/lib/query";
import "@/styles/global.css";

const tracks: Track[] = ["Overture", "Finale"].map((title, index) => ({
  id: `local:${index}`, source: "local", title, artist: "Test Artist", album: "Suite",
  durationSec: 120, mime: "audio/flac", ext: ".flac",
}));
const mix: MixDetail = { id: "artist:1", source: "daily", mixNumber: 1, artistName: "Test Artist", tracks };
const button = (name: string) => page.getByRole("button", { name, exact: true });

interface PlaybackOptions {
  remote?: boolean;
  current?: Track;
  playing?: boolean;
  queued?: Track[];
  shuffle?: boolean;
}

function renderView(node: ReactNode, client = new QueryClient()) {
  const container = document.body.appendChild(document.createElement("div"));
  const root = createRoot(container);
  onTestFinished(() => {
    root.unmount();
    container.remove();
    client.clear();
    vi.restoreAllMocks();
  });
  root.render(
    <QueryClientProvider client={client}>
      <MemoryRouter>
        <TooltipProvider>{node}</TooltipProvider>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

function mount(view: "mix" | "album", { current, playing, queued = tracks, shuffle, remote }: PlaybackOptions = {}) {
  const client = new QueryClient();
  client.setQueryDefaults(queryKeys.home(null), { staleTime: Infinity });
  client.setQueryData(queryKeys.home(null), { sections: [] });
  client.setQueryData(queryKeys.mixes.detail(mix.id), mix);
  vi.spyOn(tacetClient, "getSimilarAlbums").mockResolvedValue({ items: [] });
  const activeZone: CollectionZone = {
    currentTrack: current,
    state: playing ? "playing" : current ? "paused" : "stopped",
    queue: queued.map((track, i) => ({ itemId: String(i), track })),
    shuffle,
  };
  const playback = {
    activeZone,
    onPlay: vi.fn(),
    onTogglePlayPause: vi.fn(),
    onAdd: vi.fn(),
    onStartRadio: vi.fn(),
    onBack: vi.fn(),
  };
  const album = {
    id: "suite", source: remote ? "qobuz" : "local", artist: "Test Artist", title: "Suite", trackCount: 2,
    inLibrary: remote,
    tracks: remote ? tracks.map((track, i) => ({ ...track, inLibrary: true, savedIndividually: i === 1 })) : tracks,
  };
  renderView(
    view === "mix" ? (
      <MixView {...playback} mixId={mix.id} onOpenAlbumId={vi.fn()} onOpenArtist={vi.fn()} onOpenPlaylist={vi.fn()} />
    ) : (
      <AlbumView {...playback} album={album} backLabel="Back" onOpenAlbum={vi.fn()} />
    ),
    client,
  );
  return playback;
}

async function checkActionFocus(name: string) {
  await button("Finale").hover();
  const control = button(name);
  control.element().focus();
  await userEvent.tab({ shift: true });
  await userEvent.tab();
  await expect.element(control).toHaveFocus();
  expect(getComputedStyle(control.element()).opacity).toBe("1");
}

it("reveals the remote album's library action on keyboard focus", async () => {
  mount("album", { remote: true });
  await checkActionFocus("Add Overture to favorites");
  await expect.element(button("Remove Finale from favorites")).toBeVisible();
});

it("reveals the playlist remove action on keyboard focus", async () => {
  const client = new QueryClient();
  const date = "2026-01-01T00:00:00Z";
  const playlist: PlaylistDetail = {
    id: "local:list", name: "Playlist", source: "local", isReadOnly: false,
    trackCount: tracks.length, durationSec: 240, mosaicArtworkUrls: [], createdAt: date, updatedAt: date,
    items: tracks.map((track, position) => ({
      track, trackId: track.id, id: String(position), position, available: true, addedAt: date,
    })),
  };
  client.setQueryData(queryKeys.playlists.detail(playlist.id), playlist);
  vi.spyOn(tacetClient, "getPlaylistSuggestions").mockResolvedValue({ tracks: [], signalsUsed: [], sourceCounts: {} });
  renderView(
    <PlaylistView playlistId={playlist.id} onOpenArtist={vi.fn()} onOpenAlbumId={vi.fn()}
      onPlay={vi.fn()} onAdd={vi.fn()} onBack={vi.fn()} />,
    client,
  );
  await checkActionFocus("Remove Overture from playlist");
});

describe.each(["mix", "album"] as const)("%s playback", (view) => {
  it("shows one play control on hover and starts the selected row", async () => {
    const { onPlay } = mount(view);
    await button("Finale").hover();
    const play = button("Play Finale");
    expect(play.elements()).toHaveLength(1);
    await expect.element(play.element().querySelector<SVGElement>("svg.lucide-play")).toBeVisible();
    await play.click();
    expect(onPlay).toHaveBeenCalledExactlyOnceWith(
      view === "mix" ? { type: "mix", mixId: mix.id } : { type: "album", albumId: "suite" }, 1,
    );
  });

  it("shows playing bars at rest and one pause action on hover without replacing the queue", async () => {
    const { onPlay, onTogglePlayPause } = mount(view, { current: tracks[1], playing: true });
    await button("Overture").hover();
    await expect.element(page.getByLabelText("Playing")).toBeVisible();
    await button("Finale").hover();
    const pause = button("Pause Finale");
    await expect.element(pause.element().querySelector<SVGElement>("svg.lucide-pause")).toBeVisible();
    await expect.element(page.getByLabelText("Playing")).not.toBeVisible();
    expect(button("Play Finale").elements()).toHaveLength(0);
    await pause.click();
    expect(onTogglePlayPause).toHaveBeenCalledOnce();
    expect(onPlay).not.toHaveBeenCalled();
  });

  it("keeps keyboard focus visible on the hover-only queue and radio actions", async () => {
    mount(view);
    for (const action of ["Play Overture next", "Add Overture to queue", "Start Song Radio from Overture"]) {
      await checkActionFocus(action);
    }
  });

  it("reveals the control on keyboard focus and resumes a paused track", async () => {
    const { onPlay, onTogglePlayPause } = mount(view, { current: tracks[0] });
    await button("Finale").hover();
    const play = button("Play Overture");
    button("Overture").element().focus();
    await userEvent.tab({ shift: true });
    await expect.element(play).toHaveFocus();
    await expect.element(play.element().querySelector<SVGElement>("svg.lucide-play")).toBeVisible();
    await userEvent.keyboard("{Enter}");
    expect(onTogglePlayPause).toHaveBeenCalledOnce();
    expect(onPlay).not.toHaveBeenCalled();
  });

  it("starts the collection instead of pausing another queue that shares a track", async () => {
    const { onPlay, onTogglePlayPause } = mount(view, {
      current: tracks[1], playing: true, queued: [tracks[1]],
    });
    await button("Overture").hover();
    await expect.element(button("Pause Finale")).toBeVisible();
    await button("Play").click();
    expect(onPlay).toHaveBeenCalledExactlyOnceWith(
      view === "mix" ? { type: "mix", mixId: mix.id } : { type: "album", albumId: "suite" }, 0,
    );
    expect(onTogglePlayPause).not.toHaveBeenCalled();
  });

  it("keeps the header active after Play Next inserts a song", async () => {
    const extra = { ...tracks[0], id: "extra" };
    const { onPlay, onTogglePlayPause } = mount(view, {
      current: tracks[0], playing: true, queued: [tracks[0], extra, tracks[1]],
    });
    await button("Pause").click();
    expect(onTogglePlayPause).toHaveBeenCalledOnce();
    expect(onPlay).not.toHaveBeenCalled();
  });

  it("resumes a shuffled collection from its header", async () => {
    const { onPlay, onTogglePlayPause } = mount(view, {
      current: tracks[1], queued: [...tracks].reverse(), shuffle: true,
    });
    await button("Play").click();
    expect(onTogglePlayPause).toHaveBeenCalledOnce();
    expect(onPlay).not.toHaveBeenCalled();
  });

  it("toggles playback from the header and current track title", async () => {
    const { onPlay, onTogglePlayPause } = mount(view, { current: tracks[1], playing: true });
    await button("Pause").click();
    await button("Finale").click();
    expect(onTogglePlayPause).toHaveBeenCalledTimes(2);
    expect(onPlay).not.toHaveBeenCalled();
  });
});
