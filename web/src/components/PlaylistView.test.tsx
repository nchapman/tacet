// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TacetAPIError, tacetClient } from "@/api/client";
import type { PlaylistDetail, PlaylistSuggestionsResponse, Track } from "@/api/types";
import { PlaylistView } from "@/components/PlaylistView";
import { trackToPlaylistInput } from "@/components/playlists/AddToPlaylistContext";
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
  // Two rounds: react-query schedules its observer notification (setTimeout 0)
  // a few microtasks after the queryFn promise resolves, which can land after
  // the first round's macrotask under load.
  for (let i = 0; i < 2; i++) {
    await act(async () => {
      await Promise.resolve();
      await new Promise((r) => setTimeout(r, 0));
    });
  }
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

function baseProps(
  overrides: {
    playlistId?: string;
    currentTrackId?: string;
    qobuzConnected?: boolean;
    defaultSyncToQobuz?: boolean;
    onOpenPlaylist?: (playlistId: string) => void;
  } = {},
) {
  return {
    playlistId: "local:p1",
    onBack: vi.fn(),
    onPlay: vi.fn(),
    onAdd: vi.fn(),
    onOpenAlbumId: vi.fn(),
    onOpenArtist: vi.fn(),
    onOpenPlaylist: vi.fn(),
    onNotify: vi.fn(),
    ...overrides,
  };
}

function mockSuggestions(tracks: Track[] = []) {
  return vi.spyOn(tacetClient, "getPlaylistSuggestions").mockResolvedValue({
    tracks,
    sourceCounts: {},
    signalsUsed: [],
  });
}

const byAria = (label: string, scope: ParentNode = container) =>
  scope.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);

const buttonByText = (text: string, scope: ParentNode = container) =>
  Array.from(scope.querySelectorAll("button")).find((b) => b.textContent?.trim() === text);

const buttonContaining = (text: string, scope: ParentNode = container) =>
  Array.from(scope.querySelectorAll("button")).find((b) => b.textContent?.includes(text));

async function click(el: Element) {
  await act(async () => {
    (el as HTMLElement).click();
  });
  await flush();
}

