import { Disc3, ListPlus, Play, SkipForward, UserRound } from "lucide-react";
import { fmtAlbumQuality, fmtCount, fmtDuration, fmtQuality, isHiRes } from "@/api/format";
import type {
  Album,
  ArtistSummary,
  LibrarySearchResult,
  QueuePosition,
  QueueSource,
  RadioSeedKind,
  Track,
} from "@/api/types";
import { PlaylistArtwork } from "@/components/playlists/PlaylistArtwork";
import { RadioIconButton } from "@/components/RadioButton";
import { TrackRowActions } from "@/components/TrackRowActions";
import { AlbumArt } from "@/components/ui/artwork";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ExplicitBadge } from "@/components/ui/ExplicitBadge";
import { Tip } from "@/components/ui/tooltip";
import {
  useAlbumHoverPrefetch,
  useArtistHoverPrefetch,
  usePlaylistHoverPrefetch,
} from "@/lib/prefetch";
import { cn } from "@/lib/utils";

export function TopResultCard({
  result,
  onOpenAlbum,
  onOpenAlbumId,
  onOpenArtist,
  onPlay,
  onAdd,
  onStartRadio,
  radioLoadingKey,
}: {
  result: NonNullable<LibrarySearchResult["topResult"]>;
  onOpenAlbum: (album: Album) => void;
  onOpenAlbumId?: (albumId: string) => void;
  onOpenArtist: (name: string) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onAdd: (source: QueueSource, position?: QueuePosition) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string) => void;
  radioLoadingKey?: string | null;
}) {
  const artistName =
    result.type === "artist"
      ? result.artist?.name
      : result.type === "album"
        ? result.album?.artist
        : result.type === "track"
          ? result.track?.albumArtist || result.track?.artist
          : undefined;
  const artistPrefetch = useArtistHoverPrefetch(artistName);
  const albumPrefetch = useAlbumHoverPrefetch(
    result.type === "album" ? result.album : result.type === "track" ? result.track?.albumId : undefined,
  );

  if (result.type === "artist" && result.artist) {
    const a: ArtistSummary = result.artist;
    return (
      <div
        role="button"
        tabIndex={0}
        {...artistPrefetch}
        onClick={() => onOpenArtist(a.name)}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            onOpenArtist(a.name);
          }
        }}
        className="group relative flex h-[216px] flex-col justify-between rounded-2xl border border-white/[0.08] bg-white/[0.04] p-5 transition-colors hover:bg-white/[0.07] cursor-pointer"
      >
        <div className="flex items-start justify-between gap-3">
          <div className="h-20 w-20 overflow-hidden rounded-full border border-white/10 bg-white/[0.06] shadow-lg">
            {a.artworkUrl ? (
              <AlbumArt artworkUrl={a.artworkUrl} alt={a.name} className="h-full w-full" />
            ) : (
              <div className="flex h-full w-full items-center justify-center text-muted-foreground">
                <UserRound className="h-8 w-8" />
              </div>
            )}
          </div>
          <RadioIconButton
            kind="artist"
            seedId={a.name}
            label={`Start Artist Radio from ${a.name}`}
            onStartRadio={onStartRadio}
            radioLoadingKey={radioLoadingKey}
            variant="circle"
            size="md"
            stopPropagation
          />
        </div>
        <div className="min-w-0">
          <div className="truncate text-2xl font-bold tracking-tight text-white">{a.name}</div>
          <div className="mt-1 flex items-center gap-2 text-xs text-muted-foreground">
            <Badge variant="muted" className="text-[10px]">
              Artist
            </Badge>
            <span>
              {fmtCount(a.albumCount)} {a.albumCount === 1 ? "album" : "albums"} · {fmtCount(a.trackCount)} tracks
            </span>
          </div>
        </div>
      </div>
    );
  }

  if (result.type === "album" && result.album) {
    const alb = result.album;
    const qLabel = fmtAlbumQuality(alb);
    const hiRes = isHiRes(alb.maxBitDepth, alb.maxSampleRate);
    const isDSD =
      alb.primaryFormat?.toUpperCase() === "DSF" ||
      alb.primaryFormat?.toUpperCase().startsWith("DSD") ||
      (alb.maxBitDepth === 1 && (alb.maxSampleRate ?? 0) >= 2_000_000);
    const hiResLabel = isDSD ? "DSD" : hiRes ? "HI-RES" : "";
    return (
      <div
        role="button"
        tabIndex={0}
        {...albumPrefetch}
        onClick={() => onOpenAlbum(alb)}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            onOpenAlbum(alb);
          }
        }}
        className="group relative flex h-[216px] flex-col justify-between rounded-2xl border border-white/[0.08] bg-white/[0.04] p-5 transition-colors hover:bg-white/[0.07] cursor-pointer"
      >
        <div className="flex items-start justify-between gap-3">
          <div className="relative h-20 w-20 shrink-0 overflow-hidden rounded-xl shadow-lg">
            <AlbumArt artworkUrl={alb.artworkUrl} alt={alb.title} className="h-full w-full" />
            {hiResLabel && (
              <span
                title={qLabel}
                className="pointer-events-none absolute bottom-1.5 right-1.5 rounded-md bg-black/60 px-1.5 py-0.5 text-[8.5px] font-semibold tracking-[0.06em] text-[#dfc07b] backdrop-blur-md border border-white/[0.12]"
              >
                {hiResLabel}
              </span>
            )}
          </div>
          <div className="flex items-center gap-1.5">
            <Tip label="Play">
              <Button
                size="icon"
                aria-label={`Play ${alb.title}`}
                onClick={(e) => {
                  e.stopPropagation();
                  onPlay({ type: "album", albumId: alb.id }, 0);
                }}
                className="h-9 w-9 rounded-full bg-white text-black hover:bg-white/90"
              >
                <Play className="h-4 w-4 fill-current ml-0.5" />
              </Button>
            </Tip>
            <Tip label="Play Next">
              <Button
                size="icon"
                variant="secondary"
                aria-label={`Play ${alb.title} next`}
                className="h-9 w-9 rounded-full"
                onClick={(e) => {
                  e.stopPropagation();
                  onAdd({ type: "album", albumId: alb.id }, "next");
                }}
              >
                <SkipForward className="h-4 w-4" />
              </Button>
            </Tip>
            <Tip label="Add to Queue">
              <Button
                size="icon"
                variant="secondary"
                aria-label={`Add ${alb.title} to queue`}
                className="h-9 w-9 rounded-full"
                onClick={(e) => {
                  e.stopPropagation();
                  onAdd({ type: "album", albumId: alb.id }, "end");
                }}
              >
                <ListPlus className="h-4 w-4" />
              </Button>
            </Tip>
            <RadioIconButton
              kind="album"
              seedId={alb.id}
              label={`Start Album Radio from ${alb.title}`}
              onStartRadio={onStartRadio}
              radioLoadingKey={radioLoadingKey}
              variant="circle"
              size="md"
              stopPropagation
            />
          </div>
        </div>
        <div className="min-w-0">
          <div className="truncate text-2xl font-bold tracking-tight text-white">{alb.title}</div>
          <div className="mt-1 flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
            <Badge variant="muted" className="text-[10px]">
              Album
            </Badge>
            {alb.artist && (
              <button
                type="button"
                {...artistPrefetch}
                onClick={(e) => {
                  e.stopPropagation();
                  onOpenArtist(alb.artist);
                }}
                className="truncate text-foreground/85 hover:text-white hover:underline cursor-pointer"
              >
                {alb.artist}
              </button>
            )}
            {alb.year ? <span>· {alb.year}</span> : null}
            {qLabel && <span className="font-mono text-[11px] text-muted-foreground">· {qLabel}</span>}
          </div>
        </div>
      </div>
    );
  }

  if (result.type === "track" && result.track) {
    const tr = result.track;
    const qLabel = fmtQuality(tr);
    return (
      <div className="group relative flex h-[216px] flex-col justify-between rounded-2xl border border-white/[0.08] bg-white/[0.04] p-5 transition-colors hover:bg-white/[0.07]">
        <div className="flex items-start justify-between gap-3">
          <AlbumArt artworkUrl={tr.artworkUrl} alt={tr.album || tr.title} className="h-20 w-20 rounded-xl shadow-lg" />
          <div className="flex items-center gap-1.5">
            <Tip label="Play">
              <Button
                size="icon"
                aria-label={`Play ${tr.title}`}
                onClick={() => onPlay({ type: "tracks", trackIds: [tr.id] }, 0)}
                className="h-9 w-9 rounded-full bg-white text-black hover:bg-white/90"
              >
                <Play className="h-4 w-4 fill-current ml-0.5" />
              </Button>
            </Tip>
            <Tip label="Play Next">
              <Button
                size="icon"
                variant="secondary"
                aria-label={`Play ${tr.title} next`}
                className="h-9 w-9 rounded-full"
                onClick={() => onAdd({ type: "tracks", trackIds: [tr.id] }, "next")}
              >
                <SkipForward className="h-4 w-4" />
              </Button>
            </Tip>
            <Tip label="Add to Queue">
              <Button
                size="icon"
                variant="secondary"
                aria-label={`Add ${tr.title} to queue`}
                className="h-9 w-9 rounded-full"
                onClick={() => onAdd({ type: "tracks", trackIds: [tr.id] }, "end")}
              >
                <ListPlus className="h-4 w-4" />
              </Button>
            </Tip>
            <RadioIconButton
              kind="track"
              seedId={tr.id}
              label={`Start Song Radio from ${tr.title}`}
              onStartRadio={onStartRadio}
              radioLoadingKey={radioLoadingKey}
              variant="circle"
              size="md"
            />
          </div>
        </div>
        <div className="min-w-0">
          <div className="truncate text-2xl font-bold tracking-tight text-white">{tr.title}</div>
          <div className="mt-1 flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
            <Badge variant="muted" className="text-[10px]">
              Song
            </Badge>
            <button
              type="button"
              {...artistPrefetch}
              onClick={() => onOpenArtist(tr.albumArtist || tr.artist)}
              className="truncate text-foreground/85 hover:text-white hover:underline cursor-pointer"
            >
              {tr.artist}
            </button>
            {tr.album &&
              (tr.albumId && onOpenAlbumId ? (
                <span className="inline-flex items-center gap-1 min-w-0 truncate">
                  <span>·</span>
                  <button
                    type="button"
                    {...albumPrefetch}
                    onClick={() => onOpenAlbumId(tr.albumId!)}
                    className="truncate hover:text-foreground hover:underline cursor-pointer"
                  >
                    {tr.album}
                  </button>
                </span>
              ) : (
                <span className="truncate">· {tr.album}</span>
              ))}
            {qLabel && (
              <span className="inline-flex items-center font-mono text-[11px] text-muted-foreground">
                <span>· {qLabel}</span>
              </span>
            )}
          </div>
        </div>
      </div>
    );
  }

  return null;
}

