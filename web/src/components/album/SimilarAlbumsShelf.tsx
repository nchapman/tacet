import { tacetClient } from "@/api/client";
import type { QueueSource, RadioSeedKind, RadioStartOptions } from "@/api/types";
import { AlbumCard } from "@/components/AlbumCard";
import { RadioIconButton } from "@/components/RadioButton";
import { SimilarModeSelect } from "@/components/SimilarModeSelect";
import { QOBUZ_ALBUM_GC_TIME_MS, QOBUZ_ALBUM_STALE_TIME_MS, queryKeys } from "@/lib/query";
import { useSimilarQuery } from "@/hooks/useSimilarQuery";
import { cn } from "@/lib/utils";

interface SimilarAlbumsShelfProps {
  albumId: string;
  onOpenAlbum: (albumId: string) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string, options?: RadioStartOptions) => void;
  radioLoadingKey?: string | null;
}

export function SimilarAlbumsShelf({
  albumId,
  onOpenAlbum,
  onPlay,
  onStartRadio,
  radioLoadingKey,
}: SimilarAlbumsShelfProps) {
  const {
    query: similarQuery,
    effectiveMode: effectiveSimilarMode,
    setMode: setSimilarMode,
    availableModes: availableSimilarModes,
    isDefaultMode: isDefaultSimilarMode,
  } = useSimilarQuery({
    seedKey: albumId,
    queryKeyForMode: (mode) => queryKeys.discover.similarAlbums(albumId, mode),
    queryFn: (mode, signal) => tacetClient.getSimilarAlbums(albumId, 12, { signal }, mode),
    enabled: Boolean(albumId),
    staleTime: QOBUZ_ALBUM_STALE_TIME_MS,
    gcTime: QOBUZ_ALBUM_GC_TIME_MS,
    matchesPlaceholderSeed: (prevKey) => prevKey[2] === albumId,
  });

  const similarAlbums = (similarQuery.data?.items ?? [])
    .filter((a) => a.id !== albumId)
    .slice(0, 6);

  if (similarAlbums.length === 0 && !similarQuery.isPending && isDefaultSimilarMode) {
    return null;
  }

  return (
    <section aria-label="Suggested Albums" className="mt-12 border-t border-white/[0.08] pt-8 space-y-4">
      <div className="flex items-center justify-between gap-3">
        <div className="flex items-center gap-1.5">
          <h2 className="text-base font-semibold tracking-tight text-white">Suggested Albums</h2>
          {similarAlbums.length > 0 && (
            <RadioIconButton
              kind="album"
              seedId={albumId}
              label="Start Album Radio from Suggested Albums"
              title="Start Album Radio from Suggested Albums"
              onStartRadio={onStartRadio}
              radioOptions={{
                candidateAlbumIds: similarAlbums.map((a) => a.id),
                keySuffix: "suggested",
              }}
              radioLoadingKey={radioLoadingKey}
            />
          )}
        </div>
        <SimilarModeSelect
          mode={effectiveSimilarMode}
          availableModes={availableSimilarModes}
          onChange={setSimilarMode}
        />
      </div>
      {similarAlbums.length > 0 ? (
        <div
          className={cn(
            "grid grid-cols-2 sm:grid-cols-3 md:grid-cols-6 gap-x-4 gap-y-6 transition-opacity duration-150",
            similarQuery.isPlaceholderData && "opacity-60",
          )}
        >
          {similarAlbums.map((sim) => (
            <AlbumCard
              key={sim.id}
              album={sim}
              showInLibraryBadge
              onOpen={(a) => onOpenAlbum(a.id)}
              onPlay={onPlay}
            />
          ))}
        </div>
      ) : similarQuery.isPending ? (
        <div className="grid grid-cols-2 sm:grid-cols-3 md:grid-cols-6 gap-x-4 gap-y-6">
          {Array.from({ length: 6 }).map((_, i) => (
            <div key={i} className="space-y-2 animate-pulse">
              <div className="aspect-square rounded-md bg-white/[0.06]" />
              <div className="h-3.5 w-3/4 rounded bg-white/[0.06]" />
              <div className="h-3 w-1/2 rounded bg-white/[0.04]" />
            </div>
          ))}
        </div>
      ) : (
        <p className="text-xs text-muted-foreground">No suggested albums found for this source.</p>
      )}
    </section>
  );
}
