import { Disc3, History, Radio, Sparkles } from "lucide-react";
import { shelfIcon } from "@/components/shelfIcon";
import { memo, useState } from "react";
import { Link } from "react-router";
import { useHome } from "./useHome";
import type { Album, LibraryStatus, QobuzStatus, MixSummary, QueueSource } from "@/api/types";
import { PagedAlbumShelf } from "@/components/PagedAlbumShelf";
import { PagedShelf } from "@/components/PagedShelf";
import { MixCard } from "@/components/MixCard";
import { PageBody, PageHeader } from "@/components/ui/PageHeader";
import type { AppSection } from "@/components/Sidebar";
import { Button } from "@/components/ui/button";
import { qobuzSession, queryErrorMessage } from "@/lib/query";
import { cn } from "@/lib/utils";
import { SECTION_PATHS } from "@/routes";

interface HomeViewProps {
  libraryStatus: LibraryStatus | null;
  qobuzStatus: QobuzStatus | null;
  onOpenAlbum: (album: Album) => void;
  onNavigate: (section: AppSection) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onOpenMix: (mix: MixSummary) => void;
}

type ActivityTab = "played" | "added";

function ShelfError({ title, error }: { title: string; error: unknown }) {
  return (
    <div role="alert" className="rounded-xl border border-red-500/30 bg-red-950/50 px-4 py-3 text-sm text-red-200">
      {title}: {queryErrorMessage(error)}
    </div>
  );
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

  const home = useHome(session);
  const { rows } = home;
  const activity = rows.filter(row => row.id === "recently-played" || row.id === "recently-added");
  const libraryEmpty = home.legacy
    ? libraryStatus?.albums === 0 && libraryStatus.tracks === 0
    : home.libraryEmpty;

  return (
    <div className="flex h-full min-h-0 flex-col">
      <PageBody>
        <PageHeader variant="scroll">
          <div className="mx-auto flex w-full max-w-7xl items-center justify-between gap-3">
            <h1 className="text-xl sm:text-2xl font-bold tracking-tight text-white">Home</h1>
            <Button asChild variant="secondary" size="sm" className="lg:hidden">
              <Link to={SECTION_PATHS.radio}>
                <Radio className="h-3.5 w-3.5" aria-hidden="true" />
                Radio
              </Link>
            </Button>
          </div>
        </PageHeader>

        <div className="mx-auto max-w-7xl px-4 sm:px-8 pt-3 space-y-10">

        {home.error && <ShelfError title="Home" error={home.error} />}
        {rows.map(row => {
          const { id, title, data, error } = row;
          if (error) return <ShelfError key={id} title={title} error={error} />;
          if (row.kind === "mixes") {
            if (!data?.mixes?.length) return null;
            return (
              <PagedShelf
                key={id}
                title={title}
                icon={<Radio className="h-4 w-4 text-emerald-400" />}
                items={data.mixes}
                fallbackColumns={3}
                renderPage={page => (
                  <div className="grid grid-cols-1 @min-[37.25rem]:grid-cols-2 @min-[56.5rem]:grid-cols-3 gap-5">
                    {page.map(mix => <MixCard key={mix.id} mix={mix} onOpenMix={onOpenMix} onPlay={onPlay} />)}
                  </div>
                )}
              />
            );
          }

          // The two recent feeds share one tabbed shelf when both have data.
          const hasTabs = activity.includes(row) && activity.length === 2 &&
            activity.every(feed => !feed.error && feed.data?.items?.length);
          if (hasTabs && row !== activity[0]) return null;
          const selected = hasTabs ? activity.find(feed => feed.id === `recently-${activityTab}`) : row;
          if (!selected?.data?.items?.length) return null;
          return (
            <PagedAlbumShelf
              key={id}
              scope={selected.id}
              title={hasTabs ? "Recently" : title}
              icon={activity.includes(row) ? <History className="h-4 w-4 text-sky-400" />
                : id === "daily-picks" ? <Sparkles className="h-4 w-4 text-violet-400" />
                : shelfIcon(id === "popular" ? "most-streamed" : id)}
              albums={selected.data.items}
              onOpenAlbum={onOpenAlbum}
              onPlay={onPlay}
              tabs={hasTabs && (
                <div className="flex items-center gap-1" role="tablist" aria-label="Recent activity filter">
                  {(["played", "added"] as const).map((tab) => (
                    <button
                      key={tab}
                      type="button"
                      role="tab"
                      aria-selected={activityTab === tab}
                      onClick={() => setActivityTab(tab)}
                      className={cn(
                        "rounded-full px-1 sm:px-3 py-1 text-xs font-semibold uppercase tracking-wide transition-colors cursor-pointer",
                        activityTab === tab
                          ? "bg-white/[0.14] text-white"
                          : "text-muted-foreground hover:text-foreground",
                      )}
                    >
                      {tab}
                    </button>
                  ))}
                </div>
              )}
            />
          );
        })}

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