export function ArtistResultCard({
  name,
  qobuzArtistId,
  subtitle,
  artworkUrl,
  onClick,
}: {
  name: string;
  qobuzArtistId?: number;
  subtitle: string;
  artworkUrl?: string;
  onClick: () => void;
}) {
  const hoverPrefetch = useArtistHoverPrefetch(name, qobuzArtistId);

  return (
    <button
      type="button"
      {...hoverPrefetch}
      onClick={onClick}
      className="group flex flex-col items-center rounded-xl border border-white/[0.06] bg-white/[0.03] p-4 text-center transition-colors hover:bg-white/[0.07] cursor-pointer"
    >
      <div className="h-24 w-24 overflow-hidden rounded-full border border-white/10 bg-white/[0.06] shadow-md transition-transform duration-300 group-hover:scale-[1.03]">
        {artworkUrl ? (
          <AlbumArt artworkUrl={artworkUrl} alt={name} className="h-full w-full" />
        ) : (
          <div className="flex h-full w-full items-center justify-center text-muted-foreground/70">
            <Disc3 className="h-8 w-8" />
          </div>
        )}
      </div>
      <div className="mt-3 w-full truncate text-sm font-medium text-white">{name}</div>
      <div className="mt-0.5 w-full truncate text-xs text-muted-foreground">{subtitle}</div>
    </button>
  );
}

