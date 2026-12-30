// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TacetAPIError, tacetClient } from "@/api/client";
import type { Album, QobuzArtistDetail } from "@/api/types";
import { cancelActiveHoverIntent, type HoverIntentHandlers } from "@/lib/hoverIntent";
import {
  queryClient,
  DEFAULT_GC_TIME_MS,
  DEFAULT_STALE_TIME_MS,
  queryKeys,
} from "@/lib/query";
import {
  albumDetailQueryOptions,
  artistAlbumsQueryOptions,
  prefetchAlbum,
  prefetchArtist,
  playlistDetailQueryOptions,
  prefetchPlaylist,
  qobuzArtistQueryOptions,
  qobuzPlaylistQueryOptions,
  setPrefetchQobuzConnected,
  usePlaylistHoverPrefetch,
  useAlbumHoverPrefetch,
  useArtistHoverPrefetch,
} from "./prefetch";

const signal = new AbortController().signal;
const notFound = () => new TacetAPIError(404, { code: "not_found", message: "not found", retryable: false });
const serverError = () => new TacetAPIError(500, { code: "internal", message: "boom", retryable: true });
const album = (id: string) => ({ id, title: `Album ${id}` }) as Album;

beforeEach(() => {
  queryClient.clear();
  setPrefetchQobuzConnected(false);
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  cancelActiveHoverIntent();
  setPrefetchQobuzConnected(false);
});

describe("albumDetailQueryOptions", () => {
  it("uses the shared album cache key and library fetch path for local albums", async () => {
    const spy = vi.spyOn(tacetClient, "getLibraryAlbum").mockResolvedValue(album("local:1"));
    const opts = albumDetailQueryOptions("local:1", { qobuzConnected: false });
    expect(opts.queryKey).toEqual(queryKeys.album("local:1"));
    await expect(opts.queryFn({ signal })).resolves.toEqual(album("local:1"));
    expect(spy).toHaveBeenCalledWith("local:1", { signal });
    expect(opts.staleTime).toBe(DEFAULT_STALE_TIME_MS);
    expect(opts.gcTime).toBe(DEFAULT_GC_TIME_MS);
  });

  it("fetches qobuz albums via qobuzAlbum when connected, with the same UI freshness window", async () => {
    const spy = vi.spyOn(tacetClient, "qobuzAlbum").mockResolvedValue(album("qobuz:9"));
    const libSpy = vi.spyOn(tacetClient, "getLibraryAlbum");
    const opts = albumDetailQueryOptions("qobuz:9", { qobuzConnected: true });
    await expect(opts.queryFn({ signal })).resolves.toEqual(album("qobuz:9"));
    expect(spy).toHaveBeenCalledWith("qobuz:9", { signal });
    expect(libSpy).not.toHaveBeenCalled();
    expect(opts.staleTime).toBe(DEFAULT_STALE_TIME_MS);
    expect(opts.gcTime).toBe(DEFAULT_GC_TIME_MS);
  });

  it("falls back to the library copy when a connected qobuz fetch 404s", async () => {
    vi.spyOn(tacetClient, "qobuzAlbum").mockRejectedValue(notFound());
    const libSpy = vi.spyOn(tacetClient, "getLibraryAlbum").mockResolvedValue(album("qobuz:9"));
    const opts = albumDetailQueryOptions("qobuz:9", { qobuzConnected: true });
    await expect(opts.queryFn({ signal })).resolves.toEqual(album("qobuz:9"));
    expect(libSpy).toHaveBeenCalledWith("qobuz:9", { signal });
  });

  it("propagates non-404 errors from the connected qobuz fetch", async () => {
    vi.spyOn(tacetClient, "qobuzAlbum").mockRejectedValue(serverError());
    const libSpy = vi.spyOn(tacetClient, "getLibraryAlbum");
    const opts = albumDetailQueryOptions("qobuz:9", { qobuzConnected: true });
    await expect(opts.queryFn({ signal })).rejects.toThrow("boom");
    expect(libSpy).not.toHaveBeenCalled();
  });

  it("uses qobuzAlbum for out-of-library qobuz hints even when disconnected", async () => {
    const spy = vi.spyOn(tacetClient, "qobuzAlbum").mockResolvedValue(album("qobuz:9"));
    const libSpy = vi.spyOn(tacetClient, "getLibraryAlbum");
    const opts = albumDetailQueryOptions("qobuz:9", {
      qobuzConnected: false,
      hint: { id: "qobuz:9", source: "qobuz", inLibrary: false },
    });
    await expect(opts.queryFn({ signal })).resolves.toEqual(album("qobuz:9"));
    expect(spy).toHaveBeenCalledOnce();
    expect(libSpy).not.toHaveBeenCalled();
  });

  it("does not fall back to the library for out-of-library qobuz 404s", async () => {
    vi.spyOn(tacetClient, "qobuzAlbum").mockRejectedValue(notFound());
    const libSpy = vi.spyOn(tacetClient, "getLibraryAlbum");
    const opts = albumDetailQueryOptions("qobuz:9", {
      qobuzConnected: false,
      hint: { id: "qobuz:9", source: "qobuz", inLibrary: false },
    });
    await expect(opts.queryFn({ signal })).rejects.toThrow("not found");
    expect(libSpy).not.toHaveBeenCalled();
  });

  it("tries the library first for qobuz ids when disconnected, falling back to qobuz on 404", async () => {
    vi.spyOn(tacetClient, "getLibraryAlbum").mockRejectedValue(notFound());
    const spy = vi.spyOn(tacetClient, "qobuzAlbum").mockResolvedValue(album("qobuz:9"));
    const opts = albumDetailQueryOptions("qobuz:9", { qobuzConnected: false });
    await expect(opts.queryFn({ signal })).resolves.toEqual(album("qobuz:9"));
    expect(spy).toHaveBeenCalledWith("qobuz:9", { signal });
  });

  it("propagates library errors for non-qobuz albums", async () => {
    vi.spyOn(tacetClient, "getLibraryAlbum").mockRejectedValue(notFound());
    const spy = vi.spyOn(tacetClient, "qobuzAlbum");
    const opts = albumDetailQueryOptions("local:1", { qobuzConnected: true });
    await expect(opts.queryFn({ signal })).rejects.toThrow("not found");
    expect(spy).not.toHaveBeenCalled();
  });

  it("rejects a missing album id without touching the network", async () => {
    const libSpy = vi.spyOn(tacetClient, "getLibraryAlbum");
    const opts = albumDetailQueryOptions("", { qobuzConnected: false });
    await expect(opts.queryFn({ signal })).rejects.toThrow("Missing album id");
    expect(libSpy).not.toHaveBeenCalled();
  });
});

