import { Check, Clock3, FileText, Loader2, Pause, Play, Plus, Users } from "lucide-react";
import { useState } from "react";
import { fmtDuration, fmtQuality } from "@/api/format";
import type { Album, QueuePosition, QueueSource, RadioSeedKind } from "@/api/types";
import { sourceLabel } from "@/components/album/AlbumHero";
import { TrackRowActions } from "@/components/TrackRowActions";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/components/ui/dialog";
import { ExplicitBadge } from "@/components/ui/ExplicitBadge";
import { PlayingBars } from "@/components/ui/PlayingBars";
import { Tip } from "@/components/ui/tooltip";
import { useArtistHoverPrefetch } from "@/lib/prefetch";
import { cn } from "@/lib/utils";

function fmtReleaseDate(iso?: string): string {
  if (!iso || !/^\d{4}-\d{2}-\d{2}$/.test(iso)) return "";
  const [y, m, d] = iso.split("-").map(Number);
  const dt = new Date(Date.UTC(y, m - 1, d));
  if (
    Number.isNaN(dt.getTime()) ||
    dt.getUTCFullYear() !== y ||
    dt.getUTCMonth() !== m - 1 ||
    dt.getUTCDate() !== d
  ) {
    return "";
  }
  return dt.toLocaleDateString("en-US", { year: "numeric", month: "long", day: "numeric", timeZone: "UTC" });
}

interface AlbumTracklistProps {
  album: Album;
  isRemote: boolean;
  loadingTracks: boolean;
  currentTrackId?: string;
  isPlaying?: boolean;
  trackLibraryOverrides: Record<string, boolean>;
  busyTrackIds: Record<string, boolean>;
  onOpenArtist?: (artist: string) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onTogglePlayPause?: () => void;
  onAdd: (source: QueueSource, position?: QueuePosition) => void;
  onToggleRemoteTrack: (trackId: string, inLibrary: boolean, trackExtId?: string) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string) => void;
  radioLoadingKey?: string | null;
}

