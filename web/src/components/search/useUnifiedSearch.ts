import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { useMemo } from "react";
import { tacetClient } from "@/api/client";
import type { LibrarySearchResult, QobuzSearchResult } from "@/api/types";
import {
  QOBUZ_SEARCH_GC_TIME_MS,
  QOBUZ_SEARCH_STALE_TIME_MS,
  queryErrorMessage,
  queryKeys,
  useDebouncedValue,
} from "@/lib/query";

function normKey(s: string): string {
  return s
    .normalize("NFKD")
    .replace(/[\u0300-\u036f]/g, "")
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, " ")
    .trim();
}

function normPair(a: string, b: string): string {
  const na = normKey(a);
  const nb = normKey(b);
  return na && nb ? `${na}::${nb}` : "";
}

/**
 * Dual-tier search hook: fast SQLite FTS5 library search (60ms debounce) paired with
 * progressive cached Qobuz remote catalog search (280ms debounce), deduplicating Qobuz
 * results that already appear in the Library tier.
 */
export function useUnifiedSearch(trimmed: string, qobuzConnected: boolean) {
  const debouncedLib = useDebouncedValue(trimmed, 60);
  const debouncedQobuz = useDebouncedValue(trimmed, 280);

  const libQuery = useQuery<LibrarySearchResult>({
    queryKey: queryKeys.library.search(debouncedLib),
    queryFn: ({ signal }) => tacetClient.searchLibrary(debouncedLib, 8, { signal }),
    enabled: Boolean(debouncedLib),
    placeholderData: keepPreviousData,
  });

  const qobuzQuery = useQuery<QobuzSearchResult>({
    queryKey: queryKeys.qobuz.search(debouncedQobuz),
    queryFn: ({ signal }) => tacetClient.qobuzSearch(debouncedQobuz, { limit: 12 }, { signal }),
    enabled: Boolean(debouncedQobuz && qobuzConnected),
    staleTime: QOBUZ_SEARCH_STALE_TIME_MS,
    gcTime: QOBUZ_SEARCH_GC_TIME_MS,
    placeholderData: keepPreviousData,
  });

  const normalizedTrimmed = trimmed.toLowerCase();
  const libRes = trimmed ? (libQuery.data ?? null) : null;
  const libLoading =
    Boolean(trimmed) && (debouncedLib.toLowerCase() !== normalizedTrimmed || libQuery.isFetching);
  const libErr = trimmed ? queryErrorMessage(libQuery.error) : "";

  const qobuzRes = trimmed && qobuzConnected ? (qobuzQuery.data ?? null) : null;
  const qobuzLoading =
    Boolean(trimmed && qobuzConnected) &&
    (debouncedQobuz.toLowerCase() !== normalizedTrimmed || qobuzQuery.isFetching);
  const qobuzErr = trimmed && qobuzConnected ? queryErrorMessage(qobuzQuery.error) : "";

  const dedupedQobuz = useMemo(() => {
    if (!qobuzRes) return null;
    const libArtistNames = new Set(
      (libRes?.artists ?? []).map((a) => normKey(a.name)).filter(Boolean),
    );
    const libAlbumIds = new Set((libRes?.albums ?? []).map((a) => a.id));
    const libAlbumKeys = new Set(
      (libRes?.albums ?? []).map((a) => normPair(a.artist, a.title)).filter(Boolean),
    );
    const libTrackIds = new Set((libRes?.tracks ?? []).map((t) => t.id));
    const libTrackKeys = new Set(
      (libRes?.tracks ?? []).map((t) => normPair(t.artist, t.title)).filter(Boolean),
    );
    // Synced Qobuz playlists live under `qobuz:<external_id>`; imported ones
    // are local rows carrying the numeric Qobuz id in externalId.
    const libQobuzPlaylistIds = new Set(
      (libRes?.playlists ?? [])
        .map((p) =>
          p.source === "qobuz"
            ? p.id.replace(/^qobuz:/, "")
            : p.source === "local" && p.externalId
              ? p.externalId
              : null,
        )
        .filter((id): id is string => Boolean(id)),
    );

    const artists = (qobuzRes.artists ?? []).filter((a) => {
      const k = normKey(a.name);
      return !k || !libArtistNames.has(k);
    });
    const albums = (qobuzRes.albums ?? []).filter((a) => {
      if (libAlbumIds.has(a.id)) return false;
      const k = normPair(a.artist, a.title);
      return !k || !libAlbumKeys.has(k);
    });
    const tracks = (qobuzRes.tracks ?? []).filter((t) => {
      if (libTrackIds.has(t.id)) return false;
      const k = normPair(t.artist, t.title);
      return !k || !libTrackKeys.has(k);
    });
    const playlists = (qobuzRes.playlists ?? []).filter(
      (p) => !libQobuzPlaylistIds.has(String(p.playlistId)),
    );
    return { artists, albums, tracks, playlists };
  }, [qobuzRes, libRes]);

  const visibleLibArtists = useMemo(() => {
    const list = libRes?.artists ?? [];
    if (libRes?.topResult?.type === "artist" && list.length === 1) return [];
    return list;
  }, [libRes]);

  const visibleLibAlbums = useMemo(() => {
    const list = libRes?.albums ?? [];
    if (libRes?.topResult?.type === "album" && list.length === 1) return [];
    return list;
  }, [libRes]);

  const visibleLibPlaylists = libRes?.playlists ?? [];

  const hasLibMatches =
    Boolean(libRes?.topResult) ||
    (libRes?.artists.length ?? 0) > 0 ||
    (libRes?.albums.length ?? 0) > 0 ||
    (libRes?.tracks.length ?? 0) > 0 ||
    visibleLibPlaylists.length > 0;

  const hasQobuzMatches =
    Boolean(dedupedQobuz) &&
    (dedupedQobuz!.artists.length > 0 ||
      dedupedQobuz!.albums.length > 0 ||
      dedupedQobuz!.tracks.length > 0 ||
      dedupedQobuz!.playlists.length > 0);

  return {
    debouncedLib,
    debouncedQobuz,
    libRes,
    libLoading,
    libErr,
    libIsPlaceholder: libQuery.isPlaceholderData,
    visibleLibArtists,
    visibleLibAlbums,
    visibleLibPlaylists,
    hasLibMatches,
    dedupedQobuz,
    qobuzLoading,
    qobuzErr,
    qobuzIsPlaceholder: qobuzQuery.isPlaceholderData,
    hasQobuzMatches,
  };
}
