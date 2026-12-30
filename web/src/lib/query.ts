import { createAsyncStoragePersister } from "@tanstack/query-async-storage-persister";
import {
  persistQueryClientSave,
  removeOldestQuery,
  type AsyncStorage,
  type PersistQueryClientOptions,
} from "@tanstack/react-query-persist-client";
import {
  defaultShouldDehydrateMutation,
  defaultShouldDehydrateQuery,
  QueryClient,
  type Query,
} from "@tanstack/react-query";
import { useEffect, useState } from "react";
import type { QobuzStatus, RadioNearbyQuery, RadioStationsQuery } from "@/api/types";
import { TacetAPIError } from "@/api/client";

export const QUERY_PERSIST_STORAGE_KEY = "tacet.queryCache";
// API v2 changes membership semantics and the paths in Home manifests.
export const QUERY_PERSIST_BUSTER = "api-v2";
export const QUERY_PERSIST_MAX_AGE_MS = 24 * 60 * 60_000;

export const DEFAULT_STALE_TIME_MS = 30_000;
// Keep gcTime >= QUERY_PERSIST_MAX_AGE_MS per TanStack Query persist docs so
// hydrated cache entries are not discarded by garbage collection on restore.
export const DEFAULT_GC_TIME_MS = QUERY_PERSIST_MAX_AGE_MS;
export const QOBUZ_ARTIST_STALE_TIME_MS = 60 * 60_000;
export const QOBUZ_ARTIST_GC_TIME_MS = QUERY_PERSIST_MAX_AGE_MS;
export const QOBUZ_ALBUM_STALE_TIME_MS = 60 * 60_000;
export const QOBUZ_ALBUM_GC_TIME_MS = QUERY_PERSIST_MAX_AGE_MS;
export const QOBUZ_SEARCH_STALE_TIME_MS = 15 * 60_000;
export const QOBUZ_SEARCH_GC_TIME_MS = QUERY_PERSIST_MAX_AGE_MS;

function getBrowserLocalStorage(): AsyncStorage<string> | undefined {
  try {
    return typeof window !== "undefined" ? window.localStorage : undefined;
  } catch {
    return undefined;
  }
}

function isFirstPageList(params: unknown): boolean {
  if (params == null || typeof params !== "object") return true;
  const p = params as Record<string, unknown>;
  if (typeof p.artist === "string" && p.artist.length > 0) return false;
  return p.offset === undefined || p.offset === 0;
}

/**
 * Persists durable feeds and first-page library lists across reloads so Home,
 * Albums, Artists, Songs, Qobuz, Heavy Rotation, and Discover shelves render
 * stably via SWR without unbounded localStorage growth from deep pagination or
 * per-keystroke search queries.
 */
export function shouldPersistQuery(query: Query): boolean {
  if (!defaultShouldDehydrateQuery(query)) return false;
  const [scope, kind, params] = query.queryKey;
  if (scope === "discover") {
    return kind === "feed" || kind === "shelf";
  }
  if (scope === "library") {
    if (kind === "heavy-rotation" || kind === "genres") return true;
    if (kind === "albums" || kind === "artists" || kind === "tracks") {
      return isFirstPageList(params);
    }
  }
  if (scope === "playlists") {
    return kind === "list";
  }
  return false;
}

export function createQueryPersister(storage: AsyncStorage<string> | null | undefined = getBrowserLocalStorage()) {
  return createAsyncStoragePersister({
    storage,
    key: QUERY_PERSIST_STORAGE_KEY,
    throttleTime: 1000,
    retry: removeOldestQuery,
  });
}

export const queryPersister = createQueryPersister();

export const queryPersistOptions: Omit<PersistQueryClientOptions, "queryClient"> = {
  persister: queryPersister,
  maxAge: QUERY_PERSIST_MAX_AGE_MS,
  buster: QUERY_PERSIST_BUSTER,
  dehydrateOptions: {
    shouldDehydrateQuery: shouldPersistQuery,
    shouldDehydrateMutation: mutation =>
      mutation.options.mutationKey?.[0] !== "radio" && defaultShouldDehydrateMutation(mutation),
  },
};

export function shouldRetryQuery(failureCount: number, error: unknown): boolean {
  if (error instanceof TacetAPIError) {
    return error.retryable && failureCount < 1;
  }
  return failureCount < 1;
}

export function createQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: {
      queries: {
        staleTime: DEFAULT_STALE_TIME_MS,
        gcTime: DEFAULT_GC_TIME_MS,
        retry: shouldRetryQuery,
        refetchOnWindowFocus: false,
      },
    },
  });
}

export const queryClient = createQueryClient();

/** Display names alone need not change when credentials are replaced. */
export function qobuzSession(status: QobuzStatus | null): string | null {
  return status?.authenticated ? `${status.authGen ?? 0}:${status.userName ?? ""}` : null;
}

