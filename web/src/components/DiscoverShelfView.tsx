import { keepPreviousData, useInfiniteQuery } from "@tanstack/react-query";
import { ArrowLeft, Loader2 } from "lucide-react";
import { memo, useMemo } from "react";
import { Link, useParams } from "react-router";
import { tacetClient } from "@/api/client";
import type { Album, QueueSource } from "@/api/types";
import { AlbumGrid, AlbumGridSkeleton } from "@/components/AlbumShelf";
import { Button } from "@/components/ui/button";
import { PageBody, PageHeader } from "@/components/ui/PageHeader";
import { QOBUZ_SEARCH_GC_TIME_MS, QOBUZ_SEARCH_STALE_TIME_MS, queryErrorMessage, queryKeys } from "@/lib/query";

interface DiscoverShelfViewProps {
  discoverGenreIds: number[];
  onOpenAlbum: (album: Album) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
}

const PAGE_SIZE = 24;

export const DiscoverShelfView = memo(function DiscoverShelfView({
  discoverGenreIds,
  onOpenAlbum,
  onPlay,
}: DiscoverShelfViewProps) {
  const { slug = "" } = useParams();

  const shelfQuery = useInfiniteQuery({
    queryKey: queryKeys.discover.shelf(slug, discoverGenreIds),
    queryFn: ({ pageParam, signal }) =>
      tacetClient.getDiscoverShelf(
        slug,
        {
          genreIds: discoverGenreIds.length > 0 ? discoverGenreIds : undefined,
          limit: PAGE_SIZE,
          offset: pageParam,
        },
        { signal },
      ),
    initialPageParam: 0,
    getNextPageParam: (lastPage) =>
      lastPage.hasMore && lastPage.nextOffset && lastPage.nextOffset > lastPage.offset
        ? lastPage.nextOffset
        : undefined,
    staleTime: QOBUZ_SEARCH_STALE_TIME_MS,
    gcTime: QOBUZ_SEARCH_GC_TIME_MS,
    placeholderData: keepPreviousData,
    enabled: slug.length > 0,
  });

  const firstPage = shelfQuery.data?.pages[0];
  const albums = useMemo(() => {
    const pages = shelfQuery.data?.pages ?? [];
    const seen = new Set<string>();
    const out: Album[] = [];
    for (const page of pages) {
      for (const alb of page.items) {
        if (seen.has(alb.id)) continue;
        seen.add(alb.id);
        out.push(alb);
      }
    }
    return out;
  }, [shelfQuery.data?.pages]);

  return (
    <div className="flex h-full min-h-0 flex-col">
      <PageHeader>
        <Link
          to="/qobuz"
          className="inline-flex items-center gap-1.5 text-sm font-medium text-foreground/85 hover:text-white transition-colors"
        >
          <ArrowLeft className="h-4 w-4" />
          <span>Qobuz</span>
        </Link>
      </PageHeader>

      <PageBody>
        <div className="mx-auto max-w-7xl px-4 sm:px-8 pt-6 space-y-6">
        <div className="space-y-1.5">
          <div className="flex items-center gap-3">
            <h1 className="text-xl sm:text-2xl font-bold tracking-tight text-white">
              {firstPage?.title ?? slug.replace(/-/g, " ")}
            </h1>
            {shelfQuery.isFetching && !shelfQuery.isFetchingNextPage && (
              <Loader2 className="h-4 w-4 animate-spin text-muted-foreground" />
            )}
          </div>
          {firstPage?.subtitle && (
            <p className="text-sm text-muted-foreground">{firstPage.subtitle}</p>
          )}
        </div>

      {shelfQuery.error && (
        <div role="alert" className="rounded-xl border border-red-500/30 bg-red-950/50 px-4 py-3 text-sm text-red-200">
          {queryErrorMessage(shelfQuery.error)}
        </div>
      )}

      {shelfQuery.isPending && albums.length === 0 ? (
        <AlbumGridSkeleton count={18} />
      ) : albums.length === 0 ? (
        <p className="rounded-xl border border-white/[0.06] bg-white/[0.02] px-4 py-6 text-center text-sm text-muted-foreground">
          No albums found for your selected genres.
        </p>
      ) : (
        <AlbumGrid
          albums={albums}
          showInLibraryBadge
          dimmed={shelfQuery.isPlaceholderData}
          onOpenAlbum={onOpenAlbum}
          onPlay={onPlay}
        />
      )}

      {shelfQuery.hasNextPage && (
        <div className="flex justify-center pt-4">
          <Button
            type="button"
            variant="secondary"
            className="rounded-full px-6"
            disabled={shelfQuery.isFetchingNextPage}
            onClick={() => void shelfQuery.fetchNextPage()}
          >
            {shelfQuery.isFetchingNextPage ? (
              <>
                <Loader2 className="h-4 w-4 animate-spin" />
                Loading…
              </>
            ) : (
              "Load more"
            )}
          </Button>
        </div>
      )}
        </div>
      </PageBody>
    </div>
  );
});