/** Album-style playlist card matching the playlists list view (PlaylistCard). */
export function PlaylistResultCard({
  playlistId,
  name,
  subtitle,
  artworkUrl,
  mosaicArtworkUrls,
  onClick,
  onPlay,
}: {
  playlistId: string;
  name: string;
  subtitle: string;
  artworkUrl?: string;
  mosaicArtworkUrls?: string[];
  onClick: () => void;
  onPlay?: () => void;
}) {
  const hoverPrefetch = usePlaylistHoverPrefetch(playlistId);
  return (
    <div className="group flex flex-col gap-2.5" {...hoverPrefetch}>
      <div className="relative aspect-square w-full overflow-hidden rounded-xl ring-1 ring-white/[0.08] bg-zinc-900">
        <button
          type="button"
          onClick={onClick}
          aria-label={`Open ${name}`}
          className="block h-full w-full cursor-pointer text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/60"
        >
          <PlaylistArtwork
            artworkUrl={artworkUrl}
            mosaicArtworkUrls={mosaicArtworkUrls}
            alt={name}
            className="h-full w-full transition-transform duration-300 group-hover:scale-[1.03]"
          />
        </button>
        {onPlay && (
          <button
            type="button"
            aria-label={`Play ${name}`}
            onClick={(e) => {
              e.stopPropagation();
              onPlay();
            }}
            className="absolute bottom-2.5 right-2.5 flex h-10 w-10 items-center justify-center rounded-full bg-white text-black shadow-lg opacity-0 translate-y-1 transition-all duration-150 group-hover:opacity-100 group-hover:translate-y-0 hover:scale-105 cursor-pointer"
          >
            <Play className="h-4 w-4 fill-current ml-0.5" />
          </button>
        )}
      </div>
      <button type="button" onClick={onClick} className="min-w-0 text-left cursor-pointer">
        <div className="truncate text-sm font-medium text-foreground group-hover:text-white">
          {name}
        </div>
        <div className="truncate text-xs text-muted-foreground">{subtitle}</div>
      </button>
    </div>
  );
}

