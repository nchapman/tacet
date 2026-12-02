import {
  Loader2,
  Pause,
  Play,
  Repeat,
  Repeat1,
  Shuffle,
  SkipBack,
  SkipForward,
  Volume2,
  VolumeX,
} from "lucide-react";
import type { RepeatMode, TransportAction, ZoneSnapshot } from "@/api/types";
import { Button } from "@/components/ui/button";
import { Slider } from "@/components/ui/slider";
import { Tip } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";

/** Shared playback flags derived from a `ZoneSnapshot`. */
export function getZonePlaybackFlags(zone: ZoneSnapshot | null) {
  const track = zone?.currentTrack ?? null;
  const playing = zone?.state === "playing";
  const buffering = zone?.state === "buffering";
  const hasZone = zone !== null;
  const hasPlayable =
    hasZone &&
    Boolean(track || (zone?.queue?.length ?? 0) > 0 || playing || buffering || zone?.state === "paused");
  const shuffle = Boolean(zone?.shuffle);
  const repeat: RepeatMode = zone?.repeat ?? "off";
  return { track, playing, buffering, hasZone, hasPlayable, shuffle, repeat };
}

interface TransportButtonsProps {
  shuffle: boolean;
  repeat: RepeatMode;
  playing: boolean;
  buffering: boolean;
  hasZone: boolean;
  hasPlayable: boolean;
  size: "sm" | "lg";
  onTransport: (action: TransportAction) => void;
  onShuffle: (enabled: boolean) => void;
  onRepeat: (mode: RepeatMode) => void;
  className?: string;
}

/**
 * Shared 5-button transport cluster (Shuffle, Previous, Play/Pause, Next, Repeat)
 * used by both the desktop `PlayerBar` (`size="sm"`) and `NowPlayingOverlay` (`size="lg"`).
 */