export function AlbumTracklist({
  album,
  isRemote,
  loadingTracks,
  currentTrackId,
  isPlaying,
  trackLibraryOverrides,
  busyTrackIds,
  onOpenArtist,
  onPlay,
  onTogglePlayPause,
  onAdd,
  onToggleRemoteTrack,
  onStartRadio,
  radioLoadingKey,
}: AlbumTracklistProps) {
  const [creditsOpen, setCreditsOpen] = useState(false);
  const tracks = album.tracks ?? [];

  return (
    <div className="mt-8">
      <div className="hidden sm:grid grid-cols-[40px_1fr_auto_72px_148px] items-center gap-4 border-b border-white/[0.07] px-3 pb-2 text-[11px] font-medium uppercase tracking-wider text-muted-foreground/75">
        <span className="text-right">#</span>
        <span>Title</span>
        <span>Format</span>
        <span className="text-right">
          <Clock3 className="inline h-3.5 w-3.5" />
        </span>
        <span />
      </div>

      <div className="mt-1 divide-y divide-white/[0.03]">
        {loadingTracks && tracks.length === 0 && (
          <div className="space-y-2 py-2">
            {Array.from({ length: Math.min(album.trackCount || 8, 10) }).map((_, i) => (
              <div key={i} className="flex items-center gap-4 rounded-xl px-3 py-3 animate-pulse">
                <div className="h-3.5 w-6 rounded bg-white/[0.06]" />
                <div className="h-3.5 flex-1 max-w-xs rounded bg-white/[0.06]" />
                <div className="ml-auto h-3 w-12 rounded bg-white/[0.04]" />
              </div>
            ))}
          </div>
        )}

        {!loadingTracks && tracks.length === 0 && album.available === false && (
          <div className="rounded-xl border border-white/[0.08] bg-white/[0.03] px-4 py-5 text-sm text-muted-foreground">
            This album is no longer available on {sourceLabel(album.provider, album.source)}.
            {album.inLibrary && " You can remove it from your library above."}
          </div>
        )}

        {tracks.map((tr, idx) => {
          const active = tr.id === currentTrackId;
          const trackInLib =
            trackLibraryOverrides[tr.id] !== undefined ? trackLibraryOverrides[tr.id] : Boolean(tr.inLibrary);
          const trackBusy = Boolean(busyTrackIds[tr.id]);
          const trQual = fmtQuality(tr);

          return (
            <div
              key={tr.id}
              className={cn(
                "group grid grid-cols-[32px_1fr_auto] sm:grid-cols-[40px_1fr_auto_72px_148px] items-center gap-3 sm:gap-4 rounded-xl px-2.5 sm:px-3 py-2.5",
                active ? "bg-white/[0.08]" : "hover:bg-white/[0.06]",
              )}
            >
              <button
                type="button"
                onClick={() => {
                  if (active && onTogglePlayPause) {
                    onTogglePlayPause();
                  } else {
                    onPlay({ type: "album", albumId: album.id }, idx);
                  }
                }}
                aria-label={active && isPlaying ? `Pause ${tr.title}` : `Play ${tr.title}`}
                className="flex h-8 w-8 items-center justify-end pr-1 text-right cursor-pointer"
              >
                <span
                  className={cn(
                    "flex items-center justify-end font-mono text-xs tabular-nums group-hover:hidden",
                    active ? "text-emerald-400 font-semibold" : "text-muted-foreground",
                  )}
                >
                  {active && isPlaying ? <PlayingBars /> : tr.trackNumber || idx + 1}
                </span>
                {active && isPlaying ? (
                  <Pause className="hidden h-3.5 w-3.5 fill-white text-white group-hover:block" />
                ) : (
                  <Play className="hidden h-3.5 w-3.5 fill-white text-white group-hover:block" />
                )}
              </button>

              <div className="min-w-0">
                <button
                  type="button"
                  onClick={() => {
                    if (active && onTogglePlayPause) {
                      onTogglePlayPause();
                    } else {
                      onPlay({ type: "album", albumId: album.id }, idx);
                    }
                  }}
                  className="flex max-w-full items-center gap-1.5 text-left cursor-pointer min-w-0"
                >
                  <span
                    className={cn(
                      "truncate text-[14px] font-medium leading-snug",
                      active ? "text-emerald-400" : "text-foreground",
                    )}
                  >
                    {tr.title}
                  </span>
                  {tr.explicit && <ExplicitBadge />}
                </button>
                {tr.artist && tr.artist !== album.artist &&
                  (onOpenArtist ? (
                    <TrackArtistLink artist={tr.artist} onOpenArtist={onOpenArtist} />
                  ) : (
                    <div className="truncate text-xs text-muted-foreground mt-0.5">{tr.artist}</div>
                  ))}
              </div>

              <div className="hidden sm:flex items-center">
                {trQual && <span className="font-mono text-[11px] text-muted-foreground/75">{trQual}</span>}
              </div>

              <span className="hidden sm:block text-right font-mono text-xs tabular-nums text-muted-foreground">
                {fmtDuration(tr.durationSec)}
              </span>

              <div className="flex items-center justify-end gap-0.5">
                <TrackRowActions
                  trackId={tr.id}
                  trackTitle={tr.title}
                  track={tr}
                  onPlayNext={() => onAdd({ type: "tracks", trackIds: [tr.id] }, "next")}
                  onAddToQueue={() => onAdd({ type: "tracks", trackIds: [tr.id] }, "end")}
                  onStartRadio={onStartRadio}
                  radioLoadingKey={radioLoadingKey}
                  hoverReveal="sm"
                  addToQueueTitle="Add to Queue"
                />
                {isRemote && (
                  <Tip
                    label={
                      trackBusy
                        ? "Syncing…"
                        : trackInLib
                          ? "Remove Track from Library"
                          : "Add Track to Library"
                    }
                  >
                    <button
                      type="button"
                      disabled={trackBusy}
                      aria-label={
                        trackInLib ? `Remove ${tr.title} from library` : `Add ${tr.title} to library`
                      }
                      onClick={() => onToggleRemoteTrack(tr.id, trackInLib, tr.externalId)}
                      className={cn(
                        "rounded-full p-1.5 transition-colors cursor-pointer disabled:cursor-default",
                        trackInLib
                          ? "text-emerald-400/80 hover:bg-emerald-400/15 hover:text-emerald-300"
                          : "text-muted-foreground hover:bg-white/10 hover:text-foreground",
                        // On mobile, omit redundant per-track checkmarks when the whole album is already in library.
                        trackInLib && album.inLibrary && !trackBusy && "hidden sm:inline-flex",
                        // Keep saved-track checkmarks subtly visible on unsaved albums; hover-reveal otherwise.
                        trackBusy || (trackInLib && !album.inLibrary)
                          ? "opacity-100"
                          : "sm:opacity-0 sm:group-hover:opacity-100",
                      )}
                    >
                      {trackBusy ? (
                        <Loader2 className="h-3.5 w-3.5 animate-spin" />
                      ) : trackInLib ? (
                        <Check className="h-3.5 w-3.5" />
                      ) : (
                        <Plus className="h-3.5 w-3.5" />
                      )}
                    </button>
                  </Tip>
                )}
              </div>
            </div>
          );
        })}
      </div>

      {(album.releaseDate || album.label || album.copyright || album.bookletUrl || (album.credits?.length ?? 0) > 0) && (
        <div className="mt-5 px-3 space-y-1.5 text-[11px] text-muted-foreground/65">
          {(fmtReleaseDate(album.releaseDate) || album.label) && (
            <p>{[fmtReleaseDate(album.releaseDate), album.label].filter(Boolean).join(" · ")}</p>
          )}
          {album.copyright && <p className="text-muted-foreground/55">{album.copyright}</p>}
          {(album.bookletUrl || (album.credits?.length ?? 0) > 0) && (
            <div className="flex flex-wrap items-center gap-4 pt-1.5">
              {album.bookletUrl && (
                <a
                  href={album.bookletUrl}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="inline-flex items-center gap-1.5 text-xs font-medium text-muted-foreground hover:text-white transition-colors"
                >
                  <FileText className="h-3.5 w-3.5" />
                  Digital Booklet
                </a>
              )}
              {album.credits && album.credits.length > 0 && (
                <button
                  type="button"
                  onClick={() => setCreditsOpen(true)}
                  className="inline-flex items-center gap-1.5 text-xs font-medium text-muted-foreground hover:text-white focus:outline-none focus-visible:underline transition-colors cursor-pointer"
                >
                  <Users className="h-3.5 w-3.5" />
                  Credits
                </button>
              )}
            </div>
          )}
        </div>
      )}

      {album.credits && album.credits.length > 0 && (
        <Dialog open={creditsOpen} onOpenChange={setCreditsOpen}>
          <DialogContent className="max-w-lg p-6">
            <div className="pr-8">
              <DialogTitle className="text-lg font-bold tracking-tight text-white">Credits</DialogTitle>
              <DialogDescription className="mt-0.5 text-xs">
                {album.title} · {album.artist}
              </DialogDescription>
            </div>
            <div className="mt-4 max-h-[60vh] overflow-y-auto pr-2 divide-y divide-white/[0.06]">
              {album.credits.map((c) => (
                <div key={c.name} className="flex items-baseline justify-between gap-4 py-2.5 text-sm">
                  <span className="font-medium text-foreground">{c.name}</span>
                  <span className="text-right text-xs text-muted-foreground">{c.roles.join(", ")}</span>
                </div>
              ))}
            </div>
          </DialogContent>
        </Dialog>
      )}
    </div>
  );
}

function TrackArtistLink({ artist, onOpenArtist }: { artist: string; onOpenArtist: (artist: string) => void }) {
  const hoverPrefetch = useArtistHoverPrefetch(artist);
  return (
    <button
      type="button"
      {...hoverPrefetch}
      onClick={() => onOpenArtist(artist)}
      className="mt-0.5 block max-w-full truncate text-left text-xs text-muted-foreground hover:text-foreground hover:underline cursor-pointer"
    >
      {artist}
    </button>
  );
}
