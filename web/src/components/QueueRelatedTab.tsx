import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, Loader2, Plus, Radio, SkipForward } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { tacetClient } from "@/api/client";
import type { QueuePosition, QueueSource, SimilarMode, Track, UnifiedTracksResponse } from "@/api/types";
import { SimilarModeSelect, useDefaultSimilarMode } from "@/components/SimilarModeSelect";
import { AlbumArt } from "@/components/ui/artwork";
import { useDebugMode } from "@/lib/debugMode";
import { useArtistHoverPrefetch } from "@/lib/prefetch";
import { queryKeys } from "@/lib/query";

const RELATED_LIMIT = 20;
const RELATED_STALE_MS = 5 * 60 * 1000;

interface QueueRelatedTabProps {
  currentTrack?: Track;
  onAdd?: (source: QueueSource, position?: QueuePosition) => void;
  onOpenArtist?: (artist: string) => void;
}

export function QueueRelatedTab({ currentTrack, onAdd, onOpenArtist }: QueueRelatedTabProps) {
  const queryClient = useQueryClient();
  const trackId = currentTrack?.id ?? "";
  const [debugMode] = useDebugMode();
  const defaultSimilarMode = useDefaultSimilarMode();
  const [recentlyAdded, setRecentlyAdded] = useState<Set<string>>(() => new Set());
  const [similarMode, setSimilarMode] = useState<SimilarMode>(defaultSimilarMode);
  useEffect(() => {
    setSimilarMode(defaultSimilarMode);
  }, [trackId, defaultSimilarMode]);
  useEffect(() => {
    if (!debugMode) setSimilarMode(defaultSimilarMode);
  }, [debugMode, defaultSimilarMode]);

  const similarQuery = useQuery({
    queryKey: queryKeys.recommendations.similarTracks(trackId, RELATED_LIMIT, similarMode),
    queryFn: ({ signal }) =>
      tacetClient.getUnifiedSimilarTracks(trackId, RELATED_LIMIT, { signal }, similarMode),
    enabled: Boolean(trackId),
    staleTime: RELATED_STALE_MS,
    placeholderData: (prev, prevQuery) =>
      prevQuery?.queryKey[2] === trackId ? prev : undefined,
  });

  const availableSimilarModes =
    similarQuery.data?.availableModes ??
    queryClient.getQueryData<UnifiedTracksResponse>(
      queryKeys.recommendations.similarTracks(trackId, RELATED_LIMIT, "personalized"),
    )?.availableModes ??
    queryClient.getQueryData<UnifiedTracksResponse>(
      queryKeys.recommendations.similarTracks(trackId, RELATED_LIMIT, "smart"),
    )?.availableModes;

  const effectiveSimilarMode: SimilarMode =
    availableSimilarModes && availableSimilarModes.length > 0 && !availableSimilarModes.includes(similarMode)
      ? availableSimilarModes[0]
      : similarMode;
  useEffect(() => {
    if (effectiveSimilarMode !== similarMode) {
      setSimilarMode(effectiveSimilarMode);
    }
  }, [effectiveSimilarMode, similarMode]);

  const isDefaultSimilarMode =
    effectiveSimilarMode === "personalized" || effectiveSimilarMode === "smart";

  // Fallback to radio preview only when default similar tracks returns empty (e.g. cold track with no signals)
  const needsFallback =
    isDefaultSimilarMode &&
    Boolean(trackId) &&
    similarQuery.isFetched &&
    (similarQuery.data?.items?.length ?? 0) === 0;
  const fallbackQuery = useQuery({
    queryKey: queryKeys.radio.preview("track", trackId, 25),
    queryFn: ({ signal }) =>
      tacetClient.previewRadio({ kind: "track", id: trackId, limit: 25 }, { signal }),
    enabled: needsFallback,
    staleTime: RELATED_STALE_MS,
  });

  const tracks = useMemo(() => {
    const unified = (similarQuery.data?.items ?? [])
      .map((it) => it.track)
      .filter((tr) => tr.id && tr.id !== trackId);
    if (unified.length > 0 || !isDefaultSimilarMode) return unified.slice(0, RELATED_LIMIT);
    return (fallbackQuery.data?.tracks ?? [])
      .filter((tr) => tr.id && tr.id !== trackId)
      .slice(0, RELATED_LIMIT);
  }, [trackId, similarQuery.data, fallbackQuery.data, isDefaultSimilarMode]);

  const handleQueue = useCallback(
    (id: string, position: QueuePosition) => {
      if (!onAdd) return;
      onAdd({ type: "tracks", trackIds: [id] }, position);
      setRecentlyAdded((prev) => new Set(prev).add(id));
      window.setTimeout(() => {
        setRecentlyAdded((prev) => {
          const next = new Set(prev);
          next.delete(id);
          return next;
        });
      }, 1400);
    },
    [onAdd],
  );

  if (!trackId) {
    return (
      <div className="flex flex-col items-center justify-center py-16 text-center">
        <Radio className="h-8 w-8 text-white/20 mb-3" />
        <p className="text-sm font-medium text-foreground/80">Nothing playing</p>
        <p className="mt-1 text-xs text-muted-foreground max-w-[210px]">
          Play a track to see similar and related recommendations.
        </p>
      </div>
    );
  }

  const loading = similarQuery.isPending || (needsFallback && fallbackQuery.isPending);

  const showModeSelect = debugMode && (availableSimilarModes?.length ?? 0) > 1;

  return (
    <section aria-label="Similar tracks" className="space-y-1">
      {showModeSelect && (
        <div className="flex items-center justify-end px-2 pb-2">
          <SimilarModeSelect
            mode={effectiveSimilarMode}
            availableModes={availableSimilarModes}
            onChange={setSimilarMode}
          />
        </div>
      )}
      {tracks.length === 0 && loading ? (
        <div className="flex items-center justify-center gap-2 py-12 text-xs text-muted-foreground">
          <Loader2 className="h-4 w-4 animate-spin" />
          Finding similar tracks…
        </div>
      ) : tracks.length === 0 ? (
        <div className="flex flex-col items-center justify-center py-12 text-center">
          <Radio className="h-8 w-8 text-white/20 mb-3" />
          <p className="text-sm font-medium text-foreground/80">No similar tracks found</p>
          <p className="mt-1 text-xs text-muted-foreground max-w-[210px]">
            {similarMode === "smart"
              ? "Enable the Recommendation Engine or Sonic Analysis in Settings for deeper local matches."
              : "No similar tracks found for this source."}
          </p>
        </div>
      ) : (
        <div className="space-y-0.5">
          {tracks.map((track) => (
            <RelatedTrackRow
              key={track.id}
              track={track}
              added={recentlyAdded.has(track.id)}
              onQueue={onAdd ? handleQueue : undefined}
              onOpenArtist={onOpenArtist}
            />
          ))}
        </div>
      )}
    </section>
  );
}

