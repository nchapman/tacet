import { useEffect, useMemo } from "react";
import { TacetAPIError, tacetClient } from "@/api/client";
import type { Album, QobuzArtistDetail } from "@/api/types";
import { createHoverIntent, type HoverIntentHandlers } from "@/lib/hoverIntent";
import {
  DEFAULT_GC_TIME_MS,
  DEFAULT_STALE_TIME_MS,
  QOBUZ_ALBUM_GC_TIME_MS,
  QOBUZ_ALBUM_STALE_TIME_MS,
  QOBUZ_ARTIST_GC_TIME_MS,
  QOBUZ_ARTIST_STALE_TIME_MS,
  queryClient,
  queryKeys,
} from "@/lib/query";

let qobuzConnectedFlag = false;

/** Keeps speculative hover-intent prefetches aligned with the current Qobuz auth state. */
export function setPrefetchQobuzConnected(connected: boolean): void {
  qobuzConnectedFlag = connected;
}

function isSaveDataEnabled(): boolean {
  if (typeof navigator === "undefined") return false;
  const conn = (navigator as Navigator & { connection?: { saveData?: boolean } }).connection;
  return Boolean(conn?.saveData);
}

export interface AlbumDetailQueryConfig {
  qobuzConnected: boolean;
  hint?: Pick<Album, "id" | "source" | "inLibrary">;
}

/**
 * Shared query options for album detail loading so AlbumRoute and hoverIntent
 * prefetches always hit the exact same cache key, fetch path, and stale window.
 */
export function albumDetailQueryOptions(albumId: string, { qobuzConnected, hint }: AlbumDetailQueryConfig) {
  const isOutOfLibraryQobuz = Boolean(hint && hint.source === "qobuz" && hint.inLibrary === false);
  const isQobuzAlbum = albumId.startsWith("qobuz:");

  return {
    queryKey: queryKeys.album(albumId),
    queryFn: ({ signal }: { signal: AbortSignal }): Promise<Album> => {
      if (!albumId) return Promise.reject(new Error("Missing album id"));
      // Always fetch Qobuz albums via qobuzAlbum when connected (served from Go catalogCache
      // with live SQLite inLibrary/versions/playCount overlay) so partial 1-track SQLite albums
      // never hide the rest of the album's tracklist.
      if (isOutOfLibraryQobuz || (isQobuzAlbum && qobuzConnected)) {
        return tacetClient.qobuzAlbum(albumId, { signal }).catch((err) => {
          if (err instanceof TacetAPIError && err.status === 404 && !isOutOfLibraryQobuz) {
            return tacetClient.getLibraryAlbum(albumId, { signal });
          }
          throw err;
        });
      }
      return tacetClient.getLibraryAlbum(albumId, { signal }).catch((err) => {
        if (err instanceof TacetAPIError && err.status === 404 && isQobuzAlbum) {
          return tacetClient.qobuzAlbum(albumId, { signal });
        }
        throw err;
      });
    },
    staleTime: isQobuzAlbum ? QOBUZ_ALBUM_STALE_TIME_MS : 60_000,
    gcTime: isQobuzAlbum ? QOBUZ_ALBUM_GC_TIME_MS : DEFAULT_GC_TIME_MS,
  };
}

export function artistAlbumsQueryOptions(artistName: string) {
  return {
    queryKey: queryKeys.library.albums({
      artist: artistName.toLowerCase(),
      groupVersions: true,
      sort: "year",
      limit: 200,
    }),
    queryFn: ({ signal }: { signal: AbortSignal }) =>
      tacetClient.listLibraryAlbums(
        {
          artist: artistName,
          groupVersions: true,
          sort: "year",
          limit: 200,
        },
        { signal },
      ),
  };
}

export function qobuzArtistQueryOptions(target: { id: number } | { name: string }) {
  return {
    queryKey: queryKeys.qobuz.artist(target),
    queryFn: async ({ signal }: { signal: AbortSignal }): Promise<QobuzArtistDetail | null> => {
      try {
        return await tacetClient.qobuzArtist(
          "id" in target ? { id: target.id, limit: 50 } : { name: target.name, limit: 50 },
          { signal },
        );
      } catch (err) {
        // 404 is expected for local-only artists not on Qobuz; cache null to avoid repeat 404s.
        if (err instanceof TacetAPIError && err.status === 404) return null;
        throw err;
      }
    },
    staleTime: QOBUZ_ARTIST_STALE_TIME_MS,
    gcTime: QOBUZ_ARTIST_GC_TIME_MS,
  };
}

export function prefetchAlbum(target: Pick<Album, "id" | "source" | "inLibrary"> | string): void {
  if (isSaveDataEnabled()) return;
  const albumId = typeof target === "string" ? target : target.id;
  if (!albumId) return;
  const hint = typeof target === "string" ? undefined : target;
  void queryClient.prefetchQuery(
    albumDetailQueryOptions(albumId, { qobuzConnected: qobuzConnectedFlag, hint }),
  );
}