/** React-controlled inputs need the native value setter + a bubbling input event. */
async function setInputValue(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  await act(async () => {
    setter.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function submitForm(form: HTMLFormElement) {
  await act(async () => {
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  });
  await flush();
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (err: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

const trackRows = () => container.querySelectorAll<HTMLDivElement>('div[draggable="true"], div[draggable="false"]');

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

describe("PlaylistView loading, error, and static states", () => {
  it("shows a loading indicator until the playlist resolves", async () => {
    const qc = makeQueryClient();
    const page = deferred<PlaylistDetail>();
    vi.spyOn(tacetClient, "getPlaylist").mockReturnValue(page.promise);
    mockSuggestions();

    await renderView(<PlaylistView {...baseProps()} />, qc);
    expect(container.textContent).toContain("Loading playlist…");

    page.resolve(mkPlaylist());
    await flush();
    await flush();
    expect(container.textContent).not.toContain("Loading playlist…");
    expect(container.querySelector("h1")!.textContent).toBe("Neon");
  });

  it("shows the fetch error and lets the user go back", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockRejectedValue(new Error("Server exploded"));
    mockSuggestions();
    const props = baseProps();

    await renderView(<PlaylistView {...props} />, qc);

    expect(container.textContent).toContain("Server exploded");
    await click(buttonByText("Back")!);
    expect(props.onBack).toHaveBeenCalledTimes(1);
  });

  it("renders the empty-playlist state with Play disabled and no suggestion fetch", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(
      mkPlaylist({ items: [], trackCount: 0, durationSec: 0 }),
    );
    const suggSpy = mockSuggestions();

    await renderView(<PlaylistView {...baseProps()} />, qc);

    expect(container.textContent).toContain("This playlist is empty");
    expect(buttonByText("Play")!.disabled).toBe(true);
    expect(suggSpy).not.toHaveBeenCalled();
    expect(container.textContent).not.toContain("Recommended Songs");
  });

  it("renders read-only Qobuz playlists without edit/delete/remove affordances or suggestions", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(
      mkPlaylist({ id: "qobuz:77", source: "qobuz", isReadOnly: true }),
    );
    const suggSpy = mockSuggestions();

    await renderView(<PlaylistView {...baseProps({ playlistId: "qobuz:77", qobuzConnected: true })} />, qc);

    expect(container.textContent).toContain("Qobuz Playlist · Read-only");
    expect(container.querySelector('[aria-label="Synced from Qobuz (read-only)"]')).not.toBeNull();
    expect(byAria("Edit playlist")).toBeNull();
    expect(byAria("Delete playlist")).toBeNull();
    expect(byAria("Remove Neon Skyline from playlist")).toBeNull();
    expect(container.textContent).not.toContain("Recommended Songs");
    expect(suggSpy).not.toHaveBeenCalled();
  });

  it("marks unavailable tracks and disables their play buttons", async () => {
    const qc = makeQueryClient();
    const playlist = mkPlaylist();
    playlist.items[1] = { ...playlist.items[1], available: false };
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(playlist);
    mockSuggestions();

    await renderView(<PlaylistView {...baseProps()} />, qc);

    expect(container.textContent).toContain("Unavailable");
    expect(byAria("Play English Harbour")!.disabled).toBe(true);
    expect(byAria("Play Neon Skyline")!.disabled).toBe(false);
  });
});

describe("PlaylistView playback and navigation", () => {
  it("wires hero, row, artist, album, and track-action buttons to their callbacks", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    mockSuggestions();
    const props = baseProps();

    await renderView(<PlaylistView {...props} />, qc);

    await click(buttonByText("Play")!);
    expect(props.onPlay).toHaveBeenCalledWith({ type: "playlist", playlistId: "local:p1" }, 0);

    await click(byAria("Play next")!);
    expect(props.onAdd).toHaveBeenCalledWith({ type: "playlist", playlistId: "local:p1" }, "next");

    await click(byAria("Add to queue")!);
    expect(props.onAdd).toHaveBeenCalledWith({ type: "playlist", playlistId: "local:p1" }, "end");

    // Clicking a row title plays from that row's index; the cover button does the same.
    await click(buttonByText("English Harbour")!);
    expect(props.onPlay).toHaveBeenCalledWith({ type: "playlist", playlistId: "local:p1" }, 1);
    await click(byAria("Play Neon Skyline")!);
    expect(props.onPlay).toHaveBeenCalledWith({ type: "playlist", playlistId: "local:p1" }, 0);

    await click(buttonByText("The Barr Brothers")!);
    expect(props.onOpenArtist).toHaveBeenCalledWith("The Barr Brothers");

    await click(buttonByText("The Neon Skyline")!);
    expect(props.onOpenAlbumId).toHaveBeenCalledWith("local:a1");

    await click(byAria("Play Neon Skyline next")!);
    expect(props.onAdd).toHaveBeenCalledWith({ type: "tracks", trackIds: ["local:t1"] }, "next");
    await click(byAria("Add English Harbour to queue")!);
    expect(props.onAdd).toHaveBeenCalledWith({ type: "tracks", trackIds: ["qobuz:200"] }, "end");
  });
});

describe("PlaylistView editing metadata", () => {
  it("saves trimmed name/description and updates the rendered hero", async () => {
    const qc = makeQueryClient();
    const playlist = mkPlaylist();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(playlist);
    mockSuggestions();
    const updateSpy = vi
      .spyOn(tacetClient, "updatePlaylist")
      .mockResolvedValue({ ...playlist, name: "Road Trip", description: "mixes" });
    const props = baseProps();

    await renderView(<PlaylistView {...props} />, qc);
    await click(byAria("Edit playlist")!);

    const [nameInput, descInput] = Array.from(container.querySelectorAll("input"));
    expect(nameInput.value).toBe("Neon");
    expect(descInput.value).toBe("");

    await setInputValue(nameInput, "  Road Trip  ");
    await setInputValue(descInput, "  mixes  ");
    await click(buttonByText("Save")!);

    expect(updateSpy).toHaveBeenCalledWith("local:p1", { name: "Road Trip", description: "mixes" });
    expect(props.onNotify).toHaveBeenCalledWith("Playlist Updated", "Road Trip");
    expect(container.querySelector("h1")!.textContent).toBe("Road Trip");
    expect(container.textContent).toContain("mixes");
  });

  it("disables Save for blank names and restores the hero on Cancel", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    mockSuggestions();
    const updateSpy = vi.spyOn(tacetClient, "updatePlaylist");

    await renderView(<PlaylistView {...baseProps()} />, qc);
    await click(byAria("Edit playlist")!);

    const nameInput = container.querySelector("input")!;
    await setInputValue(nameInput, "   ");
    expect(buttonByText("Save")!.disabled).toBe(true);

    await click(buttonByText("Cancel")!);
    expect(container.querySelector("h1")!.textContent).toBe("Neon");
    expect(updateSpy).not.toHaveBeenCalled();
  });

  it("stays in edit mode and notifies when saving fails", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    mockSuggestions();
    vi.spyOn(tacetClient, "updatePlaylist").mockRejectedValue(new Error("quota exceeded"));
    const props = baseProps();

    await renderView(<PlaylistView {...props} />, qc);
    await click(byAria("Edit playlist")!);
    await click(buttonByText("Save")!);

    expect(props.onNotify).toHaveBeenCalledWith("Update Failed", "quota exceeded");
    expect(container.querySelector("input")).not.toBeNull();
  });
});

