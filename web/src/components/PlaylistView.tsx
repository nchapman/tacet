import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowDown,
  ArrowLeft,
  ArrowUp,
  Check,
  Cloud,
  CloudOff,
  Copy,
  GripVertical,
  ListMusic,
  ListPlus,
  Loader2,
  Pencil,
  Play,
  Plus,
  RefreshCw,
  SkipForward,
  Trash2,
  X,
} from "lucide-react";
import { useEffect, useState } from "react";
import { TacetAPIError, tacetClient } from "@/api/client";
import { fmtCount, fmtDuration, fmtTotalDuration } from "@/api/format";
import type { PlaylistDetail, PlaylistItem, QueuePosition, QueueSource, RadioSeedKind, Track } from "@/api/types";
import { trackToPlaylistInput } from "@/components/playlists/AddToPlaylistContext";
import { PlaylistArtwork } from "@/components/playlists/PlaylistArtwork";
import { RemotePlaylistView } from "@/components/RemotePlaylistView";
import { TrackRowActions } from "@/components/TrackRowActions";
import { AlbumArt } from "@/components/ui/artwork";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Tip } from "@/components/ui/tooltip";
import { queryErrorMessage, queryKeys } from "@/lib/query";
import { cn } from "@/lib/utils";

interface PlaylistViewProps {
  playlistId: string;
  currentTrackId?: string;
  qobuzConnected?: boolean;
  defaultSyncToQobuz?: boolean;
  onBack: () => void;
  onOpenPlaylist?: (playlistId: string) => void;
  onOpenAlbumId: (albumId: string) => void;
  onOpenArtist: (artistName: string) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onAdd: (source: QueueSource, position?: QueuePosition) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string) => void;
  onNotify?: (title: string, detail?: string) => void;
  radioLoadingKey?: string | null;
}