export const queryKeys = {
  home: (session: string | null) => ["library", "home", session] as const,
  library: {
    all: ["library"] as const,
    heavyRotation: (days: number, limit: number) => ["library", "heavy-rotation", { days, limit }] as const,
    recentlyPlayed: ["library", "history", "albums"] as const,
    history: (limit: number) => ["library", "history", { limit }] as const,
    albums: (params: {
      source?: string;
      provider?: string;
      artist?: string;
      sort?: string;
      groupVersions?: boolean;
      limit?: number;
      offset?: number;
    }) => ["library", "albums", params] as const,
    artistsAll: ["library", "artists"] as const,
    artists: (params: { limit?: number; offset?: number }) => ["library", "artists", params] as const,
    genres: ["library", "genres"] as const,
    tracks: (params: { genre?: string; sort?: string; dir?: string; limit?: number; offset?: number }) =>
      ["library", "tracks", params] as const,
    search: (q: string) => ["library", "search", q.toLowerCase()] as const,
  },
  qobuz: {
    all: ["qobuz"] as const,
    artist: (target: { id: number } | { name: string }) =>
      "id" in target
        ? (["qobuz", "artist", "id", target.id] as const)
        : (["qobuz", "artist", "name", target.name.toLowerCase()] as const),
    search: (q: string) => ["qobuz", "search", q.toLowerCase()] as const,
  },
  dailyPicks: (limit: number) => ["daily-picks", { limit }] as const,
  recentReleases: (path: string, session: string | null = null) => ["releases", session, "for-you", path] as const,
  popularReleases: (path: string, session: string | null = null) => ["releases", session, "popular", path] as const,
  mixes: {
    all: ["mixes"] as const,
    list: () => ["mixes", "list"] as const,
    detail: (id: string) => ["mixes", "detail", id] as const,
  },
  discover: {
    all: ["discover"] as const,
    feed: (genreIds: number[] = []) =>
      ["discover", "feed", genreIds.length > 0 ? [...genreIds].sort((a, b) => a - b).join(",") : "all"] as const,
    shelf: (slug: string, genreIds: number[] = []) =>
      ["discover", "shelf", slug, genreIds.length > 0 ? [...genreIds].sort((a, b) => a - b).join(",") : "all"] as const,
    similarAlbums: (albumId: string, mode = "personalized") =>
      ["discover", "similar-albums", albumId, mode] as const,
    similarArtists: (artistId: number) => ["discover", "similar-artists", artistId] as const,
  },
  enrichment: {
    status: ["enrichment", "status"] as const,
  },
  recommendations: {
    all: ["recommendations"] as const,
    status: ["recommendations", "status"] as const,
    similarArtists: (name: string, qobuzId?: number, limit = 10, mode = "personalized") =>
      ["recommendations", "similar-artists", name.toLowerCase(), qobuzId ?? 0, limit, mode] as const,
    trackSuggestions: (trackId: string, limit = 20, mode = "auto") =>
      ["recommendations", "track-suggestions", trackId, limit, mode] as const,
  },
  radio: {
    stream: (trace?: string) => ["radio", "stream", trace] as const,
    library: ["radio", "library"] as const,
    favorite: ["radio", "favorite"] as const,
    home: (day: number) => ["radio", "home", day] as const,
    discovery: ["radio", "discovery"] as const,
    stations: (params: RadioStationsQuery) => ["radio", "discovery", "stations", params] as const,
    nearby: (params: RadioNearbyQuery | null) => ["radio", "discovery", "nearby", params] as const,
    preview: (kind: string, id: string, limit = 25) => ["radio", "preview", kind, id, limit] as const,
  },
  albums: ["album"] as const,
  album: (albumId: string) => ["album", albumId] as const,
  playlists: {
    all: ["playlists"] as const,
    list: () => ["playlists", "list"] as const,
    detail: (playlistId: string) => ["playlists", "detail", playlistId] as const,
    suggestions: (playlistId: string, scope: "all" | "local" | "qobuz") =>
      ["playlists", "suggestions", playlistId, scope] as const,
  },
};

/** Marks library, album, and Qobuz queries stale after an SSE library ETag change (mounted views refetch in the background). */
export function invalidateLibraryQueries(client: QueryClient = queryClient): void {
  void client.invalidateQueries({ queryKey: ["daily-picks"] });
  void client.invalidateQueries({ queryKey: queryKeys.library.all });
  void client.invalidateQueries({ queryKey: queryKeys.albums });
  void client.invalidateQueries({ queryKey: queryKeys.qobuz.all });
  void client.invalidateQueries({ queryKey: queryKeys.discover.all });
  void client.invalidateQueries({ queryKey: queryKeys.recommendations.all });
}

/** Clears cached Qobuz remote queries and marks library/album queries stale on Qobuz sign-out. */
export function invalidateQobuzLogout(client: QueryClient = queryClient, previousSession?: string): void {
  client.removeQueries({ queryKey: previousSession === undefined ? ["releases"] : ["releases", previousSession] });
  client.removeQueries({ queryKey: queryKeys.qobuz.all });
  client.removeQueries({ queryKey: queryKeys.discover.all });
  client.removeQueries({ queryKey: queryKeys.playlists.all });
  void client.invalidateQueries({ queryKey: queryKeys.recommendations.all });
  void client.invalidateQueries({ queryKey: ["daily-picks"] });
  void client.invalidateQueries({ queryKey: queryKeys.library.all });
  void client.invalidateQueries({ queryKey: queryKeys.albums });
  if (client === queryClient) {
    void (async () => {
      try {
        await persistQueryClientSave({
          ...queryPersistOptions,
          queryClient: client,
        });
      } catch (err) {
        console.warn("Failed to update persisted query cache on Qobuz logout:", err);
        try {
          await queryPersister.removeClient();
        } catch {
          // Storage unavailable or blocked; nothing more to clear.
        }
      }
    })();
  }
}

export function queryErrorMessage(error: unknown): string {
  if (!error) return "";
  return error instanceof Error ? error.message : String(error);
}

/** Debounces rapid input changes while flushing empty strings immediately. */
export function useDebouncedValue<T>(value: T, delayMs: number): T {
  const [debounced, setDebounced] = useState(value);

  useEffect(() => {
    if (value === "" || delayMs <= 0) {
      setDebounced(value);
      return;
    }
    const timer = window.setTimeout(() => setDebounced(value), delayMs);
    return () => window.clearTimeout(timer);
  }, [value, delayMs]);

  return value === "" ? value : debounced;
}
