import { Volume2 } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { Navigate, Route, Routes, useLocation, useNavigate, useParams } from "react-router";
import type { Album, QueueItem, QueuePosition, QueueSource, RadioSeedKind, RadioStartOptions } from "@/api/types";
import { AlbumsView } from "@/components/AlbumsView";
import { AppTitlebar } from "@/components/AppTitlebar";
import { ConnectModal } from "@/components/ConnectModal";
import { DiscoverShelfView } from "@/components/DiscoverShelfView";
import { HeavyRotationView } from "@/components/HeavyRotationView";
import { MixesView } from "@/components/MixesView";
import { MixView } from "@/components/MixView";
import { PlayerBar } from "@/components/player/PlayerBar";
import { DesktopQueueDrawer, MobileQueueSheet } from "@/components/player/QueueDrawer";
import { AddToPlaylistProvider } from "@/components/playlists/AddToPlaylistContext";
import { PlaylistsView } from "@/components/PlaylistsView";
import { QobuzView } from "@/components/QobuzView";
import { RadioView } from "@/components/RadioView";
import { SettingsView } from "@/components/settings/SettingsView";
import { type AppSection, MobileBottomNav, Sidebar } from "@/components/Sidebar";
import { SongsView } from "@/components/SongsView";
import { Toaster } from "@/components/Toaster";
import { AmbientBackdrop } from "@/components/ui/artwork";
import { Button } from "@/components/ui/button";
import { TooltipProvider } from "@/components/ui/tooltip";
import {
  type AlbumLocationState,
  AlbumRoute,
  ArtistsRoute,
  HomeRoute,
  PlaylistRoute,
  SearchRoute,
} from "@/components/ViewRoutes";
import { useAppShortcuts, usePersistedPrefs, useServerSyncEffects } from "@/hooks/useAppEffects";
import { useDesktopMediaControls } from "@/hooks/useDesktopMediaControls";
import { useLocalPlayer } from "@/hooks/useLocalPlayer";
import type { ConnectionStatus } from "@/hooks/useTacet";
import { useToast } from "@/hooks/useToast";
import { windowChrome } from "@/lib/windowChrome";
import {
  albumPath,
  artistPath,
  mixIdFromRoute,
  mixPath,
  playlistPath,
  SECTION_LABELS,
  SECTION_PATHS,
  sectionFromPathname,
} from "@/routes";

const EMPTY_QUEUE: QueueItem[] = [];

export interface AppProps {
  onChangeServer?: () => void;
  onConnectionChange?: (connection: ConnectionStatus) => void;
  onPlaybackActiveChange?: (active: boolean) => void;
}

/** Reads the mix route params (`/mixes/:artistSlug/:variation`) inside the router context. */
function MixRouteElement({
  currentTrackId,
  onPlay,
  onAdd,
  onOpenAlbumId,
  onOpenArtist,
  onOpenPlaylist,
  onStartRadio,
  radioLoadingKey,
  onBack,
}: {
  currentTrackId?: string;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onAdd: (source: QueueSource, position?: QueuePosition) => void;
  onOpenAlbumId: (albumId: string) => void;
  onOpenArtist: (artistName: string, qobuzArtistId?: number) => void;
  onOpenPlaylist: (playlistId: string) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string, options?: RadioStartOptions) => void;
  radioLoadingKey?: string | null;
  onBack: () => void;
}) {
  const { artistSlug, variation } = useParams();
  return (
    <MixView
      mixId={mixIdFromRoute(artistSlug ?? "", variation ?? "")}
      currentTrackId={currentTrackId}
      onPlay={onPlay}
      onAdd={onAdd}
      onOpenAlbumId={onOpenAlbumId}
      onOpenArtist={onOpenArtist}
      onOpenPlaylist={onOpenPlaylist}
      onStartRadio={onStartRadio}
      radioLoadingKey={radioLoadingKey}
      onBack={onBack}
    />
  );
}

