import { Award, Check, Layers, ListMusic, ListPlus, Loader2, Pause, Play, Plus, SkipForward, Sparkles } from "lucide-react";
import { fmtCount } from "@/api/format";
import type { Album, AlbumVersion, QueuePosition, QueueSource, RadioSeedKind } from "@/api/types";
import { trackToPlaylistInput, useAddToPlaylist } from "@/components/playlists/AddToPlaylistContext";
import { RadioIconButton } from "@/components/RadioButton";
import { Tip } from "@/components/ui/tooltip";
import { AlbumArt } from "@/components/ui/artwork";
import { Button } from "@/components/ui/button";
import { EditorialNote } from "@/components/ui/EditorialNote";
import { useArtistHoverPrefetch } from "@/lib/prefetch";
import { cn } from "@/lib/utils";

export function sourceLabel(provider?: string, source?: string): string {
  const p = (provider || source || "local").toLowerCase();
  if (p === "local") return "Local";
  if (p === "qobuz") return "Qobuz";
  return p.charAt(0).toUpperCase() + p.slice(1);
}

function formatVersionSpec(v: AlbumVersion): string {
  const parts: string[] = [];
  if (v.primaryFormat) parts.push(v.primaryFormat);
  if (v.maxBitDepth && v.maxSampleRate) {
    const khz = v.maxSampleRate % 1000 === 0 ? `${v.maxSampleRate / 1000}` : (v.maxSampleRate / 1000).toFixed(1);
    parts.push(`${v.maxBitDepth}/${khz}k`);
  }
  return parts.join(" · ");
}

function totalAlbumDuration(album: Album): string {
  const secs = album.durationSec || (album.tracks ?? []).reduce((acc, t) => acc + (t.durationSec || 0), 0);
  if (!secs) return "";
  const mins = Math.round(secs / 60);
  if (mins < 60) return `${mins} min`;
  const h = Math.floor(mins / 60);
  const m = mins % 60;
  return `${h} hr ${m} min`;
}

interface AlbumHeroProps {
  album: Album;
  isRemote: boolean;
  isAlbumActive: boolean;
  isAlbumPlaying: boolean;
  busyLibrary: boolean;
  busyPrimary: boolean;
  onOpenAlbum: (albumId: string) => void;
  onOpenArtist?: (artist: string) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onTogglePlayPause?: () => void;
  onAdd: (source: QueueSource, position?: QueuePosition) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string) => void;
  radioLoadingKey?: string | null;
  onToggleLibrary: () => void;
  onMakePrimary: () => void;
}

