import { ListPlus, SkipForward } from "lucide-react";
import type { RadioSeedKind } from "@/api/types";
import { RadioIconButton } from "@/components/RadioButton";
import { cn } from "@/lib/utils";

interface TrackRowActionsProps {
  trackId: string;
  trackTitle: string;
  onPlayNext: () => void;
  onAddToQueue: () => void;
  onStartRadio?: (kind: RadioSeedKind, id: string) => void;
  radioLoadingKey?: string | null;
  /** Breakpoint at which actions hide until row hover (`group-hover:opacity-100`). */
  hoverReveal?: "none" | "always" | "sm" | "md";
  stopPropagation?: boolean;
  addToQueueTitle?: string;
  className?: string;
}

/**
 * Shared hover-reveal action cluster (Start Radio, Play Next, Add to Queue) used by track rows
 * across Album, Artist Popular Tracks, Songs, and Search views.
 */
export function TrackRowActions({
  trackId,
  trackTitle,
  onPlayNext,
  onAddToQueue,
  onStartRadio,
  radioLoadingKey,
  hoverReveal = "sm",
  stopPropagation = false,
  addToQueueTitle = "Add to Queue",
  className,
}: TrackRowActionsProps) {
  const revealClass =
    hoverReveal === "always"
      ? "opacity-0 group-hover:opacity-100"
      : hoverReveal === "sm"
        ? "sm:opacity-0 sm:group-hover:opacity-100"
        : hoverReveal === "md"
          ? "md:opacity-0 md:group-hover:opacity-100"
          : "";

  const radioReveal: "none" | "sm" | "md" =
    hoverReveal === "sm" || hoverReveal === "md" ? hoverReveal : "none";

  return (
    <div className={cn("flex items-center justify-end gap-0.5", className)}>
      {onStartRadio && (
        <RadioIconButton
          kind="track"
          seedId={trackId}
          label={`Start Radio from ${trackTitle}`}
          onStartRadio={onStartRadio}
          radioLoadingKey={radioLoadingKey}
          hoverReveal={radioReveal}
          stopPropagation={stopPropagation}
        />
      )}
      <button
        type="button"
        title="Play Next"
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
      <button
        type="button"
        title={addToQueueTitle}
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
    </div>
  );
}
