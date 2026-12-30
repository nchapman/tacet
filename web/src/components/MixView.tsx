import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, BookmarkPlus, Cloud, Loader2, SkipForward } from "lucide-react";
import { useMemo, useState } from "react";
import { tacetClient } from "@/api/client";
import { fmtCount, fmtDuration, fmtTotalDuration } from "@/api/format";
import type {
  QueuePosition,
  QueueSource,
  RadioSeedKind,
  Track,
} from "@/api/types";
import { mixLabel } from "@/components/MixCard";
import { trackToPlaylistInput } from "@/components/playlists/AddToPlaylistContext";
import { Tip } from "@/components/ui/tooltip";
import { CollectionPlayButton, type CollectionZone, TrackPlayback } from "@/components/TrackPlayback";
import { TrackRowActions } from "@/components/TrackRowActions";
import { AlbumArt } from "@/components/ui/artwork";
import { Button } from "@/components/ui/button";
import { useMixQueueSource } from "@/hooks/useMixQueueSource";
import { mixDetailQueryOptions } from "@/lib/prefetch";
import { queryErrorMessage, queryKeys } from "@/lib/query";
import { cn } from "@/lib/utils";

interface MixViewProps {
  mixId: string;
  activeZone?: CollectionZone | null;
  onTogglePlayPause?: () => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onAdd: (source: QueueSource, position?: QueuePosition) => void;
  onOpenAlbumId: (albumId: string) => void;
  onOpenArtist: (artistName: string) => void;
  onOpenPlaylist: (playlistId: string) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string) => void;
  radioLoadingKey?: string | null;
  /** Leave the mix page (back to Home — the mixes index has no inbound links). */
  onBack: () => void;
}

