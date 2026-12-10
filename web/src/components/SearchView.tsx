import { Loader2, Search, Sparkles, X } from "lucide-react";
import { useEffect, useRef } from "react";
import { fmtCount } from "@/api/format";
import type { Album, QobuzArtist, QobuzStatus, QueuePosition, QueueSource, RadioSeedKind } from "@/api/types";
import { AlbumCard } from "@/components/AlbumCard";
import { ALBUM_GRID_CLASS } from "@/components/AlbumShelf";
import {
  ArtistResultCard,
  PlaylistResultCard,
  TopResultCard,
  TrackResultRow,
} from "@/components/search/SearchResultCards";
import { useUnifiedSearch } from "@/components/search/useUnifiedSearch";
import { PageBody, PageHeader } from "@/components/ui/PageHeader";
import { cn } from "@/lib/utils";

interface SearchViewProps {
  query: string;
  onQueryChange: (q: string) => void;
  focusNonce: number;
  qobuzStatus: QobuzStatus | null;
  currentTrackId?: string;
  onOpenAlbum: (album: Album) => void;
  onOpenAlbumId?: (albumId: string) => void;
  onOpenArtist: (name: string, qobuzArtistId?: number) => void;
  onOpenPlaylist: (playlistId: string) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onAdd: (source: QueueSource, position?: QueuePosition) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string) => void;
  radioLoadingKey?: string | null;
}

