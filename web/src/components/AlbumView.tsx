import { useQueryClient } from "@tanstack/react-query";
import { ArrowLeft } from "lucide-react";
import { useState } from "react";
import { tacetClient } from "@/api/client";
import { fmtAlbumQuality } from "@/api/format";
import type { Album, QueuePosition, QueueSource, RadioSeedKind, RadioStartOptions } from "@/api/types";
import { AlbumHero } from "@/components/album/AlbumHero";
import { AlbumTracklist } from "@/components/album/AlbumTracklist";
import { SimilarAlbumsShelf } from "@/components/album/SimilarAlbumsShelf";
import { Button } from "@/components/ui/button";
import { PageBody, PageHeader } from "@/components/ui/PageHeader";
import { SignalBadge } from "@/components/ui/SignalBadge";
import { queryKeys } from "@/lib/query";

interface AlbumViewProps {
  album: Album;
  backLabel: string;
  loadingTracks?: boolean;
  loadError?: string;
  currentTrackId?: string;
  isPlaying?: boolean;
  onBack: () => void;
  onOpenAlbum: (albumId: string) => void;
  onOpenArtist?: (artist: string) => void;
  onAlbumUpdated?: (album: Album) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onTogglePlayPause?: () => void;
  onAdd: (source: QueueSource, position?: QueuePosition) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string, options?: RadioStartOptions) => void;
  onNotify?: (title: string, detail?: string) => void;
  radioLoadingKey?: string | null;
}