describe("PlaylistView duplication", () => {
  it("duplicates with a prefilled copy name and opens the new playlist", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    mockSuggestions();
    const copySpy = vi
      .spyOn(tacetClient, "copyPlaylist")
      .mockResolvedValue(mkPlaylist({ id: "local:copy", name: "Neon (Copy)" }));
    const props = baseProps();

    await renderView(<PlaylistView {...props} />, qc);
    await click(byAria("Duplicate playlist")!);

    const dialogInput = document.body.querySelector<HTMLInputElement>('input[placeholder="Playlist name…"]')!;
    expect(dialogInput.value).toBe("Neon (Copy)");
    expect(document.body.textContent).toContain("Duplicate Playlist");
    // Without Qobuz there is no sync toggle.
    expect(document.body.querySelector('[role="switch"]')).toBeNull();

    await submitForm(document.body.querySelector("form")!);

    expect(copySpy).toHaveBeenCalledWith("local:p1", { name: "Neon (Copy)", syncToQobuz: false });
    expect(props.onNotify).toHaveBeenCalledWith("Playlist Duplicated", "Neon (Copy)");
    expect(props.onOpenPlaylist).toHaveBeenCalledWith("local:copy");
    expect(document.body.querySelector("form")).toBeNull();
  });

  it("honors the sync toggle, defaults it from settings, and reports Qobuz duplicates", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    mockSuggestions();
    const copySpy = vi
      .spyOn(tacetClient, "copyPlaylist")
      .mockResolvedValue(mkPlaylist({ id: "qobuz:copy", name: "Neon (Copy)", source: "qobuz" }));
    const props = baseProps({ qobuzConnected: true, defaultSyncToQobuz: true });

    await renderView(<PlaylistView {...props} />, qc);
    await click(byAria("Duplicate playlist")!);

    const toggle = document.body.querySelector<HTMLButtonElement>('[role="switch"]')!;
    expect(toggle.getAttribute("aria-checked")).toBe("true");
    await click(toggle);
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    await click(toggle);
    expect(toggle.getAttribute("aria-checked")).toBe("true");

    await submitForm(document.body.querySelector("form")!);

    expect(copySpy).toHaveBeenCalledWith("local:p1", { name: "Neon (Copy)", syncToQobuz: true });
    expect(props.onNotify).toHaveBeenCalledWith("Duplicated to Qobuz", "Neon (Copy)");
  });

  it("keeps the dialog open on failure and closes it on Cancel", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    mockSuggestions();
    const copySpy = vi.spyOn(tacetClient, "copyPlaylist").mockRejectedValue(new Error("qobuz down"));
    const props = baseProps();

    await renderView(<PlaylistView {...props} />, qc);
    await click(byAria("Duplicate playlist")!);
    await submitForm(document.body.querySelector("form")!);

    expect(props.onNotify).toHaveBeenCalledWith("Duplicate Failed", "qobuz down");
    expect(document.body.querySelector("form")).not.toBeNull();
    expect(props.onOpenPlaylist).not.toHaveBeenCalled();

    await click(buttonByText("Cancel", document.body)!);
    expect(document.body.querySelector("form")).toBeNull();
    expect(copySpy).toHaveBeenCalledTimes(1);
  });
});

describe("PlaylistView deletion", () => {
  it("requires inline confirmation, then deletes and navigates back", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    mockSuggestions();
    const deleteSpy = vi
      .spyOn(tacetClient, "deletePlaylist")
      .mockResolvedValue({ removed: true, id: "local:p1" });
    const props = baseProps();

    await renderView(<PlaylistView {...props} />, qc);

    await click(byAria("Delete playlist")!);
    expect(container.textContent).toContain("Delete?");
    expect(deleteSpy).not.toHaveBeenCalled();

    // Cancel dismisses the pill without deleting.
    await click(byAria("Cancel delete")!);
    expect(container.textContent).not.toContain("Delete?");

    await click(byAria("Delete playlist")!);
    await click(buttonByText("Yes")!);

    expect(deleteSpy).toHaveBeenCalledWith("local:p1");
    expect(props.onNotify).toHaveBeenCalledWith("Playlist Deleted", "Neon");
    expect(props.onBack).toHaveBeenCalledTimes(1);
  });

  it("notifies and stays put when deletion fails", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    mockSuggestions();
    vi.spyOn(tacetClient, "deletePlaylist").mockRejectedValue(new Error("locked"));
    const props = baseProps();

    await renderView(<PlaylistView {...props} />, qc);
    await click(byAria("Delete playlist")!);
    await click(buttonByText("Yes")!);

    expect(props.onNotify).toHaveBeenCalledWith("Delete Failed", "locked");
    expect(props.onBack).not.toHaveBeenCalled();
  });
});