export function AlbumHero({
  album,
  isRemote,
  isAlbumActive,
  isAlbumPlaying,
  busyLibrary,
  busyPrimary,
  onOpenAlbum,
  onOpenArtist,
  onPlay,
  onTogglePlayPause,
  onAdd,
  onStartRadio,
  radioLoadingKey,
  onToggleLibrary,
  onMakePrimary,
}: AlbumHeroProps) {
  const artistHoverPrefetch = useArtistHoverPrefetch(album.artist);
  const addToPlaylist = useAddToPlaylist();
  const versions = album.versions ?? [];
  const tracks = album.tracks ?? [];
  const totalTime = totalAlbumDuration(album);

  return (
    <>
      <div className="flex flex-col sm:flex-row items-center sm:items-start gap-6 sm:gap-8">
        <div className="h-48 w-48 sm:h-52 sm:w-52 lg:h-60 lg:w-60 shrink-0 overflow-hidden rounded-2xl shadow-[0_24px_60px_rgba(0,0,0,0.65)] ring-1 ring-white/15">
          <AlbumArt artworkUrl={album.artworkUrl} alt={album.title} size="lg" className="h-full w-full" priority />
        </div>

        <div className="flex flex-col items-center sm:items-start text-center sm:text-left min-w-0 flex-1">
          <span className="text-[11px] font-semibold uppercase tracking-[0.14em] text-foreground/65">
            {album.genre || "Album"}
          </span>
          <h1 className="mt-1.5 text-2xl sm:text-4xl lg:text-[42px] font-bold tracking-tight text-white leading-[1.1] break-words">
            {album.title}
          </h1>

          <div className="mt-3 flex flex-wrap items-center justify-center sm:justify-start gap-x-2 gap-y-1 text-sm text-foreground/80">
            {onOpenArtist ? (
              <button
                type="button"
                {...artistHoverPrefetch}
                onClick={() => onOpenArtist(album.artist)}
                className="font-semibold text-white hover:underline cursor-pointer"
              >
                {album.artist}
              </button>
            ) : (
              <span className="font-semibold text-white">{album.artist}</span>
            )}
            {album.year ? <span className="text-muted-foreground">· {album.year}</span> : null}
            <span className="text-muted-foreground">· {fmtCount(album.trackCount || tracks.length)} tracks</span>
            {totalTime && <span className="text-muted-foreground">· {totalTime}</span>}
            {album.label && <span className="hidden sm:inline text-muted-foreground">· {album.label}</span>}
            {album.playCount ? <span className="text-muted-foreground">· {fmtCount(album.playCount)} plays</span> : null}
          </div>

          <div className="mt-5 flex flex-wrap items-center justify-center sm:justify-start gap-2">
            <Button
              type="button"
              onClick={() => {
                if (isAlbumActive && onTogglePlayPause) {
                  onTogglePlayPause();
                } else {
                  onPlay({ type: "album", albumId: album.id }, 0);
                }
              }}
              className="h-9 min-w-[96px] rounded-full bg-white px-4 text-sm font-semibold text-black hover:bg-white/90 shadow-lg"
            >
              {isAlbumPlaying ? (
                <>
                  <Pause className="h-3.5 w-3.5 fill-current" />
                  Pause
                </>
              ) : (
                <>
                  <Play className="h-3.5 w-3.5 fill-current" />
                  Play
                </>
              )}
            </Button>
            <Tip label="Play Next">
              <Button
                type="button"
                variant="secondary"
                size="icon"
                aria-label={`Play ${album.title} next`}
                className="h-9 w-9 rounded-full"
                onClick={() => onAdd({ type: "album", albumId: album.id }, "next")}
              >
                <SkipForward className="h-4 w-4" />
              </Button>
            </Tip>
            <Tip label="Add to Queue">
              <Button
                type="button"
                variant="secondary"
                size="icon"
                aria-label={`Add ${album.title} to queue`}
                className="h-9 w-9 rounded-full"
                onClick={() => onAdd({ type: "album", albumId: album.id }, "end")}
              >
                <ListPlus className="h-4 w-4" />
              </Button>
            </Tip>
            <RadioIconButton
              kind="album"
              seedId={album.id}
              label={`Start Album Radio from ${album.title}`}
              onStartRadio={onStartRadio}
              radioLoadingKey={radioLoadingKey}
              variant="circle"
              size="md"
            />
            {addToPlaylist && album.tracks && album.tracks.length > 0 && (
              <Tip label="Add to Playlist">
                <Button
                  type="button"
                  variant="secondary"
                  size="icon"
                  aria-label={`Add ${album.title} to playlist`}
                  className="h-9 w-9 rounded-full"
                  onClick={() =>
                    addToPlaylist.openAddToPlaylist({
                      tracks: album.tracks!.map(trackToPlaylistInput),
                      defaultName: album.title,
                    })
                  }
                >
                  <ListMusic className="h-4 w-4" />
                </Button>
              </Tip>
            )}
            {isRemote && (
              <Tip label={busyLibrary ? "Syncing…" : album.inLibrary ? "Remove from Library" : "Add to Library"}>
                <Button
                  type="button"
                  variant="secondary"
                  size="icon"
                  disabled={busyLibrary}
                  onClick={onToggleLibrary}
                  aria-label={busyLibrary ? "Syncing library status" : album.inLibrary ? "Remove from Library" : "Add to Library"}
                  className={cn(
                    "h-9 w-9 rounded-full",
                    album.inLibrary && "border-emerald-400/35 bg-emerald-400/12 text-emerald-300 hover:bg-emerald-400/20",
                  )}
                >
                  {busyLibrary ? (
                    <Loader2 className="h-4 w-4 animate-spin" />
                  ) : album.inLibrary ? (
                    <Check className="h-4 w-4" />
                  ) : (
                    <Plus className="h-4 w-4" />
                  )}
                </Button>
              </Tip>
            )}
          </div>

          {album.awards && album.awards.length > 0 && (
            <div className="mt-3.5 flex flex-wrap items-center justify-center sm:justify-start gap-2">
              {album.awards.slice(0, 2).map((aw) => (
                <span
                  key={aw}
                  className="inline-flex items-center gap-1 rounded-full border border-sky-400/25 bg-sky-400/10 px-2.5 py-0.5 text-[11px] font-medium text-sky-300"
                >
                  <Award className="h-3 w-3 shrink-0" />
                  {aw}
                </span>
              ))}
            </div>
          )}

          {album.description && (
            <EditorialNote
              text={album.description}
              title={album.title}
              subtitle={[album.artist, album.year, album.label].filter(Boolean).join(" · ")}
              targetWords={35}
              className={cn("max-w-2xl", album.awards?.length ? "mt-3.5" : "mt-5")}
            />
          )}
        </div>
      </div>

      {versions.length > 1 && (
        <div className="mt-7 flex flex-wrap items-center gap-2 rounded-2xl border border-white/[0.08] bg-white/[0.03] px-4 py-3">
          <span className="inline-flex items-center gap-1.5 text-xs font-medium text-muted-foreground mr-1">
            <Layers className="h-3.5 w-3.5" />
            Versions ({fmtCount(versions.length)})
          </span>
          {versions.map((v) => {
            const active = v.id === album.id;
            const vProv = (v.provider || v.source || "local").toLowerCase();
            return (
              <button
                key={v.id}
                type="button"
                onClick={() => !active && onOpenAlbum(v.id)}
                className={cn(
                  "inline-flex items-center gap-2 rounded-full border px-3 py-1.5 text-xs transition-colors cursor-pointer",
                  active
                    ? "border-white/25 bg-white/[0.12] text-white font-medium"
                    : "border-white/[0.08] bg-white/[0.03] text-muted-foreground hover:text-foreground hover:bg-white/[0.07]",
                )}
              >
                <span
                  className={cn(
                    "h-1.5 w-1.5 rounded-full",
                    vProv === "local" ? "bg-emerald-400" : "bg-sky-400",
                  )}
                />
                <span>{sourceLabel(v.provider, v.source)}</span>
                {formatVersionSpec(v) && <span className="font-mono text-[11px] opacity-80">{formatVersionSpec(v)}</span>}
                <span className="opacity-60">{fmtCount(v.trackCount)}t</span>
                {v.isPrimary && (
                  <span className="rounded-full bg-emerald-400/15 px-1.5 py-0.2 text-[10px] text-emerald-300">
                    Primary
                  </span>
                )}
              </button>
            );
          })}
          {!album.isPrimary && album.inLibrary && (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled={busyPrimary}
              onClick={onMakePrimary}
              className="ml-auto text-xs"
            >
              <Sparkles className="h-3.5 w-3.5" />
              {busyPrimary ? "Saving…" : "Make Primary"}
            </Button>
          )}
        </div>
      )}
    </>
  );
}
