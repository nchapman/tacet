import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ListMusic, Loader2, Play, Plus, RefreshCw } from "lucide-react";
import { useState } from "react";
import { tacetClient } from "@/api/client";
import { fmtCount, fmtTotalDuration } from "@/api/format";
import type { PlaylistSummary, QueueSource } from "@/api/types";
import { ALBUM_GRID_CLASS } from "@/components/AlbumShelf";
import { useAddToPlaylist } from "@/components/playlists/AddToPlaylistContext";
import { PlaylistArtwork } from "@/components/playlists/PlaylistArtwork";
import { Button } from "@/components/ui/button";
import { PageHeader } from "@/components/ui/PageHeader";
import { Tip } from "@/components/ui/tooltip";
import { queryErrorMessage, queryKeys } from "@/lib/query";
import { cn } from "@/lib/utils";

type PlaylistSourceFilter = "all" | "local" | "qobuz";

interface PlaylistsViewProps {
  qobuzConnected?: boolean;
  onOpenPlaylist: (playlistId: string) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  onNotify?: (title: string, detail?: string) => void;
}

export function PlaylistsView({ qobuzConnected, onOpenPlaylist, onPlay, onNotify }: PlaylistsViewProps) {
  const qc = useQueryClient();
  const addToPlaylist = useAddToPlaylist();
  const [sourceFilter, setSourceFilter] = useState<PlaylistSourceFilter>("all");
  const [syncing, setSyncing] = useState(false);
  const { data, isLoading, error } = useQuery({
    queryKey: queryKeys.playlists.list(),
    queryFn: ({ signal }) => tacetClient.listPlaylists({ signal }),
  });

  const allPlaylists = data?.playlists ?? [];
  const hasQobuz = allPlaylists.some((p) => p.source === "qobuz");
  const effectiveFilter = hasQobuz ? sourceFilter : "all";
  const playlists =
    effectiveFilter === "all"
      ? allPlaylists
      : allPlaylists.filter((p) => p.source === effectiveFilter);

  const handleSyncQobuz = async () => {
    if (syncing) return;
    setSyncing(true);
    try {
      const res = await tacetClient.syncPlaylists();
      qc.setQueryData(queryKeys.playlists.list(), { playlists: res.playlists, total: res.total });
      void qc.invalidateQueries({ queryKey: queryKeys.playlists.all });
      onNotify?.(
        "Qobuz Playlists Synced",
        `${fmtCount(res.synced)} ${res.synced === 1 ? "playlist" : "playlists"}`,
      );
    } catch (err) {
      onNotify?.("Sync Failed", queryErrorMessage(err));
    } finally {
      setSyncing(false);
    }
  };

  const handleNewPlaylist = () => {
    addToPlaylist?.openAddToPlaylist({
      tracks: [],
      title: "New Playlist",
      onDone: (id) => onOpenPlaylist(id),
    });
  };

  return (
    <div className="flex h-full min-h-0 flex-col">
      <PageHeader className="py-2.5">
        <div className="mx-auto w-full max-w-7xl flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-baseline gap-2.5">
            <h1 className="text-xl sm:text-2xl font-bold tracking-tight text-white">Playlists</h1>
            {!isLoading && (
              <span className="text-xs font-mono text-muted-foreground">{fmtCount(playlists.length)}</span>
            )}
          </div>
          <div className="flex items-center gap-2.5">
            {hasQobuz && (
              <div className="inline-flex rounded-full border border-white/[0.08] bg-white/[0.03] p-0.5">
                {(["all", "local", "qobuz"] as PlaylistSourceFilter[]).map((f) => (
                  <button
                    key={f}
                    type="button"
                    onClick={() => setSourceFilter(f)}
                    className={cn(
                      "rounded-full px-3 py-1 text-xs font-medium transition-colors cursor-pointer",
                      effectiveFilter === f
                        ? "bg-white/[0.14] text-white"
                        : "text-muted-foreground hover:text-foreground",
                    )}
                  >
                    {f === "all" ? "All" : f === "local" ? "Local" : "Qobuz"}
                  </button>
                ))}
              </div>
            )}
            {qobuzConnected && (
              <Tip label="Sync Qobuz Playlists">
                <button
                  type="button"
                  disabled={syncing}
                  aria-label="Sync Qobuz playlists"
                  onClick={() => void handleSyncQobuz()}
                  className="inline-flex h-8 w-8 items-center justify-center rounded-full border border-white/10 bg-white/[0.06] text-muted-foreground transition-colors hover:border-white/25 hover:bg-white/[0.12] hover:text-foreground disabled:opacity-50 cursor-pointer"
                >
                  <RefreshCw className={cn("h-3.5 w-3.5", syncing && "animate-spin")} />
                </button>
              </Tip>
            )}
            <button
              type="button"
              onClick={handleNewPlaylist}
              className="inline-flex h-8 items-center gap-1.5 rounded-full border border-white/10 bg-white/[0.06] px-3.5 text-xs font-medium text-foreground/85 transition-colors hover:border-white hover:bg-white hover:text-black cursor-pointer"
            >
              <Plus className="h-3.5 w-3.5" />
              New Playlist
            </button>
          </div>
        </div>
      </PageHeader>

      <div className="flex-1 min-h-0 overflow-y-auto">
        <div className="mx-auto max-w-7xl px-4 sm:px-8 pt-6 pb-10 space-y-6">

      {error && (
        <div className="rounded-xl border border-red-500/20 bg-red-500/10 px-4 py-3 text-sm text-red-200">
          {queryErrorMessage(error)}
        </div>
      )}

      {isLoading ? (
        <div className="flex items-center justify-center py-20 text-sm text-muted-foreground">
          <Loader2 className="mr-2 h-4 w-4 animate-spin" />
          Loading playlists…
        </div>
      ) : playlists.length === 0 ? (
        <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-white/10 bg-white/[0.02] px-6 py-20 text-center">
          <ListMusic className="mb-3 h-10 w-10 text-muted-foreground/40" />
          <h2 className="text-base font-semibold text-foreground">
            {effectiveFilter === "local"
              ? "No local playlists yet"
              : effectiveFilter === "qobuz"
                ? "No Qobuz playlists synced"
                : "No playlists yet"}
          </h2>
          <p className="mt-1 max-w-sm text-sm text-muted-foreground">
            {effectiveFilter === "qobuz"
              ? "Sync your Qobuz account to bring in your Qobuz playlists."
              : "Create a playlist to mix local files and Qobuz tracks, or save your current queue anytime."}
          </p>
          {effectiveFilter !== "qobuz" && (
            <Button
              type="button"
              size="sm"
              className="mt-5 h-9 rounded-full px-5"
              onClick={handleNewPlaylist}
            >
              <Plus className="h-4 w-4" />
              {effectiveFilter === "local" ? "Create a local playlist" : "Create your first playlist"}
            </Button>
          )}
        </div>
      ) : (
        <div className={ALBUM_GRID_CLASS}>
          {playlists.map((pl) => (
            <PlaylistCard
              key={pl.id}
              playlist={pl}
              onOpen={() => onOpenPlaylist(pl.id)}
              onPlay={() => onPlay({ type: "playlist", playlistId: pl.id }, 0)}
            />
          ))}
        </div>
      )}
        </div>
      </div>
    </div>
  );
}