describe("PlaylistView track removal and reordering", () => {
  it("removes a track and updates the rendered list", async () => {
    const qc = makeQueryClient();
    const playlist = mkPlaylist();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(playlist);
    mockSuggestions();
    const removeSpy = vi
      .spyOn(tacetClient, "removePlaylistTrack")
      .mockResolvedValue({ ...playlist, items: [playlist.items[1]], trackCount: 1 });
    const props = baseProps();

    await renderView(<PlaylistView {...props} />, qc);
    await click(byAria("Remove Neon Skyline from playlist")!);

    expect(removeSpy).toHaveBeenCalledWith("local:p1", "pli:1");
    expect(props.onNotify).toHaveBeenCalledWith("Removed from Playlist", "Neon Skyline");
    expect(buttonByText("Neon Skyline")).toBeUndefined();
    expect(container.textContent).toContain("English Harbour");
  });

  it("keeps the track and notifies when removal fails", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    mockSuggestions();
    vi.spyOn(tacetClient, "removePlaylistTrack").mockRejectedValue(new Error("sync conflict"));
    const props = baseProps();

    await renderView(<PlaylistView {...props} />, qc);
    await click(byAria("Remove Neon Skyline from playlist")!);

    expect(props.onNotify).toHaveBeenCalledWith("Remove Failed", "sync conflict");
    expect(container.textContent).toContain("Neon Skyline");
  });

  it("reorders optimistically via the touch buttons and keeps the server order", async () => {
    const qc = makeQueryClient();
    const playlist = mkPlaylist();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(playlist);
    mockSuggestions();
    const move = deferred<PlaylistDetail>();
    const moveSpy = vi.spyOn(tacetClient, "movePlaylistTrack").mockReturnValue(move.promise);

    await renderView(<PlaylistView {...baseProps()} />, qc);
    expect(byAria("Move Neon Skyline up")!.disabled).toBe(true);
    expect(byAria("Move English Harbour down")!.disabled).toBe(true);

    await click(byAria("Move Neon Skyline down")!);
    expect(moveSpy).toHaveBeenCalledWith("local:p1", "pli:1", 1);
    // Optimistic: the row order flips before the server responds.
    expect(trackRows()[0].textContent).toContain("English Harbour");

    // Server confirms the ORIGINAL order, differing from the optimistic flip: the rendered
    // rows must follow the server payload, not the optimistic state.
    move.resolve({ ...playlist });
    await flush();
    expect(trackRows()[0].textContent).toContain("Neon Skyline");
  });

  it("rolls the order back and notifies when a move fails", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    mockSuggestions();
    vi.spyOn(tacetClient, "movePlaylistTrack").mockRejectedValue(new Error("qobuz reorder failed"));
    const props = baseProps();

    await renderView(<PlaylistView {...props} />, qc);
    await click(byAria("Move Neon Skyline down")!);
    await flush();

    expect(props.onNotify).toHaveBeenCalledWith("Reorder Failed", "qobuz reorder failed");
    expect(trackRows()[0].textContent).toContain("Neon Skyline");
  });

  it("reorders via drag and drop onto an earlier row", async () => {
    const qc = makeQueryClient();
    const playlist = mkPlaylist();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(playlist);
    mockSuggestions();
    const moveSpy = vi.spyOn(tacetClient, "movePlaylistTrack").mockResolvedValue({
      ...playlist,
      items: [
        { ...playlist.items[1], position: 0 },
        { ...playlist.items[0], position: 1 },
      ],
    });

    await renderView(<PlaylistView {...baseProps()} />, qc);
    const [first, second] = Array.from(trackRows());

    await act(async () => {
      second.dispatchEvent(new Event("dragstart", { bubbles: true }));
    });
    await act(async () => {
      first.dispatchEvent(new Event("dragover", { bubbles: true, cancelable: true }));
    });
    expect(first.className).toContain("ring-1"); // drop-target highlight
    await act(async () => {
      first.dispatchEvent(new Event("drop", { bubbles: true, cancelable: true }));
    });
    await flush();

    expect(moveSpy).toHaveBeenCalledWith("local:p1", "pli:2", 0);
    expect(trackRows()[0].textContent).toContain("English Harbour");
  });
});