export function App({ onChangeServer, onConnectionChange, onPlaybackActiveChange }: AppProps) {
  const { nativePlayer, browserPlayer, tacet } = useLocalPlayer();
  const {
    groupVersions,
    setGroupVersions: handleGroupVersionsChange,
    discoverGenreIds,
    setDiscoverGenreIds: handleDiscoverGenreIdsChange,
  } = usePersistedPrefs();

  useServerSyncEffects(tacet.libraryStatus?.etag, tacet.qobuzStatus);

  const location = useLocation();
  const routerNavigate = useNavigate();
  const section = sectionFromPathname(location.pathname);

  const [searchFocusNonce, setSearchFocusNonce] = useState(0);
  const [queueOpen, setQueueOpen] = useState(false);
  const [connectOpen, setConnectOpen] = useState(false);
  const [albumAmbientArt, setAlbumAmbientArt] = useState<string | undefined>(undefined);
  const stageRef = useRef<HTMLElement | null>(null);

  const activeState = tacet.activeZone?.state;
  const playbackActive = activeState === "playing" || activeState === "buffering";

  useEffect(() => {
    onConnectionChange?.(tacet.connection);
  }, [onConnectionChange, tacet.connection]);

  useEffect(() => {
    onPlaybackActiveChange?.(playbackActive);
  }, [onPlaybackActiveChange, playbackActive]);

  const activeHasPlayable = Boolean(
    tacet.activeZone &&
      (tacet.activeZone.currentTrack ||
        (tacet.activeZone.queue?.length ?? 0) > 0 ||
        activeState === "playing" ||
        activeState === "paused"),
  );

  const scrollStageToTop = useCallback(() => {
    stageRef.current?.querySelectorAll<HTMLElement>("[data-scroll-stage]").forEach((el) => {
      el.scrollTo({ top: 0 });
    });
  }, []);

  // Clear album-page UltraBlur override when leaving an album route.
  useEffect(() => {
    if (!location.pathname.startsWith("/albums/")) {
      setAlbumAmbientArt(undefined);
    }
  }, [location.pathname]);

  const navigateSection = useCallback(
    (next: AppSection) => {
      if (next === "search") {
        setSearchFocusNonce((n) => n + 1);
      }
      const target = SECTION_PATHS[next];
      if (location.pathname !== target || (next === "search" && new URLSearchParams(location.search).has("player"))) {
        void routerNavigate(target);
      } else {
        scrollStageToTop();
      }
    },
    [location.pathname, location.search, routerNavigate, scrollStageToTop],
  );

  const handleOpenSearch = useCallback(() => navigateSection("search"), [navigateSection]);
  const handleTransport = useCallback(
    (action: Parameters<typeof tacet.transport>[0]) => {
      void tacet.transport(action);
    },
    [tacet.transport],
  );

  useAppShortcuts({
    activeState,
    activeHasPlayable,
    onTransport: handleTransport,
    onOpenSearch: handleOpenSearch,
  });

  const openAlbumById = useCallback(
    (albumId: string, hint?: Album) => {
      const state: AlbumLocationState = {
        album: hint,
        backLabel: SECTION_LABELS[section],
        fromApp: true,
      };
      const meta = hint ? { artist: hint.artist, title: hint.title } : undefined;
      void routerNavigate(albumPath(albumId, meta), { state });
    },
    [routerNavigate, section],
  );

  const openArtist = useCallback(
    (artistName: string, qobuzArtistId?: number) => {
      void routerNavigate(artistPath(artistName, qobuzArtistId));
    },
    [routerNavigate],
  );

  const handleOpenAlbum = useCallback((alb: Album) => openAlbumById(alb.id, alb), [openAlbumById]);
  const handleOpenAlbumId = useCallback((id: string) => openAlbumById(id), [openAlbumById]);
  const handlePlay = useCallback(
    (src: QueueSource, startIdx?: number) => tacet.playSource(src, startIdx),
    [tacet.playSource],
  );
  const { toasts, pushToast, dismissToast } = useToast();
  const handleNotify = useCallback(
    (title: string, detail?: string) => {
      pushToast({ tone: "info", title, detail });
    },
    [pushToast],
  );
  const handleAdd = useCallback(
    (src: QueueSource, pos?: QueuePosition) => {
      void tacet.addSource(src, pos).then((res) => {
        if (!res) return;
        const noun =
          src.type === "album"
            ? "Album"
            : src.type === "playlist"
              ? "Playlist"
              : src.type === "tracks" && src.trackIds.length > 1
                ? `${src.trackIds.length} tracks`
                : "Track";
        pushToast({
          tone: "info",
          title: pos === "next" ? "Playing Next" : "Added to Queue",
          detail: noun,
        });
      });
    },
    [tacet.addSource, pushToast],
  );
  const handleStartRadio = useCallback(
    (kind: RadioSeedKind, id: string, options?: RadioStartOptions) => {
      void tacet.startRadio(kind, id, options).then((res) => {
        if (!res?.station) return;
        const label = res.station.seedLabel?.trim();
        const isSuggestedAlbums = Boolean(options?.candidateAlbumIds?.length);
        const isSuggestedArtists = Boolean(options?.candidateArtistIds?.length);
        const kindLabel = isSuggestedAlbums
          ? "Suggested Albums Radio"
          : isSuggestedArtists
            ? "Suggested Artists Radio"
            : res.station.seedKind === "album"
              ? "Album Radio"
              : res.station.seedKind === "artist"
                ? "Artist Radio"
                : "Song Radio";
        const count = res.station.trackCount;
        const countLabel = `${count} ${count === 1 ? "track" : "tracks"}`;
        pushToast({
          tone: "radio",
          title: label ? `${label} Radio Started` : `${kindLabel} Started`,
          detail: `${kindLabel} · ${countLabel}`,
        });
      });
    },
    [tacet.startRadio, pushToast],
  );

  const handleJumpItem = useCallback((itemId: string) => void tacet.jumpItem(itemId), [tacet.jumpItem]);
  const handleRemoveItem = useCallback((itemId: string) => void tacet.removeItem(itemId), [tacet.removeItem]);
  const handleClearQueue = useCallback(() => void tacet.clearQueue(), [tacet.clearQueue]);
  const handleBackToArtists = useCallback(() => void routerNavigate("/artists"), [routerNavigate]);
  const handleOpenConnect = useCallback(() => setConnectOpen(true), []);
  const handleToggleQueue = useCallback(() => setQueueOpen((v) => !v), []);
  const handleSidebarNavigate = useCallback(
    (next: AppSection) => {
      if (next === "search") setSearchFocusNonce((n) => n + 1);
      if (location.pathname === SECTION_PATHS[next]) {
        scrollStageToTop();
      }
    },
    [location.pathname, scrollStageToTop],
  );
  const handleTogglePlayPause = useCallback(() => {
    handleTransport(tacet.activeZone?.state === "playing" ? "pause" : "play");
  }, [handleTransport, tacet.activeZone?.state]);
  const handleSeek = useCallback((sec: number) => void tacet.seek(sec), [tacet.seek]);
  const handleVolume = useCallback((vol: number) => void tacet.setVolume(vol), [tacet.setVolume]);
  const handleMute = useCallback((muted: boolean) => void tacet.setMute(muted), [tacet.setMute]);
  const handleShuffle = useCallback((enabled: boolean) => void tacet.setShuffle(enabled), [tacet.setShuffle]);
  const handleRepeat = useCallback(
    (mode: Parameters<typeof tacet.setRepeat>[0]) => void tacet.setRepeat(mode),
    [tacet.setRepeat],
  );
  const handleDiscover = useCallback(() => void tacet.discoverZones(), [tacet.discoverZones]);
  const handleStreamModeChange = useCallback(
    (mode: Parameters<typeof tacet.setStreamMode>[0]) => void tacet.setStreamMode(mode),
    [tacet.setStreamMode],
  );
  const handleLibraryWatchChange = useCallback(
    (enabled: boolean) => void tacet.setLibraryAutoScan({ libraryWatchEnabled: enabled }),
    [tacet.setLibraryAutoScan],
  );
  const handleLibraryScanIntervalChange = useCallback(
    (minutes: number) => void tacet.setLibraryAutoScan({ libraryScanIntervalMin: minutes }),
    [tacet.setLibraryAutoScan],
  );
  const handleGoToQobuz = useCallback(() => navigateSection("qobuz"), [navigateSection]);

  useDesktopMediaControls({
    activeZone: tacet.activeZone,
    getClockOffsetMs: tacet.getClockOffsetMs,
    onTransport: handleTransport,
    onSeek: handleSeek,
    onVolume: handleVolume,
    onShuffle: handleShuffle,
  });

  const isAlbumPage = location.pathname.startsWith("/albums/");
  const ambientTrack = isAlbumPage && albumAmbientArt ? undefined : tacet.activeZone?.currentTrack;
  const ambientArtwork = (isAlbumPage && albumAmbientArt) || ambientTrack?.artworkUrl;
  const ambientIntensity = isAlbumPage && albumAmbientArt ? "hero" : "subtle";

  const albumRouteElement = (
    <AlbumRoute
      qobuzConnected={Boolean(tacet.qobuzStatus?.authenticated)}
      currentTrackId={tacet.activeZone?.currentTrack?.id}
      isPlaying={tacet.activeZone?.state === "playing"}
      onAmbientArt={setAlbumAmbientArt}
      onOpenAlbum={handleOpenAlbumId}
      onOpenArtist={openArtist}
      onPlay={handlePlay}
      onTogglePlayPause={handleTogglePlayPause}
      onAdd={handleAdd}
      onStartRadio={handleStartRadio}
      onNotify={handleNotify}
      radioLoadingKey={tacet.radioLoadingKey}
    />
  );

  const artistsRouteElement = (
    <ArtistsRoute
      qobuzStatus={tacet.qobuzStatus}
      onSelectArtist={openArtist}
      onBackToArtists={handleBackToArtists}
      onOpenAlbum={handleOpenAlbum}
      onOpenAlbumId={handleOpenAlbumId}
      onPlay={handlePlay}
      onAdd={handleAdd}
      onStartRadio={handleStartRadio}
      radioLoadingKey={tacet.radioLoadingKey}
    />
  );

  return (
    <TooltipProvider delayDuration={250} skipDelayDuration={150}>
      <AddToPlaylistProvider
      qobuzConnected={Boolean(tacet.qobuzStatus?.authenticated)}
      defaultSyncToQobuz={
        Boolean(tacet.qobuzStatus?.authenticated) &&
        tacet.libraryStatus != null &&
        tacet.libraryStatus.localTracks === 0
      }
      onNotify={handleNotify}
    >
      <div className="relative flex h-dvh w-full flex-col overflow-hidden bg-[#09090b] text-foreground">
      <AmbientBackdrop artworkUrl={ambientArtwork} artworkColors={ambientTrack?.artworkColors} intensity={ambientIntensity} />

      {windowChrome && <AppTitlebar chrome={windowChrome} />}

      <div className="app-workspace relative z-10 flex-1 min-h-0 overflow-hidden">
        <Sidebar
          activeSection={section}
          libraryStatus={tacet.libraryStatus}
          onNavigate={handleSidebarNavigate}
        />
        {browserPlayer.needsUnlock && (
          <div
            role="alert"
            className="[grid-area:banner] flex items-center justify-between gap-3 border-b border-amber-400/25 bg-amber-400/10 px-4 py-2 text-xs text-amber-200 backdrop-blur-xl"
          >
            <span className="inline-flex items-center gap-2">
              <Volume2 className="h-3.5 w-3.5 text-amber-300" />
              Browser paused audio until you interact with this tab.
            </span>
            <Button type="button" size="sm" onClick={() => void browserPlayer.unlockAudio()}>
              Unlock Audio
            </Button>
          </div>
        )}

        <main ref={stageRef} className="[grid-area:stage] min-w-0 min-h-0 overflow-hidden">
          <Routes>
            <Route
              path="/"
              element={
                <HomeRoute
                  libraryStatus={tacet.libraryStatus}
                  qobuzStatus={tacet.qobuzStatus}
                  onOpenAlbum={handleOpenAlbum}
                  onNavigate={navigateSection}
                  onPlay={handlePlay}
                  onOpenMix={(mix) => void routerNavigate(mixPath(mix.id))}
                />
              }
            />
            <Route
              path="/mixes"
              element={
                <MixesView
                  onOpenMix={(mix) => void routerNavigate(mixPath(mix.id))}
                  onPlay={handlePlay}
                />
              }
            />
            <Route
              path="/mixes/:artistSlug/:variation"
              element={
                <MixRouteElement
                  currentTrackId={tacet.activeZone?.currentTrack?.id}
                  onPlay={handlePlay}
                  onAdd={handleAdd}
                  onOpenAlbumId={handleOpenAlbumId}
                  onOpenArtist={openArtist}
                  onOpenPlaylist={(id) => void routerNavigate(playlistPath(id))}
                  onStartRadio={handleStartRadio}
                  radioLoadingKey={tacet.radioLoadingKey}
                  onBack={() => routerNavigate("/")}
                />
              }
            />
            <Route
              path="/heavy-rotation"
              element={<HeavyRotationView onOpenAlbum={handleOpenAlbum} onPlay={handlePlay} />}
            />
            <Route
              path="/qobuz/discover/:slug"
              element={
                <DiscoverShelfView
                  discoverGenreIds={discoverGenreIds}
                  onOpenAlbum={handleOpenAlbum}
                  onPlay={handlePlay}
                />
              }
            />
            <Route
              path="/search"
              element={
                <SearchRoute
                  focusNonce={searchFocusNonce}
                  qobuzStatus={tacet.qobuzStatus}
                  currentTrackId={tacet.activeZone?.currentTrack?.id}
                  onOpenAlbum={handleOpenAlbum}
                  onOpenAlbumId={handleOpenAlbumId}
                  onOpenArtist={openArtist}
                  onOpenPlaylist={(id) => void routerNavigate(playlistPath(id))}
                  onPlay={handlePlay}
                  onAdd={handleAdd}
                  onStartRadio={handleStartRadio}
                  radioLoadingKey={tacet.radioLoadingKey}
                />
              }
            />
            <Route
              path="/albums"
              element={
                <AlbumsView
                  libraryStatus={tacet.libraryStatus}
                  groupVersions={groupVersions}
                  onOpenAlbum={handleOpenAlbum}
                  onPlay={handlePlay}
                />
              }
            />
            <Route path="/albums/:albumSlug/:albumKey" element={albumRouteElement} />
            <Route path="/albums/:albumKey" element={albumRouteElement} />
            <Route path="/artists" element={artistsRouteElement} />
            <Route path="/artists/:artistName" element={artistsRouteElement} />
            <Route
              path="/songs"
              element={
                <SongsView
                  currentTrackId={tacet.activeZone?.currentTrack?.id}
                  onOpenAlbumId={handleOpenAlbumId}
                  onOpenArtist={openArtist}
                  onPlay={handlePlay}
                  onAdd={handleAdd}
                  onStartRadio={handleStartRadio}
                  radioLoadingKey={tacet.radioLoadingKey}
                />
              }
            />
            <Route
              path="/playlists"
              element={
                <PlaylistsView
                  qobuzConnected={Boolean(tacet.qobuzStatus?.authenticated)}
                  onOpenPlaylist={(id) => void routerNavigate(playlistPath(id))}
                  onPlay={handlePlay}
                  onNotify={handleNotify}
                />
              }
            />
            <Route
              path="/playlists/:playlistKey"
              element={
                <PlaylistRoute
                  currentTrackId={tacet.activeZone?.currentTrack?.id}
                  qobuzConnected={Boolean(tacet.qobuzStatus?.authenticated)}
                  defaultSyncToQobuz={
                    Boolean(tacet.qobuzStatus?.authenticated) &&
                    tacet.libraryStatus != null &&
                    tacet.libraryStatus.localTracks === 0
                  }
                  onOpenAlbumId={handleOpenAlbumId}
                  onOpenArtist={openArtist}
                  onPlay={handlePlay}
                  onAdd={handleAdd}
                  onStartRadio={handleStartRadio}
                  onNotify={handleNotify}
                  radioLoadingKey={tacet.radioLoadingKey}
                />
              }
            />
            <Route
              path="/qobuz"
              element={
                <QobuzView
                  status={tacet.qobuzStatus}
                  onStatusChange={tacet.setQobuzStatus}
                  discoverGenreIds={discoverGenreIds}
                  onOpenAlbum={handleOpenAlbum}
                  onPlay={handlePlay}
                  onOpenSearch={handleOpenSearch}
                />
              }
            />
            <Route
              path={SECTION_PATHS.radio}
              element={<RadioView activeZone={tacet.activeZone} onPlay={handlePlay} />}
            />
            <Route
              path="/settings"
              element={
                <SettingsView
                  onChangeServer={onChangeServer}
                  nativePlayer={nativePlayer}
                  localZoneIds={browserPlayer.ownZoneIds ?? []}
                  libraryStatus={tacet.libraryStatus}
                  qobuzStatus={tacet.qobuzStatus}
                  streamMode={tacet.settings.streamMode}
                  libraryWatchEnabled={tacet.settings.libraryWatchEnabled ?? true}
                  libraryScanIntervalMin={tacet.settings.libraryScanIntervalMin ?? 60}
                  groupVersions={groupVersions}
                  discoverGenreIds={discoverGenreIds}
                  zones={tacet.zones}
                  discovering={tacet.discovering}
                  transcodeAvailable={Boolean(tacet.settings.transcodeAvailable)}
                  onStreamModeChange={handleStreamModeChange}
                  onLibraryWatchChange={handleLibraryWatchChange}
                  onLibraryScanIntervalChange={handleLibraryScanIntervalChange}
                  onGroupVersionsChange={handleGroupVersionsChange}
                  onDiscoverGenreIdsChange={handleDiscoverGenreIdsChange}
                  onQobuzStatusChange={tacet.setQobuzStatus}
                  onDiscover={handleDiscover}
                  onOpenConnect={handleOpenConnect}
                  onGoToQobuz={handleGoToQobuz}
                  onNotify={handleNotify}
                />
              }
            />
            <Route path="*" element={<Navigate to="/" replace />} />
          </Routes>
        </main>

        <DesktopQueueDrawer
          open={queueOpen}
          onOpenChange={setQueueOpen}
          items={tacet.activeZone?.queue ?? EMPTY_QUEUE}
          currentItemId={tacet.activeZone?.currentItemId}
          onJump={handleJumpItem}
          onRemove={handleRemoveItem}
          onClear={handleClearQueue}
          onAdd={handleAdd}
          onOpenArtist={openArtist}
        />
      </div>

      <Toaster
        toasts={toasts}
        onDismiss={dismissToast}
        error={tacet.error}
        onDismissError={tacet.clearError}
      />

      <div className="relative z-10 shrink-0">
        <PlayerBar
          zones={tacet.zones}
          activeZone={tacet.activeZone}
          getClockOffsetMs={tacet.getClockOffsetMs}
          discovering={tacet.discovering}
          transcodeAvailable={Boolean(tacet.settings.transcodeAvailable)}
          streamMode={tacet.settings.streamMode}
          qobuzMaxQuality={tacet.settings.qobuzMaxQuality}
          queueOpen={queueOpen}
          browserPlayer={browserPlayer}
          onTransport={handleTransport}
          onSeek={handleSeek}
          onVolume={handleVolume}
          onMute={handleMute}
          onShuffle={handleShuffle}
          onRepeat={handleRepeat}
          onSelectZone={tacet.selectZone}
          onTransferZone={tacet.transferTo}
          onDiscover={handleDiscover}
          onOpenConnect={handleOpenConnect}
          onToggleQueue={handleToggleQueue}
          onJumpItem={handleJumpItem}
          onOpenAlbum={handleOpenAlbumId}
          onOpenArtist={openArtist}
          onStartRadio={handleStartRadio}
          radioLoadingKey={tacet.radioLoadingKey}
          groups={tacet.groups}
          onCreateGroup={tacet.createGroup}
          onDeleteGroup={tacet.deleteGroup}
          onRelinkGroup={tacet.relinkGroup}
          onPatchGroup={tacet.patchGroup}
          savedRenderers={tacet.savedRenderers}
          onForgetRenderer={tacet.forgetRenderer}
          onSetZoneVolume={tacet.setZoneVolume}
          onSetZoneMute={tacet.setZoneMute}
        />

        <MobileBottomNav
          activeSection={section}
          onNavigate={(next) => {
            if (next === "search") setSearchFocusNonce((n) => n + 1);
          }}
        />
      </div>

      <MobileQueueSheet
        open={queueOpen}
        onOpenChange={setQueueOpen}
        items={tacet.activeZone?.queue ?? EMPTY_QUEUE}
        currentItemId={tacet.activeZone?.currentItemId}
        onJump={handleJumpItem}
        onRemove={handleRemoveItem}
        onClear={handleClearQueue}
        onAdd={handleAdd}
        onOpenArtist={(artist) => {
          setQueueOpen(false);
          openArtist(artist);
        }}
      />

      <ConnectModal
        open={connectOpen}
        externalError={tacet.error}
        onClose={() => setConnectOpen(false)}
        onConnect={(url) => tacet.connectZone(url)}
      />
      </div>
      </AddToPlaylistProvider>
    </TooltipProvider>
  );
}
