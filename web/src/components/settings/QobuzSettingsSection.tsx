import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, Compass, Radio } from "lucide-react";
import { useState } from "react";
import { tacetClient } from "@/api/client";
import { fmtCount } from "@/api/format";
import type { LibraryStatus, QobuzStatus, StreamMode } from "@/api/types";
import { SettingsCard, SettingsSectionHeader } from "@/components/settings/SettingsSection";
import { Button } from "@/components/ui/button";
import { invalidateQobuzLogout, QOBUZ_SEARCH_GC_TIME_MS, QOBUZ_SEARCH_STALE_TIME_MS, queryKeys } from "@/lib/query";
import { cn } from "@/lib/utils";

interface QobuzSettingsSectionProps {
  libraryStatus: LibraryStatus | null;
  qobuzStatus: QobuzStatus | null;
  streamMode: StreamMode;
  discoverGenreIds: number[];
  onStreamModeChange: (mode: StreamMode) => void;
  onDiscoverGenreIdsChange: (ids: number[]) => void;
  onQobuzStatusChange: (status: QobuzStatus) => void;
  onGoToQobuz: () => void;
  onNotify?: (title: string, detail?: string) => void;
  onError: (msg: string) => void;
}

export function QobuzSettingsSection({
  libraryStatus,
  qobuzStatus,
  streamMode,
  discoverGenreIds,
  onStreamModeChange,
  onDiscoverGenreIdsChange,
  onQobuzStatusChange,
  onGoToQobuz,
  onNotify,
  onError,
}: QobuzSettingsSectionProps) {
  const queryClient = useQueryClient();
  const [syncingQobuz, setSyncingQobuz] = useState(false);

  const discoverQuery = useQuery({
    queryKey: queryKeys.discover.feed([]),
    queryFn: ({ signal }) => tacetClient.getDiscover(undefined, { signal }),
    enabled: Boolean(qobuzStatus?.authenticated),
    staleTime: QOBUZ_SEARCH_STALE_TIME_MS,
    gcTime: QOBUZ_SEARCH_GC_TIME_MS,
  });
  const discoverGenres = discoverQuery.data?.genres ?? [];

  const toggleDiscoverGenre = (genreId: number) => {
    if (discoverGenreIds.includes(genreId)) {
      onDiscoverGenreIdsChange(discoverGenreIds.filter((id) => id !== genreId));
    } else {
      onDiscoverGenreIdsChange([...discoverGenreIds, genreId]);
    }
  };

  const handleSyncQobuz = async () => {
    setSyncingQobuz(true);
    onError("");
    try {
      await tacetClient.syncLibrary("qobuz", false);
    } catch (err) {
      onError(err instanceof Error ? err.message : String(err));
    } finally {
      setSyncingQobuz(false);
    }
  };

  const handleLogoutQobuz = async () => {
    onError("");
    try {
      const st = await tacetClient.qobuzLogout();
      onQobuzStatusChange(st);
      invalidateQobuzLogout(queryClient);
      onNotify?.("Signed Out of Qobuz", "Your play history is preserved.");
    } catch (err) {
      onError(err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <>
      <SettingsCard className="space-y-5">
        <SettingsSectionHeader
          icon={<Radio className="h-5 w-5" />}
          iconClassName="bg-sky-400/10 text-sky-300 border-sky-400/20"
          title="Qobuz"
          subtitle={
            qobuzStatus?.authenticated
              ? `Signed in as ${qobuzStatus.userName || "Account"}${qobuzStatus.subscription ? ` (${qobuzStatus.subscription})` : ""}`
              : "Not connected"
          }
          action={
            <div className="flex items-center gap-2">
              {qobuzStatus?.authenticated ? (
                <>
                  <Button
                    type="button"
                    variant="secondary"
                    size="sm"
                    disabled={syncingQobuz || Boolean(libraryStatus?.scanning)}
                    onClick={() => void handleSyncQobuz()}
                  >
                    Sync Favorites
                  </Button>
                  <Button type="button" variant="ghost" size="sm" onClick={() => void handleLogoutQobuz()}>
                    Sign Out
                  </Button>
                </>
              ) : (
                <Button type="button" size="sm" onClick={onGoToQobuz}>
                  Connect Qobuz
                </Button>
              )}
            </div>
          }
        />

        <div className="space-y-2 border-t border-white/[0.06] pt-4">
          <div className="text-xs font-medium text-foreground/90">Stream Delivery Mode</div>
          <div className="grid sm:grid-cols-2 gap-2.5">
            <button
              type="button"
              onClick={() => onStreamModeChange("relay")}
              className={cn(
                "rounded-xl border p-3.5 text-left transition-colors cursor-pointer",
                streamMode === "relay"
                  ? "border-white/30 bg-white/[0.08]"
                  : "border-white/[0.08] bg-white/[0.02] hover:bg-white/[0.05]",
              )}
            >
              <div className="flex items-center justify-between gap-2">
                <span className="text-sm font-medium text-white">Relay</span>
                {streamMode === "relay" && (
                  <span className="inline-flex items-center gap-1 text-[11px] font-medium text-white/90">
                    <Check className="h-3.5 w-3.5" />
                    Active
                  </span>
                )}
              </div>
              <p className="mt-1 text-xs text-muted-foreground leading-relaxed">
                Server terminates HTTPS and streams raw bit-perfect bytes over plain LAN HTTP.
              </p>
            </button>

            <button
              type="button"
              onClick={() => onStreamModeChange("direct")}
              className={cn(
                "rounded-xl border p-3.5 text-left transition-colors cursor-pointer",
                streamMode === "direct"
                  ? "border-white/30 bg-white/[0.08]"
                  : "border-white/[0.08] bg-white/[0.02] hover:bg-white/[0.05]",
              )}
            >
              <div className="flex items-center justify-between gap-2">
                <span className="text-sm font-medium text-white">Handoff</span>
                {streamMode === "direct" && (
                  <span className="inline-flex items-center gap-1 text-[11px] font-medium text-white/90">
                    <Check className="h-3.5 w-3.5" />
                    Active
                  </span>
                )}
              </div>
              <p className="mt-1 text-xs text-muted-foreground leading-relaxed">
                Renderer streams HTTPS FLAC directly from Qobuz CDN. Zero audio traffic through the NAS.
              </p>
            </button>
          </div>
        </div>
      </SettingsCard>

      {qobuzStatus?.authenticated && discoverGenres.length > 0 && (
        <SettingsCard>
          <SettingsSectionHeader
            icon={<Compass className="h-5 w-5" />}
            iconClassName="bg-[#d4af68]/10 text-[#dfc07b] border-[#d4af68]/20"
            title="Discovery Genres"
            subtitle={
              discoverGenreIds.length === 0
                ? "Showing editorial picks across all genres in the Qobuz section"
                : `Filtering Qobuz discovery shelves to ${fmtCount(discoverGenreIds.length)} favorite ${discoverGenreIds.length === 1 ? "genre" : "genres"}`
            }
            action={
              discoverGenreIds.length > 0 ? (
                <Button type="button" variant="ghost" size="sm" onClick={() => onDiscoverGenreIdsChange([])}>
                  Reset to All
                </Button>
              ) : undefined
            }
          />

          <div className="flex flex-wrap gap-2" role="group" aria-label="Favorite discovery genres">
            <button
              type="button"
              aria-pressed={discoverGenreIds.length === 0}
              onClick={() => onDiscoverGenreIdsChange([])}
              className={cn(
                "inline-flex items-center gap-1.5 rounded-full px-3 py-1.5 text-xs font-medium transition-colors cursor-pointer border",
                discoverGenreIds.length === 0
                  ? "border-white bg-white text-black"
                  : "border-white/[0.08] bg-white/[0.04] text-muted-foreground hover:bg-white/[0.08] hover:text-foreground",
              )}
            >
              {discoverGenreIds.length === 0 && <Check className="h-3 w-3" />}
              All Genres
            </button>
            {discoverGenres.map((genre) => {
              const selected = discoverGenreIds.includes(genre.id);
              return (
                <button
                  key={genre.id}
                  type="button"
                  aria-pressed={selected}
                  onClick={() => toggleDiscoverGenre(genre.id)}
                  className={cn(
                    "inline-flex items-center gap-1.5 rounded-full px-3 py-1.5 text-xs font-medium transition-colors cursor-pointer border",
                    selected
                      ? "border-white bg-white text-black"
                      : "border-white/[0.08] bg-white/[0.04] text-muted-foreground hover:bg-white/[0.08] hover:text-foreground",
                  )}
                >
                  {selected && <Check className="h-3 w-3" />}
                  {genre.name}
                </button>
              );
            })}
          </div>
        </SettingsCard>
      )}
    </>
  );
}