/** One mix presented like a playlist: hero, action row, then the tracklist. */
export function MixView({
  mixId,
  activeZone,
  onTogglePlayPause,
  onPlay,
  onAdd,
  onOpenAlbumId,
  onOpenArtist,
  onOpenPlaylist,
  onStartRadio,
  radioLoadingKey,
  onBack,
}: MixViewProps) {
  const queryClient = useQueryClient();
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const mixQuery = useQuery(mixDetailQueryOptions(mixId));
  const mix = mixQuery.data;

  // The mix's description: the artists that actually appear in the tracklist.
  const featuring = useMemo(() => {
    if (!mix) return [];
    const seen = new Set<string>();
    const names: string[] = [];
    for (const t of mix.tracks) {
      const name = (t.artist || "").trim();
      if (!name || seen.has(name.toLowerCase())) continue;
      seen.add(name.toLowerCase());
      names.push(name);
    }
    return names;
  }, [mix]);

  const trackIds = useMemo(() => mix?.tracks.map((t) => t.id) ?? [], [mix]);
  const durationSec = useMemo(
    () => mix?.tracks.reduce((acc, t) => acc + Math.max(0, t.durationSec), 0) ?? 0,
    [mix],
  );
  const { getSource } = useMixQueueSource(mixId);
  const playMix = async (index: number) => {
    const source = await getSource(trackIds);
    if (source) onPlay(source, index);
  };
  const playNext = async () => {
    const source = await getSource(trackIds);
    if (source) onAdd(source, "next");
  };
  const trackCount = trackIds.length;
  const currentTrackId = activeZone?.currentTrack?.id;
  const currentIndex = currentTrackId ? trackIds.indexOf(currentTrackId) : -1;
  const playOrToggle = (index: number) => {
    if (index === currentIndex && onTogglePlayPause) onTogglePlayPause();
    else void playMix(index);
  };
  const durationLabel = durationSec > 0 ? fmtTotalDuration(durationSec) : null;

  const saveAsPlaylist = async () => {
    if (!mix || saving || trackCount === 0) return;
    setSaving(true);
    setSaveError(null);
    try {
      const detail = await tacetClient.createPlaylist({
        name: `${mixLabel(mix)} · ${mix.artistName}`,
        description: `Featuring ${featuring.join(", ")}`,
        // Full snapshots: Qobuz tracks are absent from the local catalog, so ids
        // alone would save them as bare "qobuz:123" rows with no title or art.
        tracks: mix.tracks.map(trackToPlaylistInput),
      });
      queryClient.invalidateQueries({ queryKey: queryKeys.playlists.all });
      onOpenPlaylist(detail.id);
    } catch (err) {
      setSaveError(queryErrorMessage(err) ?? "Could not save this mix.");
    } finally {
      setSaving(false);
    }
  };

  const errMsg = queryErrorMessage(mixQuery.error);

  if (mixQuery.isPending) {
    return (
      <div className="mx-auto max-w-2xl px-6 py-16 text-center space-y-4">
        <p className="flex items-center justify-center gap-2 text-sm text-muted-foreground">
          <Loader2 className="h-4 w-4 animate-spin" />
          Building the mix…
        </p>
      </div>
    );
  }
  if (errMsg || !mix) {
    return (
      <div className="mx-auto max-w-2xl px-6 py-16 text-center space-y-4">
        <p className="text-sm text-red-300">{errMsg ?? "Mix not found"}</p>
        <Button type="button" variant="outline" size="sm" onClick={onBack}>
          <ArrowLeft className="h-4 w-4" />
          Back
        </Button>
      </div>
    );
  }

  return (
    <div className="h-full overflow-y-auto">
      <div className="mx-auto max-w-[1400px] px-4 sm:px-8 py-6 sm:py-8 space-y-8">
        <button
          type="button"
          onClick={onBack}
          className="inline-flex items-center gap-1.5 text-xs font-medium text-muted-foreground hover:text-foreground transition-colors cursor-pointer"
        >
          <ArrowLeft className="h-3.5 w-3.5" />
          Back
        </button>

        {/* Hero */}
        <div className="flex flex-col sm:flex-row items-center sm:items-end gap-6 sm:gap-8">
          <div className="h-44 w-44 sm:h-52 sm:w-52 shrink-0 overflow-hidden rounded-2xl ring-1 ring-white/15 shadow-2xl">
            <AlbumArt
              artworkUrl={mix.artworkUrl}
              alt={mix.artistName}
              size="lg"
              className="h-full w-full"
            />
          </div>

          <div className="min-w-0 flex-1 space-y-3 text-center sm:text-left">
            <div className="text-[11px] font-semibold uppercase tracking-widest text-muted-foreground/70">
              {mixLabel(mix)}
            </div>
            <h1 className="text-2xl sm:text-4xl font-bold tracking-tight text-foreground break-words">
              {mix.artistName}
            </h1>
            {featuring.length > 0 && (
              <p className="max-w-2xl text-sm text-muted-foreground">
                Featuring {featuring.join(", ")}
              </p>
            )}
            <div className="text-xs sm:text-sm text-muted-foreground">
              {fmtCount(trackCount)} {trackCount === 1 ? "track" : "tracks"}
              {durationLabel ? ` · ${durationLabel}` : ""}
            </div>

            <div className="flex flex-wrap items-center justify-center sm:justify-start gap-2 pt-1">
              <CollectionPlayButton
                disabled={trackCount === 0}
                tracks={mix.tracks}
                activeZone={activeZone}
                onTogglePlayPause={onTogglePlayPause}
                onPlay={() => void playMix(0)}
              />

              <Tip label="Play Next">
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  disabled={trackCount === 0}
                  aria-label="Play next"
                  className="h-9 w-9 rounded-full bg-white/[0.07] hover:bg-white/[0.14] text-foreground"
                  onClick={() => void playNext()}
                >
                  <SkipForward className="h-4 w-4" />
                </Button>
              </Tip>

              <Button
                type="button"
                variant="outline"
                size="sm"
                className="h-9 rounded-full px-4"
                disabled={saving || trackCount === 0}
                onClick={() => void saveAsPlaylist()}
              >
                {saving ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <BookmarkPlus className="h-4 w-4" />
                )}
                Save as playlist
              </Button>
            </div>
            {saveError && <p className="text-xs text-red-400">{saveError}</p>}
          </div>
        </div>

        {/* Tracklist */}
        {trackCount === 0 ? (
          <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-white/10 bg-white/[0.02] px-6 py-16 text-center">
            <p className="text-sm font-medium text-foreground">No playable tracks</p>
            <p className="mt-1 text-xs text-muted-foreground">
              This mix couldn't build a tracklist right now — try again tomorrow.
            </p>
          </div>
        ) : (
          <div className="divide-y divide-white/[0.05] rounded-xl border border-white/[0.06] bg-white/[0.02] overflow-hidden">
            {mix.tracks.map((track, idx) => (
              <MixTrackRow
                key={`${track.id}:${idx}`}
                track={track}
                index={idx}
                isCurrent={idx === currentIndex}
                playing={activeZone?.state === "playing" && idx === currentIndex}
                onPlay={() => playOrToggle(idx)}
                onAdd={onAdd}
                onOpenAlbumId={onOpenAlbumId}
                onOpenArtist={onOpenArtist}
                onStartRadio={onStartRadio}
                radioLoadingKey={radioLoadingKey}
              />
            ))}
          </div>
        )}
      </div>
    </div>
  );
}