function PlaylistCard({
  playlist,
  onOpen,
  onPlay,
}: {
  playlist: PlaylistSummary;
  onOpen: () => void;
  onPlay: () => void;
}) {
  const durationLabel = playlist.durationSec > 0 ? fmtTotalDuration(playlist.durationSec) : null;

  return (
    <div className="group flex flex-col gap-2.5">
      <div className="relative aspect-square w-full overflow-hidden rounded-xl ring-1 ring-white/[0.08] bg-zinc-900">
        <button
          type="button"
          onClick={onOpen}
          className="block h-full w-full cursor-pointer text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/60"
        >
          <PlaylistArtwork
            artworkUrl={playlist.artworkUrl}
            mosaicArtworkUrls={playlist.mosaicArtworkUrls}
            alt={playlist.name}
            className="h-full w-full transition-transform duration-300 group-hover:scale-[1.03]"
          />
        </button>
        {playlist.trackCount > 0 && (
          <button
            type="button"
            aria-label={`Play ${playlist.name}`}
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

      <button type="button" onClick={onOpen} className="min-w-0 text-left cursor-pointer">
        <div className="truncate text-sm font-medium text-foreground group-hover:text-white">
          {playlist.name}
        </div>
        <div className="truncate text-xs text-muted-foreground">
          {playlist.source === "qobuz" ? "Qobuz · " : ""}
          {fmtCount(playlist.trackCount)} {playlist.trackCount === 1 ? "track" : "tracks"}
          {durationLabel ? ` · ${durationLabel}` : ""}
        </div>
      </button>
    </div>
  );
}
