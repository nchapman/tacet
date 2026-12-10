import { useQuery } from "@tanstack/react-query";
import { ArrowRight, CalendarPlus, Disc3, Flame } from "lucide-react";
import { memo } from "react";
import { Link } from "react-router";
import { tacetClient } from "@/api/client";
import type { Album, HeavyRotationAlbum, LibraryStatus, QueueSource } from "@/api/types";
import { AlbumShelf } from "@/components/AlbumShelf";
import { PageBody, PageHeader } from "@/components/ui/PageHeader";
import type { AppSection } from "@/components/Sidebar";
import { Button } from "@/components/ui/button";
import { queryErrorMessage, queryKeys } from "@/lib/query";

interface HomeViewProps {
  libraryStatus: LibraryStatus | null;
  qobuzConnected: boolean;
  onOpenAlbum: (album: Album) => void;
  onNavigate: (section: AppSection) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
}

const HOME_ROW_LIMIT = 6;
const RECENTLY_ADDED_WINDOW_MS = 7 * 24 * 60 * 60 * 1000;

function isWithinRecentWindow(addedAt?: string): boolean {
  if (!addedAt) return false;
  const ts = Date.parse(addedAt);
  if (Number.isNaN(ts)) return false;
  return Date.now() - ts <= RECENTLY_ADDED_WINDOW_MS;
}

export const HomeView = memo(function HomeView({
  libraryStatus,
  qobuzConnected,
  onOpenAlbum,
  onNavigate,
  onPlay,
}: HomeViewProps) {
  const rotationQuery = useQuery({
    queryKey: queryKeys.library.heavyRotation(90, HOME_ROW_LIMIT + 1),
    queryFn: ({ signal }) => tacetClient.getHeavyRotation(90, HOME_ROW_LIMIT + 1, { signal }),
  });
  const recentQuery = useQuery({
    queryKey: queryKeys.library.albums({ sort: "added", groupVersions: true, limit: HOME_ROW_LIMIT }),
    queryFn: ({ signal }) =>
      tacetClient.listLibraryAlbums({ sort: "added", groupVersions: true, limit: HOME_ROW_LIMIT }, { signal }),
  });
  const allRotation: HeavyRotationAlbum[] = rotationQuery.data?.items ?? [];
  const rotation = allRotation.slice(0, HOME_ROW_LIMIT);
  const hasMoreRotation = allRotation.length > HOME_ROW_LIMIT;

  const recent: Album[] = recentQuery.data?.items ?? [];
  const showRecentlyAdded = recent.length > 0 && isWithinRecentWindow(recent[0]?.addedAt);

  const loading = rotationQuery.isPending || recentQuery.isPending;
  const errMsg = queryErrorMessage(rotationQuery.error ?? recentQuery.error);
  const libraryEmpty = !loading && recent.length === 0 && (libraryStatus?.albums ?? 0) === 0;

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

        {/* Heavy Rotation — single frecency-ranked row */}
        {rotation.length > 0 && (
          <AlbumShelf
            icon={<Flame className="h-4 w-4 text-amber-400" />}
            title="Heavy Rotation"
            albums={rotation}
            onOpenAlbum={onOpenAlbum}
            onPlay={onPlay}
            action={
              hasMoreRotation ? (
                <Link
                  to="/heavy-rotation"
                  className="inline-flex shrink-0 items-center gap-1 text-xs font-medium text-muted-foreground hover:text-foreground transition-colors"
                >
                  <span>More</span>
                  <ArrowRight className="h-3.5 w-3.5" />
                </Link>
              ) : undefined
            }
          />
        )}

        {/* Recently Added — single row, shown only when an album was added in the last 7 days */}
        {showRecentlyAdded && (
          <AlbumShelf
            icon={<CalendarPlus className="h-4 w-4 text-emerald-400" />}
            title="Recently Added"
            albums={recent}
            onOpenAlbum={onOpenAlbum}
            onPlay={onPlay}
            action={
              <button
                type="button"
                onClick={() => onNavigate("albums")}
                className="inline-flex shrink-0 items-center gap-1 text-xs font-medium text-muted-foreground hover:text-foreground transition-colors cursor-pointer"
              >
                <span>See all</span>
                <ArrowRight className="h-3.5 w-3.5" />
              </button>
            }
          />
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