describe("PlaylistView recommendations", () => {
  const suggestion = (id: string, title: string) =>
    mkTrack({ id, title, artist: "S. Carey", source: "qobuz", sourceType: "remote", provider: "qobuz" });

  it("adds a suggested track, dismisses the row, and reports local-only adds", async () => {
    const qc = makeQueryClient();
    const playlist = mkPlaylist();
    const track = suggestion("qobuz:901", "Rose Petals");
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(playlist);
    mockSuggestions([track]);
    const addSpy = vi.spyOn(tacetClient, "addPlaylistTracks").mockResolvedValue({
      playlist: {
        ...playlist,
        items: [
          ...playlist.items,
          { id: "pli:3", position: 2, trackId: track.id, addedAt: "", available: true, track },
        ],
        trackCount: 3,
      },
      added: 1,
      skipped: 0,
      localOnly: 1,
    });
    const props = baseProps();

    await renderView(<PlaylistView {...props} />, qc);
    expect(container.textContent).toContain("Recommended Songs");
    await click(byAria("Add Rose Petals to playlist")!);

    expect(addSpy).toHaveBeenCalledWith("local:p1", {
      tracks: [trackToPlaylistInput(track)],
      allowDuplicates: false,
    });
    expect(props.onNotify).toHaveBeenCalledWith("Added to Playlist", "Rose Petals (local only)");
    expect(byAria("Add Rose Petals to playlist")).toBeNull();
    expect(container.textContent).toContain("Rose Petals"); // now a playlist row
  });

  it("notifies when adding a suggestion fails and keeps the row", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    mockSuggestions([suggestion("qobuz:901", "Rose Petals")]);
    vi.spyOn(tacetClient, "addPlaylistTracks").mockRejectedValue(new Error("duplicate rejected"));
    const props = baseProps();

    await renderView(<PlaylistView {...props} />, qc);
    await click(byAria("Add Rose Petals to playlist")!);

    expect(props.onNotify).toHaveBeenCalledWith("Add Failed", "duplicate rejected");
    expect(byAria("Add Rose Petals to playlist")).not.toBeNull();
  });

  it("plays a suggested track as a single-track queue", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    mockSuggestions([suggestion("qobuz:901", "Rose Petals")]);
    const props = baseProps();

    await renderView(<PlaylistView {...props} />, qc);
    await click(buttonContaining("Rose Petals")!);

    expect(props.onPlay).toHaveBeenCalledWith({ type: "tracks", trackIds: ["qobuz:901"] }, 0);
  });

  it("excludes previously shown batches on Refresh and cycles when the pool runs dry", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    const batchA = suggestion("qobuz:901", "Rose Petals");
    const batchB = suggestion("qobuz:902", "Hunger");
    const suggSpy = vi
      .spyOn(tacetClient, "getPlaylistSuggestions")
      .mockResolvedValueOnce({ tracks: [batchA], sourceCounts: {}, signalsUsed: [] })
      .mockResolvedValueOnce({ tracks: [batchB], sourceCounts: {}, signalsUsed: [] })
      .mockResolvedValueOnce({ tracks: [], sourceCounts: {}, signalsUsed: [] })
      .mockResolvedValueOnce({ tracks: [batchA], sourceCounts: {}, signalsUsed: [] });

    await renderView(<PlaylistView {...baseProps({ qobuzConnected: true })} />, qc);
    expect(container.textContent).toContain("Rose Petals");

    await click(byAria("Refresh recommended songs")!);
    expect(suggSpy).toHaveBeenNthCalledWith(
      2,
      "local:p1",
      expect.objectContaining({ scope: "local", exclude: "qobuz:901" }),
      expect.any(Object),
    );
    expect(container.textContent).toContain("Hunger");

    await click(byAria("Refresh recommended songs")!);
    expect(suggSpy).toHaveBeenNthCalledWith(
      3,
      "local:p1",
      expect.objectContaining({ exclude: "qobuz:901,qobuz:902" }),
      expect.any(Object),
    );
    // Empty local batch nudges toward the other scopes.
    expect(container.textContent).toContain(
      "No more local matches — click Refresh or switch to All or Qobuz.",
    );

    // Refreshing an exhausted pool drops the exclude list to cycle fresh picks.
    await click(byAria("Refresh recommended songs")!);
    expect(suggSpy).toHaveBeenNthCalledWith(
      4,
      "local:p1",
      expect.objectContaining({ scope: "local" }),
      expect.any(Object),
    );
    expect(suggSpy.mock.calls[3][1]).not.toHaveProperty("exclude");
    expect(container.textContent).toContain("Rose Petals");
  });

  it("switches suggestion scope between All, Local, and Qobuz with tailored empty states", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    const suggSpy = mockSuggestions();

    await renderView(<PlaylistView {...baseProps({ qobuzConnected: true })} />, qc);

    await click(buttonByText("Qobuz")!);
    expect(suggSpy).toHaveBeenCalledWith(
      "local:p1",
      expect.objectContaining({ scope: "qobuz" }),
      expect.any(Object),
    );
    expect(container.textContent).toContain(
      "No more Qobuz matches — click Refresh or switch to All or Local.",
    );

    await click(buttonByText("All")!);
    expect(suggSpy).toHaveBeenCalledWith(
      "local:p1",
      expect.objectContaining({ scope: "all" }),
      expect.any(Object),
    );
    expect(container.textContent).toContain(
      "No more recommendations in this batch — click Refresh for more.",
    );
  });

  it("shows a retry hint when recommendations fail to load", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    vi.spyOn(tacetClient, "getPlaylistSuggestions").mockRejectedValue(new Error("recommender offline"));

    await renderView(<PlaylistView {...baseProps()} />, qc);

    expect(container.textContent).toContain(
      "Couldn't load recommendations — click Refresh to try again.",
    );
  });
});

