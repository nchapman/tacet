// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { tacetClient } from "@/api/client";
import type { PlaylistDetail, PlaylistSummary, PlaylistsResponse, Track } from "@/api/types";
import {
  AddToPlaylistProvider,
  type AddToPlaylistRequest,
  trackToPlaylistInput,
  useAddToPlaylist,
} from "@/components/playlists/AddToPlaylistContext";
import { queryKeys } from "@/lib/query";

function makeTrack(overrides: Partial<Track> = {}): Track {
  return {
    id: "local:t1",
    source: "local",
    title: "Neon Skyline",
    artist: "Andy Shauf",
    album: "The Neon Skyline",
    albumId: "local:a1",
    durationSec: 210,
    mime: "audio/flac",
    ext: ".flac",
    artworkUrl: "/media/art/neon.jpg",
    isrc: "CAABC1234567",
    ...overrides,
  };
}

function makePlaylist(overrides: Partial<PlaylistSummary> = {}): PlaylistSummary {
  return {
    id: "local:p1",
    source: "local",
    isReadOnly: false,
    name: "Road Trip",
    mosaicArtworkUrls: [],
    trackCount: 3,
    durationSec: 600,
    createdAt: "2026-01-01T00:00:00Z",
    updatedAt: "2026-01-01T00:00:00Z",
    ...overrides,
  };
}

function makeDetail(overrides: Partial<PlaylistDetail> = {}): PlaylistDetail {
  return { ...makePlaylist(), items: [], ...overrides };
}

describe("trackToPlaylistInput", () => {
  it("maps a track to the playlist input payload", () => {
    const track = makeTrack();
    expect(trackToPlaylistInput(track)).toEqual({
      trackId: "local:t1",
      title: "Neon Skyline",
      artist: "Andy Shauf",
      album: "The Neon Skyline",
      albumId: "local:a1",
      durationSec: 210,
      artworkUrl: "/media/art/neon.jpg",
      isrc: "CAABC1234567",
    });
  });
});

