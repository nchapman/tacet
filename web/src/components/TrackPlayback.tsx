import { Pause, Play } from "lucide-react";
import type { ReactNode } from "react";
import type { Track, ZoneSnapshot } from "@/api/types";
import { Button } from "@/components/ui/button";
import { PlayingBars } from "@/components/ui/PlayingBars";
import { cn } from "@/lib/utils";

export type CollectionZone = Pick<ZoneSnapshot, "state" | "currentTrack" | "queue" | "shuffle">;

// The queue has no source ID. A shared song is enough to mark the row, but
// not to make the collection's Play button take over another queue.
function isQueuedCollection(tracks: Track[], zone: CollectionZone) {
  if (!tracks.some(t => t.id === zone.currentTrack?.id) || zone.queue.length < tracks.length) return false;
  if (zone.shuffle) {
    const ids = new Set(zone.queue.map(item => item.track.id));
    return tracks.every(t => ids.has(t.id));
  }
  // Allow extra tracks inserted via Play Next or Add to Queue.
  let index = 0;
  for (const { track } of zone.queue) {
    if (track.id !== tracks[index].id) continue;
    index += 1;
    if (index === tracks.length) return true;
  }
  return false;
}

interface CollectionPlayButtonProps {
  tracks: Track[];
  activeZone?: CollectionZone | null;
  onPlay: () => void;
  onTogglePlayPause?: () => void;
  disabled?: boolean;
}

export function CollectionPlayButton({
  tracks, activeZone, onPlay, onTogglePlayPause, disabled,
}: CollectionPlayButtonProps) {
  const active = activeZone && (activeZone.state === "playing" || activeZone.state === "paused")
    && isQueuedCollection(tracks, activeZone);
  const playing = active && activeZone.state === "playing";
  const Icon = playing ? Pause : Play;
  return (
    <Button
      type="button"
      disabled={disabled}
      onClick={active && onTogglePlayPause ? onTogglePlayPause : onPlay}
      className="h-9 min-w-[96px] rounded-full bg-white px-4 text-sm font-semibold text-black hover:bg-white/90 shadow-lg"
    >
      <Icon className="h-3.5 w-3.5 fill-current" />
      {playing ? "Pause" : "Play"}
    </Button>
  );
}

interface TrackPlaybackProps {
  playing: boolean;
  onClick: () => void;
  title: string;
  number: number;
  current: boolean;
  artwork?: ReactNode;
}

/** The row's number and optional cover form one target, with one playback glyph. */
export function TrackPlayback({ title, number, current, playing, onClick, artwork }: TrackPlaybackProps) {
  const Icon = playing ? Pause : Play;
  return (
    <button
      type="button"
      onClick={onClick}
      aria-label={`${playing ? "Pause" : "Play"} ${title}`}
      className="group/control flex shrink-0 items-center gap-3 rounded-md cursor-pointer focus-visible:outline-2 focus-visible:outline-white"
    >
      <span className={cn("flex h-8 items-center", artwork ? "w-7 justify-center" : "w-8 justify-end pr-1")}>
        <span className={cn(
          "flex items-center font-mono text-xs tabular-nums group-hover:hidden group-focus-visible/control:hidden",
          current ? "text-emerald-400 font-semibold" : "text-muted-foreground",
        )}>
          {playing ? <PlayingBars /> : number}
        </span>
        <Icon className="hidden h-3.5 w-3.5 fill-white text-white group-hover:block group-focus-visible/control:block" />
      </span>
      {artwork}
    </button>
  );
}