describe("PlaylistView Qobuz sync toggling", () => {
  it("confirms before turning sync off and reports the local-only result", async () => {
    const qc = makeQueryClient();
    const playlist = mkPlaylist({ id: "qobuz:77", source: "qobuz" });
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(playlist);
    mockSuggestions();
    const updateSpy = vi
      .spyOn(tacetClient, "updatePlaylist")
      .mockResolvedValue({ ...playlist, source: "local" });
    const props = baseProps({ playlistId: "qobuz:77", qobuzConnected: true });

    await renderView(<PlaylistView {...props} />, qc);
    const syncBtn = byAria("Sync to Qobuz")!;
    expect(syncBtn.getAttribute("aria-pressed")).toBe("true");

    await click(syncBtn);
    expect(container.textContent).toContain("Remove from Qobuz & keep locally?");
    expect(updateSpy).not.toHaveBeenCalled();

    await click(buttonByText("Yes")!);
    expect(updateSpy).toHaveBeenCalledWith("qobuz:77", { syncToQobuz: false });
    expect(props.onNotify).toHaveBeenCalledWith("Qobuz Sync Turned Off", "Neon kept locally");
  });

  it("cancels the enable and disable confirmations without calling the API", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    mockSuggestions();
    const updateSpy = vi.spyOn(tacetClient, "updatePlaylist");

    await renderView(<PlaylistView {...baseProps({ qobuzConnected: true })} />, qc);

    await click(byAria("Sync to Qobuz")!);
    expect(container.textContent).toContain("Sync this playlist to Qobuz?");
    await click(byAria("Cancel syncing to Qobuz")!);
    expect(container.textContent).not.toContain("Sync this playlist to Qobuz?");
    expect(byAria("Sync to Qobuz")).not.toBeNull();
    expect(updateSpy).not.toHaveBeenCalled();
  });
});

