import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Loader2, Play } from "lucide-react";
import { memo, useMemo, useState } from "react";
import type { MixSummary, QueueSource } from "@/api/types";
import { AlbumArt } from "@/components/ui/artwork";
import { mixDetailQueryOptions, useMixHoverPrefetch } from "@/lib/prefetch";

interface MixCardProps {
  mix: MixSummary;
  /** Navigate to the mix's page. */
  onOpenMix: (mix: MixSummary) => void;
  /** Enqueue the mix's materialized tracks. */
  onPlay?: (source: QueueSource, startIndex?: number) => void;
}

/** How many featured artists the meta line names before collapsing the rest. */
const FEATURING_PREVIEW = 3;

/**
 * Mix shelf card, styled like a playlist card: square artwork with the floating
 * hover Play button, artist name beneath, and a meta line naming the artists
 * actually in the mix (from the materialized tracklist).
 */
export const MixCard = memo(function MixCard({ mix, onOpenMix, onPlay }: MixCardProps) {
  const queryClient = useQueryClient();
  const [playing, setPlaying] = useState(false);
  const hoverPrefetch = useMixHoverPrefetch(mix.id);
  // Same cache entry the play button and the mix page use; mounting the card
  // also warms it, so the featuring line fills in without an extra click.
  const detailQuery = useQuery(mixDetailQueryOptions(mix.id));

  const featuring = useMemo(() => {
    const tracks = detailQuery.data?.tracks ?? [];
    const seen = new Set<string>();
    const names: string[] = [];
    for (const t of tracks) {
      const name = (t.artist || "").trim();
      if (!name || seen.has(name.toLowerCase())) continue;
      seen.add(name.toLowerCase());
      names.push(name);
    }
    return names;
  }, [detailQuery.data]);

  const moreCount = Math.max(0, featuring.length - FEATURING_PREVIEW);
  const meta =
    featuring.length > 0
      ? `Featuring ${featuring.slice(0, FEATURING_PREVIEW).join(", ")}${
          moreCount > 0 ? ` +${moreCount} more` : ""
        }`
      : mixLabel(mix);

  const playMix = async (e: React.MouseEvent) => {
    e.stopPropagation();
    if (!onPlay || playing) return;
    setPlaying(true);
    try {
      const detail = await queryClient.ensureQueryData(mixDetailQueryOptions(mix.id));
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
    <div className="group flex flex-col gap-2.5" {...hoverPrefetch}>
      <div className="relative aspect-square w-full overflow-hidden rounded-xl ring-1 ring-white/[0.08] bg-zinc-900">
        <button
          type="button"
          onClick={() => onOpenMix(mix)}
          className="block h-full w-full cursor-pointer text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/60"
          aria-label={`Open ${mixLabel(mix)} by ${mix.artistName}`}
        >
          <AlbumArt
            artworkUrl={mix.artworkUrl}
            alt={mix.artistName}
            size="lg"
            className="h-full w-full transition-transform duration-300 group-hover:scale-[1.03]"
          />
        </button>
        {onPlay && (
          <button
            type="button"
            aria-label={`Play ${mixLabel(mix)}`}
            onClick={(e) => void playMix(e)}
            className="absolute bottom-2.5 right-2.5 flex h-10 w-10 items-center justify-center rounded-full bg-white text-black shadow-lg opacity-0 translate-y-1 transition-all duration-150 group-hover:opacity-100 group-hover:translate-y-0 hover:scale-105 active:scale-95 cursor-pointer"
          >
            {playing ? (
              <Loader2 className="h-4 w-4 animate-spin" />
            ) : (
              <Play className="h-4 w-4 fill-current ml-0.5" />
            )}
          </button>
        )}
      </div>

      <div className="min-w-0 text-left">
        <button
          type="button"
          onClick={() => onOpenMix(mix)}
          className="block min-w-0 max-w-full cursor-pointer text-left"
        >
          <div className="truncate text-sm font-medium text-foreground group-hover:text-white">
            {mix.artistName}
          </div>
          <div className="truncate text-xs text-muted-foreground">{meta}</div>
        </button>
      </div>
    </div>
  );
});

/** Display label for a mix: generators name their shelf; ids stay machine-shaped. */
export function mixLabel(mix: MixSummary): string {
  return mix.source === "daily" ? `Daily mix ${mix.mixNumber}` : `Mix ${mix.mixNumber}`;
}