/** A mix track row mirroring the playlist row: hover play, artist/album links, Qobuz badge, duration, actions. */
function MixTrackRow({
  track,
  index,
  isCurrent,
  playing,
  onPlay,
  onAdd,
  onOpenAlbumId,
  onOpenArtist,
  onStartRadio,
  radioLoadingKey,
}: {
  track: Track;
  index: number;
  isCurrent: boolean;
  playing: boolean;
  onPlay: () => void;
  onAdd: (source: QueueSource, position?: QueuePosition) => void;
  onOpenAlbumId: (albumId: string) => void;
  onOpenArtist: (artistName: string) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string) => void;
  radioLoadingKey?: string | null;
}) {
  return (
    <div
      className={cn(
        "group flex items-center gap-3 px-3 sm:px-4 py-2.5 transition-colors",
        isCurrent ? "bg-white/[0.06]" : "hover:bg-white/[0.04]",
      )}
    >
      <TrackPlayback
        title={track.title}
        number={index + 1}
        current={isCurrent}
        playing={playing}
        onClick={onPlay}
        artwork={
          <AlbumArt artworkUrl={track.artworkUrl} alt="" className="h-10 w-10 rounded-md ring-1 ring-white/10" />
        }
      />

      {/* Title & artist */}
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={onPlay}
            className={cn(
              "truncate text-left text-sm font-medium cursor-pointer",
              isCurrent ? "text-emerald-400" : "text-foreground hover:text-white",
            )}
          >
            {track.title}
          </button>
        </div>
        <div className="flex items-center gap-1.5 truncate text-xs text-muted-foreground">
          {track.artist && (
            <button
              type="button"
              onClick={() => onOpenArtist(track.artist)}
              className="truncate hover:text-foreground hover:underline cursor-pointer"
            >
              {track.artist}
            </button>
          )}
          {track.album && (
            <>
              <span className="hidden md:inline text-muted-foreground/40">·</span>
              {track.albumId ? (
                <button
                  type="button"
                  onClick={() => track.albumId && onOpenAlbumId(track.albumId)}
                  className="hidden md:inline truncate hover:text-foreground hover:underline cursor-pointer"
                >
                  {track.album}
                </button>
              ) : (
                <span className="hidden md:inline truncate">{track.album}</span>
              )}
            </>
          )}
        </div>
      </div>

      {/* Source indicator */}
      {track.sourceType === "remote" || track.provider === "qobuz" ? (
        <Tip label="Qobuz">
          <span
            aria-label="Qobuz track"
            className="inline-flex items-center justify-center text-muted-foreground/45 shrink-0"
          >
            <Cloud className="h-3.5 w-3.5" />
          </span>
        </Tip>
      ) : null}

      {/* Duration */}
      <div className="hidden sm:block w-12 shrink-0 text-right text-xs font-mono text-muted-foreground/75">
        {track.durationSec > 0 ? fmtDuration(track.durationSec) : ""}
      </div>

      {/* Actions */}
      <div className="flex items-center gap-0.5 shrink-0">
        <TrackRowActions
          trackId={track.id}
          trackTitle={track.title}
          track={track}
          onPlayNext={() => onAdd({ type: "tracks", trackIds: [track.id] }, "next")}
          onAddToQueue={() => onAdd({ type: "tracks", trackIds: [track.id] }, "end")}
          onStartRadio={onStartRadio}
          radioLoadingKey={radioLoadingKey}
          hoverReveal="sm"
        />
      </div>
    </div>
  );
}