export function TransportButtons({
  shuffle,
  repeat,
  playing,
  buffering,
  hasZone,
  hasPlayable,
  size,
  onTransport,
  onShuffle,
  onRepeat,
  className,
}: TransportButtonsProps) {
  const nextRepeatMode: RepeatMode = repeat === "off" ? "all" : repeat === "all" ? "one" : "off";
  const repeatLabel =
    repeat === "one"
      ? "Repeat One (click to turn off)"
      : repeat === "all"
        ? "Repeat All (click for Repeat One)"
        : "Repeat Off (click for Repeat All)";

  const isLarge = size === "lg";
  const toggleBtnSize = isLarge ? "icon" : "icon-sm";
  const toggleClass = isLarge ? "h-11 w-11 lg:h-10 lg:w-10 rounded-full" : "";
  const toggleIconClass = isLarge ? "h-5 w-5 lg:h-4 lg:w-4" : "h-3.5 w-3.5";
  const skipClass = isLarge ? "h-12 w-12 lg:h-11 lg:w-11 rounded-full text-foreground/90 hover:text-white" : "";
  const skipIconClass = isLarge ? "h-6 w-6 lg:h-5 lg:w-5 fill-current" : "h-4 w-4 fill-current";
  const dotOffset = isLarge ? "bottom-1" : "bottom-0.5";

  return (
    <div
      className={cn(
        "flex items-center",
        isLarge ? "w-full justify-between lg:justify-center lg:gap-5 px-1" : "gap-2",
        className,
      )}
    >
      <Button
        type="button"
        variant="ghost"
        size={toggleBtnSize}
        disabled={!hasZone}
        onClick={() => onShuffle(!shuffle)}
        aria-label={shuffle ? "Disable shuffle" : "Enable shuffle"}
        aria-pressed={shuffle}
        title={shuffle ? "Shuffle On" : "Shuffle Off"}
        className={cn(
          "relative",
          toggleClass,
          shuffle
            ? "text-emerald-400 hover:text-emerald-300"
            : isLarge
              ? "text-muted-foreground hover:text-white"
              : "text-muted-foreground hover:text-foreground",
        )}
      >
        <Shuffle className={toggleIconClass} />
        {shuffle && <span className={cn("absolute h-1 w-1 rounded-full bg-emerald-400", dotOffset)} />}
      </Button>

      <Button
        type="button"
        variant="ghost"
        size={toggleBtnSize}
        disabled={!hasPlayable}
        onClick={() => onTransport("prev")}
        aria-label="Previous"
        className={skipClass}
      >
        <SkipBack className={skipIconClass} />
      </Button>

      <button
        type="button"
        disabled={!hasPlayable}
        onClick={() => onTransport(playing || buffering ? "pause" : "play")}
        aria-label={buffering ? "Buffering — click to pause" : playing ? "Pause" : "Play"}
        className={cn(
          "flex items-center justify-center rounded-full bg-white text-black transition-transform hover:scale-105 active:scale-95 disabled:opacity-40 disabled:cursor-not-allowed disabled:hover:scale-100 cursor-pointer",
          isLarge ? "h-16 w-16 lg:h-14 lg:w-14 shadow-2xl" : "h-9 w-9 shadow-md",
        )}
      >
        {buffering ? (
          <Loader2 className={cn("animate-spin", isLarge ? "h-7 w-7 lg:h-6 lg:w-6" : "h-4 w-4")} />
        ) : playing ? (
          <Pause className={cn("fill-current", isLarge ? "h-7 w-7 lg:h-6 lg:w-6" : "h-4 w-4")} />
        ) : (
          <Play
            className={cn(
              "fill-current",
              isLarge ? "h-7 w-7 lg:h-6 lg:w-6 translate-x-0.5" : "h-4 w-4 translate-x-[1px]",
            )}
          />
        )}
      </button>

      <Button
        type="button"
        variant="ghost"
        size={toggleBtnSize}
        disabled={!hasPlayable}
        onClick={() => onTransport("next")}
        aria-label="Next"
        className={skipClass}
      >
        <SkipForward className={skipIconClass} />
      </Button>

      <Button
        type="button"
        variant="ghost"
        size={toggleBtnSize}
        disabled={!hasZone}
        onClick={() => onRepeat(nextRepeatMode)}
        aria-label={repeatLabel}
        aria-pressed={repeat !== "off"}
        title={repeatLabel}
        className={cn(
          "relative",
          toggleClass,
          repeat !== "off"
            ? "text-emerald-400 hover:text-emerald-300"
            : isLarge
              ? "text-muted-foreground hover:text-white"
              : "text-muted-foreground hover:text-foreground",
        )}
      >
        {repeat === "one" ? <Repeat1 className={toggleIconClass} /> : <Repeat className={toggleIconClass} />}
        {repeat !== "off" && <span className={cn("absolute h-1 w-1 rounded-full bg-emerald-400", dotOffset)} />}
      </Button>
    </div>
  );
}

interface VolumeControlProps {
  shownVol: number;
  muted: boolean;
  hasZone: boolean;
  onVolDraft: (vol: number | null) => void;
  onVolume: (vol: number) => void;
  onMute: (muted: boolean) => void;
  buttonClassName?: string;
  sliderClassName?: string;
}

/** Shared mute toggle + volume slider used by `PlayerBar` and `NowPlayingOverlay`. */
export function VolumeControl({
  shownVol,
  muted,
  hasZone,
  onVolDraft,
  onVolume,
  onMute,
  buttonClassName,
  sliderClassName = "w-24",
}: VolumeControlProps) {
  return (
    <>
      <Tip label={muted ? "Unmute" : "Mute"}>
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          disabled={!hasZone}
          onClick={() => onMute(!muted)}
          aria-label={muted ? "Unmute" : "Mute"}
          className={buttonClassName}
        >
          {muted || shownVol === 0 ? <VolumeX className="h-4 w-4" /> : <Volume2 className="h-4 w-4" />}
        </Button>
      </Tip>
      <Slider
        aria-label="Volume"
        min={0}
        max={100}
        step={1}
        value={[muted ? 0 : shownVol]}
        disabled={!hasZone}
        onValueChange={([v]) => onVolDraft(v)}
        onValueCommit={([v]) => {
          onVolume(v);
          onVolDraft(null);
        }}
        className={sliderClassName}
      />
    </>
  );
}