describe("PlaylistView edge cases", () => {
  it("shows a not-found message when the playlist resolves to nothing", async () => {
    const qc = makeQueryClient();
    // A null payload (e.g. 200 with empty body) leaves no error but no playlist.
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(null as unknown as PlaylistDetail);
    mockSuggestions();

    await renderView(<PlaylistView {...baseProps()} />, qc);

    expect(container.textContent).toContain("Playlist not found");
    expect(buttonByText("Back")).toBeDefined();
  });

  it("plays, appends and imports the displayed public snapshot without consulting a mirror", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist({ id: "qobuz:777" }));
    const remoteSpy = vi.spyOn(tacetClient, "qobuzPlaylist").mockResolvedValue({
      playlistId: 777,
      snapshotRevision: "rev1",
      name: "Public Jazz Mix",
      description: "from the qobuz catalog",
      artworkUrl: "",
      trackCount: 2,
      remote: true,
      items: [
        { trackId: "qobuz:10", title: "Track A", artist: "Artist", durationSec: 180, available: false },
        { trackId: "qobuz:20", title: "Track B", artist: "Artist", durationSec: 200, available: true },
      ],
    });
    const importSpy = vi.spyOn(tacetClient, "importQobuzPlaylist").mockResolvedValue(
      mkPlaylist({ id: "local:p9" }),
    );

    const onOpenPlaylist = vi.fn();
    const props = baseProps({ playlistId: "public_qobuz:777", onOpenPlaylist });
    await renderView(<PlaylistView {...props} />, qc);

    expect(remoteSpy).toHaveBeenCalledWith(777, expect.anything());
    expect(container.textContent).toContain("Public Jazz Mix");
    expect(container.textContent).toContain("Track B");

    expect(byAria("Play Track A")).toBeNull();
    expect(container.textContent).toContain("Unavailable");
    await click(byAria("Play Track B")!);
    const source = { type: "qobuzPlaylist", playlistId: 777, snapshotRevision: "rev1" };
    expect(props.onPlay).toHaveBeenCalledWith(source, 1);
    expect(tacetClient.getPlaylist).not.toHaveBeenCalled();
    await click(buttonByText("Add to Queue")!);
    expect(props.onAdd).toHaveBeenCalledWith(source, "end");

    const saveBtn = buttonByText("Save to Library");
    expect(saveBtn).toBeDefined();
    await click(saveBtn!);
    expect(importSpy).toHaveBeenCalledWith(777, "rev1");
    expect(onOpenPlaylist).toHaveBeenCalledWith("local:p9");
  });

  it("refreshes a changed snapshot without repeating the import", async () => {
    const detail = { playlistId: 777, name: "Public", trackCount: 0, remote: true as const, items: [] };
    const read = vi.spyOn(tacetClient, "qobuzPlaylist")
      .mockResolvedValueOnce({ ...detail, snapshotRevision: "v1" })
      .mockResolvedValue({ ...detail, name: "Updated", snapshotRevision: "v2" });
    const save = vi.spyOn(tacetClient, "importQobuzPlaylist").mockRejectedValue(
      new TacetAPIError(409, { code: "PLAYLIST_CHANGED", message: "changed", retryable: false }),
    );
    await renderView(<PlaylistView {...baseProps({ playlistId: "public_qobuz:777" })} />, makeQueryClient());
    await click(buttonByText("Save to Library")!);
    expect(read).toHaveBeenCalledTimes(2);
    expect(container.textContent).toContain("Updated");
    expect(container.textContent).toContain("select again");
    expect(save).toHaveBeenCalledTimes(1);
  });

  it.each(["0x10", "1e3"])("rejects non-decimal public ID %s", async id => {
    await renderView(<PlaylistView {...baseProps({ playlistId: "public_qobuz:" + id })} />, makeQueryClient());
    expect(container.textContent).toContain("Invalid playlist ID");
  });

  it("never substitutes the public playlist for a missing library mirror", async () => {
    const remote = vi.spyOn(tacetClient, "qobuzPlaylist");
    vi.spyOn(tacetClient, "getPlaylist").mockRejectedValue(
      new TacetAPIError(404, { code: "PLAYLIST_NOT_FOUND", message: "missing mirror", retryable: false }),
    );
    await renderView(<PlaylistView {...baseProps({ playlistId: "qobuz:777" })} />, makeQueryClient());
    expect(container.textContent).toContain("missing mirror");
    expect(remote).not.toHaveBeenCalled();
  });

  it("keeps the error state for transient failures on qobuz:<id> keys without remote fallback", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockRejectedValue(new Error("network down"));
    mockSuggestions();

    await renderView(<PlaylistView {...baseProps({ playlistId: "qobuz:777" })} />, qc);

    expect(container.textContent).toContain("network down");
    expect(buttonByText("Save to Library")).toBeUndefined();
  });

  it("notifies when enabling Qobuz sync fails", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    mockSuggestions();
    vi.spyOn(tacetClient, "updatePlaylist").mockRejectedValue(new Error("qobuz auth expired"));
    const props = baseProps({ qobuzConnected: true });

    await renderView(<PlaylistView {...props} />, qc);
    await click(byAria("Sync to Qobuz")!);
    await click(buttonByText("Sync")!);

    expect(props.onNotify).toHaveBeenCalledWith("Update Failed", "qobuz auth expired");
  });

  it("highlights the currently playing row", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    mockSuggestions();

    await renderView(<PlaylistView {...baseProps({ currentTrackId: "local:t1" })} />, qc);

    expect(buttonByText("Neon Skyline")!.className).toContain("text-emerald-400");
    expect(buttonByText("English Harbour")!.className).not.toContain("text-emerald-400");
  });

  it("renders album names without links and blank durations for tracks missing metadata", async () => {
    const qc = makeQueryClient();
    const playlist = mkPlaylist();
    playlist.items[1] = {
      ...playlist.items[1],
      track: { ...playlist.items[1].track, albumId: "", durationSec: 0 },
    };
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(playlist);
    mockSuggestions();
    const props = baseProps();

    await renderView(<PlaylistView {...props} />, qc);

    // Row 2's album has no id: plain text, not a navigation button.
    const albumButtons = Array.from(container.querySelectorAll("button")).filter(
      (b) => b.textContent?.trim() === "The Neon Skyline",
    );
    expect(albumButtons).toHaveLength(1); // only row 1's album is linked
    expect(trackRows()[1].textContent).toContain("The Neon Skyline");
    // Missing duration renders blank, not 0:00; a present duration still formats.
    expect(trackRows()[0].textContent).toContain("3:30");
    expect(trackRows()[1].textContent).not.toContain("0:00");
    await click(albumButtons[0]);
    expect(props.onOpenAlbumId).toHaveBeenCalledTimes(1);
  });

  it("moves a track up via the touch button", async () => {
    const qc = makeQueryClient();
    const playlist = mkPlaylist();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(playlist);
    mockSuggestions();
    const moveSpy = vi.spyOn(tacetClient, "movePlaylistTrack").mockResolvedValue({
      ...playlist,
      items: [
        { ...playlist.items[1], position: 0 },
        { ...playlist.items[0], position: 1 },
      ],
    });

    await renderView(<PlaylistView {...baseProps()} />, qc);
    await click(byAria("Move English Harbour up")!);

    expect(moveSpy).toHaveBeenCalledWith("local:p1", "pli:2", 0);
    expect(trackRows()[0].textContent).toContain("English Harbour");
  });

  it("ignores stray drag events, self-drops, and drops while a reorder is in flight", async () => {
    const qc = makeQueryClient();
    const playlist = mkPlaylist();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(playlist);
    mockSuggestions();
    const move = deferred<PlaylistDetail>();
    const moveSpy = vi.spyOn(tacetClient, "movePlaylistTrack").mockReturnValue(move.promise);

    await renderView(<PlaylistView {...baseProps()} />, qc);
    const [first, second] = Array.from(trackRows());
    const fire = (el: Element, ev: Event) => act(async () => el.dispatchEvent(ev));

    // Dragover without an active drag never highlights a drop target.
    await fire(first, new Event("dragover", { bubbles: true, cancelable: true }));
    expect(first.className).not.toContain("ring-1");

    // Dragleave to outside the row clears the highlight; dragend forgets the drag.
    await fire(second, new Event("dragstart", { bubbles: true }));
    await fire(first, new Event("dragover", { bubbles: true, cancelable: true }));
    expect(first.className).toContain("ring-1");
    await fire(first, new MouseEvent("dragleave", { bubbles: true, relatedTarget: document.body }));
    expect(first.className).not.toContain("ring-1");
    await fire(second, new Event("dragend", { bubbles: true }));
    await fire(first, new Event("drop", { bubbles: true, cancelable: true }));
    expect(moveSpy).not.toHaveBeenCalled();

    // Dropping a row onto itself is a no-op.
    await fire(first, new Event("dragstart", { bubbles: true }));
    await fire(first, new Event("drop", { bubbles: true, cancelable: true }));
    expect(moveSpy).not.toHaveBeenCalled();

    // While a button reorder is in flight, a drop must not queue a second move.
    await click(byAria("Move Neon Skyline down")!);
    expect(moveSpy).toHaveBeenCalledTimes(1);
    const rowsNow = Array.from(trackRows());
    await fire(rowsNow[1], new Event("dragstart", { bubbles: true }));
    await fire(rowsNow[0], new Event("drop", { bubbles: true, cancelable: true }));
    expect(moveSpy).toHaveBeenCalledTimes(1);

    move.resolve(playlist);
    await flush();
  });

  it("lets the user rename the copy in the dialog and close it with Escape", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    mockSuggestions();
    const copySpy = vi
      .spyOn(tacetClient, "copyPlaylist")
      .mockResolvedValue(mkPlaylist({ id: "local:copy", name: "Road Trip" }));
    const props = baseProps();

    await renderView(<PlaylistView {...props} />, qc);
    await click(byAria("Duplicate playlist")!);

    const input = document.body.querySelector<HTMLInputElement>('input[placeholder="Playlist name…"]')!;
    await setInputValue(input, "Road Trip");
    await submitForm(document.body.querySelector("form")!);
    expect(copySpy).toHaveBeenCalledWith("local:p1", { name: "Road Trip", syncToQobuz: false });
    expect(props.onOpenPlaylist).toHaveBeenCalledWith("local:copy");

    // Reopen and dismiss via Escape (Radix onOpenChange path).
    await click(byAria("Duplicate playlist")!);
    expect(document.body.querySelector("form")).not.toBeNull();
    await act(async () => {
      document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    await flush();
    expect(document.body.querySelector("form")).toBeNull();
  });

  it("shows a finding-songs indicator while recommendations load", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    const sugg = deferred<PlaylistSuggestionsResponse>();
    vi.spyOn(tacetClient, "getPlaylistSuggestions").mockReturnValue(sugg.promise);

    await renderView(<PlaylistView {...baseProps()} />, qc);
    expect(container.textContent).toContain("Finding songs that fit…");

    sugg.resolve({ tracks: [], sourceCounts: {}, signalsUsed: [] });
    await flush();
    expect(container.textContent).not.toContain("Finding songs that fit…");
  });

  it("retries recommendations via Refresh after a failure", async () => {
    const qc = makeQueryClient();
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(mkPlaylist());
    const suggSpy = vi
      .spyOn(tacetClient, "getPlaylistSuggestions")
      .mockRejectedValueOnce(new Error("recommender offline"))
      .mockResolvedValueOnce({
        tracks: [mkTrack({ id: "qobuz:901", title: "Rose Petals" })],
        sourceCounts: {},
        signalsUsed: [],
      });

    await renderView(<PlaylistView {...baseProps()} />, qc);
    expect(container.textContent).toContain("Couldn't load recommendations");

    await click(byAria("Refresh recommended songs")!);
    expect(suggSpy).toHaveBeenCalledTimes(2);
    expect(container.textContent).toContain("Rose Petals");
  });

  it("reports the plain track title when an add fully syncs to Qobuz", async () => {
    const qc = makeQueryClient();
    const playlist = mkPlaylist();
    const track = mkTrack({ id: "qobuz:901", title: "Rose Petals", source: "qobuz", sourceType: "remote", provider: "qobuz" });
    vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(playlist);
    mockSuggestions([track]);
    vi.spyOn(tacetClient, "addPlaylistTracks").mockResolvedValue({
      playlist,
      added: 1,
      skipped: 0,
    });
    const props = baseProps({ qobuzConnected: true });

    await renderView(<PlaylistView {...props} />, qc);
    await click(byAria("Add Rose Petals to playlist")!);

    expect(props.onNotify).toHaveBeenCalledWith("Added to Playlist", "Rose Petals");
  });
});
