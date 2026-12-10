import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useCallback, useEffect, useRef } from "react";
import { Navigate, useLocation, useNavigate, useParams, useSearchParams } from "react-router";
import type { Album, QueuePosition, QueueSource, RadioSeedKind, RadioStartOptions } from "@/api/types";
import { AlbumView } from "@/components/AlbumView";
import { ArtistsView } from "@/components/ArtistsView";
import { HomeView } from "@/components/HomeView";
import { PlaylistView } from "@/components/PlaylistView";
import { SearchView } from "@/components/SearchView";
import type { AppSection } from "@/components/Sidebar";
import { Button } from "@/components/ui/button";
import type { useTacet } from "@/hooks/useTacet";
import { albumDetailQueryOptions } from "@/lib/prefetch";
import { queryErrorMessage, queryKeys } from "@/lib/query";
import { albumPath, decodeAlbumKey, decodePlaylistKey, playlistPath } from "@/routes";

export interface AlbumLocationState {
  album?: Album;
  backLabel?: string;
  fromApp?: boolean;
}

export function HomeRoute({
  libraryStatus,
  qobuzConnected,
  onOpenAlbum,
  onNavigate,
  onPlay,
  onStartRadio,
  radioLoadingKey,
}: {
  libraryStatus: ReturnType<typeof useTacet>["libraryStatus"];
  qobuzConnected: boolean;
  onOpenAlbum: (album: Album) => void;
  onNavigate: (section: AppSection) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string, options?: RadioStartOptions) => void;
  radioLoadingKey?: string | null;
}) {
  const [searchParams] = useSearchParams();
  // Backward-compatible redirect for legacy /?tab=qobuz OAuth callback URLs.
  if (searchParams.get("tab") === "qobuz") {
    return <Navigate to="/qobuz" replace />;
  }
  return (
    <HomeView
      libraryStatus={libraryStatus}
      qobuzConnected={qobuzConnected}
      onOpenAlbum={onOpenAlbum}
      onNavigate={onNavigate}
      onPlay={onPlay}
      onStartRadio={onStartRadio}
      radioLoadingKey={radioLoadingKey}
    />
  );
}

export function SearchRoute({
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
}: {
  focusNonce: number;
  qobuzStatus: ReturnType<typeof useTacet>["qobuzStatus"];
  currentTrackId?: string;
  onOpenAlbum: (album: Album) => void;
  onOpenAlbumId: (albumId: string) => void;
  onOpenArtist: (artistName: string, qobuzArtistId?: number) => void;
  onOpenPlaylist: (playlistId: string) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onAdd: (source: QueueSource, position?: QueuePosition) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string) => void;
  radioLoadingKey?: string | null;
}) {
  const [searchParams, setSearchParams] = useSearchParams();
  const query = searchParams.get("q") ?? "";

  const handleQueryChange = useCallback(
    (next: string) => {
      if (next) {
        setSearchParams({ q: next }, { replace: true });
      } else {
        setSearchParams({}, { replace: true });
      }
    },
    [setSearchParams],
  );

  return (
    <SearchView
      query={query}
      onQueryChange={handleQueryChange}
      focusNonce={focusNonce}
      qobuzStatus={qobuzStatus}
      currentTrackId={currentTrackId}
      onOpenAlbum={onOpenAlbum}
      onOpenAlbumId={onOpenAlbumId}
      onOpenArtist={onOpenArtist}
      onOpenPlaylist={onOpenPlaylist}
      onPlay={onPlay}
      onAdd={onAdd}
      onStartRadio={onStartRadio}
      radioLoadingKey={radioLoadingKey}
    />
  );
}

export function ArtistsRoute({
  qobuzStatus,
  onSelectArtist,
  onBackToArtists,
  onOpenAlbum,
  onOpenAlbumId,
  onPlay,
  onAdd,
  onStartRadio,
  radioLoadingKey,
}: {
  qobuzStatus: ReturnType<typeof useTacet>["qobuzStatus"];
  onSelectArtist: (artistName: string, qobuzArtistId?: number) => void;
  onBackToArtists: () => void;
  onOpenAlbum: (album: Album) => void;
  onOpenAlbumId: (albumId: string) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onAdd: (source: QueueSource, position?: QueuePosition) => void;
  onStartRadio: (kind: RadioSeedKind, id: string, options?: RadioStartOptions) => void;
  radioLoadingKey?: string | null;
}) {
  const { artistName } = useParams<{ artistName?: string }>();
  const [searchParams] = useSearchParams();
  const rawQobuzId = searchParams.get("qobuzId");
  const parsedId = rawQobuzId ? Number(rawQobuzId) : Number.NaN;
  const qobuzArtistId = Number.isFinite(parsedId) && parsedId > 0 ? parsedId : undefined;

  return (
    <ArtistsView
      qobuzStatus={qobuzStatus}
      initialArtist={artistName}
      initialQobuzArtistId={qobuzArtistId}
      onSelectArtist={onSelectArtist}
      onBackToArtists={onBackToArtists}
      onOpenAlbum={onOpenAlbum}
      onOpenAlbumId={onOpenAlbumId}
      onPlay={onPlay}
      onAdd={onAdd}
      onStartRadio={onStartRadio}
      radioLoadingKey={radioLoadingKey}
    />
  );
}

