import { useQuery } from "@tanstack/react-query";
import { Disc3, History, Radio, Sparkles } from "lucide-react";
import { shelfIcon } from "@/components/shelfIcon";
import { memo, useMemo, useState } from "react";
import { tacetClient } from "@/api/client";
import type { Album, LibraryStatus, QobuzStatus, MixSummary, QueueSource } from "@/api/types";
import { AlbumGrid } from "@/components/AlbumShelf";
import { MixCard } from "@/components/MixCard";
import { PageBody, PageHeader } from "@/components/ui/PageHeader";
import type { AppSection } from "@/components/Sidebar";
import { Button } from "@/components/ui/button";
import { qobuzSession, queryErrorMessage, queryKeys } from "@/lib/query";
import { cn } from "@/lib/utils";

interface HomeViewProps {
  libraryStatus: LibraryStatus | null;
  qobuzStatus: QobuzStatus | null;
  onOpenAlbum: (album: Album) => void;
  onNavigate: (section: AppSection) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onOpenMix: (mix: MixSummary) => void;
}

type ActivityTab = "played" | "added";

const ACTIVITY_ROW_LIMIT = 6;
const DAILY_PICKS_LIMIT = 6;
const RELEASES_LIMIT = 6;
const POPULAR_LIMIT = 6;
/** The server caches the filtered feed for 3h; matching client staleness avoids refetch churn. */
const RELEASES_STALE_MS = 3 * 60 * 60_000;
/** Picks rotate on the server per UTC day, so an hour of client staleness is plenty. */
const DAILY_PICKS_STALE_MS = 60 * 60_000;
/** Play events fetched for the Played tab; dedupe by album leaves room to fill the row. */
const HISTORY_FETCH_LIMIT = 24;

/** Map a play event to the album it belongs to, newest play first, deduped. */
function albumsFromHistory(
  entries: { albumId?: string; album?: string; artist?: string; albumArtist?: string; artworkUrl?: string; provider?: string }[],
  limit: number,
): Album[] {
  const out: Album[] = [];
  const seen = new Set<string>();
  for (const ev of entries) {
    const id = ev.albumId?.trim();
    if (!id || seen.has(id)) continue;
    seen.add(id);
    out.push({
      id,
      source: id.startsWith("qobuz:") ? "qobuz" : "local",
      sourceType: id.startsWith("qobuz:") ? "remote" : "local",
      title: ev.album?.trim() || "Unknown album",
      artist: ev.artist?.trim() || ev.albumArtist?.trim() || "Unknown artist",
      artworkUrl: ev.artworkUrl || undefined,
      trackCount: 0,
    });
    if (out.length >= limit) break;
  }
  return out;
}

