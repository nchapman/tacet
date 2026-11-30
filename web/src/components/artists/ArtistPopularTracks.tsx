import { Play } from "lucide-react";
import { memo, useMemo } from "react";
import { fmtDuration } from "@/api/format";
import type { QueuePosition, QueueSource, RadioSeedKind, Track } from "@/api/types";
import { SmoothReveal } from "@/components/artists/ArtistHero";
import { radioSeedKey } from "@/components/RadioButton";
import { TrackRowActions } from "@/components/TrackRowActions";
import { AlbumArt } from "@/components/ui/artwork";
import { ExplicitBadge } from "@/components/ui/ExplicitBadge";
import { useAlbumHoverPrefetch } from "@/lib/prefetch";
import { cn } from "@/lib/utils";

const POPULAR_TRACK_LIMIT = 8;

interface ArtistPopularTracksProps {
  visible: boolean;
  tracks?: Track[];
  onOpenAlbumId?: (albumId: string) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onAdd: (source: QueueSource, position?: QueuePosition) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string) => void;
  radioLoadingKey?: string | null;
}

export function ArtistPopularTracks({
  visible,
  tracks,
  onOpenAlbumId,
  onPlay,
  onAdd,
  onStartRadio,
  radioLoadingKey,
}: ArtistPopularTracksProps) {
  const hasTracks = Boolean(visible && (tracks?.length ?? 0) > 0);
  const visibleTracks = useMemo(
    () => (hasTracks && tracks ? tracks.slice(0, POPULAR_TRACK_LIMIT) : []),
    [hasTracks, tracks],
  );
  const popularIds = useMemo(() => visibleTracks.map((t) => t.id), [visibleTracks]);

  return (
    <SmoothReveal open={hasTracks}>
      {hasTracks && (
        <section aria-label="Popular tracks" className="pt-5">
          <h3 className="mb-2 text-xs font-semibold uppercase tracking-wider text-muted-foreground">
            Popular
          </h3>
          <div className="grid grid-cols-1 sm:grid-cols-2 gap-x-4 gap-y-0.5">
            {visibleTracks.map((tr, idx) => (
              <PopularTrackRow
                key={tr.id}
                track={tr}
                index={idx}
                popularIds={popularIds}
                onOpenAlbumId={onOpenAlbumId}
                onPlay={onPlay}
                onAdd={onAdd}
                onStartRadio={onStartRadio}
                radioLoadingKey={radioLoadingKey}
              />
            ))}
          </div>
        </section>
      )}
    </SmoothReveal>
  );
}

const PopularTrackRow = memo(function PopularTrackRow({
  track: tr,
  index: idx,
  popularIds,
  onOpenAlbumId,
  onPlay,
  onAdd,
  onStartRadio,
  radioLoadingKey,
}: {
  track: Track;
  index: number;
  popularIds: string[];
  onOpenAlbumId?: (albumId: string) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onAdd: (source: QueueSource, position?: QueuePosition) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string) => void;
  radioLoadingKey?: string | null;
}) {
  const albumPrefetch = useAlbumHoverPrefetch(tr.albumId);
  const radioSpinning = radioLoadingKey === radioSeedKey("track", tr.id);

  return (
    <div
      onClick={() => onPlay({ type: "tracks", trackIds: popularIds }, idx)}
      className="group flex items-center gap-3 rounded-xl px-2 py-1.5 hover:bg-white/[0.06] cursor-pointer min-w-0"
    >
      <div className="relative h-10 w-10 shrink-0 overflow-hidden rounded-lg ring-1 ring-white/10">
        <AlbumArt
          artworkUrl={tr.artworkUrl}
          alt={tr.album || tr.title}
          priority
          className="h-full w-full"
        />
        <span className="absolute inset-0 flex items-center justify-center bg-black/55 opacity-0 group-hover:opacity-100">
          <Play className="h-3.5 w-3.5 fill-white text-white" />
        </span>
      </div>
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-1.5 min-w-0">
          <span className="truncate text-sm font-medium text-foreground">{tr.title}</span>
          {tr.explicit && <ExplicitBadge />}
        </div>
        {tr.album &&
          (tr.albumId && onOpenAlbumId ? (
            <button
              type="button"
              {...albumPrefetch}
              onClick={(e) => {
                e.stopPropagation();
                onOpenAlbumId(tr.albumId!);
              }}
              className="block max-w-full truncate text-left text-xs text-muted-foreground hover:text-foreground hover:underline cursor-pointer"
            >
              {tr.album}
            </button>
          ) : (
            <div className="truncate text-xs text-muted-foreground">{tr.album}</div>
          ))}
      </div>
      <div className="flex items-center justify-end shrink-0">
        {tr.durationSec > 0 && (
          <span
            className={cn(
              "hidden pr-1 font-mono text-xs tabular-nums text-muted-foreground/80",
              radioSpinning
                ? "sm:hidden"
                : "sm:inline group-hover:hidden group-focus-within:hidden",
            )}
          >
            {fmtDuration(tr.durationSec)}
          </span>
        )}
        <div
          className={cn(
            "flex items-center gap-0.5",
            radioSpinning
              ? "sm:flex"
              : "sm:hidden sm:group-hover:flex sm:group-focus-within:flex",
          )}
        >
          <TrackRowActions
            trackId={tr.id}
            trackTitle={tr.title}
            track={tr}
            onPlayNext={() => onAdd({ type: "tracks", trackIds: [tr.id] }, "next")}
            onAddToQueue={() => onAdd({ type: "tracks", trackIds: [tr.id] }, "end")}
            onStartRadio={onStartRadio}
            radioLoadingKey={radioLoadingKey}
            hoverReveal="none"
            stopPropagation
            addToQueueTitle="Append to Queue"
          />
        </div>
      </div>
    </div>
  );
});