export function PlaylistView({
  playlistId,
  currentTrackId,
  qobuzConnected = false,
  defaultSyncToQobuz = false,
  onBack,
  onOpenPlaylist,
  onOpenAlbumId,
  onOpenArtist,
  onPlay,
  onAdd,
  onStartRadio,
  onNotify,
  radioLoadingKey,
}: PlaylistViewProps) {
  const qc = useQueryClient();
  const [suggestScopeOverride, setSuggestScopeOverride] = useState<
    "all" | "local" | "qobuz" | null
  >(null);
  const [addingTrackId, setAddingTrackId] = useState<string | null>(null);
  const [dismissedSuggestionIds, setDismissedSuggestionIds] = useState<Set<string>>(() => new Set());
  const [refreshExcludeIds, setRefreshExcludeIds] = useState<string[]>([]);
  const [refreshNonce, setRefreshNonce] = useState(0);

  useEffect(() => {
    setSuggestScopeOverride(null);
    setConfirmSyncAction(null);
  }, [playlistId]);

  const { data: playlist, isLoading, error } = useQuery({
    queryKey: queryKeys.playlists.detail(playlistId),
    queryFn: ({ signal }) => tacetClient.getPlaylist(playlistId, { signal }),
  });

  // Default local playlists to Local suggestions and Qobuz playlists to Qobuz suggestions,
  // while letting the user switch freely between All, Local, and Qobuz.
  const defaultSuggestScope: "local" | "qobuz" =
    qobuzConnected && playlist?.source === "qobuz" ? "qobuz" : "local";
  const effectiveSuggestScope: "all" | "local" | "qobuz" = qobuzConnected
    ? (suggestScopeOverride ?? defaultSuggestScope)
    : "local";

  useEffect(() => {
    setDismissedSuggestionIds(new Set());
    setRefreshExcludeIds([]);
    setRefreshNonce(0);
  }, [playlistId, effectiveSuggestScope]);

  const canSuggest = Boolean(playlist && !playlist.isReadOnly && playlist.items.length > 0);
  const {
    data: suggestionsData,
    isFetching: suggestionsFetching,
    isError: suggestionsError,
  } = useQuery({
    queryKey: [
      ...queryKeys.playlists.suggestions(playlistId, effectiveSuggestScope),
      refreshNonce,
    ] as const,
    queryFn: ({ signal }) =>
      tacetClient.getPlaylistSuggestions(
        playlistId,
        {
          limit: 12,
          scope: effectiveSuggestScope,
          ...(refreshExcludeIds.length > 0 ? { exclude: refreshExcludeIds.join(",") } : {}),
        },
        { signal },
      ),
    enabled: canSuggest,
    staleTime: 5 * 60 * 1000,
    // Keep the current playlist's rows mounted while Refresh or scope switching fetches
    // so the list doesn't collapse and jump the page scroll position.
    placeholderData: (prev, prevQuery) =>
      prevQuery?.queryKey[2] === playlistId ? prev : undefined,
  });

  const existingTrackIds = new Set((playlist?.items ?? []).map((i) => i.trackId));
  const suggestedTracks = (suggestionsData?.tracks ?? []).filter(
    (t) => !existingTrackIds.has(t.id) && !dismissedSuggestionIds.has(t.id),
  );

  const handleRefreshSuggestions = () => {
    const shownIds = (suggestionsData?.tracks ?? []).map((t) => t.id);
    setDismissedSuggestionIds(new Set());
    // Exclude previously displayed suggestions so Refresh surfaces a genuinely new batch;
    // if a previous refresh exhausted the pool, cycle back to fresh recommendations.
    if (shownIds.length === 0 && refreshExcludeIds.length > 0) {
      setRefreshExcludeIds([]);
    } else if (shownIds.length > 0) {
      setRefreshExcludeIds((prev) => Array.from(new Set([...prev, ...shownIds])).slice(-60));
    }
    setRefreshNonce((n) => n + 1);
  };

  const handleAddSuggestedTrack = async (track: Track) => {
    if (!playlist || addingTrackId !== null || busyItemId !== null || saving) return;
    setAddingTrackId(track.id);
    try {
      const res = await tacetClient.addPlaylistTracks(playlist.id, {
        tracks: [trackToPlaylistInput(track)],
        allowDuplicates: false,
      });
      syncPlaylistCache(res.playlist);
      setDismissedSuggestionIds((prev) => {
        const next = new Set(prev);
        next.add(track.id);
        return next;
      });
      onNotify?.(
        "Added to Playlist",
        res.localOnly ? `${track.title} (local only)` : track.title,
      );
    } catch (err) {
      onNotify?.("Add Failed", queryErrorMessage(err));
    } finally {
      setAddingTrackId(null);
    }
  };

  const [editing, setEditing] = useState(false);
  const [editName, setEditName] = useState("");
  const [editDesc, setEditDesc] = useState("");
  const [saving, setSaving] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [confirmSyncAction, setConfirmSyncAction] = useState<"enable" | "disable" | null>(null);
  const [dupOpen, setDupOpen] = useState(false);
  const [dupName, setDupName] = useState("");
  const [dupSyncToQobuz, setDupSyncToQobuz] = useState(false);
  const [busyItemId, setBusyItemId] = useState<string | null>(null);
  const [draggedItemId, setDraggedItemId] = useState<string | null>(null);
  const [dragOverIdx, setDragOverIdx] = useState<number | null>(null);

  const syncPlaylistCache = (updated: PlaylistDetail) => {
    qc.setQueryData(queryKeys.playlists.detail(playlistId), updated);
    void qc.invalidateQueries({ queryKey: queryKeys.playlists.list() });
  };

  const startEditing = () => {
    if (!playlist) return;
    setEditName(playlist.name);
    setEditDesc(playlist.description ?? "");
    setEditing(true);
  };

  const handleSaveMeta = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!playlist || !editName.trim()) return;
    setSaving(true);
    try {
      const updated = await tacetClient.updatePlaylist(playlist.id, {
        name: editName.trim(),
        description: editDesc.trim(),
      });
      syncPlaylistCache(updated);
      setEditing(false);
      onNotify?.("Playlist Updated", updated.name);
    } catch (err) {
      onNotify?.("Update Failed", queryErrorMessage(err));
    } finally {
      setSaving(false);
    }
  };

  const openDuplicate = () => {
    if (!playlist) return;
    const suffix = " (Copy)";
    const base = playlist.name.slice(0, Math.max(1, 160 - suffix.length));
    setDupName(`${base}${suffix}`);
    setDupSyncToQobuz(qobuzConnected && (playlist.source === "qobuz" || defaultSyncToQobuz));
    setDupOpen(true);
  };

  const handleDuplicate = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!playlist || saving) return;
    const trimmed = dupName.trim();
    if (!trimmed) return;
    setSaving(true);
    try {
      const copy = await tacetClient.copyPlaylist(playlist.id, {
        name: trimmed,
        syncToQobuz: qobuzConnected && dupSyncToQobuz,
      });
      void qc.invalidateQueries({ queryKey: queryKeys.playlists.list() });
      onNotify?.(
        copy.source === "qobuz" ? "Duplicated to Qobuz" : "Playlist Duplicated",
        copy.name,
      );
      setDupOpen(false);
      onOpenPlaylist?.(copy.id);
    } catch (err) {
      onNotify?.("Duplicate Failed", queryErrorMessage(err));
    } finally {
      setSaving(false);
    }
  };

  const handleToggleQobuzSync = async (enable: boolean) => {
    if (!playlist || saving) return;
    setSaving(true);
    try {
      const updated = await tacetClient.updatePlaylist(playlist.id, { syncToQobuz: enable });
      syncPlaylistCache(updated);
      setConfirmSyncAction(null);
      onNotify?.(
        enable ? "Synced to Qobuz" : "Qobuz Sync Turned Off",
        enable ? playlist.name : `${playlist.name} kept locally`,
      );
    } catch (err) {
      onNotify?.("Update Failed", queryErrorMessage(err));
    } finally {
      setSaving(false);
    }
  };

  const handleDeletePlaylist = async () => {
    if (!playlist || saving) return;
    setSaving(true);
    try {
      await tacetClient.deletePlaylist(playlist.id);
      qc.removeQueries({ queryKey: queryKeys.playlists.detail(playlist.id) });
      void qc.invalidateQueries({ queryKey: queryKeys.playlists.list() });
      onNotify?.("Playlist Deleted", playlist.name);
      setConfirmDelete(false);
      onBack();
    } catch (err) {
      onNotify?.("Delete Failed", queryErrorMessage(err));
    } finally {
      setSaving(false);
    }
  };

  const handleRemoveItem = async (item: PlaylistItem) => {
    if (!playlist || busyItemId !== null) return;
    setBusyItemId(item.id);
    try {
      const updated = await tacetClient.removePlaylistTrack(playlist.id, item.id);
      syncPlaylistCache(updated);
      onNotify?.("Removed from Playlist", item.track.title);
    } catch (err) {
      onNotify?.("Remove Failed", queryErrorMessage(err));
    } finally {
      setBusyItemId(null);
    }
  };

  const handleMoveItem = async (itemId: string, toPosition: number) => {
    if (!playlist || busyItemId !== null) return;
    const fromIdx = playlist.items.findIndex((i) => i.id === itemId);
    if (fromIdx < 0 || fromIdx === toPosition) return;
    setBusyItemId(itemId);
    const previous = playlist;
    // Optimistically reorder so Qobuz and local drags never snap back mid-flight.
    const nextItems = [...playlist.items];
    const [moved] = nextItems.splice(fromIdx, 1);
    nextItems.splice(toPosition, 0, moved);
    const optimistic: PlaylistDetail = {
      ...playlist,
      items: nextItems.map((it, idx) => ({ ...it, position: idx })),
    };
    void qc.cancelQueries({ queryKey: queryKeys.playlists.detail(playlist.id) });
    qc.setQueryData(queryKeys.playlists.detail(playlist.id), optimistic);
    try {
      const updated = await tacetClient.movePlaylistTrack(playlist.id, itemId, toPosition);
      syncPlaylistCache(updated);
    } catch (err) {
      qc.setQueryData(queryKeys.playlists.detail(playlist.id), previous);
      onNotify?.("Reorder Failed", queryErrorMessage(err));
    } finally {
      setBusyItemId(null);
    }
  };

  if (isLoading) {
    return (
      <div className="flex items-center justify-center py-24 text-sm text-muted-foreground">
        <Loader2 className="mr-2 h-4 w-4 animate-spin" />
        Loading playlist…
      </div>
    );
  }

  if (error || !playlist) {
    // A `qobuz:<id>` key the server reports as not-found may still exist as a
    // public Qobuz playlist — fall back to a read-only remote view. Other
    // errors (network blips, 5xx) keep the normal error state so we never
    // swap a transient failure for the remote browser.
    const notFound = error instanceof TacetAPIError && error.status === 404;
    const remoteId = playlistId.startsWith("qobuz:")
      ? Number(playlistId.slice("qobuz:".length))
      : NaN;
    if (notFound && Number.isFinite(remoteId) && remoteId > 0) {
      return (
        <RemotePlaylistView
          remoteId={remoteId}
          onBack={onBack}
          onOpenPlaylist={onOpenPlaylist ?? onBack}
          onPlay={onPlay}
        />
      );
    }
    return (
      <div className="mx-auto max-w-2xl px-6 py-16 text-center space-y-4">
        <p className="text-sm text-red-300">{error ? queryErrorMessage(error) : "Playlist not found"}</p>
        <Button type="button" variant="outline" size="sm" onClick={onBack}>
          <ArrowLeft className="h-4 w-4" />
          Back to Playlists
        </Button>
      </div>
    );
  }

  const playableCount = playlist.items.filter((i) => i.available).length;
  const durationLabel = playlist.durationSec > 0 ? fmtTotalDuration(playlist.durationSec) : null;

  return (
    <div className="h-full overflow-y-auto">
      <div className="mx-auto max-w-[1400px] px-4 sm:px-8 py-6 sm:py-8 space-y-8">
      <button
        type="button"
        onClick={onBack}
        className="inline-flex items-center gap-1.5 text-xs font-medium text-muted-foreground hover:text-foreground transition-colors cursor-pointer"
      >
        <ArrowLeft className="h-3.5 w-3.5" />
        Playlists
      </button>

      {/* Hero */}
      <div className="flex flex-col sm:flex-row items-center sm:items-end gap-6 sm:gap-8">
        <PlaylistArtwork
          artworkUrl={playlist.artworkUrl}
          mosaicArtworkUrls={playlist.mosaicArtworkUrls}
          alt={playlist.name}
          size="lg"
          className="h-44 w-44 sm:h-52 sm:w-52 shrink-0 rounded-2xl ring-1 ring-white/15 shadow-2xl"
        />

        <div className="min-w-0 flex-1 space-y-3 text-center sm:text-left w-full">
          <div className="text-[11px] font-semibold uppercase tracking-widest text-muted-foreground/70">
            {playlist.source === "qobuz"
              ? playlist.isReadOnly
                ? "Qobuz Playlist · Read-only"
                : "Qobuz Playlist"
              : "Playlist"}
          </div>

          {editing ? (
            <form onSubmit={handleSaveMeta} className="space-y-2.5 max-w-lg mx-auto sm:mx-0">
              <Input
                value={editName}
                onChange={(e) => setEditName(e.target.value)}
                placeholder="Playlist name"
                maxLength={160}
                autoFocus
                className="h-9 bg-white/[0.06] border-white/15 text-base font-semibold"
              />
              <Input
                value={editDesc}
                onChange={(e) => setEditDesc(e.target.value)}
                placeholder="Add an optional description…"
                maxLength={2000}
                className="h-9 bg-white/[0.04] border-white/10 text-sm"
              />
              <div className="flex items-center justify-center sm:justify-start gap-2">
                <Button type="submit" size="sm" disabled={!editName.trim() || saving} className="h-8 rounded-full px-4">
                  {saving ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Check className="h-3.5 w-3.5" />}
                  Save
                </Button>
                <Button
                  type="button"
                  size="sm"
                  variant="ghost"
                  onClick={() => setEditing(false)}
                  className="h-8 rounded-full px-3"
                >
                  Cancel
                </Button>
              </div>
            </form>
          ) : (
            <>
              <h1 className="text-2xl sm:text-4xl font-bold tracking-tight text-foreground break-words">
                {playlist.name}
              </h1>
              {playlist.description && (
                <p className="max-w-2xl text-sm text-muted-foreground">{playlist.description}</p>
              )}
              <div className="text-xs sm:text-sm text-muted-foreground">
                {fmtCount(playlist.trackCount)} {playlist.trackCount === 1 ? "track" : "tracks"}
                {durationLabel ? ` · ${durationLabel}` : ""}
              </div>
            </>
          )}

          {!editing && (
            <div className="flex flex-wrap items-center justify-center sm:justify-start gap-2 pt-1">
              <Button
                type="button"
                size="sm"
                disabled={playableCount === 0}
                className="h-9 rounded-full px-5 font-medium"
                onClick={() => onPlay({ type: "playlist", playlistId: playlist.id }, 0)}
              >
                <Play className="h-4 w-4 fill-current" />
                Play
              </Button>

              <Tip label="Play Next">
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  disabled={playableCount === 0}
                  aria-label="Play next"
                  className="h-9 w-9 rounded-full bg-white/[0.07] hover:bg-white/[0.14] text-foreground"
                  onClick={() => onAdd({ type: "playlist", playlistId: playlist.id }, "next")}
                >
                  <SkipForward className="h-4 w-4" />
                </Button>
              </Tip>

              <Tip label="Add to Queue">
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  disabled={playableCount === 0}
                  aria-label="Add to queue"
                  className="h-9 w-9 rounded-full bg-white/[0.07] hover:bg-white/[0.14] text-foreground"
                  onClick={() => onAdd({ type: "playlist", playlistId: playlist.id }, "end")}
                >
                  <ListPlus className="h-4 w-4" />
                </Button>
              </Tip>

              <Tip label="Duplicate Playlist">
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  disabled={saving}
                  aria-label="Duplicate playlist"
                  className="h-9 w-9 rounded-full bg-white/[0.07] hover:bg-white/[0.14] text-foreground"
                  onClick={openDuplicate}
                >
                  <Copy className="h-4 w-4" />
                </Button>
              </Tip>

              {playlist.isReadOnly && playlist.source === "qobuz" && (
                <Tip label="Synced from Qobuz (read-only)">
                  <span
                    tabIndex={0}
                    aria-label="Synced from Qobuz (read-only)"
                    className="inline-flex h-9 w-9 items-center justify-center rounded-full bg-white/[0.07] text-muted-foreground"
                  >
                    <Cloud className="h-4 w-4" />
                  </span>
                </Tip>
              )}

              {!playlist.isReadOnly && qobuzConnected && (
                confirmSyncAction ? (
                  <div className="flex items-center gap-1.5 rounded-full bg-white/[0.08] border border-white/15 pl-3 pr-1.5 py-1">
                    <span className="text-xs text-foreground/90">
                      {confirmSyncAction === "enable"
                        ? "Sync this playlist to Qobuz?"
                        : "Remove from Qobuz & keep locally?"}
                    </span>
                    <Button
                      type="button"
                      size="sm"
                      disabled={saving}
                      className="h-7 rounded-full bg-white hover:bg-white/90 text-black px-3 text-xs"
                      onClick={() => void handleToggleQobuzSync(confirmSyncAction === "enable")}
                    >
                      {saving ? (
                        <Loader2 className="h-3 w-3 animate-spin" />
                      ) : confirmSyncAction === "enable" ? (
                        "Sync"
                      ) : (
                        "Yes"
                      )}
                    </Button>
                    <Button
                      type="button"
                      size="icon-sm"
                      variant="ghost"
                      aria-label={
                        confirmSyncAction === "enable"
                          ? "Cancel syncing to Qobuz"
                          : "Cancel turning off Qobuz sync"
                      }
                      className="h-7 w-7 rounded-full text-muted-foreground hover:text-white"
                      onClick={() => setConfirmSyncAction(null)}
                    >
                      <X className="h-3.5 w-3.5" />
                    </Button>
                  </div>
                ) : (
                  <Tip label={playlist.source === "qobuz" ? "Synced to Qobuz (click to turn off)" : "Sync to Qobuz"}>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon"
                      disabled={saving}
                      aria-pressed={playlist.source === "qobuz"}
                      aria-label="Sync to Qobuz"
                      onClick={() =>
                        setConfirmSyncAction(playlist.source === "qobuz" ? "disable" : "enable")
                      }
                      className={cn(
                        "h-9 w-9 rounded-full bg-white/[0.07] hover:bg-white/[0.14]",
                        playlist.source === "qobuz"
                          ? "text-foreground"
                          : "text-muted-foreground hover:text-foreground",
                      )}
                    >
                      {saving ? (
                        <Loader2 className="h-4 w-4 animate-spin" />
                      ) : playlist.source === "qobuz" ? (
                        <Cloud className="h-4 w-4" />
                      ) : (
                        <CloudOff className="h-4 w-4" />
                      )}
                    </Button>
                  </Tip>
                )
              )}

              {!playlist.isReadOnly && (
                <>
                  <Tip label="Edit Details">
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon"
                      disabled={saving}
                      aria-label="Edit playlist"
                      className="h-9 w-9 rounded-full bg-white/[0.07] hover:bg-white/[0.14] text-foreground"
                      onClick={startEditing}
                    >
                      <Pencil className="h-4 w-4" />
                    </Button>
                  </Tip>

                  {confirmDelete ? (
                    <div className="flex items-center gap-1.5 rounded-full bg-red-500/15 border border-red-500/30 pl-3 pr-1.5 py-1">
                      <span className="text-xs text-red-200">Delete?</span>
                      <Button
                        type="button"
                        size="sm"
                        disabled={saving}
                        className="h-7 rounded-full bg-red-600 hover:bg-red-500 text-white px-3 text-xs"
                        onClick={handleDeletePlaylist}
                      >
                        {saving ? <Loader2 className="h-3 w-3 animate-spin" /> : "Yes"}
                      </Button>
                      <Button
                        type="button"
                        size="icon-sm"
                        variant="ghost"
                        aria-label="Cancel delete"
                        className="h-7 w-7 rounded-full text-red-200 hover:text-white"
                        onClick={() => setConfirmDelete(false)}
                      >
                        <X className="h-3.5 w-3.5" />
                      </Button>
                    </div>
                  ) : (
                    <Tip label="Delete Playlist">
                      <Button
                        type="button"
                        variant="ghost"
                        size="icon"
                        aria-label="Delete playlist"
                        className="h-9 w-9 rounded-full bg-white/[0.07] hover:bg-red-500/20 hover:text-red-300 text-muted-foreground"
                        onClick={() => setConfirmDelete(true)}
                      >
                        <Trash2 className="h-4 w-4" />
                      </Button>
                    </Tip>
                  )}
                </>
              )}
            </div>
          )}
        </div>
      </div>

      {/* Tracklist */}
      {playlist.items.length === 0 ? (
        <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-white/10 bg-white/[0.02] px-6 py-16 text-center">
          <ListMusic className="mb-2.5 h-8 w-8 text-muted-foreground/40" />
          <p className="text-sm font-medium text-foreground">This playlist is empty</p>
          <p className="mt-1 text-xs text-muted-foreground">
            Use the Add to Playlist button on any track, album, or queue to add music here.
          </p>
        </div>
      ) : (
        <div className="divide-y divide-white/[0.05] rounded-xl border border-white/[0.06] bg-white/[0.02] overflow-hidden">
          {playlist.items.map((item, idx) => {
            const isCurrent = item.track.id === currentTrackId;
            const isBusy = busyItemId === item.id;
            const anyBusy = busyItemId !== null;
            return (
              <div
                key={item.id}
                draggable={!playlist.isReadOnly}
                onDragStart={() => setDraggedItemId(item.id)}
                onDragOver={(e) => {
                  if (!draggedItemId) return;
                  e.preventDefault();
                  setDragOverIdx(idx);
                }}
                onDragLeave={(e) => {
                  if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
                    setDragOverIdx((cur) => (cur === idx ? null : cur));
                  }
                }}
                onDrop={(e) => {
                  e.preventDefault();
                  const fromId = draggedItemId;
                  setDraggedItemId(null);
                  setDragOverIdx(null);
                  if (fromId) void handleMoveItem(fromId, idx);
                }}
                onDragEnd={() => {
                  setDraggedItemId(null);
                  setDragOverIdx(null);
                }}
                className={cn(
                  "group flex items-center gap-3 px-3 sm:px-4 py-2.5 transition-colors",
                  item.available ? "hover:bg-white/[0.04]" : "opacity-55",
                  isCurrent && "bg-white/[0.06]",
                  dragOverIdx === idx && "ring-1 ring-inset ring-white/40 bg-white/[0.07]",
                )}
              >
                {/* Index / drag grip */}
                <div className="flex w-7 shrink-0 items-center justify-center text-xs font-mono text-muted-foreground/70">
                  {!playlist.isReadOnly && (
                    <GripVertical className="hidden sm:group-hover:block h-3.5 w-3.5 text-muted-foreground/60 cursor-grab" />
                  )}
                  <span className={cn(!playlist.isReadOnly && "sm:group-hover:hidden", isCurrent && "text-emerald-400 font-semibold")}>
                    {idx + 1}
                  </span>
                </div>

                {/* Cover + play on click */}
                <button
                  type="button"
                  disabled={!item.available}
                  onClick={() => onPlay({ type: "playlist", playlistId: playlist.id }, idx)}
                  className="relative h-10 w-10 shrink-0 overflow-hidden rounded-md ring-1 ring-white/10 disabled:cursor-not-allowed cursor-pointer"
                  aria-label={`Play ${item.track.title}`}
                >
                  <AlbumArt artworkUrl={item.track.artworkUrl} alt={item.track.title} className="h-full w-full" />
                  {item.available && (
                    <span className="absolute inset-0 flex items-center justify-center bg-black/50 opacity-0 group-hover:opacity-100">
                      <Play className="h-4 w-4 fill-white text-white" />
                    </span>
                  )}
                </button>

                {/* Title & artist */}
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-2">
                    <button
                      type="button"
                      disabled={!item.available}
                      onClick={() => onPlay({ type: "playlist", playlistId: playlist.id }, idx)}
                      className={cn(
                        "truncate text-left text-sm font-medium cursor-pointer disabled:cursor-default",
                        isCurrent ? "text-emerald-400" : "text-foreground hover:text-white",
                      )}
                    >
                      {item.track.title}
                    </button>
                    {!item.available && (
                      <span className="shrink-0 rounded bg-white/10 px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground">
                        Unavailable
                      </span>
                    )}
                  </div>
                  <div className="flex items-center gap-1.5 truncate text-xs text-muted-foreground">
                    {item.track.artist && (
                      <button
                        type="button"
                        onClick={() => onOpenArtist(item.track.artist)}
                        className="truncate hover:text-foreground hover:underline cursor-pointer"
                      >
                        {item.track.artist}
                      </button>
                    )}
                    {item.track.album && (
                      <>
                        <span className="hidden md:inline text-muted-foreground/40">·</span>
                        {item.track.albumId ? (
                          <button
                            type="button"
                            onClick={() => item.track.albumId && onOpenAlbumId(item.track.albumId)}
                            className="hidden md:inline truncate hover:text-foreground hover:underline cursor-pointer"
                          >
                            {item.track.album}
                          </button>
                        ) : (
                          <span className="hidden md:inline truncate">{item.track.album}</span>
                        )}
                      </>
                    )}
                  </div>
                </div>

                {/* Source indicator: unsynced local track (CloudOff) or Qobuz track (Cloud) */}
                {item.notSynced ? (
                  <Tip label="Local only — not synced to Qobuz">
                    <span
                      aria-label="Local only, not synced to Qobuz"
                      className="inline-flex items-center justify-center text-muted-foreground/45 shrink-0"
                    >
                      <CloudOff className="h-3.5 w-3.5" />
                    </span>
                  </Tip>
                ) : item.track.sourceType === "remote" || item.track.provider === "qobuz" ? (
                  <Tip label="Qobuz">
                    <span
                      aria-label="Qobuz track"
                      className="inline-flex items-center justify-center text-muted-foreground/45 shrink-0"
                    >
                      <Cloud className="h-3.5 w-3.5" />
                    </span>
                  </Tip>
                ) : null}

                {/* Duration */}
                <div className="hidden sm:block w-12 shrink-0 text-right text-xs font-mono text-muted-foreground/75">
                  {item.track.durationSec > 0 ? fmtDuration(item.track.durationSec) : ""}
                </div>

                {/* Actions */}
                <div className="flex items-center gap-0.5 shrink-0">
                  {item.available && (
                    <TrackRowActions
                      trackId={item.track.id}
                      trackTitle={item.track.title}
                      onPlayNext={() => onAdd({ type: "tracks", trackIds: [item.track.id] }, "next")}
                      onAddToQueue={() => onAdd({ type: "tracks", trackIds: [item.track.id] }, "end")}
                      onStartRadio={onStartRadio}
                      radioLoadingKey={radioLoadingKey}
                      hoverReveal="sm"
                    />
                  )}

                  {!playlist.isReadOnly && (
                    <>
                      {/* Touch-only compact reorder buttons (HTML5 DnD is unavailable on touchscreens) */}
                      <button
                        type="button"
                        disabled={anyBusy || idx === 0}
                        aria-label={`Move ${item.track.title} up`}
                        className="hidden [@media(hover:none)]:inline-flex items-center justify-center rounded-full p-1.5 text-muted-foreground hover:text-foreground disabled:opacity-30 transition-colors"
                        onClick={() => void handleMoveItem(item.id, idx - 1)}
                      >
                        <ArrowUp className="h-3.5 w-3.5" />
                      </button>
                      <button
                        type="button"
                        disabled={anyBusy || idx === playlist.items.length - 1}
                        aria-label={`Move ${item.track.title} down`}
                        className="hidden [@media(hover:none)]:inline-flex items-center justify-center rounded-full p-1.5 text-muted-foreground hover:text-foreground disabled:opacity-30 transition-colors"
                        onClick={() => void handleMoveItem(item.id, idx + 1)}
                      >
                        <ArrowDown className="h-3.5 w-3.5" />
                      </button>
                      <Tip label="Remove from Playlist">
                        <button
                          type="button"
                          disabled={anyBusy}
                          aria-label={`Remove ${item.track.title} from playlist`}
                          className="inline-flex items-center justify-center rounded-full p-1.5 text-muted-foreground sm:opacity-0 sm:group-hover:opacity-100 hover:bg-red-500/15 hover:text-red-300 disabled:pointer-events-none transition-colors cursor-pointer"
                          onClick={() => void handleRemoveItem(item)}
                        >
                          {isBusy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <X className="h-3.5 w-3.5" />}
                        </button>
                      </Tip>
                    </>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      )}

      {/* Model-Assisted Curation: Recommended Songs */}
      {canSuggest && (
        <section className="space-y-3 pt-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="space-y-0.5">
              <h2 className="text-sm font-semibold tracking-tight text-foreground">Recommended Songs</h2>
              <p className="text-xs text-muted-foreground">Based on the tracks in this playlist</p>
            </div>
            <div className="flex items-center gap-2">
              {qobuzConnected && (
                <div className="inline-flex items-center rounded-full border border-white/[0.08] bg-white/[0.03] p-0.5 text-xs">
                  {(["all", "local", "qobuz"] as const).map((sc) => (
                    <button
                      key={sc}
                      type="button"
                      onClick={() => setSuggestScopeOverride(sc)}
                      className={cn(
                        "rounded-full px-2.5 py-1 text-xs font-medium transition-colors cursor-pointer",
                        effectiveSuggestScope === sc
                          ? "bg-white/[0.14] text-white"
                          : "text-muted-foreground hover:text-foreground",
                      )}
                    >
                      {sc === "all" ? "All" : sc === "local" ? "Local" : "Qobuz"}
                    </button>
                  ))}
                </div>
              )}
              <Tip label="Refresh recommendations">
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  disabled={suggestionsFetching}
                  aria-label="Refresh recommended songs"
                  className="h-8 w-8 rounded-full bg-white/[0.06] hover:bg-white/[0.12] text-muted-foreground hover:text-foreground"
                  onClick={handleRefreshSuggestions}
                >
                  <RefreshCw className={cn("h-3.5 w-3.5", suggestionsFetching && "animate-spin")} />
                </Button>
              </Tip>
            </div>
          </div>

          {suggestedTracks.length === 0 ? (
            <div className="flex items-center justify-center rounded-2xl border border-white/[0.06] bg-white/[0.02] py-8 text-xs text-muted-foreground">
              {suggestionsFetching ? (
                <>
                  <Loader2 className="mr-2 h-3.5 w-3.5 animate-spin" />
                  Finding songs that fit…
                </>
              ) : suggestionsError ? (
                "Couldn't load recommendations — click Refresh to try again."
              ) : effectiveSuggestScope === "local" && qobuzConnected ? (
                "No more local matches — click Refresh or switch to All or Qobuz."
              ) : effectiveSuggestScope === "qobuz" ? (
                "No more Qobuz matches — click Refresh or switch to All or Local."
              ) : (
                "No more recommendations in this batch — click Refresh for more."
              )}
            </div>
          ) : (
            <div
              className={cn(
                "rounded-2xl border border-white/[0.06] bg-white/[0.02] divide-y divide-white/[0.04] overflow-hidden transition-opacity",
                suggestionsFetching && "opacity-60",
              )}
            >
              {suggestedTracks.map((tr) => {
                const isAdding = addingTrackId === tr.id;
                const isActive = currentTrackId === tr.id;
                const isRemote = tr.sourceType === "remote" || tr.provider === "qobuz";
                return (
                  <div
                    key={tr.id}
                    className={cn(
                      "group flex items-center gap-3 px-3 py-2 sm:px-4 transition-colors",
                      isActive ? "bg-white/[0.07]" : "hover:bg-white/[0.04]",
                    )}
                  >
                    <button
                      type="button"
                      onClick={() => onPlay({ type: "tracks", trackIds: [tr.id] }, 0)}
                      className="flex min-w-0 flex-1 items-center gap-3 text-left cursor-pointer"
                    >
                      <AlbumArt
                        artworkUrl={tr.artworkUrl}
                        alt={tr.album || tr.title}
                        size="sm"
                        className="h-10 w-10 shrink-0 rounded-md"
                      />
                      <div className="min-w-0 flex-1">
                        <div className="truncate text-sm font-medium text-foreground">{tr.title}</div>
                        <div className="flex items-center gap-1.5 truncate text-xs text-muted-foreground">
                          <span className="truncate">{tr.artist || "Unknown Artist"}</span>
                          {tr.album && (
                            <>
                              <span className="opacity-40">·</span>
                              <span className="truncate">{tr.album}</span>
                            </>
                          )}
                        </div>
                      </div>
                    </button>
                    {isRemote && (
                      <Tip label="Qobuz">
                        <span
                          aria-label="Qobuz track"
                          className="inline-flex shrink-0 items-center justify-center text-muted-foreground/45"
                        >
                          <Cloud className="h-3.5 w-3.5" />
                        </span>
                      </Tip>
                    )}
                    <span className="hidden sm:inline text-xs tabular-nums text-muted-foreground/80">
                      {fmtDuration(tr.durationSec)}
                    </span>
                    <Tip label="Add to Playlist">
                      <button
                        type="button"
                        disabled={addingTrackId !== null || busyItemId !== null || saving}
                        aria-label={`Add ${tr.title} to playlist`}
                        onClick={() => void handleAddSuggestedTrack(tr)}
                        className="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-full border border-white/15 bg-white/[0.06] text-foreground hover:bg-white hover:text-black disabled:opacity-40 transition-colors cursor-pointer"
                      >
                        {isAdding ? (
                          <Loader2 className="h-3.5 w-3.5 animate-spin" />
                        ) : (
                          <Plus className="h-3.5 w-3.5" />
                        )}
                      </button>
                    </Tip>
                  </div>
                );
              })}
            </div>
          )}
        </section>
      )}
      </div>

      {/* Duplicate Playlist Dialog */}
      <Dialog
        open={dupOpen}
        onOpenChange={(open) => {
          if (!open && !saving) setDupOpen(false);
        }}
      >
        <DialogContent className="max-w-md border-white/10 bg-zinc-950/95 backdrop-blur-xl">
          <div className="space-y-1">
            <DialogTitle className="text-base font-semibold tracking-tight">Duplicate Playlist</DialogTitle>
            <DialogDescription className="text-xs text-muted-foreground">
              {fmtCount(playlist.trackCount)} {playlist.trackCount === 1 ? "track" : "tracks"}
            </DialogDescription>
          </div>
          <form onSubmit={handleDuplicate} className="mt-3 space-y-3">
            <Input
              value={dupName}
              onChange={(e) => setDupName(e.target.value)}
              placeholder="Playlist name…"
              maxLength={160}
              autoFocus
              disabled={saving}
              className="h-9 bg-white/[0.05] border-white/10 text-sm"
            />
            {qobuzConnected && (
              <div className="flex items-center justify-between rounded-lg border border-white/[0.06] bg-white/[0.02] px-3 py-2">
                <span className="text-xs text-muted-foreground">Sync to Qobuz</span>
                <button
                  type="button"
                  role="switch"
                  aria-label="Sync duplicate to Qobuz"
                  aria-checked={dupSyncToQobuz}
                  disabled={saving}
                  onClick={() => setDupSyncToQobuz((v) => !v)}
                  className={cn(
                    "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full transition-colors cursor-pointer disabled:opacity-50",
                    dupSyncToQobuz ? "bg-white" : "bg-white/15",
                  )}
                >
                  <span
                    className={cn(
                      "inline-block h-3.5 w-3.5 rounded-full transition-transform",
                      dupSyncToQobuz ? "translate-x-[18px] bg-black" : "translate-x-1 bg-white/75",
                    )}
                  />
                </button>
              </div>
            )}
            <div className="flex justify-end gap-2 pt-1">
              <Button
                type="button"
                variant="ghost"
                size="sm"
                disabled={saving}
                className="h-8 rounded-full px-4"
                onClick={() => setDupOpen(false)}
              >
                Cancel
              </Button>
              <Button
                type="submit"
                size="sm"
                disabled={!dupName.trim() || saving}
                className="h-8 rounded-full px-4 gap-1.5"
              >
                {saving ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Copy className="h-3.5 w-3.5" />}
                Duplicate
              </Button>
            </div>
          </form>
        </DialogContent>
      </Dialog>
    </div>
  );
}