describe("artistAlbumsQueryOptions", () => {
  it("keys by lowercased artist but fetches with the original name, grouped by year", async () => {
    const spy = vi.spyOn(tacetClient, "listLibraryAlbums").mockResolvedValue({ items: [] } as never);
    const opts = artistAlbumsQueryOptions("Miles Davis");
    expect(opts.queryKey).toEqual(
      queryKeys.library.albums({ artist: "miles davis", groupVersions: true, sort: "year", limit: 200 }),
    );
    await opts.queryFn({ signal });
    expect(spy).toHaveBeenCalledWith(
      { artist: "Miles Davis", groupVersions: true, sort: "year", limit: 200 },
      { signal },
    );
  });
});

describe("qobuzArtistQueryOptions", () => {
  it("fetches by id with the shared cache key and UI freshness window", async () => {
    const detail = { name: "Miles Davis" } as unknown as QobuzArtistDetail;
    const spy = vi.spyOn(tacetClient, "qobuzArtist").mockResolvedValue(detail);
    const opts = qobuzArtistQueryOptions({ id: 42 });
    expect(opts.queryKey).toEqual(queryKeys.qobuz.artist({ id: 42 }));
    await expect(opts.queryFn({ signal })).resolves.toBe(detail);
    expect(spy).toHaveBeenCalledWith({ id: 42, limit: 50, additionalOnly: true }, { signal });
    expect(opts.staleTime).toBe(DEFAULT_STALE_TIME_MS);
    expect(opts.gcTime).toBe(DEFAULT_GC_TIME_MS);
  });

  it("fetches by name when no id is known", async () => {
    const spy = vi.spyOn(tacetClient, "qobuzArtist").mockResolvedValue({} as QobuzArtistDetail);
    const opts = qobuzArtistQueryOptions({ name: "Miles Davis" });
    await opts.queryFn({ signal });
    expect(spy).toHaveBeenCalledWith({ name: "Miles Davis", limit: 50, additionalOnly: true }, { signal });
  });

  it("caches null for local-only artists that 404 on Qobuz", async () => {
    vi.spyOn(tacetClient, "qobuzArtist").mockRejectedValue(notFound());
    const opts = qobuzArtistQueryOptions({ name: "Local Band" });
    await expect(opts.queryFn({ signal })).resolves.toBeNull();
  });

  it("propagates non-404 errors", async () => {
    vi.spyOn(tacetClient, "qobuzArtist").mockRejectedValue(serverError());
    const opts = qobuzArtistQueryOptions({ id: 42 });
    await expect(opts.queryFn({ signal })).rejects.toThrow("boom");
  });
});

