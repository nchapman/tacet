import { memo } from "react";
import type { RadioSeedKind, RadioStartOptions, SimilarMode, UnifiedArtistItem } from "@/api/types";
import { RadioIconButton } from "@/components/RadioButton";
import { SimilarModeSelect } from "@/components/SimilarModeSelect";
import { AlbumArt } from "@/components/ui/artwork";
import { useArtistHoverPrefetch } from "@/lib/prefetch";
import { cn } from "@/lib/utils";

interface SimilarArtistsShelfProps {
  artistSeedId: string;
  similarArtists: UnifiedArtistItem[];
  isPending: boolean;
  isPlaceholderData: boolean;
  ready: boolean;
  effectiveMode: SimilarMode;
  availableModes?: SimilarMode[];
  isBlendedMode: boolean;
  onModeChange: (mode: SimilarMode) => void;
  onSelectArtist?: (artistName: string, qobuzArtistId?: number) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string, options?: RadioStartOptions) => void;
  radioLoadingKey?: string | null;
}

export function SimilarArtistsShelf({
  artistSeedId,
  similarArtists,
  isPending,
  isPlaceholderData,
  ready,
  effectiveMode,
  availableModes,
  isBlendedMode,
  onModeChange,
  onSelectArtist,
  onStartRadio,
  radioLoadingKey,
}: SimilarArtistsShelfProps) {
  if (similarArtists.length === 0 && !(isPending && ready) && isBlendedMode) {
    return null;
  }

  return (
    <section aria-label="Suggested Artists" className="mt-10 border-t border-white/[0.08] pt-6 space-y-4">
      <div className="flex items-center justify-between gap-3">
        <div className="flex items-center gap-1.5">
          <h3 className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
            Suggested Artists
          </h3>
          {similarArtists.length > 0 && (
            <RadioIconButton
              kind="artist"
              seedId={artistSeedId}
              label="Start Artist Radio from Suggested Artists"
              title="Start Artist Radio from Suggested Artists"
              onStartRadio={onStartRadio}
              radioOptions={{
                candidateArtistIds: similarArtists.map((a) => (a.qobuzId ? `qobuz:${a.qobuzId}` : a.name)),
                keySuffix: "suggested",
              }}
              radioLoadingKey={radioLoadingKey}
            />
          )}
        </div>
        <SimilarModeSelect
          mode={effectiveMode}
          availableModes={availableModes}
          onChange={onModeChange}
        />
      </div>
      {similarArtists.length > 0 ? (
        <div
          className={cn(
            "grid grid-cols-2 sm:grid-cols-3 md:grid-cols-5 gap-3 transition-opacity duration-150",
            isPlaceholderData && "opacity-60",
          )}
        >
          {similarArtists.map((sim) => (
            <SimilarArtistCard
              key={sim.qobuzId ? `q:${sim.qobuzId}` : sim.name}
              id={sim.qobuzId}
              name={sim.name}
              artworkUrl={sim.artworkUrl}
              onSelect={onSelectArtist}
            />
          ))}
        </div>
      ) : isPending ? (
        <div className="grid grid-cols-2 sm:grid-cols-3 md:grid-cols-5 gap-3">
          {Array.from({ length: 5 }).map((_, i) => (
            <div key={i} className="flex flex-col items-center gap-2 p-2 animate-pulse">
              <div className="h-20 w-20 rounded-full bg-white/[0.06]" />
              <div className="h-3 w-20 rounded bg-white/[0.06]" />
            </div>
          ))}
        </div>
      ) : (
        <p className="text-xs text-muted-foreground">No suggested artists found for this source.</p>
      )}
    </section>
  );
}

const SimilarArtistCard = memo(function SimilarArtistCard({
  id,
  name,
  artworkUrl,
  onSelect,
}: {
  id?: number;
  name: string;
  artworkUrl?: string;
  onSelect?: (artistName: string, qobuzArtistId?: number) => void;
}) {
  const hoverPrefetch = useArtistHoverPrefetch(name, id);
  return (
    <button
      type="button"
      {...hoverPrefetch}
      onClick={() => onSelect?.(name, id)}
      className="group flex flex-col items-center gap-2 rounded-xl border border-white/[0.06] bg-white/[0.025] p-3 text-center transition-colors hover:border-white/[0.14] hover:bg-white/[0.05] cursor-pointer"
    >
      <AlbumArt
        artworkUrl={artworkUrl}
        alt={name}
        className="h-16 w-16 rounded-full ring-1 ring-white/10"
      />
      <div className="w-full truncate text-xs font-medium text-foreground group-hover:text-white">
        {name}
      </div>
    </button>
  );
});