describe("AddToPlaylistProvider", () => {
  let root: Root;
  let container: HTMLDivElement;
  let queryClient: QueryClient;
  let ctx: ReturnType<typeof useAddToPlaylist>;
  let notify: ReturnType<typeof vi.fn<(title: string, detail?: string) => void>>;
  let onDone: ReturnType<typeof vi.fn<(playlistId: string) => void>>;

  function Opener() {
    ctx = useAddToPlaylist();
    return null;
  }

  async function renderProvider(props: {
    qobuzConnected?: boolean;
    defaultSyncToQobuz?: boolean;
  } = {}) {
    await act(async () => {
      root.render(
        <QueryClientProvider client={queryClient}>
          <AddToPlaylistProvider onNotify={notify} {...props}>
            <Opener />
          </AddToPlaylistProvider>
        </QueryClientProvider>,
      );
    });
  }

  async function open(req: Partial<AddToPlaylistRequest> = {}) {
    await act(async () => {
      ctx!.openAddToPlaylist({ tracks: [trackToPlaylistInput(makeTrack())], onDone, ...req });
    });
    await flush();
  }

  async function flush() {
    await act(async () => {
      await Promise.resolve();
      await new Promise((r) => setTimeout(r, 0));
    });
  }

  // Radix renders the dialog in a portal outside the render container.
  const dialog = () => document.body.querySelector('[role="dialog"]');
  const buttons = () => Array.from(document.body.querySelectorAll("button"));
  const createButton = () => buttons().find((b) => b.textContent?.includes("Create"))!;
  const playlistButton = (name: string) => buttons().find((b) => b.textContent?.includes(name));
  const nameInput = () => document.body.querySelector<HTMLInputElement>('input[placeholder="New playlist name…"]')!;
  const syncSwitch = () => document.body.querySelector<HTMLButtonElement>('button[aria-label="Sync to Qobuz"]');

  async function setName(value: string) {
    const input = nameInput();
    await act(async () => {
      // React controlled input: go through the native value setter so onChange fires.
      const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!;
      setter.call(input, value);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
  }

  async function submitCreate() {
    await act(async () => {
      document.body.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    await flush();
  }

  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
    queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    notify = vi.fn<(title: string, detail?: string) => void>();
    onDone = vi.fn<(playlistId: string) => void>();
    vi.spyOn(tacetClient, "listPlaylists").mockResolvedValue({ playlists: [makePlaylist()], total: 1 });
    vi.spyOn(tacetClient, "createPlaylist").mockImplementation(async ({ name }) =>
      makeDetail({ id: "local:new", name }),
    );
    vi.spyOn(tacetClient, "addPlaylistTracks").mockResolvedValue({
      playlist: makeDetail(),
      added: 1,
      skipped: 0,
    });
  });

  afterEach(async () => {
    await act(() => root.unmount());
    container.remove();
    queryClient.clear();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("opens with the requested title, prefilled name, and only editable playlists", async () => {
    await renderProvider();
    expect(dialog()).toBeNull();
    expect(tacetClient.listPlaylists).not.toHaveBeenCalled();

    vi.spyOn(tacetClient, "listPlaylists").mockResolvedValue({
      playlists: [makePlaylist(), makePlaylist({ id: "qobuz:ro", name: "Qobuz Favorites", isReadOnly: true })],
      total: 2,
    });
    await open({ title: "Save Queue as Playlist", defaultName: "My Mix" });

    expect(dialog()).not.toBeNull();
    expect(dialog()!.textContent).toContain("Save Queue as Playlist");
    expect(dialog()!.textContent).toContain("1 track selected");
    expect(nameInput().value).toBe("My Mix");
    expect(playlistButton("Road Trip")).toBeDefined();
    expect(playlistButton("Qobuz Favorites")).toBeUndefined();
  });

  it("shows a loading indicator while playlists are being fetched", async () => {
    let resolveList!: (value: PlaylistsResponse) => void;
    vi.spyOn(tacetClient, "listPlaylists").mockImplementation(() => new Promise((resolve) => {
      resolveList = resolve;
    }));
    await renderProvider();
    await act(async () => {
      ctx!.openAddToPlaylist({ tracks: [trackToPlaylistInput(makeTrack())] });
    });
    expect(dialog()!.textContent).toContain("Loading playlists…");
    await act(async () => {
      resolveList({ playlists: [makePlaylist()], total: 1 });
    });
    await flush();
    expect(dialog()!.textContent).not.toContain("Loading playlists…");
    expect(playlistButton("Road Trip")).toBeDefined();
  });

  it("creates a playlist with the trimmed name, notifies, and calls onDone", async () => {
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");
    await renderProvider();
    const tracks = [trackToPlaylistInput(makeTrack())];
    await open({ tracks });
    await setName("  Road Trip  ");
    await submitCreate();

    expect(tacetClient.createPlaylist).toHaveBeenCalledWith({ name: "Road Trip", tracks, syncToQobuz: false });
    expect(invalidate).toHaveBeenCalledWith({ queryKey: queryKeys.playlists.all });
    expect(notify).toHaveBeenCalledWith("Saved to Playlist", "1 track · Road Trip");
    expect(onDone).toHaveBeenCalledWith("local:new");
    expect(dialog()).toBeNull();
  });

  it("creates an empty playlist when no tracks are selected", async () => {
    await renderProvider();
    await open({ tracks: [], defaultName: "Later" });
    expect(dialog()!.textContent).toContain("Create a new playlist");
    expect(dialog()!.textContent).not.toContain("Existing Playlists");
    await submitCreate();
    expect(tacetClient.createPlaylist).toHaveBeenCalledWith({ name: "Later", tracks: [], syncToQobuz: false });
    expect(notify).toHaveBeenCalledWith("Playlist Created", "Later");
    expect(onDone).toHaveBeenCalledWith("local:new");
  });

  it("does not submit a blank playlist name", async () => {
    await renderProvider();
    await open();
    await setName("   ");
    expect(createButton().disabled).toBe(true);
    await submitCreate();
    expect(tacetClient.createPlaylist).not.toHaveBeenCalled();
    expect(dialog()).not.toBeNull();
  });

  it("defaults the Qobuz sync switch from defaultSyncToQobuz and lets the user toggle it", async () => {
    await renderProvider({ qobuzConnected: true, defaultSyncToQobuz: true });
    await open({ defaultName: "Synced" });
    expect(syncSwitch()!.getAttribute("aria-checked")).toBe("true");
    await submitCreate();
    expect(tacetClient.createPlaylist).toHaveBeenCalledWith(expect.objectContaining({ syncToQobuz: true }));

    // Reopening resets the switch to the default; toggling off opts out.
    await open({ defaultName: "Local Only" });
    expect(syncSwitch()!.getAttribute("aria-checked")).toBe("true");
    await act(async () => {
      syncSwitch()!.click();
    });
    expect(syncSwitch()!.getAttribute("aria-checked")).toBe("false");
    await submitCreate();
    expect(tacetClient.createPlaylist).toHaveBeenLastCalledWith(expect.objectContaining({ syncToQobuz: false }));
  });

  it("never offers or sends Qobuz sync when the account is not connected", async () => {
    await renderProvider({ qobuzConnected: false, defaultSyncToQobuz: true });
    await open({ defaultName: "No Sync" });
    expect(syncSwitch()).toBeNull();
    await submitCreate();
    expect(tacetClient.createPlaylist).toHaveBeenCalledWith(expect.objectContaining({ syncToQobuz: false }));
  });

  it("adds a single track to an existing playlist and reports the playlist name", async () => {
    await renderProvider();
    const tracks = [trackToPlaylistInput(makeTrack())];
    await open({ tracks });
    await act(async () => {
      playlistButton("Road Trip")!.click();
    });
    await flush();

    expect(tacetClient.addPlaylistTracks).toHaveBeenCalledWith("local:p1", { tracks, allowDuplicates: false });
    expect(notify).toHaveBeenCalledWith("Added to Playlist", "Road Trip");
    expect(onDone).toHaveBeenCalledWith("local:p1");
    expect(dialog()).toBeNull();
  });

  it("reports the added track count when saving multiple tracks", async () => {
    vi.spyOn(tacetClient, "addPlaylistTracks").mockResolvedValue({ playlist: makeDetail(), added: 2, skipped: 0 });
    await renderProvider();
    await open({
      tracks: [trackToPlaylistInput(makeTrack()), trackToPlaylistInput(makeTrack({ id: "local:t2", title: "The Party" }))],
    });
    expect(dialog()!.textContent).toContain("2 tracks selected");
    await act(async () => {
      playlistButton("Road Trip")!.click();
    });
    await flush();
    expect(notify).toHaveBeenCalledWith("Added to Playlist", "2 tracks · Road Trip");
  });

  it("reports when every track is already in the playlist", async () => {
    vi.spyOn(tacetClient, "addPlaylistTracks").mockResolvedValue({ playlist: makeDetail(), added: 0, skipped: 1 });
    await renderProvider();
    await open();
    await act(async () => {
      playlistButton("Road Trip")!.click();
    });
    await flush();
    expect(notify).toHaveBeenCalledWith("Already in Playlist", "Road Trip");
    expect(onDone).toHaveBeenCalledWith("local:p1");
  });

  it("reports skipped and local-only counts in the notification detail", async () => {
    vi.spyOn(tacetClient, "addPlaylistTracks").mockResolvedValue({
      playlist: makeDetail(),
      added: 1,
      skipped: 2,
      localOnly: 1,
    });
    await renderProvider();
    await open({
      tracks: [
        trackToPlaylistInput(makeTrack()),
        trackToPlaylistInput(makeTrack({ id: "local:t2" })),
        trackToPlaylistInput(makeTrack({ id: "local:t3" })),
        trackToPlaylistInput(makeTrack({ id: "qobuz:t4", source: "qobuz" })),
      ],
    });
    await act(async () => {
      playlistButton("Road Trip")!.click();
    });
    await flush();
    expect(notify).toHaveBeenCalledWith("Added to Playlist", "1 added to Road Trip (2 already there, 1 local only)");
  });

  it("shows an error and stays open when adding to an existing playlist fails", async () => {
    vi.spyOn(tacetClient, "addPlaylistTracks").mockRejectedValue(new Error("Playlist is read-only"));
    await renderProvider();
    await open();
    await act(async () => {
      playlistButton("Road Trip")!.click();
    });
    await flush();

    expect(dialog()!.querySelector('[role="alert"]')!.textContent).toBe("Playlist is read-only");
    expect(dialog()).not.toBeNull();
    expect(onDone).not.toHaveBeenCalled();
    expect(notify).not.toHaveBeenCalled();
    // Busy state cleared: the playlist button is clickable again.
    expect(playlistButton("Road Trip")!.disabled).toBe(false);
  });

  it("shows an error and stays open when creating a playlist fails", async () => {
    vi.spyOn(tacetClient, "createPlaylist").mockRejectedValue(new Error("Name already taken"));
    await renderProvider();
    await open({ defaultName: "Dupe" });
    await submitCreate();

    expect(dialog()!.querySelector('[role="alert"]')!.textContent).toBe("Name already taken");
    expect(dialog()).not.toBeNull();
    expect(onDone).not.toHaveBeenCalled();
    expect(nameInput().disabled).toBe(false);
    expect(createButton().disabled).toBe(false);
  });

  it("shows the empty state when there are no editable playlists", async () => {
    vi.spyOn(tacetClient, "listPlaylists").mockResolvedValue({
      playlists: [makePlaylist({ id: "qobuz:ro", name: "Read Only", isReadOnly: true })],
      total: 1,
    });
    await renderProvider();
    await open();
    expect(dialog()!.textContent).toContain("No playlists yet — name one above to create it.");
  });

  it("closing and reopening resets the name, error, and sync switch", async () => {
    vi.spyOn(tacetClient, "createPlaylist").mockRejectedValueOnce(new Error("boom"));
    await renderProvider({ qobuzConnected: true, defaultSyncToQobuz: true });
    await open({ defaultName: "First" });
    await act(async () => {
      syncSwitch()!.click();
    });
    await submitCreate();
    expect(dialog()!.querySelector('[role="alert"]')).not.toBeNull();

    await act(async () => {
      document.body.querySelector<HTMLButtonElement>('button[aria-label="Close"]')!.click();
    });
    expect(dialog()).toBeNull();

    await open();
    expect(nameInput().value).toBe("");
    expect(dialog()!.querySelector('[role="alert"]')).toBeNull();
    expect(syncSwitch()!.getAttribute("aria-checked")).toBe("true");
  });
});