describe("prefetchAlbum", () => {
  it("warms the shared album cache for a string id", async () => {
    const spy = vi.spyOn(tacetClient, "getLibraryAlbum").mockResolvedValue(album("local:1"));
    prefetchAlbum("local:1");
    await vi.waitFor(() => {
      expect(queryClient.getQueryData(queryKeys.album("local:1"))).toEqual(album("local:1"));
    });
    expect(spy).toHaveBeenCalledOnce();
  });

  it("routes out-of-library qobuz hints through qobuzAlbum even when disconnected", async () => {
    const spy = vi.spyOn(tacetClient, "qobuzAlbum").mockResolvedValue(album("qobuz:9"));
    prefetchAlbum({ id: "qobuz:9", source: "qobuz", inLibrary: false });
    await vi.waitFor(() => {
      expect(queryClient.getQueryData(queryKeys.album("qobuz:9"))).toEqual(album("qobuz:9"));
    });
    expect(spy).toHaveBeenCalledOnce();
  });

  it("uses the connected qobuz path after setPrefetchQobuzConnected(true)", async () => {
    setPrefetchQobuzConnected(true);
    const spy = vi.spyOn(tacetClient, "qobuzAlbum").mockResolvedValue(album("qobuz:9"));
    prefetchAlbum("qobuz:9");
    await vi.waitFor(() => expect(spy).toHaveBeenCalledOnce());
  });

  it("skips prefetching entirely when the user has save-data enabled", () => {
    vi.stubGlobal("navigator", { connection: { saveData: true } });
    const spy = vi.spyOn(tacetClient, "getLibraryAlbum");
    prefetchAlbum("local:1");
    expect(spy).not.toHaveBeenCalled();
    expect(queryClient.getQueryData(queryKeys.album("local:1"))).toBeUndefined();
  });

  it("ignores empty ids", () => {
    const spy = vi.spyOn(tacetClient, "getLibraryAlbum");
    prefetchAlbum("");
    prefetchAlbum({ id: "", source: "local", inLibrary: true });
    expect(spy).not.toHaveBeenCalled();
  });
});

describe("prefetchArtist", () => {
  it("warms the artist's albums feed with the trimmed name", async () => {
    const spy = vi.spyOn(tacetClient, "listLibraryAlbums").mockResolvedValue({ items: [] } as never);
    prefetchArtist("  Miles Davis  ");
    await vi.waitFor(() => {
      expect(spy).toHaveBeenCalledWith(
        { artist: "Miles Davis", groupVersions: true, sort: "year", limit: 200 },
        expect.objectContaining({ signal: expect.anything() }),
      );
    });
  });

  it("does not touch Qobuz while disconnected", () => {
    vi.spyOn(tacetClient, "listLibraryAlbums").mockResolvedValue({ items: [] } as never);
    const spy = vi.spyOn(tacetClient, "qobuzArtist");
    prefetchArtist("Miles Davis", 42);
    expect(spy).not.toHaveBeenCalled();
  });

  it("prefetches the Qobuz artist by id when connected and an id is known", async () => {
    setPrefetchQobuzConnected(true);
    vi.spyOn(tacetClient, "listLibraryAlbums").mockResolvedValue({ items: [] } as never);
    const spy = vi.spyOn(tacetClient, "qobuzArtist").mockResolvedValue({} as QobuzArtistDetail);
    prefetchArtist("Miles Davis", 42);
    await vi.waitFor(() => {
      expect(spy).toHaveBeenCalledWith({ id: 42, limit: 50, additionalOnly: true }, expect.objectContaining({ signal: expect.anything() }));
    });
  });

  it("prefetches the Qobuz artist by name when connected without an id", async () => {
    setPrefetchQobuzConnected(true);
    vi.spyOn(tacetClient, "listLibraryAlbums").mockResolvedValue({ items: [] } as never);
    const spy = vi.spyOn(tacetClient, "qobuzArtist").mockResolvedValue({} as QobuzArtistDetail);
    prefetchArtist("Miles Davis");
    await vi.waitFor(() => {
      expect(spy).toHaveBeenCalledWith(
        { name: "Miles Davis", limit: 50, additionalOnly: true },
        expect.objectContaining({ signal: expect.anything() }),
      );
    });
  });

  it("ignores blank names and respects save-data", () => {
    const spy = vi.spyOn(tacetClient, "listLibraryAlbums");
    prefetchArtist("   ");
    expect(spy).not.toHaveBeenCalled();
    vi.stubGlobal("navigator", { connection: { saveData: true } });
    prefetchArtist("Miles Davis");
    expect(spy).not.toHaveBeenCalled();
  });
});