export const HomeView = memo(function HomeView({
  libraryStatus,
  qobuzStatus,
  onOpenAlbum,
  onNavigate,
  onPlay,
  onOpenMix,
}: HomeViewProps) {
  const session = qobuzSession(qobuzStatus);
  const qobuzConnected = session !== null;
  const [activityTab, setActivityTab] = useState<ActivityTab>("played");

  const historyQuery = useQuery({
    queryKey: queryKeys.library.history(HISTORY_FETCH_LIMIT),
    queryFn: ({ signal }) => tacetClient.getHistory(HISTORY_FETCH_LIMIT, { signal }),
  });
  const recentQuery = useQuery({
    queryKey: queryKeys.library.albums({ sort: "added", groupVersions: true, limit: ACTIVITY_ROW_LIMIT }),
    queryFn: ({ signal }) =>
      tacetClient.listLibraryAlbums(
        { sort: "added", groupVersions: true, limit: ACTIVITY_ROW_LIMIT },
        { signal },
      ),
  });
  const dailyPicksQuery = useQuery({
    queryKey: queryKeys.dailyPicks(DAILY_PICKS_LIMIT),
    queryFn: ({ signal }) => tacetClient.getDailyPicks(DAILY_PICKS_LIMIT, { signal }),
    staleTime: DAILY_PICKS_STALE_MS,
  });
  const releasesQuery = useQuery({
    queryKey: queryKeys.recentReleases(RELEASES_LIMIT, session),
    queryFn: ({ signal }) => tacetClient.getRecentReleases(RELEASES_LIMIT, { signal }),
    enabled: qobuzConnected,
    staleTime: RELEASES_STALE_MS,
  });
  const popularQuery = useQuery({
    queryKey: queryKeys.popularReleases(POPULAR_LIMIT, session),
    queryFn: ({ signal }) => tacetClient.getPopularReleases(POPULAR_LIMIT, { signal }),
    enabled: qobuzConnected,
    staleTime: RELEASES_STALE_MS,
  });
  const mixesQuery = useQuery({
    queryKey: queryKeys.mixes.list(),
    queryFn: ({ signal }) => tacetClient.getMixes({ signal }),
    staleTime: DAILY_PICKS_STALE_MS,
  });

  const playedAlbums = useMemo(
    () => albumsFromHistory(historyQuery.data?.items ?? [], ACTIVITY_ROW_LIMIT),
    [historyQuery.data],
  );
  const addedAlbums: Album[] = recentQuery.data?.items ?? [];
  const activityAlbums = activityTab === "played" ? playedAlbums : addedAlbums;

  const loading = historyQuery.isPending || recentQuery.isPending;
  const errMsg = queryErrorMessage(historyQuery.error ?? recentQuery.error);
  const libraryEmpty = !loading && addedAlbums.length === 0 && (libraryStatus?.albums ?? 0) === 0;
  const hasActivity = playedAlbums.length > 0 || addedAlbums.length > 0;

  return (
    <div className="flex h-full min-h-0 flex-col">
      <PageBody>
        <PageHeader variant="scroll">
          <div className="mx-auto w-full max-w-7xl">
            <h1 className="text-xl sm:text-2xl font-bold tracking-tight text-white">Home</h1>
          </div>
        </PageHeader>

        <div className="mx-auto max-w-7xl px-4 sm:px-8 pt-3 space-y-10">

        {errMsg && (
          <div role="alert" className="rounded-xl border border-red-500/30 bg-red-950/50 px-4 py-3 text-sm text-red-200">
            {errMsg}
          </div>
        )}

        {/* Recent activity — played / added tabs, newest first */}
        {hasActivity && (
          <section aria-label="Recently" className="space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="flex items-center gap-3">
                <div className="flex items-center gap-2">
                  <History className="h-4 w-4 text-sky-400" />
                  <h2 className="text-lg font-semibold tracking-tight text-white">Recently</h2>
                </div>
                <div className="flex items-center gap-1" role="tablist" aria-label="Recent activity filter">
                  {(["played", "added"] as const).map((tab) => (
                    <button
                      key={tab}
                      type="button"
                      role="tab"
                      aria-selected={activityTab === tab}
                      onClick={() => setActivityTab(tab)}
                      className={cn(
                        "rounded-full px-3 py-1 text-xs font-semibold uppercase tracking-wide transition-colors cursor-pointer",
                        activityTab === tab
                          ? "bg-white/[0.14] text-white"
                          : "text-muted-foreground hover:text-foreground",
                      )}
                    >
                      {tab}
                    </button>
                  ))}
                </div>
              </div>
              <button
                type="button"
                onClick={() => onNavigate("albums")}
                className="inline-flex shrink-0 items-center gap-1 text-xs font-medium text-muted-foreground hover:text-foreground transition-colors cursor-pointer"
              >
                <span>See all</span>
              </button>
            </div>
            <AlbumGrid albums={activityAlbums} onOpenAlbum={onOpenAlbum} onPlay={onPlay} />
          </section>
        )}

        {/* Daily picks — one daily-rotating personalized row */}
        {(dailyPicksQuery.data?.items.length ?? 0) > 0 && (
          <section aria-label="Daily picks" className="space-y-4">
            <div className="flex items-center gap-2">
              <Sparkles className="h-4 w-4 text-violet-400" />
              <h2 className="text-lg font-semibold tracking-tight text-white">Daily picks</h2>
            </div>
            <AlbumGrid
              albums={dailyPicksQuery.data?.items ?? []}
              onOpenAlbum={onOpenAlbum}
              onPlay={onPlay}
            />
          </section>
        )}

        {/* Mixes — playlist-shaped mixes that rotate every day */}
        {(mixesQuery.data?.mixes.length ?? 0) > 0 && (
          <section aria-label="Today's mixes" className="space-y-4">
            <div className="flex items-center gap-2">
              <Radio className="h-4 w-4 text-emerald-400" />
              <h2 className="text-lg font-semibold tracking-tight text-white">Today's mixes</h2>
            </div>
            <div className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,18rem),1fr))] gap-5">
              {(mixesQuery.data?.mixes ?? []).map((mix) => (
                <MixCard key={mix.id} mix={mix} onOpenMix={onOpenMix} onPlay={onPlay} />
              ))}
            </div>
          </section>
        )}

        {/* New releases — Qobuz new releases filtered through the user's taste, newest first */}
        {qobuzConnected && (releasesQuery.data?.items.length ?? 0) > 0 && (
          <section aria-label="New releases for you" className="space-y-4">
            <div className="flex items-center gap-2">
              {shelfIcon("new-releases")}
              <h2 className="text-lg font-semibold tracking-tight text-white">New releases for you</h2>
            </div>
            <AlbumGrid
              albums={releasesQuery.data?.items ?? []}
              onOpenAlbum={onOpenAlbum}
              onPlay={onPlay}
            />
          </section>
        )}

        {/* Popular picks — Qobuz's most-streamed chart filtered through the user's taste */}
        {qobuzConnected && (popularQuery.data?.items.length ?? 0) > 0 && (
          <section aria-label="Popular picks for you" className="space-y-4">
            <div className="flex items-center gap-2">
              {shelfIcon("most-streamed")}
              <h2 className="text-lg font-semibold tracking-tight text-white">Popular picks for you</h2>
            </div>
            <AlbumGrid
              albums={popularQuery.data?.items ?? []}
              onOpenAlbum={onOpenAlbum}
              onPlay={onPlay}
            />
          </section>
        )}

        {/* Empty library onboarding state */}
        {libraryEmpty && !qobuzConnected && (
          <div className="rounded-2xl border border-white/[0.07] bg-white/[0.02] p-8 text-center">
            <Disc3 className="mx-auto h-9 w-9 text-white/20 mb-3" />
            <h2 className="text-base font-medium text-foreground">Your library is empty</h2>
            <p className="mt-1 text-sm text-muted-foreground max-w-md mx-auto">
              Point <code className="rounded bg-white/10 px-1.5 py-0.5 font-mono text-xs">--music-dir</code> at your NAS library, or browse and stream from Qobuz.
            </p>
            <div className="mt-4 flex items-center justify-center gap-2">
              <Button
                type="button"
                variant="secondary"
                className="rounded-full"
                onClick={() => onNavigate("qobuz")}
              >
                Browse Qobuz
              </Button>
              <Button
                type="button"
                variant="outline"
                className="rounded-full"
                onClick={() => onNavigate("settings")}
              >
                Open Settings
              </Button>
            </div>
          </div>
        )}

        </div>
      </PageBody>
    </div>
  );
});