export function SearchView({
  query,
  onQueryChange,
  focusNonce,
  qobuzStatus,
  currentTrackId,
  onOpenAlbum,
  onOpenAlbumId,
  onOpenArtist,
  onOpenPlaylist,
  onPlay,
  onAdd,
  onStartRadio,
  radioLoadingKey,
}: SearchViewProps) {
  const inputRef = useRef<HTMLInputElement | null>(null);
  const trimmed = query.trim();
  const qobuzConnected = Boolean(qobuzStatus?.authenticated);

  // Auto-focus search input when opening Search or hitting Cmd+K / '/'.
  useEffect(() => {
    inputRef.current?.focus();
    inputRef.current?.select();
  }, [focusNonce]);

  const {
    debouncedLib,
    debouncedQobuz,
    libRes,
    libLoading,
    libErr,
    libIsPlaceholder,
    visibleLibArtists,
    visibleLibAlbums,
    visibleLibPlaylists,
    hasLibMatches,
    dedupedQobuz,
    qobuzLoading,
    qobuzErr,
    qobuzIsPlaceholder,
    hasQobuzMatches,
  } = useUnifiedSearch(trimmed, qobuzConnected);

  return (
    <div className="flex h-full min-h-0 flex-col">
      {/* Spotify-style large centered search bar pinned at top */}
      <PageHeader>
        <div className="mx-auto w-full max-w-2xl">
          <div className="relative flex items-center">
            <Search className="pointer-events-none absolute left-3.5 h-4 w-4 text-muted-foreground" />
            <input
              ref={inputRef}
              type="text"
              value={query}
              onChange={(e) => onQueryChange(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Escape" && query) {
                  e.preventDefault();
                  onQueryChange("");
                }
              }}
              placeholder="What do you want to listen to?"
              aria-label="Global search"
              className="h-10 w-full rounded-full border border-white/[0.12] bg-white/[0.06] pl-10 pr-11 text-sm text-foreground placeholder:text-muted-foreground/75 transition-colors focus:border-white/25 focus:bg-white/[0.08] focus:outline-none"
            />
            {query ? (
              <button
                type="button"
                onClick={() => {
                  onQueryChange("");
                  inputRef.current?.focus();
                }}
                aria-label="Clear search"
                className="absolute right-3 flex h-7 w-7 items-center justify-center rounded-full text-muted-foreground hover:bg-white/10 hover:text-foreground cursor-pointer"
              >
                <X className="h-4 w-4" />
              </button>
            ) : (
              <kbd className="pointer-events-none absolute right-4 hidden sm:inline-flex items-center font-mono text-[11px] text-muted-foreground/35">
                ⌘K
              </kbd>
            )}
          </div>
        </div>
      </PageHeader>

      <PageBody className="flex flex-col pb-0">
        {!trimmed ? (
          <div className="flex flex-1 flex-col items-center justify-center px-4 sm:px-8 py-12 pb-16 text-center">
            <div className="mb-4 flex h-14 w-14 items-center justify-center rounded-2xl border border-white/10 bg-white/[0.04] text-muted-foreground">
              <Search className="h-6 w-6" />
            </div>
            <h2 className="text-lg font-semibold tracking-tight text-white">Find anything in your music</h2>
            <p className="mt-1.5 max-w-md text-sm text-muted-foreground">
              Search by artist, album, or song. Results from your library appear instantly on top
              {qobuzConnected ? ", followed by Qobuz catalog results below." : "."}
            </p>
          </div>
        ) : (
          <div className="relative z-10 mx-auto w-full max-w-6xl px-4 sm:px-8 py-6 pb-12 space-y-8">
            {/* TIER 1: IN YOUR LIBRARY */}
            <section aria-label="Library results" className="space-y-6">
              <div className="flex items-center gap-2">
                <h2 className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
                  In Your Library
                </h2>
                {libLoading && <Loader2 className="h-3.5 w-3.5 animate-spin text-muted-foreground" />}
              </div>

              {libErr && (
                <div role="alert" className="rounded-xl border border-red-500/30 bg-red-950/40 px-4 py-3 text-sm text-red-200">
                  {libErr}
                </div>
              )}

              {!libErr && libRes && !hasLibMatches && (
                <p
                  className={cn(
                    "rounded-xl border border-white/[0.06] bg-white/[0.02] px-4 py-3 text-sm text-muted-foreground transition-opacity",
                    libIsPlaceholder && "opacity-60",
                  )}
                >
                  No matches in your library for <span className="text-foreground">“{libRes.query || debouncedLib}”</span>.
                </p>
              )}

              {hasLibMatches && libRes && (
                <div className="space-y-7">
                  <div className="grid grid-cols-1 gap-5 lg:grid-cols-12">
                    {libRes.topResult && (
                      <div className={cn(libRes.tracks.length > 0 ? "lg:col-span-5" : "lg:col-span-6")}>
                        <div className="mb-2.5 text-sm font-semibold text-white">Top Result</div>
                        <TopResultCard
                          result={libRes.topResult}
                          onOpenAlbum={onOpenAlbum}
                          onOpenAlbumId={onOpenAlbumId}
                          onOpenArtist={(name) => onOpenArtist(name)}
                          onPlay={onPlay}
                          onAdd={onAdd}
                          onStartRadio={onStartRadio}
                          radioLoadingKey={radioLoadingKey}
                        />
                      </div>
                    )}

                    {libRes.tracks.length > 0 && (
                      <div className={cn(libRes.topResult ? "lg:col-span-7" : "lg:col-span-12")}>
                        <div className="mb-2.5 text-sm font-semibold text-white">Songs</div>
                        <div className="space-y-0.5">
                          {libRes.tracks.slice(0, 5).map((tr) => (
                            <TrackResultRow
                              key={tr.id}
                              track={tr}
                              active={tr.id === currentTrackId}
                              onPlay={() => onPlay({ type: "tracks", trackIds: [tr.id] }, 0)}
                              onPlayNext={() => onAdd({ type: "tracks", trackIds: [tr.id] }, "next")}
                              onQueue={() => onAdd({ type: "tracks", trackIds: [tr.id] }, "end")}
                              onOpenArtist={() => onOpenArtist(tr.albumArtist || tr.artist)}
                              onOpenAlbumId={onOpenAlbumId}
                              onStartRadio={onStartRadio}
                              radioLoadingKey={radioLoadingKey}
                            />
                          ))}
                        </div>
                      </div>
                    )}
                  </div>

                  {visibleLibAlbums.length > 0 && (
                    <div className="space-y-3">
                      <h3 className="text-sm font-semibold text-white">Albums</h3>
                      <div className="grid grid-cols-2 gap-x-5 gap-y-7 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-6">
                        {visibleLibAlbums.slice(0, 6).map((alb) => (
                          <AlbumCard key={alb.id} album={alb} onOpen={onOpenAlbum} onPlay={onPlay} />
                        ))}
                      </div>
                    </div>
                  )}

                  {visibleLibArtists.length > 0 && (
                    <div className="space-y-3">
                      <h3 className="text-sm font-semibold text-white">Artists</h3>
                      <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-6">
                        {visibleLibArtists.slice(0, 6).map((artist) => (
                          <ArtistResultCard
                            key={artist.name}
                            name={artist.name}
                            subtitle={`${fmtCount(artist.albumCount)} ${artist.albumCount === 1 ? "album" : "albums"}`}
                            artworkUrl={artist.artworkUrl}
                            onClick={() => onOpenArtist(artist.name)}
                          />
                        ))}
                      </div>
                    </div>
                  )}

                  {visibleLibPlaylists.length > 0 && (
                    <div className="space-y-3">
                      <h3 className="text-sm font-semibold text-white">Playlists</h3>
                      <div className={ALBUM_GRID_CLASS}>
                        {visibleLibPlaylists.slice(0, 6).map((pl) => (
                          <PlaylistResultCard
                            key={pl.id}
                            playlistId={pl.id}
                            name={pl.name}
                            subtitle={`${fmtCount(pl.trackCount)} ${pl.trackCount === 1 ? "song" : "songs"}`}
                            artworkUrl={pl.artworkUrl}
                            mosaicArtworkUrls={pl.mosaicArtworkUrls}
                            onClick={() => onOpenPlaylist(pl.id)}
                            onPlay={() =>
                              onPlay({ type: "playlist", playlistId: pl.id }, 0)
                            }
                          />
                        ))}
                      </div>
                    </div>
                  )}
                </div>
              )}
            </section>

            {/* TIER 2: ON QOBUZ (strictly below library results so nothing above ever shifts) */}
            {qobuzConnected && (
              <section aria-label="Qobuz results" className="border-t border-white/[0.08] pt-6 space-y-6">
                <div className="flex items-center gap-2">
                  <Sparkles className="h-3.5 w-3.5 text-sky-400" />
                  <h2 className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
                    On Qobuz
                  </h2>
                  {qobuzLoading && (
                    <span className="inline-flex items-center gap-1.5 text-xs text-muted-foreground/80">
                      <Loader2 className="h-3.5 w-3.5 animate-spin text-sky-400" />
                      Searching Qobuz…
                    </span>
                  )}
                </div>

                {qobuzErr && (
                  <div role="alert" className="rounded-xl border border-red-500/30 bg-red-950/40 px-4 py-3 text-sm text-red-200">
                    {qobuzErr}
                  </div>
                )}

                {!qobuzErr && dedupedQobuz && !hasQobuzMatches && (
                  <p className={cn("text-sm text-muted-foreground transition-opacity", qobuzIsPlaceholder && "opacity-60")}>
                    {qobuzIsPlaceholder
                      ? "Searching Qobuz…"
                      : `No additional results on Qobuz for “${debouncedQobuz || trimmed}”.`}
                  </p>
                )}

                {hasQobuzMatches && dedupedQobuz && (
                  <div className="space-y-7">
                    {dedupedQobuz.artists.length > 0 && (
                      <div className="space-y-3">
                        <h3 className="text-sm font-semibold text-white">Artists</h3>
                        <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-6">
                          {dedupedQobuz.artists.slice(0, 6).map((artist: QobuzArtist) => (
                            <ArtistResultCard
                              key={artist.id}
                              name={artist.name}
                              qobuzArtistId={artist.id}
                              subtitle={
                                artist.albumsCount
                                  ? `${fmtCount(artist.albumsCount)} ${artist.albumsCount === 1 ? "release" : "releases"}`
                                  : "Qobuz Artist"
                              }
                              artworkUrl={artist.artworkUrl}
                              onClick={() => onOpenArtist(artist.name, artist.id)}
                            />
                          ))}
                        </div>
                      </div>
                    )}

                    {dedupedQobuz.albums.length > 0 && (
                      <div className="space-y-3">
                        <h3 className="text-sm font-semibold text-white">Albums</h3>
                        <div className="grid grid-cols-2 gap-x-5 gap-y-7 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-6">
                          {dedupedQobuz.albums.slice(0, 12).map((alb) => (
                            <AlbumCard
                              key={alb.id}
                              album={alb}
                              showInLibraryBadge
                              onOpen={onOpenAlbum}
                              onPlay={onPlay}
                            />
                          ))}
                        </div>
                      </div>
                    )}

                    {dedupedQobuz.playlists.length > 0 && (
                      <div className="space-y-3">
                        <h3 className="text-sm font-semibold text-white">Playlists</h3>
                        <div className={ALBUM_GRID_CLASS}>
                          {dedupedQobuz.playlists.slice(0, 6).map((pl) => (
                            <PlaylistResultCard
                              key={pl.playlistId}
                              playlistId={`qobuz:${pl.playlistId}`}
                              name={pl.name}
                              subtitle={`${fmtCount(pl.trackCount)} ${pl.trackCount === 1 ? "song" : "songs"}`}
                              artworkUrl={pl.artworkUrl}
                              onClick={() => onOpenPlaylist(`qobuz:${pl.playlistId}`)}
                            />
                          ))}
                        </div>
                      </div>
                    )}

                    {dedupedQobuz.tracks.length > 0 && (
                      <div className="space-y-3">
                        <h3 className="text-sm font-semibold text-white">Songs</h3>
                        <div className="space-y-0.5">
                          {dedupedQobuz.tracks.slice(0, 8).map((tr) => (
                            <TrackResultRow
                              key={tr.id}
                              track={tr}
                              active={tr.id === currentTrackId}
                              onPlay={() => onPlay({ type: "tracks", trackIds: [tr.id] }, 0)}
                              onPlayNext={() => onAdd({ type: "tracks", trackIds: [tr.id] }, "next")}
                              onQueue={() => onAdd({ type: "tracks", trackIds: [tr.id] }, "end")}
                              onOpenArtist={() => onOpenArtist(tr.albumArtist || tr.artist)}
                              onOpenAlbumId={onOpenAlbumId}
                              onStartRadio={onStartRadio}
                              radioLoadingKey={radioLoadingKey}
                            />
                          ))}
                        </div>
                      </div>
                    )}
                  </div>
                )}
              </section>
            )}
          </div>
        )}
      </PageBody>
    </div>
  );
}
