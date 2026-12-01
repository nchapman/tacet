import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, ListMusic, Loader2, Plus, Sparkles } from "lucide-react";
import { createContext, type ReactNode, useCallback, useContext, useEffect, useRef, useState } from "react";
import { tacetClient } from "@/api/client";
import { fmtCount } from "@/api/format";
import type { PlaylistTrackInput, Track } from "@/api/types";
import { PlaylistArtwork } from "@/components/playlists/PlaylistArtwork";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { queryErrorMessage, queryKeys } from "@/lib/query";
import { cn } from "@/lib/utils";

export function trackToPlaylistInput(track: Track): PlaylistTrackInput {
  return {
    trackId: track.id,
    title: track.title,
    artist: track.artist,
    album: track.album,
    albumId: track.albumId,
    durationSec: track.durationSec,
    artworkUrl: track.artworkUrl,
    isrc: track.isrc,
  };
}

export interface AddToPlaylistRequest {
  tracks: PlaylistTrackInput[];
  /** Dialog heading override (e.g. "Save Queue as Playlist"). */
  title?: string;
  /** Pre-filled name for the "New Playlist" input. */
  defaultName?: string;
  /** Optional callback invoked after creating or adding to a playlist. */
  onDone?: (playlistId: string) => void;
}

interface AddToPlaylistContextValue {
  openAddToPlaylist: (req: AddToPlaylistRequest) => void;
}

const AddToPlaylistContext = createContext<AddToPlaylistContextValue | null>(null);

export function useAddToPlaylist(): AddToPlaylistContextValue | null {
  return useContext(AddToPlaylistContext);
}

