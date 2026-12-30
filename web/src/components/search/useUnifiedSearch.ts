import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { useMemo } from "react";
import { tacetClient } from "@/api/client";
import {
  QOBUZ_SEARCH_GC_TIME_MS,
  QOBUZ_SEARCH_STALE_TIME_MS,
  queryErrorMessage,
  queryKeys,
  useDebouncedValue,
} from "@/lib/query";

// Request the fast library tier before the slower combined snapshot.
export function useUnifiedSearch(trimmed: string, qobuzConnected: boolean) {
  const debouncedLib = useDebouncedValue(trimmed, 60);
  const debouncedQobuz = useDebouncedValue(trimmed, 280);

  const libQuery = useQuery({
    queryKey: queryKeys.library.search(debouncedLib),
    queryFn: ({ signal }) => tacetClient.getUnifiedSearch(debouncedLib, "library", 8, { signal }),
    enabled: Boolean(debouncedLib),
    placeholderData: keepPreviousData,
  });

  const qobuzQuery = useQuery({
    queryKey: queryKeys.qobuz.search(debouncedQobuz),
    queryFn: ({ signal }) => tacetClient.getUnifiedSearch(debouncedQobuz, "all", 8, { signal }),
    enabled: Boolean(debouncedQobuz && qobuzConnected),
    staleTime: (query) => query.state.data?.remoteError ? 0 : QOBUZ_SEARCH_STALE_TIME_MS,
    gcTime: QOBUZ_SEARCH_GC_TIME_MS,
  });

  const normalizedTrimmed = trimmed.toLowerCase();
  // Never pair a previous query's remote rows with the new local matches.
  const currentRemote = trimmed && qobuzConnected && debouncedQobuz === trimmed;
  const combined = currentRemote ? qobuzQuery.data : undefined;
  const libRes = trimmed ? (combined?.library ?? libQuery.data?.library ?? null) : null;
  const libLoading =
    Boolean(trimmed && !combined) && (debouncedLib.toLowerCase() !== normalizedTrimmed || libQuery.isFetching);
  const libErr = trimmed && !combined ? queryErrorMessage(libQuery.error) : "";

  const qobuzLoading =
    Boolean(trimmed && qobuzConnected) &&
    (debouncedQobuz.toLowerCase() !== normalizedTrimmed || qobuzQuery.isFetching);
  const qobuzErr = currentRemote ? (combined?.remoteError ?? queryErrorMessage(qobuzQuery.error)) : "";
  const remote = combined?.remote;
  const dedupedQobuz = remote ? { ...remote, playlists: remote.playlists ?? [] } : null;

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
    dedupedQobuz !== null &&
    (dedupedQobuz.artists.length > 0 ||
      dedupedQobuz.albums.length > 0 ||
      dedupedQobuz.tracks.length > 0 ||
      dedupedQobuz.playlists.length > 0);

  return {
    debouncedLib,
    debouncedQobuz,
    libRes,
    libLoading,
    libErr,
    libIsPlaceholder: !combined && libQuery.isPlaceholderData,
    visibleLibArtists,
    visibleLibAlbums,
    visibleLibPlaylists,
    hasLibMatches,
    dedupedQobuz,
    qobuzLoading,
    qobuzErr,
    hasQobuzMatches,
  };
}