export function TrackResultRow({
  track,
  active,
  onPlay,
  onPlayNext,
  onQueue,
  onOpenArtist,
  onOpenAlbumId,
  onStartRadio,
  radioLoadingKey,
}: {
  track: Track;
  active: boolean;
  onPlay: () => void;
  onPlayNext: () => void;
  onQueue: () => void;
  onOpenArtist: () => void;
  onOpenAlbumId?: (albumId: string) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string) => void;
  radioLoadingKey?: string | null;
}) {
  const qual = fmtQuality(track);
  const artistPrefetch = useArtistHoverPrefetch(track.albumArtist || track.artist);
  const albumPrefetch = useAlbumHoverPrefetch(track.albumId);

  return (
    <div
      className={cn(
        "group flex items-center gap-3 rounded-lg px-2.5 py-1.5",
        active ? "bg-white/[0.08]" : "hover:bg-white/[0.06]",
      )}
    >
      <button
        type="button"
        onClick={onPlay}
        aria-label={`Play ${track.title}`}
        className="relative h-10 w-10 shrink-0 overflow-hidden rounded-md ring-1 ring-white/10 cursor-pointer"
      >
        <AlbumArt artworkUrl={track.artworkUrl} alt={track.album || track.title} className="h-full w-full" />
        <span className="absolute inset-0 flex items-center justify-center bg-black/50 opacity-0 group-hover:opacity-100">
          <Play className="h-4 w-4 fill-white text-white ml-0.5" />
        </span>
      </button>

      <div className="min-w-0 flex-1">
        <button
          type="button"
          onClick={onPlay}
          className={cn(
            "flex w-full items-center gap-1.5 text-left text-sm font-medium cursor-pointer min-w-0",
            active ? "text-emerald-400" : "text-foreground",
          )}
        >
          <span className="truncate">{track.title}</span>
          {track.explicit && <ExplicitBadge />}
        </button>
        <div className="flex items-center gap-1.5 truncate text-xs text-muted-foreground">
          <button
            type="button"
            {...artistPrefetch}
            onClick={onOpenArtist}
            className="truncate hover:text-foreground hover:underline cursor-pointer"
          >
            {track.artist}
          </button>
          {track.album &&
            (track.albumId && onOpenAlbumId ? (
              <>
                <span className="text-muted-foreground/50 shrink-0">·</span>
                <button
                  type="button"
                  {...albumPrefetch}
                  onClick={() => onOpenAlbumId(track.albumId!)}
                  className="truncate text-muted-foreground/75 hover:text-foreground hover:underline cursor-pointer"
                >
                  {track.album}
                </button>
              </>
            ) : (
              <span className="truncate text-muted-foreground/70">· {track.album}</span>
            ))}
        </div>
      </div>

      {qual && (
        <span className="hidden sm:inline-flex w-44 items-center font-mono text-[11px] text-muted-foreground/75 shrink-0">
          {qual}
        </span>
      )}

      <span className="hidden sm:block w-10 text-right font-mono text-xs tabular-nums text-muted-foreground">
        {fmtDuration(track.durationSec)}
      </span>

      <TrackRowActions
        trackId={track.id}
        trackTitle={track.title}
        track={track}
        onPlayNext={onPlayNext}
        onAddToQueue={onQueue}
        onStartRadio={onStartRadio}
        radioLoadingKey={radioLoadingKey}
        hoverReveal="sm"
      />
    </div>
  );
}
