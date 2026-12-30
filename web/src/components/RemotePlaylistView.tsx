import { ArrowLeft, ListMusic, Loader2, Play, Plus } from "lucide-react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { fmtCount, fmtTotalDuration } from "@/api/format";
import type { QueuePosition, QueueSource } from "@/api/types";
import { tacetClient } from "@/api/client";
import { qobuzPlaylistQueryOptions } from "@/lib/prefetch";
import { playlistConflict, queryErrorMessage, queryKeys } from "@/lib/query";
import { AlbumArt } from "@/components/ui/artwork";
import { Button } from "@/components/ui/button";

/**
 * Read-only browser for a public Qobuz playlist. "Save to Library"
 * imports it as an editable local playlist and opens it.
 */
export function RemotePlaylistView({
  remoteId,
  onBack,
  onOpenPlaylist,
  onPlay,
  onAdd,
}: {
  remoteId: number;
  onBack: () => void;
  onOpenPlaylist: (playlistId: string) => void;
  onAdd: (source: QueueSource, position: QueuePosition) => void;
  onPlay?: (source: QueueSource, startIndex?: number) => void;
}) {
  const qc = useQueryClient();
  const { data, isLoading, isFetching, error } = useQuery(qobuzPlaylistQueryOptions(remoteId));

  const importMutation = useMutation({
    mutationFn: (revision: string) => tacetClient.importQobuzPlaylist(remoteId, revision).catch(error => {
      throw playlistConflict(qc, remoteId, error) ?? error;
    }),
    onSuccess: (detail) => {
      void qc.invalidateQueries({ queryKey: queryKeys.playlists.all });
      onOpenPlaylist(detail.id);
    },
  });

  if (isLoading) {
    return (
      <div className="flex items-center justify-center py-24 text-sm text-muted-foreground">
        <Loader2 className="mr-2 h-4 w-4 animate-spin" />
        Loading playlist…
      </div>
    );
  }

  if (error || typeof data?.snapshotRevision !== "string" || !data.snapshotRevision.trim() || data.playlistId !== remoteId) {
    return (
      <div className="mx-auto max-w-2xl px-6 py-16 text-center space-y-4">
        <p className="text-sm text-red-300">
          {error ? queryErrorMessage(error) : "Playlist not found"}
        </p>
        <Button type="button" variant="outline" size="sm" onClick={onBack}>
          <ArrowLeft className="h-4 w-4" />
          Back
        </Button>
      </div>
    );
  }

  const saving = importMutation.isPending;
  const playable = data.items.some(item => item.available);
  const source: QueueSource = { type: "qobuzPlaylist", playlistId: remoteId, snapshotRevision: data.snapshotRevision };

  return (
    <div className="h-full overflow-y-auto">
      <div className="mx-auto max-w-[1400px] px-4 sm:px-8 py-6 sm:py-8 space-y-8">
        <button
          type="button"
          onClick={onBack}
          className="inline-flex items-center gap-1.5 text-xs font-medium text-muted-foreground hover:text-foreground transition-colors cursor-pointer"
        >
          <ArrowLeft className="h-3.5 w-3.5" />
          Back
        </button>

        {/* Hero */}
        <div className="flex flex-col sm:flex-row items-center sm:items-end gap-6 sm:gap-8">
          <div className="h-44 w-44 sm:h-52 sm:w-52 shrink-0 overflow-hidden rounded-2xl ring-1 ring-white/15 shadow-2xl bg-white/[0.06]">
            {data.artworkUrl ? (
              <AlbumArt artworkUrl={data.artworkUrl} alt={data.name} size="lg" className="h-full w-full" />
            ) : (
              <div className="flex h-full w-full items-center justify-center text-muted-foreground/60">
                <ListMusic className="h-14 w-14" />
              </div>
            )}
          </div>

          <div className="min-w-0 flex-1 space-y-3 text-center sm:text-left w-full">
            <div className="text-[11px] font-semibold uppercase tracking-widest text-muted-foreground/70">
              Qobuz Playlist
            </div>
            <h1 className="text-2xl sm:text-4xl font-bold tracking-tight text-white break-words">
              {data.name}
            </h1>
            {data.description && (
              <p className="max-w-2xl text-sm text-muted-foreground line-clamp-3">
                {data.description}
              </p>
            )}
            <div className="flex flex-wrap items-center justify-center sm:justify-start gap-x-3 gap-y-1 text-xs text-muted-foreground">
              <span>
                {fmtCount(data.trackCount)} {data.trackCount === 1 ? "song" : "songs"}
              </span>
            </div>
            <div className="pt-1 flex items-center justify-center sm:justify-start gap-2">
              {onPlay && playable && (
                <Button
                  type="button"
                  size="sm"
                  disabled={isFetching}
                  onClick={() => onPlay(source, 0)}
                  className="rounded-full bg-white text-black hover:bg-white/90 px-4"
                >
                  <Play className="h-3.5 w-3.5 fill-current" />
                  Play
                </Button>
              )}
              {playable && (
                <Button type="button" variant="outline" size="sm" disabled={isFetching} onClick={() => onAdd(source, "end")}>
                  Add to Queue
                </Button>
              )}
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={saving || isFetching}
                onClick={() => importMutation.mutate(data.snapshotRevision)}
                className="rounded-full px-4"
              >
                {saving ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Plus className="h-3.5 w-3.5" />
                )}
                {saving ? "Saving…" : "Save to Library"}
              </Button>
              {importMutation.isError && (
                <p className="mt-2 text-xs text-red-300">
                  {queryErrorMessage(importMutation.error)}
                </p>
              )}
            </div>
          </div>
        </div>

        {/* Tracks */}
        <div className="space-y-1">
          {data.items.map((item, idx) => {
            const dur = item.durationSec && item.durationSec > 0 ? fmtTotalDuration(item.durationSec) : null;
            return (
              <div
                key={`${item.trackId}:${idx}`}
                className={`group flex items-center gap-3 rounded-lg px-2 py-1.5 ${item.available ? "hover:bg-white/[0.04]" : "opacity-50"}`}
              >
                <span className="relative w-6 shrink-0">
                  <span className="block text-right text-xs tabular-nums text-muted-foreground/70">
                    {idx + 1}
                  </span>
                  {onPlay && item.available && (
                    <button
                      type="button"
                      aria-label={`Play ${item.title || item.trackId}`}
                      disabled={isFetching}
                      onClick={() => onPlay(source, idx)}
                      className="absolute inset-0 flex items-center justify-center rounded bg-zinc-900/90 text-white opacity-0 group-hover:opacity-100 cursor-pointer transition-opacity"
                    >
                      <Play className="h-3 w-3 fill-current" />
                    </button>
                  )}
                </span>
                <div className="min-w-0 flex-1">
                  <div className="truncate text-sm text-white">{item.title || item.trackId}</div>
                  <div className="truncate text-xs text-muted-foreground">
                    {[item.artist, item.album].filter(Boolean).join(" · ")}
                  </div>
                </div>
                {!item.available && <span className="text-xs text-muted-foreground">Unavailable</span>}
                {dur && (
                  <span className="shrink-0 text-xs tabular-nums text-muted-foreground/70">
                    {dur}
                  </span>
                )}
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}