describe("hover prefetch hooks", () => {
  let root: Root;
  let container: HTMLDivElement;
  let handlers: HoverIntentHandlers;

  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    vi.useFakeTimers();
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => root.unmount());
    container.remove();
    vi.useRealTimers();
  });

  function AlbumHarness({ target }: { target?: Parameters<typeof useAlbumHoverPrefetch>[0] }) {
    handlers = useAlbumHoverPrefetch(target);
    return null;
  }

  function ArtistHarness({ name, id }: { name?: string | null; id?: number }) {
    handlers = useArtistHoverPrefetch(name, id);
    return null;
  }

  function PlaylistHarness({ id }: { id?: string | null }) {
    handlers = usePlaylistHoverPrefetch(id);
    return null;
  }

  const hover = async () => {
    act(() => handlers.onMouseEnter({ clientX: 10, clientY: 10 }));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(65);
    });
  };

  it("prefetches the album once the pointer settles over the card", async () => {
    const spy = vi.spyOn(tacetClient, "getLibraryAlbum").mockResolvedValue(album("local:1"));
    act(() => root.render(createElement(AlbumHarness, { target: "local:1" })));
    await hover();
    expect(spy).toHaveBeenCalledWith("local:1", expect.objectContaining({ signal: expect.anything() }));
  });

  it("passes object hints through so out-of-library qobuz cards use the qobuz path", async () => {
    const spy = vi.spyOn(tacetClient, "qobuzAlbum").mockResolvedValue(album("qobuz:9"));
    act(() =>
      root.render(
        createElement(AlbumHarness, { target: { id: "qobuz:9", source: "qobuz", inLibrary: false } }),
      ),
    );
    await hover();
    expect(spy).toHaveBeenCalledOnce();
  });

  it("returns inert handlers when there is no album", async () => {
    const spy = vi.spyOn(tacetClient, "getLibraryAlbum");
    act(() => root.render(createElement(AlbumHarness, { target: null })));
    act(() => handlers.onFocus());
    await act(async () => {
      await vi.advanceTimersByTimeAsync(200);
    });
    expect(spy).not.toHaveBeenCalled();
  });

  it("cancels a pending album prefetch when the card unmounts mid-hover", async () => {
    const spy = vi.spyOn(tacetClient, "getLibraryAlbum").mockResolvedValue(album("local:1"));
    act(() => root.render(createElement(AlbumHarness, { target: "local:1" })));
    act(() => handlers.onMouseEnter({ clientX: 10, clientY: 10 }));
    await act(async () => root.unmount());
    root = createRoot(container);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(200);
    });
    expect(spy).not.toHaveBeenCalled();
  });

  it("prefetches artist albums and the qobuz artist on settled hover when connected", async () => {
    setPrefetchQobuzConnected(true);
    const albumsSpy = vi.spyOn(tacetClient, "listLibraryAlbums").mockResolvedValue({ items: [] } as never);
    const qobuzSpy = vi.spyOn(tacetClient, "qobuzArtist").mockResolvedValue({} as QobuzArtistDetail);
    act(() => root.render(createElement(ArtistHarness, { name: " Miles Davis ", id: 42 })));
    await hover();
    expect(albumsSpy).toHaveBeenCalledOnce();
    expect(qobuzSpy).toHaveBeenCalledWith({ id: 42, limit: 50, additionalOnly: true }, expect.objectContaining({ signal: expect.anything() }));
  });

  it("prefetches the playlist detail on settled hover", async () => {
    const spy = vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue({ id: "pl1" } as never);
    act(() => root.render(createElement(PlaylistHarness, { id: "pl1" })));
    await hover();
    expect(spy).toHaveBeenCalledOnce();
  });

  it("returns inert handlers for blank playlist ids", async () => {
    const spy = vi.spyOn(tacetClient, "getPlaylist");
    act(() => root.render(createElement(PlaylistHarness, { id: "  " })));
    act(() => handlers.onFocus());
    await act(async () => {
      await vi.advanceTimersByTimeAsync(200);
    });
    expect(spy).not.toHaveBeenCalled();
  });

  it("returns inert handlers for blank artist names", async () => {
    const spy = vi.spyOn(tacetClient, "listLibraryAlbums");
    act(() => root.render(createElement(ArtistHarness, { name: "   " })));
    act(() => handlers.onFocus());
    await act(async () => {
      await vi.advanceTimersByTimeAsync(200);
    });
    expect(spy).not.toHaveBeenCalled();
  });
});