export function prefetchArtist(name: string, qobuzArtistId?: number): void {
  if (isSaveDataEnabled()) return;
  const trimmed = name.trim();
  if (!trimmed) return;
  void queryClient.prefetchQuery(artistAlbumsQueryOptions(trimmed));
  if (qobuzConnectedFlag) {
    void queryClient.prefetchQuery(
      qobuzArtistQueryOptions(qobuzArtistId ? { id: qobuzArtistId } : { name: trimmed }),
    );
  }
}

/**
 * Shared query options for local playlist detail so PlaylistRoute, the playlists
 * list, and hover-intent prefetches always hit the same cache key and fetch path.
 */
export function playlistDetailQueryOptions(playlistId: string) {
  return {
    queryKey: queryKeys.playlists.detail(playlistId),
    queryFn: ({ signal }: { signal: AbortSignal }) =>
      tacetClient.getPlaylist(playlistId, { signal }),
    staleTime: DEFAULT_STALE_TIME_MS,
    gcTime: DEFAULT_GC_TIME_MS,
  };
}

/** Shared query options for public Qobuz playlist detail (see RemotePlaylistView). */
export function qobuzPlaylistQueryOptions(remoteId: number) {
  return {
    queryKey: ["qobuz", "playlist", remoteId] as const,
    queryFn: ({ signal }: { signal: AbortSignal }) =>
      tacetClient.qobuzPlaylist(remoteId, { signal }),
    // Public playlists can change upstream; keep the historical 5-minute window.
    staleTime: 5 * 60_000,
    gcTime: DEFAULT_GC_TIME_MS,
  };
}

export function prefetchPlaylist(playlistId: string): void {
  if (isSaveDataEnabled()) return;
  const trimmed = playlistId.trim();
  if (!trimmed) return;
  if (trimmed.startsWith("qobuz:")) {
    if (!qobuzConnectedFlag) return;
    const remoteId = Number(trimmed.slice("qobuz:".length));
    if (!Number.isFinite(remoteId) || remoteId <= 0) return;
    void queryClient.prefetchQuery(qobuzPlaylistQueryOptions(remoteId));
    return;
  }
  void queryClient.prefetchQuery(playlistDetailQueryOptions(trimmed));
}

export function usePlaylistHoverPrefetch(playlistId?: string | null): HoverIntentHandlers {
  const trimmed = playlistId?.trim() ?? "";
  const handlers = useMemo(() => {
    if (!trimmed) return NOOP_HANDLERS;
    return createHoverIntent(() => prefetchPlaylist(trimmed));
  }, [trimmed]);

  useEffect(() => () => handlers.onMouseLeave(), [handlers]);

  return handlers;
}

const NOOP_HANDLERS: HoverIntentHandlers = {
  onMouseEnter: () => {},
  onMouseMove: () => {},
  onMouseLeave: () => {},
  onFocus: () => {},
  onBlur: () => {},
};

export function useAlbumHoverPrefetch(
  target?: Pick<Album, "id" | "source" | "inLibrary"> | string | null,
): HoverIntentHandlers {
  const id = typeof target === "string" ? target : target?.id;
  const source = typeof target === "string" ? undefined : target?.source;
  const inLibrary = typeof target === "string" ? undefined : target?.inLibrary;

  const handlers = useMemo(() => {
    if (!id) return NOOP_HANDLERS;
    return createHoverIntent(() =>
      prefetchAlbum(source !== undefined ? { id, source, inLibrary } : id),
    );
  }, [id, source, inLibrary]);

  useEffect(() => () => handlers.onMouseLeave(), [handlers]);

  return handlers;
}

export function useArtistHoverPrefetch(name?: string | null, qobuzArtistId?: number): HoverIntentHandlers {
  const trimmed = name?.trim() ?? "";
  const handlers = useMemo(() => {
    if (!trimmed) return NOOP_HANDLERS;
    return createHoverIntent(() => prefetchArtist(trimmed, qobuzArtistId));
  }, [trimmed, qobuzArtistId]);

  useEffect(() => () => handlers.onMouseLeave(), [handlers]);

  return handlers;
}

/** Shared options for mix detail loading so cards, pages, and hover prefetches
 * all hit the same cache key and fetch path. */
export function mixDetailQueryOptions(mixId: string) {
  return {
    queryKey: queryKeys.mixes.detail(mixId),
    queryFn: ({ signal }: { signal: AbortSignal }) => tacetClient.getMix(mixId, { signal }),
    staleTime: 60 * 60_000,
  };
}

export function prefetchMix(mixId: string): void {
  if (isSaveDataEnabled()) return;
  const trimmed = mixId.trim();
  if (!trimmed) return;
  void queryClient.prefetchQuery(mixDetailQueryOptions(trimmed));
}

export function useMixHoverPrefetch(mixId?: string | null): HoverIntentHandlers {
  const trimmed = mixId?.trim() ?? "";
  const handlers = useMemo(() => {
    if (!trimmed) return NOOP_HANDLERS;
    return createHoverIntent(() => prefetchMix(trimmed));
  }, [trimmed]);

  useEffect(() => () => handlers.onMouseLeave(), [handlers]);

  return handlers;
}
