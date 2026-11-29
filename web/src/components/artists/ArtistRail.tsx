import { type QueryClient, useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { ChevronRight } from "lucide-react";
import { memo, useEffect, useMemo, useRef } from "react";
import { tacetClient } from "@/api/client";
import { fmtCount } from "@/api/format";
import type { ArtistSummary, PagedResponse, QobuzArtistDetail } from "@/api/types";
import { AlbumArt } from "@/components/ui/artwork";
import { useArtistHoverPrefetch } from "@/lib/prefetch";
import { queryKeys } from "@/lib/query";
import { useScrollRestoration } from "@/lib/scroll";
import { cn } from "@/lib/utils";
import { useVirtualWindow } from "@/lib/virtualWindow";
import { windowChrome } from "@/lib/windowChrome";

export const ARTIST_PAGE_SIZE = 100;
const ARTIST_ROW_HEIGHT = 56;
const ARTIST_LIST_PADDING_TOP = 8;

export function artistPageQueryOptions(page: number) {
  const offset = page * ARTIST_PAGE_SIZE;
  return {
    queryKey: queryKeys.library.artists({ limit: ARTIST_PAGE_SIZE, offset }),
    queryFn: ({ signal }: { signal: AbortSignal }) =>
      tacetClient.listLibraryArtists({ limit: ARTIST_PAGE_SIZE, offset }, { signal }),
  };
}

/** Look up an artist's cached library summary from any loaded rail page without coupling rail state. */
export function findCachedArtistSummary(
  queryClient: QueryClient,
  artistName: string,
): ArtistSummary | undefined {
  if (!artistName) return undefined;
  const target = artistName.toLowerCase();
  const entries = queryClient.getQueriesData<PagedResponse<ArtistSummary>>({
    queryKey: queryKeys.library.artistsAll,
  });
  for (const [, page] of entries) {
    const found = page?.items?.find((a) => a.name.toLowerCase() === target);
    if (found) return found;
  }
  return undefined;
}

interface ArtistRailProps {
  effectiveArtist: string;
  committedArtist?: string;
  committedHeroArt?: string;
  mobileDetailOpen: boolean;
  onSelectArtist: (name: string) => void;
  onPageError?: (error: unknown) => void;
}

export function ArtistRail({
  effectiveArtist,
  committedArtist,
  committedHeroArt,
  mobileDetailOpen,
  onSelectArtist,
  onPageError,
}: ArtistRailProps) {
  const queryClient = useQueryClient();
  const railRef = useRef<HTMLDivElement | null>(null);

  useScrollRestoration(railRef, {
    namespace: "artists-rail",
    routeKey: "/artists",
    resetOnPush: false,
  });

  // Page 0 establishes total artist count (full scrollbar height) and seeds rows 0..99.
  const artistsPage0Query = useQuery(artistPageQueryOptions(0));
  const totalArtists = artistsPage0Query.data?.total ?? 0;

  const railWin = useVirtualWindow({
    scrollRef: railRef,
    totalCount: totalArtists,
    rowHeight: ARTIST_ROW_HEIGHT,
    pageSize: ARTIST_PAGE_SIZE,
    overscan: 12,
    prefetchMargin: 25,
    paddingTop: ARTIST_LIST_PADDING_TOP,
  });

  const extraArtistPages = useMemo(
    () => railWin.visiblePages.filter((p) => p > 0),
    [railWin.visiblePages],
  );

  const artistPageQueries = useQueries({
    queries: extraArtistPages.map((page) => ({
      ...artistPageQueryOptions(page),
      enabled: railWin.settled,
    })),
  });

  const extraPageError = artistPageQueries.find((q) => q.error)?.error ?? null;
  useEffect(() => {
    onPageError?.(extraPageError);
  }, [extraPageError, onPageError]);

  useEffect(() => {
    if (!railWin.settled) return;
    for (const page of railWin.prefetchPages) {
      if (page <= 0) continue;
      void queryClient.prefetchQuery(artistPageQueryOptions(page));
    }
  }, [railWin.settled, railWin.prefetchPages, queryClient]);

  const artistPagesByIndex = useMemo(() => {
    const map = new Map<number, ArtistSummary[]>();
    if (artistsPage0Query.data?.items) {
      map.set(0, artistsPage0Query.data.items);
    }
    extraArtistPages.forEach((page, i) => {
      const items = artistPageQueries[i]?.data?.items;
      if (items) map.set(page, items);
    });
    return map;
  }, [artistsPage0Query.data?.items, extraArtistPages, artistPageQueries]);

  const visibleArtistIndices = useMemo(() => {
    if (railWin.endIndex < railWin.startIndex) return [];
    const list: number[] = [];
    for (let i = railWin.startIndex; i <= railWin.endIndex; i++) {
      list.push(i);
    }
    return list;
  }, [railWin.startIndex, railWin.endIndex]);

  const loadingArtists = artistsPage0Query.isPending;

  return (
    <div
      className={cn(
        "flex flex-col border-r border-white/[0.06] bg-black/20 md:w-72 lg:w-80 md:shrink-0",
        mobileDetailOpen ? "hidden md:flex" : "flex w-full",
      )}
    >
      <div
        data-tauri-drag-region={windowChrome ? "deep" : undefined}
        className="flex h-16 items-center border-b border-white/[0.06] px-4 shrink-0"
      >
        <div className="flex w-full items-baseline justify-between">
          <h1 className="text-xl sm:text-2xl font-bold tracking-tight text-white">Artists</h1>
          <span className="text-xs font-mono text-muted-foreground">{fmtCount(totalArtists)}</span>
        </div>
      </div>

      <div ref={railRef} data-scroll-stage="" className="flex-1 overflow-y-auto p-2">
        {loadingArtists && totalArtists === 0 ? (
          <div>
            {Array.from({ length: 10 }).map((_, i) => (
              <ArtistRailSkeleton key={i} />
            ))}
          </div>
        ) : totalArtists === 0 ? (
          <p className="py-12 text-center text-xs text-muted-foreground">No artists in your library yet.</p>
        ) : (
          <div className="relative" style={{ height: railWin.totalHeight }}>
            <div
              className="absolute inset-x-0 top-0"
              style={{ transform: `translate3d(0, ${railWin.offsetY}px, 0)` }}
            >
              {visibleArtistIndices.map((idx) => {
                const page = Math.floor(idx / ARTIST_PAGE_SIZE);
                const artist = artistPagesByIndex.get(page)?.[idx - page * ARTIST_PAGE_SIZE];
                if (!artist) {
                  return <ArtistRailSkeleton key={`slot-${idx}`} />;
                }
                const active = artist.name.toLowerCase() === effectiveArtist.toLowerCase();
                const committedMatch = committedArtist?.toLowerCase() === artist.name.toLowerCase();
                const cachedRemoteArt = queryClient.getQueryData<QobuzArtistDetail | null>(
                  queryKeys.qobuz.artist({ name: artist.name }),
                )?.artist.artworkUrl;
                return (
                  <ArtistRailRow
                    key={artist.name}
                    artist={artist}
                    active={active}
                    artworkUrl={(committedMatch ? committedHeroArt : undefined) || cachedRemoteArt || artist.artworkUrl}
                    onSelect={onSelectArtist}
                  />
                );
              })}
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

interface ArtistRailRowProps {
  artist: ArtistSummary;
  active: boolean;
  artworkUrl?: string;
  onSelect: (name: string) => void;
}

const ArtistRailRow = memo(function ArtistRailRow({
  artist,
  active,
  artworkUrl,
  onSelect,
}: ArtistRailRowProps) {
  const hoverPrefetch = useArtistHoverPrefetch(artist.name);

  return (
    <button
      type="button"
      {...hoverPrefetch}
      onClick={() => onSelect(artist.name)}
      className={cn(
        "flex h-14 w-full items-center gap-3 rounded-xl px-2.5 text-left cursor-pointer",
        active
          ? "md:bg-white/[0.11] md:text-white text-foreground/90"
          : "text-foreground/85 hover:bg-white/[0.07] hover:text-white",
      )}
    >
      <AlbumArt
        artworkUrl={artworkUrl}
        alt={artist.name}
        priority
        className="h-10 w-10 shrink-0 rounded-full ring-1 ring-white/10"
      />
      <div className="min-w-0 flex-1">
        <div className="truncate text-[13.5px] font-medium leading-tight">{artist.name}</div>
        <div className="truncate text-xs text-muted-foreground mt-0.5">
          {fmtCount(artist.albumCount)} {artist.albumCount === 1 ? "album" : "albums"} · {fmtCount(artist.trackCount)} tracks
        </div>
      </div>
      <ChevronRight className="h-4 w-4 text-muted-foreground/50 md:hidden shrink-0" />
    </button>
  );
});

const ArtistRailSkeleton = memo(function ArtistRailSkeleton() {
  return (
    <div aria-hidden="true" className="flex h-14 items-center gap-3 px-2.5 animate-pulse">
      <div className="h-10 w-10 shrink-0 rounded-full bg-white/[0.06]" />
      <div className="space-y-1.5 flex-1 min-w-0">
        <div className="h-3.5 w-2/3 rounded bg-white/[0.06]" />
        <div className="h-2.5 w-1/3 rounded bg-white/[0.04]" />
      </div>
    </div>
  );
});
