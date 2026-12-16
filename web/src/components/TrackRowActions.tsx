import { ListMusic, ListPlus, SkipForward } from "lucide-react";
import type { RadioSeedKind, Track } from "@/api/types";
import { trackToPlaylistInput, useAddToPlaylist } from "@/components/playlists/AddToPlaylistContext";
import { RadioIconButton } from "@/components/RadioButton";
import { Tip } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";

interface TrackRowActionsProps {
  trackId: string;
  trackTitle: string;
  /** Optional full track object; when provided, shows an "Add to Playlist" action. */
  track?: Track;
  onPlayNext: () => void;
  onAddToQueue: () => void;
  onStartRadio?: (kind: RadioSeedKind, id: string) => void;
  radioLoadingKey?: string | null;
  /** Breakpoint at which actions hide until row hover (`group-hover:opacity-100`). */
  hoverReveal?: "none" | "sm" | "md";
  stopPropagation?: boolean;
  addToQueueTitle?: string;
  className?: string;
}

/**
 * Shared hover-reveal action cluster (Play Next, Add to Queue, Start Song Radio, Add to Playlist) used by track rows
 * across Album, Artist Popular Tracks, Songs, Search, and Playlist views.
 */
export function TrackRowActions({
  trackId,
  trackTitle,
  track,
  onPlayNext,
  onAddToQueue,
  onStartRadio,
  radioLoadingKey,
  hoverReveal = "sm",
  stopPropagation = false,
  addToQueueTitle = "Add to Queue",
  className,
}: TrackRowActionsProps) {
  const addToPlaylist = useAddToPlaylist();
  const revealClass =
    hoverReveal === "sm"
      ? "sm:opacity-0 sm:group-hover:opacity-100 sm:focus-visible:opacity-100"
      : hoverReveal === "md"
        ? "md:opacity-0 md:group-hover:opacity-100 md:focus-visible:opacity-100"
        : "";

  return (
    <div className={cn("flex items-center justify-end gap-0.5", className)}>
      <Tip label="Play Next">
        <button
          type="button"
          aria-label={`Play ${trackTitle} next`}
          onClick={(e) => {
            if (stopPropagation) e.stopPropagation();
            onPlayNext();
          }}
          className={cn(
            "rounded-full p-1.5 text-muted-foreground hover:bg-white/10 hover:text-foreground transition-colors cursor-pointer",
            revealClass,
          )}
        >
          <SkipForward className="h-3.5 w-3.5" />
        </button>
      </Tip>
      <Tip label={addToQueueTitle}>
        <button
          type="button"
          aria-label={`Add ${trackTitle} to queue`}
          onClick={(e) => {
            if (stopPropagation) e.stopPropagation();
            onAddToQueue();
          }}
          className={cn(
            "rounded-full p-1.5 text-muted-foreground hover:bg-white/10 hover:text-foreground transition-colors cursor-pointer",
            revealClass,
          )}
        >
          <ListPlus className="h-3.5 w-3.5" />
        </button>
      </Tip>
      {onStartRadio && (
        <RadioIconButton
          kind="track"
          seedId={trackId}
          label={`Start Song Radio from ${trackTitle}`}
          onStartRadio={onStartRadio}
          radioLoadingKey={radioLoadingKey}
          hoverReveal={hoverReveal}
          stopPropagation={stopPropagation}
        />
      )}
      {track && addToPlaylist && (
        <Tip label="Add to Playlist">
          <button
            type="button"
            aria-label={`Add ${trackTitle} to playlist`}
            onClick={(e) => {
              if (stopPropagation) e.stopPropagation();
              addToPlaylist.openAddToPlaylist({ tracks: [trackToPlaylistInput(track)] });
            }}
            className={cn(
              "rounded-full p-1.5 text-muted-foreground hover:bg-white/10 hover:text-foreground transition-colors cursor-pointer",
              revealClass,
            )}
          >
            <ListMusic className="h-3.5 w-3.5" />
          </button>
        </Tip>
      )}
    </div>
  );
}