function RelatedTrackRow({
  track,
  matchPct,
  added,
  onQueue,
  onOpenArtist,
}: {
  track: Track;
  matchPct?: number;
  added: boolean;
  onQueue?: (trackId: string, position: QueuePosition) => void;
  onOpenArtist?: (artist: string) => void;
}) {
  const artistPrefetch = useArtistHoverPrefetch(track.artist);

  return (
    <div className="group flex items-center gap-2 rounded-lg px-1.5 py-1.5 hover:bg-white/[0.06] transition-colors">
      {onQueue && (
        <button
          type="button"
          title={added ? "Added to Queue" : "Add to Queue"}
          aria-label={`Add ${track.title} to queue`}
          onClick={() => onQueue(track.id, "end")}
          className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full text-muted-foreground hover:bg-white/10 hover:text-foreground transition-colors cursor-pointer"
        >
          {added ? <Check className="h-4 w-4 text-emerald-400" /> : <Plus className="h-4 w-4" />}
        </button>
      )}

      <AlbumArt
        artworkUrl={track.artworkUrl}
        alt={track.title}
        className="h-9 w-9 shrink-0 rounded-md"
        iconClassName="h-4 w-4"
      />

      <div className="min-w-0 flex-1">
        <div className="truncate text-[13px] font-medium leading-tight text-foreground">{track.title}</div>
        <div className="truncate text-[11px] text-muted-foreground mt-0.5">
          {onOpenArtist && track.artist ? (
            <button
              type="button"
              onClick={() => onOpenArtist(track.artist)}
              {...artistPrefetch}
              className="hover:underline hover:text-foreground cursor-pointer"
            >
              {track.artist}
            </button>
          ) : (
            track.artist
          )}
          {matchPct !== undefined && (
            <span className="font-mono text-muted-foreground/80"> — {matchPct}%</span>
          )}
        </div>
      </div>

      {onQueue && (
        <button
          type="button"
          title="Play Next"
          aria-label={`Play ${track.title} next`}
          onClick={() => onQueue(track.id, "next")}
          className="rounded-full p-1 text-muted-foreground opacity-0 group-hover:opacity-100 hover:bg-white/10 hover:text-foreground transition-opacity cursor-pointer"
        >
          <SkipForward className="h-3.5 w-3.5" />
        </button>
      )}
    </div>
  );
}
