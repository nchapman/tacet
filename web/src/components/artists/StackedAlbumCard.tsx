import { ListPlus, Play, SkipForward } from "lucide-react";
import { fmtAlbumQuality, fmtCount, isHiRes } from "@/api/format";
import type { Album, QueuePosition, QueueSource, RadioSeedKind } from "@/api/types";
import { RadioIconButton } from "@/components/RadioButton";
import { AlbumArt } from "@/components/ui/artwork";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Tip } from "@/components/ui/tooltip";
import { useAlbumHoverPrefetch } from "@/lib/prefetch";

interface StackedAlbumCardProps {
  album: Album;
  onOpenAlbum: (album: Album) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onAdd: (source: QueueSource, position?: QueuePosition) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string) => void;
  radioLoadingKey?: string | null;
}

export function StackedAlbumCard({
  album: alb,
  onOpenAlbum,
  onPlay,
  onAdd,
  onStartRadio,
  radioLoadingKey,
}: StackedAlbumCardProps) {
  const hoverPrefetch = useAlbumHoverPrefetch(alb);
  const qLabel = fmtAlbumQuality(alb);
  const hiRes = isHiRes(alb.maxBitDepth, alb.maxSampleRate);
  const isDSD =
    alb.primaryFormat?.toUpperCase() === "DSF" ||
    alb.primaryFormat?.toUpperCase().startsWith("DSD") ||
    (alb.maxBitDepth === 1 && (alb.maxSampleRate ?? 0) >= 2_000_000);
  const hiResLabel = isDSD ? "DSD" : hiRes ? "HI-RES" : "";

  return (
    <div
      {...hoverPrefetch}
      onClick={() => onOpenAlbum(alb)}
      className="group flex flex-col sm:flex-row sm:items-center gap-4 sm:gap-5 rounded-2xl border border-white/[0.07] bg-white/[0.025] p-3.5 sm:p-4 transition-all hover:border-white/[0.14] hover:bg-white/[0.045] cursor-pointer"
    >
      <div className="relative h-28 w-28 sm:h-32 sm:w-32 shrink-0 overflow-hidden rounded-xl shadow-lg ring-1 ring-white/10 self-start">
        <AlbumArt
          artworkUrl={alb.artworkUrl}
          alt={alb.title}
          className="h-full w-full transition-transform duration-300 group-hover:scale-[1.04]"
        />
        {hiResLabel && (
          <span
            title={qLabel}
            className="pointer-events-none absolute bottom-2 right-2 rounded-md bg-black/60 px-1.5 py-0.5 text-[9px] font-semibold tracking-[0.06em] text-[#dfc07b] backdrop-blur-md border border-white/[0.12]"
          >
            {hiResLabel}
          </span>
        )}
      </div>

      <div className="min-w-0 flex-1 space-y-2">
        <div className="flex flex-wrap items-center gap-2 text-xs font-mono text-muted-foreground">
          {alb.year ? <span>{alb.year}</span> : null}
          {qLabel && (
            <span className="inline-flex items-center gap-1.5">
              {alb.year ? <span className="text-white/20">·</span> : null}
              <span>{qLabel}</span>
            </span>
          )}
          {(alb.versionCount ?? 1) > 1 && (
            <Badge variant="muted" className="text-[10.5px]">
              {fmtCount(alb.versionCount)} versions
            </Badge>
          )}
        </div>

        <button
          type="button"
          onClick={(e) => {
            e.stopPropagation();
            onOpenAlbum(alb);
          }}
          className="block text-left cursor-pointer"
        >
          <h3 className="text-lg sm:text-xl font-semibold tracking-tight text-white group-hover:underline">
            {alb.title}
          </h3>
          <p className="text-xs text-muted-foreground mt-0.5">
            {fmtCount(alb.trackCount)} {alb.trackCount === 1 ? "track" : "tracks"}
            {alb.genre ? ` · ${alb.genre}` : ""}
            {alb.playCount ? ` · ${fmtCount(alb.playCount)} plays` : ""}
          </p>
        </button>

        <div className="flex flex-wrap items-center gap-1.5 pt-1">
          <Button
            type="button"
            size="sm"
            className="h-8 rounded-full bg-white px-3.5 text-xs font-semibold text-black hover:bg-white/90"
            onClick={(e) => {
              e.stopPropagation();
              onPlay({ type: "album", albumId: alb.id }, 0);
            }}
          >
            <Play className="h-3.5 w-3.5 fill-current" />
            Play
          </Button>
          <Tip label="Play Next">
            <Button
              type="button"
              variant="secondary"
              size="icon"
              aria-label={`Play ${alb.title} next`}
              className="h-8 w-8 rounded-full"
              onClick={(e) => {
                e.stopPropagation();
                onAdd({ type: "album", albumId: alb.id }, "next");
              }}
            >
              <SkipForward className="h-3.5 w-3.5" />
            </Button>
          </Tip>
          <Tip label="Add to Queue">
            <Button
              type="button"
              variant="secondary"
              size="icon"
              aria-label={`Add ${alb.title} to queue`}
              className="h-8 w-8 rounded-full"
              onClick={(e) => {
                e.stopPropagation();
                onAdd({ type: "album", albumId: alb.id }, "end");
              }}
            >
              <ListPlus className="h-3.5 w-3.5" />
            </Button>
          </Tip>
          <RadioIconButton
            kind="album"
            seedId={alb.id}
            label={`Start Album Radio from ${alb.title}`}
            onStartRadio={onStartRadio}
            radioLoadingKey={radioLoadingKey}
            variant="circle"
            size="sm"
            stopPropagation
          />
        </div>
      </div>
    </div>
  );
}
