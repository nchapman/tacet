import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, Loader2, Sparkles } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { tacetClient } from "@/api/client";
import type {
  Album,
  ArtistSummary,
  QobuzArtistDetail,
  QobuzStatus,
  QueuePosition,
  QueueSource,
  RadioSeedKind,
  RadioStartOptions,
  UnifiedArtistItem,
} from "@/api/types";
import { ArtistHero } from "@/components/artists/ArtistHero";
import { ArtistPopularTracks } from "@/components/artists/ArtistPopularTracks";
import { ArtistRail, artistPageQueryOptions, findCachedArtistSummary } from "@/components/artists/ArtistRail";
import { SimilarArtistsShelf } from "@/components/artists/SimilarArtistsShelf";
import { StackedAlbumCard } from "@/components/artists/StackedAlbumCard";
import { Button } from "@/components/ui/button";
import { PageHeader } from "@/components/ui/PageHeader";
import { artistAlbumsQueryOptions, qobuzArtistQueryOptions } from "@/lib/prefetch";
import { QOBUZ_ARTIST_GC_TIME_MS, QOBUZ_ARTIST_STALE_TIME_MS, queryErrorMessage, queryKeys } from "@/lib/query";
import { useScrollRestoration } from "@/lib/scroll";
import { useSimilarQuery } from "@/hooks/useSimilarQuery";
import { cn } from "@/lib/utils";

/** Hold switching the detail pane briefly so SQLite-cached Qobuz artist data paints atomically with zero flash. */
const REVEAL_GRACE_MS = 160;

interface ArtistDetailSnapshot {
  artist: string;
  summary?: ArtistSummary;
  albums: Album[];
  remoteDetail: QobuzArtistDetail | null;
  remoteOnlyAlbums: Album[];
  similarArtists: UnifiedArtistItem[];
  heroArt?: string;
}

interface ArtistsViewProps {
  qobuzStatus: QobuzStatus | null;
  initialArtist?: string;
  initialQobuzArtistId?: number;
  onSelectArtist?: (artistName: string, qobuzArtistId?: number) => void;
  onBackToArtists?: () => void;
  onOpenAlbum: (album: Album) => void;
  onOpenAlbumId?: (albumId: string) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onAdd: (source: QueueSource, position?: QueuePosition) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string, options?: RadioStartOptions) => void;
  radioLoadingKey?: string | null;
}

function normTitle(s: string): string {
  return s
    .toLowerCase()
    .replace(/\([^)]*\)/g, " ")
    .replace(/\[[^\]]*\]/g, " ")
    .replace(/[^a-z0-9]+/g, " ")
    .trim();
}

/**
 * Unified Smart Artist Page:
 * - Desktop: split master-detail with independently scrolled Library Artist rail & unified discography.
 * - Mobile: clean list -> unified discography drilldown with back bar.
 * - Works for both library artists AND remote-only Qobuz artists opened from Search:
 *   shows Library albums on top, then a clean divider and "More on Qobuz" remote albums below.
 */
