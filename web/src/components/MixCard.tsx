import { useQueryClient } from "@tanstack/react-query";
import { Loader2, Play, Radio } from "lucide-react";
import { memo, useState } from "react";
import { tacetClient } from "@/api/client";
import type { MixSummary, QueueSource } from "@/api/types";
import { AlbumArt } from "@/components/ui/artwork";
import { queryKeys } from "@/lib/query";
import { cn } from "@/lib/utils";

interface MixCardProps {
  mix: MixSummary;
  /** Navigate to the mix's page. */
  onOpenMix: (mix: MixSummary) => void;
  /** Enqueue the mix's materialized tracks. */
  onPlay?: (source: QueueSource, startIndex?: number) => void;
}

/**
 * Mix shelf card: artist artwork, mix label, and a Spotify-style hover Play button.
 * Clicking the card opens the mix page; the hover button plays the mix's materialized
 * tracklist directly (fetching it first if needed).
 */
export const MixCard = memo(function MixCard({ mix, onOpenMix, onPlay }: MixCardProps) {
  const queryClient = useQueryClient();
  const [playing, setPlaying] = useState(false);

  const playMix = async (e: React.MouseEvent) => {
    e.stopPropagation();
    if (!onPlay || playing) return;
    setPlaying(true);
    try {
      const detail = await queryClient.ensureQueryData({
        queryKey: queryKeys.mixes.detail(mix.id),
        queryFn: ({ signal }) => tacetClient.getMix(mix.id, { signal }),
      });
      if (detail.tracks.length > 0) {
        onPlay(
          { type: "tracks", trackIds: detail.tracks.map((t) => t.id) },
          0,
        );
      }
    } catch {
      // Playback couldn't start; open the mix page instead, where the fetch
      // error (if any) is surfaced inline.
      onOpenMix(mix);
    } finally {
      setPlaying(false);
    }
  };

  return (
    <button
      type="button"
      onClick={() => onOpenMix(mix)}
      className={cn(
        "group flex items-center gap-4 rounded-2xl border border-white/[0.07] bg-white/[0.03] p-4 text-left transition",
        "hover:bg-white/[0.06] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-white/40",
      )}
    >
      <div className="relative h-20 w-20 shrink-0 overflow-hidden rounded-lg">
        <AlbumArt artworkUrl={mix.artworkUrl} alt={mix.artistName} size="lg" className="h-full w-full" />
        {onPlay && (
          <span
            role="button"
            aria-label={`Play ${mixLabel(mix)}`}
            tabIndex={0}
            onClick={playMix}
            onKeyDown={(e) => {
              if (e.key === "Enter" || e.key === " ") {
                e.preventDefault();
                e.stopPropagation();
                void playMix(e as unknown as React.MouseEvent);
              }
            }}
            className="absolute inset-0 flex items-center justify-center bg-black/0 text-transparent transition group-hover:bg-black/40 group-hover:text-white"
          >
            {playing ? <Loader2 className="h-6 w-6 animate-spin" /> : <Play className="h-6 w-6 fill-white" />}
          </span>
        )}
      </div>
      <div className="min-w-0">
        <p className="flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wider text-emerald-400">
          <Radio className="h-3 w-3" />
          {mixLabel(mix)}
        </p>
        <p className="truncate text-sm font-semibold text-white">{mix.artistName}</p>
      </div>
    </button>
  );
});

/** Display label for a mix: generators name their shelf; ids stay machine-shaped. */
export function mixLabel(mix: MixSummary): string {
  return mix.source === "daily" ? `Daily mix ${mix.mixNumber}` : `Mix ${mix.mixNumber}`;
}