export function AlbumRoute({
  qobuzConnected,
  currentTrackId,
  isPlaying,
  onAmbientArt,
  onOpenAlbum,
  onOpenArtist,
  onPlay,
  onTogglePlayPause,
  onAdd,
  onStartRadio,
  onNotify,
  radioLoadingKey,
}: {
  qobuzConnected: boolean;
  currentTrackId?: string;
  isPlaying: boolean;
  onAmbientArt?: (artworkUrl?: string) => void;
  onOpenAlbum: (albumId: string) => void;
  onOpenArtist: (artistName: string, qobuzArtistId?: number) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onTogglePlayPause?: () => void;
  onAdd: (source: QueueSource, position?: QueuePosition) => void;
  onStartRadio: (kind: RadioSeedKind, id: string, options?: RadioStartOptions) => void;
  onNotify?: (title: string, detail?: string) => void;
  radioLoadingKey?: string | null;
}) {
  const { albumKey } = useParams<{ albumKey: string }>();
  const albumId = albumKey ? decodeAlbumKey(albumKey) : undefined;
  const location = useLocation();
  const routerNavigate = useNavigate();
  const queryClient = useQueryClient();
  const state = (location.state as AlbumLocationState | null) ?? null;
  const hint = state?.album && state.album.id === albumId ? state.album : undefined;

  const albumQuery = useQuery<Album>({
    ...albumDetailQueryOptions(albumId ?? "", { qobuzConnected, hint }),
    enabled: Boolean(albumId),
    placeholderData: hint,
  });

  const album = albumQuery.data ?? null;
  const errMsg = queryErrorMessage(albumQuery.error);

  const handleAlbumUpdated = useCallback(
    (updated: Album) => {
      if (albumId) {
        queryClient.setQueryData(queryKeys.album(albumId), updated);
      }
      void queryClient.invalidateQueries({ queryKey: queryKeys.library.all });
    },
    [albumId, queryClient],
  );

  useEffect(() => {
    onAmbientArt?.(album?.artworkUrl);
  }, [album?.artworkUrl, onAmbientArt]);

  // Silently canonicalize short/legacy album URLs to /albums/<artist-album>/<key>.
  const canonicalRef = useRef({ pathname: location.pathname, state });
  canonicalRef.current = { pathname: location.pathname, state };
  useEffect(() => {
    if (!album) return;
    const canonical = albumPath(album.id, { artist: album.artist, title: album.title });
    if (canonicalRef.current.pathname !== canonical) {
      void routerNavigate(canonical, { replace: true, state: canonicalRef.current.state });
    }
  }, [album, routerNavigate]);

  const handleBack = useCallback(() => {
    if (state?.fromApp) {
      void routerNavigate(-1);
    } else {
      void routerNavigate("/albums");
    }
  }, [routerNavigate, state?.fromApp]);

  if (errMsg && !album) {
    return (
      <div className="h-full overflow-y-auto p-6 sm:p-8 space-y-4">
        <div role="alert" className="rounded-xl border border-red-500/30 bg-red-950/50 px-4 py-3 text-sm text-red-200">
          {errMsg}
        </div>
        <Button type="button" variant="secondary" size="sm" onClick={handleBack}>
          Back to Albums
        </Button>
      </div>
    );
  }

  if (!album) {
    return (
      <div className="flex h-full items-center justify-center text-sm text-muted-foreground">
        Loading album…
      </div>
    );
  }

  return (
    <AlbumView
      key={album.id}
      album={album}
      backLabel={state?.backLabel ?? "Albums"}
      loadingTracks={albumQuery.isFetching && (album.tracks?.length ?? 0) === 0}
      loadError={errMsg}
      currentTrackId={currentTrackId}
      isPlaying={isPlaying}
      onBack={handleBack}
      onOpenAlbum={onOpenAlbum}
      onOpenArtist={onOpenArtist}
      onAlbumUpdated={handleAlbumUpdated}
      onPlay={onPlay}
      onTogglePlayPause={onTogglePlayPause}
      onAdd={onAdd}
      onStartRadio={onStartRadio}
      onNotify={onNotify}
      radioLoadingKey={radioLoadingKey}
    />
  );
}

export function PlaylistRoute({
  currentTrackId,
  qobuzConnected,
  defaultSyncToQobuz,
  onOpenAlbumId,
  onOpenArtist,
  onPlay,
  onAdd,
  onStartRadio,
  onNotify,
  radioLoadingKey,
}: {
  currentTrackId?: string;
  qobuzConnected?: boolean;
  defaultSyncToQobuz?: boolean;
  onOpenAlbumId: (albumId: string) => void;
  onOpenArtist: (artistName: string) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onAdd: (source: QueueSource, position?: QueuePosition) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string) => void;
  onNotify?: (title: string, detail?: string) => void;
  radioLoadingKey?: string | null;
}) {
  const { playlistKey } = useParams<{ playlistKey: string }>();
  const routerNavigate = useNavigate();
  const playlistId = decodePlaylistKey(playlistKey ?? "");

  return (
    <PlaylistView
      key={playlistId}
      playlistId={playlistId}
      currentTrackId={currentTrackId}
      qobuzConnected={qobuzConnected}
      defaultSyncToQobuz={defaultSyncToQobuz}
      onBack={() => {
        // Return to whatever screen opened the playlist (search, another
        // playlist); fall back to the playlists list on a cold deep link.
        const idx = Number(window.history.state?.idx ?? 0);
        if (idx > 0) {
          void routerNavigate(-1);
        } else {
          void routerNavigate("/playlists");
        }
      }}
      onOpenPlaylist={(id) => void routerNavigate(playlistPath(id))}
      onOpenAlbumId={onOpenAlbumId}
      onOpenArtist={onOpenArtist}
      onPlay={onPlay}
      onAdd={onAdd}
      onStartRadio={onStartRadio}
      onNotify={onNotify}
      radioLoadingKey={radioLoadingKey}
    />
  );
}