export function ArtistsView({
  qobuzStatus,
  initialArtist,
  initialQobuzArtistId,
  onSelectArtist,
  onBackToArtists,
  onOpenAlbum,
  onOpenAlbumId,
  onPlay,
  onAdd,
  onStartRadio,
  radioLoadingKey,
}: ArtistsViewProps) {
  const queryClient = useQueryClient();
  const [selectedArtist, setSelectedArtist] = useState(initialArtist ?? "");
  const [selectedQobuzId, setSelectedQobuzId] = useState<number | undefined>(initialQobuzArtistId);
  const [mobileDetailOpen, setMobileDetailOpen] = useState(Boolean(initialArtist));
  const [railPageError, setRailPageError] = useState<unknown>(null);
  const detailRef = useRef<HTMLDivElement | null>(null);

  useScrollRestoration(detailRef, { namespace: "artists-detail" });

  const qobuzConnected = Boolean(qobuzStatus?.authenticated);

  useEffect(() => {
    if (initialArtist) {
      setSelectedArtist(initialArtist);
      setSelectedQobuzId(initialQobuzArtistId);
      setMobileDetailOpen(true);
    } else {
      setSelectedQobuzId(undefined);
      setMobileDetailOpen(false);
    }
  }, [initialArtist, initialQobuzArtistId]);

  // Shared with ArtistRail via React Query deduplication so desktop defaults to the first artist.
  const artistsPage0Query = useQuery(artistPageQueryOptions(0));
  const effectiveArtist = selectedArtist || artistsPage0Query.data?.items?.[0]?.name || "";

  const [graceExpiredForKey, setGraceExpiredForKey] = useState("");
  const [heldSnapshot, setHeldSnapshot] = useState<ArtistDetailSnapshot | null>(null);

  const handleSelectArtist = useCallback(
    (name: string) => {
      setSelectedArtist(name);
      setSelectedQobuzId(undefined);
      setMobileDetailOpen(true);
      onSelectArtist?.(name);
    },
    [onSelectArtist],
  );

  // Fetch library albums for the selected artist.
  const albumsQuery = useQuery({
    ...artistAlbumsQueryOptions(effectiveArtist),
    enabled: Boolean(effectiveArtist),
  });
  const albums: Album[] = useMemo(() => albumsQuery.data?.items ?? [], [albumsQuery.data]);

  // Progressively fetch remote Qobuz discography for the selected artist (cached 1h).
  const remoteQuery = useQuery<QobuzArtistDetail | null>({
    ...qobuzArtistQueryOptions(selectedQobuzId ? { id: selectedQobuzId } : { name: effectiveArtist }),
    enabled: Boolean(effectiveArtist && qobuzConnected),
  });

  const loadingAlbums = albumsQuery.isLoading;
  const errMsg = queryErrorMessage(artistsPage0Query.error ?? railPageError ?? albumsQuery.error);
  const remoteDetail = remoteQuery.data ?? null;
  const loadingRemote = remoteQuery.isLoading;
  const remoteErr = queryErrorMessage(remoteQuery.error);

  const similarArtistId = remoteDetail?.artist?.id ?? initialQobuzArtistId;
  // Wait for Qobuz artist lookup to settle when connected so we don't fire and immediately abort a duplicate request
  const readyForUnifiedSimilar =
    Boolean(effectiveArtist) && (!qobuzConnected || Boolean(similarArtistId) || !remoteQuery.isLoading);

  const {
    query: unifiedSimilarArtistsQuery,
    effectiveMode: effectiveSimilarMode,
    setMode: setSimilarMode,
    availableModes: availableSimilarModes,
    isBlendedMode: isBlendedSimilarMode,
  } = useSimilarQuery({
    seedKey: effectiveArtist,
    queryKeyForMode: (mode) =>
      queryKeys.recommendations.similarArtists(effectiveArtist, similarArtistId, 10, mode),
    queryFn: (mode, signal) =>
      tacetClient.getUnifiedSimilarArtists(effectiveArtist, similarArtistId, 10, { signal }, mode),
    enabled: readyForUnifiedSimilar,
    staleTime: QOBUZ_ARTIST_STALE_TIME_MS,
    gcTime: QOBUZ_ARTIST_GC_TIME_MS,
    matchesPlaceholderSeed: (prevKey) => prevKey[2] === effectiveArtist.toLowerCase(),
  });

  const similarArtists = useMemo<UnifiedArtistItem[]>(() => {
    const unified = unifiedSimilarArtistsQuery.data?.items ?? [];
    if (unified.length > 0) return unified.slice(0, 10);
    if (!isBlendedSimilarMode) return [];
    // Immediate fallback to Qobuz inline similar artists while unified query warms up
    return (remoteDetail?.similarArtists ?? [])
      .filter((a) => a.id !== similarArtistId)
      .slice(0, 10)
      .map((a) => ({
        name: a.name,
        qobuzId: a.id,
        artworkUrl: a.artworkUrl,
        inLibrary: false,
        albumCount: a.albumsCount ?? 0,
        trackCount: 0,
        score: 0,
        sources: ["qobuz"],
      }));
  }, [unifiedSimilarArtistsQuery.data?.items, remoteDetail?.similarArtists, similarArtistId, isBlendedSimilarMode]);

  // Deduplicate Qobuz albums already present in the library section above.
  const remoteOnlyAlbums = useMemo(() => {
    const raw = remoteDetail?.albums ?? [];
    if (raw.length === 0) return [];
    const libIds = new Set(albums.map((a) => a.id));
    const libTitles = new Set(albums.map((a) => normTitle(a.title)));
    return raw.filter((alb) => !alb.inLibrary && !libIds.has(alb.id) && !libTitles.has(normTitle(alb.title)));
  }, [remoteDetail, albums]);

  const currentSummary = findCachedArtistSummary(queryClient, effectiveArtist);

  const heroArt =
    remoteDetail?.artist.artworkUrl ||
    albums[0]?.artworkUrl ||
    currentSummary?.artworkUrl ||
    remoteOnlyAlbums[0]?.artworkUrl;

  // Bounded paint-hold: wait up to REVEAL_GRACE_MS (160ms) for both SQLite albums and Qobuz
  // metadata so cached artists paint once atomically with zero flash.
  const artistKey = effectiveArtist ? `${effectiveArtist.toLowerCase()}:${selectedQobuzId ?? ""}` : "";
  const targetReady = Boolean(effectiveArtist) && !loadingAlbums && (!qobuzConnected || !loadingRemote);

  useEffect(() => {
    if (!artistKey || targetReady) return;
    const timer = window.setTimeout(() => {
      setGraceExpiredForKey(artistKey);
    }, REVEAL_GRACE_MS);
    return () => window.clearTimeout(timer);
  }, [artistKey, targetReady]);

  const canRevealTarget = targetReady || graceExpiredForKey === artistKey;

  useEffect(() => {
    if (!effectiveArtist || !canRevealTarget) return;
    setHeldSnapshot({
      artist: effectiveArtist,
      summary: currentSummary,
      albums,
      remoteDetail,
      remoteOnlyAlbums,
      similarArtists,
      heroArt,
    });
  }, [canRevealTarget, effectiveArtist, currentSummary, albums, remoteDetail, remoteOnlyAlbums, similarArtists, heroArt]);

  useEffect(() => {
    if (!mobileDetailOpen && !initialArtist) {
      // Avoid flashing a previously viewed artist when drilling into a new one on mobile.
      setHeldSnapshot((prev) => (prev && prev.artist.toLowerCase() !== effectiveArtist.toLowerCase() ? null : prev));
    }
  }, [mobileDetailOpen, initialArtist, effectiveArtist]);

  const isHoldingPrevious = Boolean(!canRevealTarget && heldSnapshot && effectiveArtist);
  const isHoldingCold = Boolean(!canRevealTarget && !heldSnapshot && effectiveArtist);

  const view: ArtistDetailSnapshot | null = isHoldingPrevious
    ? heldSnapshot
    : isHoldingCold || !effectiveArtist
      ? null
      : {
          artist: effectiveArtist,
          summary: currentSummary,
          albums,
          remoteDetail,
          remoteOnlyAlbums,
          similarArtists,
          heroArt,
        };
  const viewLoadingAlbums = isHoldingPrevious ? false : loadingAlbums;
  const viewLoadingRemote = isHoldingPrevious ? false : loadingRemote;
  const viewErrMsg = isHoldingPrevious ? "" : errMsg;
  const viewRemoteErr = isHoldingPrevious ? "" : remoteErr;

  return (
    <div className="flex h-full min-h-0">
      <ArtistRail
        effectiveArtist={effectiveArtist}
        committedArtist={view?.artist}
        committedHeroArt={view?.heroArt}
        mobileDetailOpen={mobileDetailOpen}
        onSelectArtist={handleSelectArtist}
        onPageError={setRailPageError}
      />

      {/* Right Unified Discography Showcase (Library on top -> subtle divider -> More on Qobuz below) */}
      <div
        className={cn(
          "relative flex-1 min-w-0 min-h-0 flex-col",
          mobileDetailOpen ? "flex" : "hidden md:flex",
        )}
      >
        {effectiveArtist && (
          <PageHeader className="min-h-0 gap-2 px-4 py-3 md:hidden">
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="-ml-2"
              onClick={() => {
                setMobileDetailOpen(false);
                onBackToArtists?.();
              }}
            >
              <ArrowLeft className="h-4 w-4" />
              Artists
            </Button>
          </PageHeader>
        )}

        <div ref={detailRef} data-scroll-stage="" className="relative flex-1 min-h-0 overflow-y-auto">
          {view ? (
            <div
              key={view.artist}
              className={cn(
                "mx-auto max-w-4xl px-4 sm:px-8 pt-6 sm:pt-8 pb-12 transition-opacity duration-150 motion-reduce:transition-none",
                isHoldingPrevious ? "opacity-70 pointer-events-none" : "opacity-100",
              )}
            >
              <ArtistHero
                artist={view.artist}
                heroArt={view.heroArt}
                summary={view.summary}
                remoteDetail={view.remoteDetail}
                errMsg={viewErrMsg}
                onStartRadio={onStartRadio}
                radioLoadingKey={radioLoadingKey}
              />

              <ArtistPopularTracks
                visible={qobuzConnected}
                tracks={view.remoteDetail?.tracks}
                onOpenAlbumId={onOpenAlbumId}
                onPlay={onPlay}
                onAdd={onAdd}
                onStartRadio={onStartRadio}
                radioLoadingKey={radioLoadingKey}
              />

              {/* Library Albums */}
              {(viewLoadingAlbums || view.albums.length > 0) && (
                <section aria-label="Library albums" className="mt-6 space-y-4">
                  {qobuzConnected && (view.remoteOnlyAlbums.length > 0 || viewLoadingRemote) && view.albums.length > 0 && (
                    <h3 className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
                      In Your Library
                    </h3>
                  )}

                  {viewLoadingAlbums && view.albums.length === 0 ? (
                    Array.from({ length: 3 }).map((_, i) => (
                      <div
                        key={i}
                        className="flex items-center gap-5 rounded-2xl border border-white/[0.06] bg-white/[0.02] p-4 animate-pulse"
                      >
                        <div className="h-28 w-28 rounded-xl bg-white/[0.06] shrink-0" />
                        <div className="space-y-2 flex-1">
                          <div className="h-5 w-1/2 rounded bg-white/[0.06]" />
                          <div className="h-3.5 w-1/3 rounded bg-white/[0.04]" />
                        </div>
                      </div>
                    ))
                  ) : (
                    view.albums.map((alb) => (
                      <StackedAlbumCard
                        key={alb.id}
                        album={alb}
                        onOpenAlbum={onOpenAlbum}
                        onPlay={onPlay}
                        onAdd={onAdd}
                        onStartRadio={onStartRadio}
                        radioLoadingKey={radioLoadingKey}
                      />
                    ))
                  )}
                </section>
              )}

              {/* Subtle divider + More on Qobuz remote albums below */}
              {qobuzConnected && (viewLoadingRemote || view.remoteOnlyAlbums.length > 0 || viewRemoteErr) && (
                <section
                  aria-label="More on Qobuz"
                  className={cn(
                    "space-y-4",
                    view.albums.length > 0 ? "mt-8 border-t border-white/[0.08] pt-6" : "mt-6",
                  )}
                >
                  <div className="flex items-center gap-2">
                    <Sparkles className="h-3.5 w-3.5 text-sky-400" />
                    <h3 className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
                      {view.albums.length > 0 ? "More on Qobuz" : "On Qobuz"}
                    </h3>
                    {viewLoadingRemote && <Loader2 className="h-3.5 w-3.5 animate-spin text-sky-400" />}
                  </div>

                  {viewRemoteErr && (
                    <div role="alert" className="rounded-xl border border-red-500/30 bg-red-950/40 px-4 py-3 text-xs text-red-200">
                      Couldn’t load Qobuz releases: {viewRemoteErr}
                    </div>
                  )}

                  {view.remoteOnlyAlbums.length > 0 && (
                    <div className="space-y-4">
                      {view.remoteOnlyAlbums.map((alb) => (
                        <StackedAlbumCard
                          key={alb.id}
                          album={alb}
                          onOpenAlbum={onOpenAlbum}
                          onPlay={onPlay}
                          onAdd={onAdd}
                          onStartRadio={onStartRadio}
                          radioLoadingKey={radioLoadingKey}
                        />
                      ))}
                    </div>
                  )}
                </section>
              )}

              {!viewLoadingAlbums && !viewLoadingRemote && view.albums.length === 0 && view.remoteOnlyAlbums.length === 0 && (
                <p className="mt-8 text-sm text-muted-foreground">No albums found for {view.artist}.</p>
              )}

              <SimilarArtistsShelf
                artistSeedId={view.remoteDetail?.artist.id ? String(view.remoteDetail.artist.id) : view.artist}
                similarArtists={view.similarArtists}
                isPending={unifiedSimilarArtistsQuery.isPending}
                isPlaceholderData={unifiedSimilarArtistsQuery.isPlaceholderData}
                ready={readyForUnifiedSimilar}
                effectiveMode={effectiveSimilarMode}
                availableModes={availableSimilarModes}
                isBlendedMode={isBlendedSimilarMode}
                onModeChange={setSimilarMode}
                onSelectArtist={onSelectArtist}
                onStartRadio={onStartRadio}
                radioLoadingKey={radioLoadingKey}
              />
            </div>
          ) : isHoldingCold ? (
            <div className="h-full" />
          ) : (
            <div className="flex h-full items-center justify-center p-8 text-sm text-muted-foreground">
              Select an artist to explore their albums.
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