export function AddToPlaylistProvider({
  children,
  qobuzConnected = false,
  defaultSyncToQobuz = false,
  onNotify,
}: {
  children: ReactNode;
  qobuzConnected?: boolean;
  defaultSyncToQobuz?: boolean;
  onNotify?: (title: string, detail?: string) => void;
}) {
  const qc = useQueryClient();
  const [req, setReq] = useState<AddToPlaylistRequest | null>(null);
  const [newName, setNewName] = useState("");
  const [nameSuggestions, setNameSuggestions] = useState<string[]>([]);
  const [suggestionIdx, setSuggestionIdx] = useState(0);
  const userEditedNameRef = useRef(false);
  const [syncToQobuz, setSyncToQobuz] = useState(defaultSyncToQobuz);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const openAddToPlaylist = useCallback(
    (next: AddToPlaylistRequest) => {
      setReq(next);
      setNewName(next.defaultName ?? "");
      setNameSuggestions([]);
      setSuggestionIdx(0);
      userEditedNameRef.current = Boolean(next.defaultName);
      setSyncToQobuz(defaultSyncToQobuz);
      setBusyId(null);
      setError(null);
    },
    [defaultSyncToQobuz],
  );

  const close = useCallback(() => {
    setReq(null);
    setNewName("");
    setNameSuggestions([]);
    setSuggestionIdx(0);
    userEditedNameRef.current = false;
    setBusyId(null);
    setError(null);
  }, []);

  // Automatically suggest a local playlist name when saving tracks (e.g. Save Queue).
  useEffect(() => {
    if (!req || req.tracks.length === 0) return;
    const ac = new AbortController();
    tacetClient
      .suggestPlaylistName({ tracks: req.tracks }, { signal: ac.signal })
      .then((res) => {
        const all = [res.name, ...(res.alternatives ?? [])].filter(Boolean);
        if (all.length === 0) return;
        setNameSuggestions(all);
        setSuggestionIdx(0);
        if (!userEditedNameRef.current) {
          setNewName(all[0]);
        }
      })
      .catch(() => {
        // Non-fatal: user can always type any name manually.
      });
    return () => ac.abort();
  }, [req]);

  const cycleSuggestedName = () => {
    if (nameSuggestions.length === 0) return;
    const nextIdx = (suggestionIdx + 1) % nameSuggestions.length;
    setSuggestionIdx(nextIdx);
    setNewName(nameSuggestions[nextIdx]);
    userEditedNameRef.current = true;
  };

  const { data: playlistsData, isLoading } = useQuery({
    queryKey: queryKeys.playlists.list(),
    queryFn: ({ signal }) => tacetClient.listPlaylists({ signal }),
    enabled: req !== null,
  });

  const editablePlaylists = (playlistsData?.playlists ?? []).filter((p) => !p.isReadOnly);

  const handleCreate = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!req) return;
    const trimmed = newName.trim();
    if (!trimmed) return;
    setBusyId("__new__");
    setError(null);
    try {
      const created = await tacetClient.createPlaylist({
        name: trimmed,
        tracks: req.tracks,
        syncToQobuz: qobuzConnected && syncToQobuz,
      });
      void qc.invalidateQueries({ queryKey: queryKeys.playlists.all });
      onNotify?.(
        req.tracks.length > 0 ? "Saved to Playlist" : "Playlist Created",
        req.tracks.length > 0
          ? `${fmtCount(req.tracks.length)} ${req.tracks.length === 1 ? "track" : "tracks"} · ${created.name}`
          : created.name,
      );
      const onDone = req.onDone;
      close();
      onDone?.(created.id);
    } catch (err) {
      setError(queryErrorMessage(err));
      setBusyId(null);
    }
  };

  const handleAddToExisting = async (playlistId: string, playlistName: string) => {
    if (!req || req.tracks.length === 0) return;
    setBusyId(playlistId);
    setError(null);
    try {
      const res = await tacetClient.addPlaylistTracks(playlistId, {
        tracks: req.tracks,
        allowDuplicates: false,
      });
      void qc.invalidateQueries({ queryKey: queryKeys.playlists.all });
      const localOnly = res.localOnly ?? 0;
      if (res.added === 0) {
        onNotify?.("Already in Playlist", playlistName);
      } else if (res.skipped > 0 || localOnly > 0) {
        const notes = [
          res.skipped > 0 ? `${res.skipped} already there` : null,
          localOnly > 0 ? `${localOnly} local only` : null,
        ].filter(Boolean);
        onNotify?.("Added to Playlist", `${res.added} added to ${playlistName} (${notes.join(", ")})`);
      } else {
        onNotify?.(
          "Added to Playlist",
          req.tracks.length === 1 ? playlistName : `${res.added} tracks · ${playlistName}`,
        );
      }
      const onDone = req.onDone;
      close();
      onDone?.(playlistId);
    } catch (err) {
      setError(queryErrorMessage(err));
      setBusyId(null);
    }
  };

  const trackCount = req?.tracks.length ?? 0;

  return (
    <AddToPlaylistContext.Provider value={{ openAddToPlaylist }}>
      {children}
      <Dialog
        open={req !== null}
        onOpenChange={(open) => {
          if (!open && !busyId) close();
        }}
      >
        <DialogContent className="max-w-md border-white/10 bg-zinc-950/95 backdrop-blur-xl">
          <div className="space-y-1">
            <DialogTitle className="text-base font-semibold tracking-tight">
              {req?.title ?? "Add to Playlist"}
            </DialogTitle>
            <DialogDescription className="text-xs text-muted-foreground">
              {trackCount > 0
                ? `${fmtCount(trackCount)} ${trackCount === 1 ? "track" : "tracks"} selected`
                : "Create a new playlist"}
            </DialogDescription>
          </div>

          <form onSubmit={handleCreate} className="mt-3 space-y-2.5">
            <div className="flex items-center gap-2">
              <div className="relative flex-1">
                <Input
                  value={newName}
                  onChange={(e) => {
                    userEditedNameRef.current = true;
                    setNewName(e.target.value);
                  }}
                  placeholder="New playlist name…"
                  maxLength={160}
                  autoFocus
                  disabled={busyId !== null}
                  className={cn(
                    "h-9 bg-white/[0.05] border-white/10 text-sm",
                    nameSuggestions.length > 1 && "pr-8",
                  )}
                />
                {nameSuggestions.length > 1 && (
                  <button
                    type="button"
                    disabled={busyId !== null}
                    onClick={cycleSuggestedName}
                    title="Suggest another name"
                    aria-label="Suggest another name"
                    className="absolute right-2 top-1/2 -translate-y-1/2 text-muted-foreground/70 hover:text-foreground transition-colors cursor-pointer disabled:opacity-40"
                  >
                    <Sparkles className="h-3.5 w-3.5" />
                  </button>
                )}
              </div>
              <Button
                type="submit"
                size="sm"
                disabled={!newName.trim() || busyId !== null}
                className="h-9 shrink-0 rounded-full px-4"
              >
                {busyId === "__new__" ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Plus className="h-3.5 w-3.5" />
                )}
                Create
              </Button>
            </div>
            {qobuzConnected && (
              <div className="flex items-center justify-between rounded-lg border border-white/[0.06] bg-white/[0.02] px-3 py-2">
                <span className="text-xs text-muted-foreground">Sync to Qobuz</span>
                <button
                  type="button"
                  role="switch"
                  aria-label="Sync to Qobuz"
                  aria-checked={syncToQobuz}
                  disabled={busyId !== null}
                  onClick={() => setSyncToQobuz((v) => !v)}
                  className={cn(
                    "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full transition-colors cursor-pointer disabled:opacity-50",
                    syncToQobuz ? "bg-white" : "bg-white/15",
                  )}
                >
                  <span
                    className={cn(
                      "inline-block h-3.5 w-3.5 rounded-full transition-transform",
                      syncToQobuz ? "translate-x-[18px] bg-black" : "translate-x-1 bg-white/75",
                    )}
                  />
                </button>
              </div>
            )}
          </form>

          {error && (
            <p className="mt-2 text-xs text-red-400" role="alert">
              {error}
            </p>
          )}

          {trackCount > 0 && (
            <div className="mt-4 space-y-1.5">
              <div className="text-[11px] font-semibold uppercase tracking-wider text-muted-foreground/70">
                Existing Playlists
              </div>
              {isLoading ? (
                <div className="flex items-center justify-center py-6 text-xs text-muted-foreground">
                  <Loader2 className="mr-2 h-3.5 w-3.5 animate-spin" />
                  Loading playlists…
                </div>
              ) : editablePlaylists.length === 0 ? (
                <div className="flex flex-col items-center justify-center rounded-xl border border-dashed border-white/10 py-6 text-center text-xs text-muted-foreground">
                  <ListMusic className="mb-1.5 h-5 w-5 opacity-40" />
                  No playlists yet — name one above to create it.
                </div>
              ) : (
                <div className="max-h-64 space-y-1 overflow-y-auto pr-1">
                  {editablePlaylists.map((pl) => {
                    const busy = busyId === pl.id;
                    return (
                      <button
                        key={pl.id}
                        type="button"
                        disabled={busyId !== null}
                        onClick={() => handleAddToExisting(pl.id, pl.name)}
                        className="flex w-full items-center gap-3 rounded-lg px-2 py-1.5 text-left transition-colors hover:bg-white/[0.06] disabled:opacity-50 cursor-pointer"
                      >
                        <PlaylistArtwork
                          artworkUrl={pl.artworkUrl}
                          mosaicArtworkUrls={pl.mosaicArtworkUrls}
                          alt={pl.name}
                          className="h-10 w-10 shrink-0 rounded-md ring-1 ring-white/10"
                        />
                        <div className="min-w-0 flex-1">
                          <div className="flex items-center gap-1.5">
                            <span className="truncate text-sm font-medium text-foreground">{pl.name}</span>
                            {pl.source === "qobuz" && (
                              <span className="shrink-0 rounded-full bg-white/[0.08] px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground">
                                Qobuz
                              </span>
                            )}
                          </div>
                          <div className="text-xs text-muted-foreground">
                            {fmtCount(pl.trackCount)} {pl.trackCount === 1 ? "track" : "tracks"}
                          </div>
                        </div>
                        {busy ? (
                          <Loader2 className="h-4 w-4 shrink-0 animate-spin text-muted-foreground" />
                        ) : (
                          <Check className="h-4 w-4 shrink-0 text-muted-foreground/30" />
                        )}
                      </button>
                    );
                  })}
                </div>
              )}
            </div>
          )}
        </DialogContent>
      </Dialog>
    </AddToPlaylistContext.Provider>
  );
}