export function AlbumView({
  album,
  backLabel,
  loadingTracks = false,
  loadError,
  currentTrackId,
  isPlaying,
  onBack,
  onOpenAlbum,
  onOpenArtist,
  onAlbumUpdated,
  onPlay,
  onTogglePlayPause,
  onAdd,
  onStartRadio,
  onNotify,
  radioLoadingKey,
}: AlbumViewProps) {
  const queryClient = useQueryClient();
  const [busyLibrary, setBusyLibrary] = useState(false);
  const [busyPrimary, setBusyPrimary] = useState(false);
  const [trackLibraryOverrides, setTrackLibraryOverrides] = useState<Record<string, boolean>>({});
  const [busyTrackIds, setBusyTrackIds] = useState<Record<string, boolean>>({});
  const [actionErr, setActionErr] = useState("");

  const isRemote = album.sourceType === "remote" || album.source !== "local";
  const provider = (album.provider || album.source || "local").toLowerCase();
  const externalId = album.externalId || album.id.replace(`${provider}:`, "");
  const qLabel = fmtAlbumQuality(album);
  const fullFormat =
    qLabel && qLabel.startsWith("DSD")
      ? qLabel
      : [album.primaryFormat, qLabel].filter(Boolean).join(" ");
  const tracks = album.tracks ?? [];
  const isAlbumActive = Boolean(currentTrackId && tracks.some((t) => t.id === currentTrackId));
  const isAlbumPlaying = Boolean(isAlbumActive && isPlaying);

  const handleToggleLibrary = async () => {
    if (!isRemote || busyLibrary) return;
    setBusyLibrary(true);
    setActionErr("");
    try {
      if (album.inLibrary) {
        await tacetClient.removeRemoteAlbum(album.id);
        onAlbumUpdated?.({
          ...album,
          inLibrary: false,
          versions: undefined,
          versionCount: 1,
          tracks: album.tracks?.map((t) => ({ ...t, inLibrary: false })),
        });
        onNotify?.("Removed from Library", album.title);
      } else {
        const saved = await tacetClient.addRemoteAlbum(provider, externalId);
        onAlbumUpdated?.({ ...album, ...saved, inLibrary: true });
        onNotify?.("Added to Library", album.title);
      }
    } catch (err) {
      setActionErr(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyLibrary(false);
    }
  };

  const handleMakePrimary = async () => {
    if (busyPrimary) return;
    setBusyPrimary(true);
    setActionErr("");
    try {
      const updated = await tacetClient.setPrimaryVersion(album.id);
      onAlbumUpdated?.(updated);
    } catch (err) {
      setActionErr(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyPrimary(false);
    }
  };

  const handleToggleRemoteTrack = async (trackId: string, inLibrary: boolean, trackExtId?: string) => {
    if (busyTrackIds[trackId]) return;
    setBusyTrackIds((prev) => ({ ...prev, [trackId]: true }));
    setActionErr("");
    try {
      const title = album.tracks?.find((t) => t.id === trackId)?.title;
      if (inLibrary) {
        await tacetClient.removeRemoteTrack(trackId);
        setTrackLibraryOverrides((prev) => ({ ...prev, [trackId]: false }));
        onNotify?.("Removed from Library", title);
      } else {
        await tacetClient.addRemoteTrack(provider, trackExtId || trackId.replace(`${provider}:`, ""));
        setTrackLibraryOverrides((prev) => ({ ...prev, [trackId]: true }));
        onNotify?.("Added to Library", title);
      }
      void queryClient.invalidateQueries({ queryKey: queryKeys.library.all });
    } catch (err) {
      setActionErr(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyTrackIds((prev) => ({ ...prev, [trackId]: false }));
    }
  };

  return (
    <div className="flex h-full min-h-0 flex-col">
      <PageHeader className="justify-between py-3">
        <Button type="button" variant="ghost" size="sm" onClick={onBack} className="-ml-2 text-foreground/85">
          <ArrowLeft className="h-4 w-4" />
          <span>{backLabel}</span>
        </Button>
        <SignalBadge provider={album.provider || album.source} format={fullFormat} size="md" />
      </PageHeader>

      <PageBody>
        <div className="px-4 sm:px-8 pt-6 sm:pt-8">
          {loadError && (
            <div role="alert" className="mb-6 rounded-xl border border-red-500/30 bg-red-950/50 px-4 py-3 text-sm text-red-200">
              {loadError}
            </div>
          )}
          {actionErr && (
            <div role="alert" className="mb-6 rounded-xl border border-red-500/30 bg-red-950/50 px-4 py-2.5 text-sm text-red-200">
              {actionErr}
            </div>
          )}

          <AlbumHero
            album={album}
            isRemote={isRemote}
            isAlbumActive={isAlbumActive}
            isAlbumPlaying={isAlbumPlaying}
            busyLibrary={busyLibrary}
            busyPrimary={busyPrimary}
            onOpenAlbum={onOpenAlbum}
            onOpenArtist={onOpenArtist}
            onPlay={onPlay}
            onTogglePlayPause={onTogglePlayPause}
            onAdd={onAdd}
            onStartRadio={onStartRadio}
            radioLoadingKey={radioLoadingKey}
            onToggleLibrary={() => void handleToggleLibrary()}
            onMakePrimary={() => void handleMakePrimary()}
          />

          <AlbumTracklist
            album={album}
            isRemote={isRemote}
            loadingTracks={loadingTracks}
            currentTrackId={currentTrackId}
            isPlaying={isPlaying}
            trackLibraryOverrides={trackLibraryOverrides}
            busyTrackIds={busyTrackIds}
            onOpenArtist={onOpenArtist}
            onPlay={onPlay}
            onTogglePlayPause={onTogglePlayPause}
            onAdd={onAdd}
            onToggleRemoteTrack={(trackId, inLibrary, trackExtId) =>
              void handleToggleRemoteTrack(trackId, inLibrary, trackExtId)
            }
            onStartRadio={onStartRadio}
            radioLoadingKey={radioLoadingKey}
          />

          <SimilarAlbumsShelf
            albumId={album.id}
            onOpenAlbum={onOpenAlbum}
            onPlay={onPlay}
            onStartRadio={onStartRadio}
            radioLoadingKey={radioLoadingKey}
          />
        </div>
      </PageBody>
    </div>
  );
}