describe("playlist query options", () => {
  it("shares the local detail cache key and fetch path with PlaylistView", async () => {
    const detail = { id: "pl1" } as never;
    const spy = vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(detail);
    const opts = playlistDetailQueryOptions("pl1");
    expect(opts.queryKey).toEqual(queryKeys.playlists.detail("pl1"));
    await expect(opts.queryFn({ signal })).resolves.toEqual(detail);
    expect(spy).toHaveBeenCalledWith("pl1", { signal });
  });

  it("uses short UI freshness on public qobuz playlists", async () => {
    const detail = { playlistId: 9 } as never;
    const spy = vi.spyOn(tacetClient, "qobuzPlaylist").mockResolvedValue(detail);
    const opts = qobuzPlaylistQueryOptions(9);
    expect(opts.queryKey).toEqual(["qobuz", "playlist", 9]);
    await expect(opts.queryFn({ signal })).resolves.toEqual(detail);
    expect(spy).toHaveBeenCalledWith(9, { signal });
    expect(opts.staleTime).toBe(30_000);
  });
});

describe("prefetchPlaylist", () => {
  it("warms the local playlist detail cache under the shared cache key", async () => {
    const detail = { id: "pl1", name: "Mix" } as never;
    const spy = vi.spyOn(tacetClient, "getPlaylist").mockResolvedValue(detail);
    prefetchPlaylist("  pl1  ");
    await vi.waitFor(() => {
      expect(queryClient.getQueryData(queryKeys.playlists.detail("pl1"))).toEqual(detail);
    });
    expect(spy).toHaveBeenCalledWith("pl1", expect.objectContaining({ signal: expect.anything() }));
  });

  it("routes public_qobuz:<id> ids through qobuzPlaylist only when connected", async () => {
    const spy = vi.spyOn(tacetClient, "qobuzPlaylist").mockResolvedValue({ playlistId: 9 } as never);
    prefetchPlaylist("public_qobuz:9");
    expect(spy).not.toHaveBeenCalled();
    setPrefetchQobuzConnected(true);
    prefetchPlaylist("public_qobuz:9");
    await vi.waitFor(() => {
      expect(queryClient.getQueryData(["qobuz", "playlist", 9])).toEqual({ playlistId: 9 });
    });
    expect(spy).toHaveBeenCalledWith(9, expect.objectContaining({ signal: expect.anything() }));
  });

  it("ignores malformed or non-positive qobuz ids and empty input", () => {
    const spy = vi.spyOn(tacetClient, "qobuzPlaylist");
    const libSpy = vi.spyOn(tacetClient, "getPlaylist");
    setPrefetchQobuzConnected(true);
    prefetchPlaylist("public_qobuz:0x10");
    prefetchPlaylist("public_qobuz:1e3");
    prefetchPlaylist("public_qobuz:9 ");
    prefetchPlaylist("public_qobuz:0");
    prefetchPlaylist("public_qobuz:-5");
    prefetchPlaylist("public_qobuz:abc");
    prefetchPlaylist("");
    expect(spy).not.toHaveBeenCalled();
    expect(libSpy).not.toHaveBeenCalled();
  });

  it("skips prefetching entirely when the user has save-data enabled", () => {
    vi.stubGlobal("navigator", { connection: { saveData: true } });
    const spy = vi.spyOn(tacetClient, "getPlaylist");
    prefetchPlaylist("pl1");
    expect(spy).not.toHaveBeenCalled();
    expect(queryClient.getQueryData(queryKeys.playlists.detail("pl1"))).toBeUndefined();
  });
});
