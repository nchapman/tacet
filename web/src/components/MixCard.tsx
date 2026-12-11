import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Loader2, Play, Radio } from "lucide-react";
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
 * Compact mix row: artwork, mix label, artist, and the artists actually in the
 * mix. Two hover targets, matching album cards: clicking art/text opens the mix
 * page; a small white Play circle fades in over the art and plays the tracklist.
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
  const featuringLine =
    featuring.length > 0
      ? `Featuring ${featuring.slice(0, FEATURING_PREVIEW).join(", ")}${
          moreCount > 0 ? ` +${moreCount} more` : ""
        }`
      : null;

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
    <div
      className="group flex items-center gap-4 rounded-2xl border border-white/[0.07] bg-white/[0.03] p-4 transition-colors hover:bg-white/[0.06]"
      {...hoverPrefetch}
    >
      <div className="relative aspect-square w-[32%] max-w-32 shrink-0">
        <button
          type="button"
          onClick={() => onOpenMix(mix)}
          aria-label={`Open ${mixLabel(mix)} by ${mix.artistName}`}
          className="block h-full w-full cursor-pointer overflow-hidden rounded-lg ring-1 ring-white/[0.08]"
        >
          <AlbumArt artworkUrl={mix.artworkUrl} alt={mix.artistName} size="lg" className="h-full w-full" />
        </button>
        {onPlay && (
          <button
            type="button"
            aria-label={`Play ${mixLabel(mix)}`}
            onClick={(e) => void playMix(e)}
            className="absolute bottom-1.5 right-1.5 flex h-8 w-8 items-center justify-center rounded-full bg-white text-black shadow-lg opacity-0 translate-y-1 transition-all duration-150 group-hover:opacity-100 group-hover:translate-y-0 focus-visible:opacity-100 focus-visible:translate-y-0 hover:scale-105 active:scale-95 cursor-pointer"
          >
            {playing ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <Play className="h-3.5 w-3.5 fill-current ml-0.5" />
            )}
          </button>
        )}
      </div>

      <button
        type="button"
        onClick={() => onOpenMix(mix)}
        className="min-w-0 flex-1 cursor-pointer text-left"
      >
        <p className="flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wider text-emerald-400">
          <Radio className="h-3 w-3" />
          {mixLabel(mix)}
        </p>
        <p className="mt-1 truncate text-lg font-semibold leading-tight text-white">{mix.artistName}</p>
        <p className="mt-1 line-clamp-2 text-sm leading-snug text-muted-foreground">
          {featuringLine ?? (detailQuery.isPending ? "Building tracklist…" : "")}
        </p>
      </button>
    </div>
  );
});

/** Display label for a mix: generators name their shelf; ids stay machine-shaped. */
export function mixLabel(mix: Pick<MixSummary, "source" | "mixNumber">): string {
  if (mix.source === "daily") return `Daily mix ${mix.mixNumber}`;
  return mix.mixNumber > 0 ? `Mix ${mix.mixNumber}` : "Mix";
}