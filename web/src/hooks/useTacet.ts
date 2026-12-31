import { useQueryClient } from "@tanstack/react-query";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { TacetAPIError, tacetClient } from "../api/client";
import { radioSeedKey } from "../components/RadioButton";
import type {
  AudioQuality,
  Group,
  LibraryStatus,
  QobuzQuality,
  QobuzStatus,
  QueuePosition,
  QueueSource,
  RadioSeedKind,
  RadioStartOptions,
  RecommendStatus,
  RepeatMode,
  SavedRenderer,
  Settings,
  StreamMode,
  TransportAction,
  ZoneSnapshot,
} from "../api/types";
import { refreshHome, resetHome } from "../lib/home";
import { playlistConflict, queryKeys } from "../lib/query";
import { canonicalServerKey } from "../lib/serverConnection";

export type ConnectionStatus = "connecting" | "live" | "reconnecting";

const SELECTED_ZONE_KEY = "tacet.selectedZoneId";

function selectedZoneKey(): string {
  const server = canonicalServerKey(tacetClient.resolveUrl("/"));
  return server === "/" ? SELECTED_ZONE_KEY : `${SELECTED_ZONE_KEY}:${server}`;
}

export function readSavedZoneId(): string {
  try {
    return window.localStorage.getItem(selectedZoneKey()) ?? "";
  } catch {
    return "";
  }
}

export function saveZoneId(id: string) {
  try {
    const key = selectedZoneKey();
    if (id) {
      window.localStorage.setItem(key, id);
    } else {
      window.localStorage.removeItem(key);
    }
  } catch {
    // Ignore storage unavailability (private browsing, etc.)
  }
}

/**
 * Resolves the active playback zone without ever auto-selecting an arbitrary
 * network speaker: honors an explicitly saved online zone first (unless listed
 * in `ignoredZoneIds`, e.g. a stale/disconnected local endpoint), otherwise
 * defaults strictly to the local device (`defaultZoneId`), or `null` if neither
 * is present.
 */
export function resolveActiveZone(
  zones: ZoneSnapshot[],
  savedZoneId: string,
  defaultZoneId?: string | null,
  ignoredZoneIds?: readonly string[],
): ZoneSnapshot | null {
  if (!zones.length) return null;
  const ignored = ignoredZoneIds?.length ? new Set(ignoredZoneIds) : null;
  if (savedZoneId && !ignored?.has(savedZoneId)) {
    const exact = zones.find((z) => z.zoneId === savedZoneId);
    if (exact) return exact;
  }
  if (defaultZoneId && !ignored?.has(defaultZoneId)) {
    const fallbackLocal = zones.find((z) => z.zoneId === defaultZoneId);
    if (fallbackLocal) return fallbackLocal;
  }
  return null;
}

export interface UseTacetOptions {
  defaultZoneId?: string | null;
  ignoredZoneIds?: readonly string[];
  onSnapshotZones?: (zones: ZoneSnapshot[]) => void;
  /** Invoked when an action fails because the target renderer's connection is
   *  gone (e.g. the browser player's owning tab closed). Return true after
   *  recovering (promoting this tab to engine owner) to retry the action once. */
  onRendererUnreachable?: (err: unknown) => Promise<boolean>;
}

export function useTacet(options?: UseTacetOptions | string | null) {
  const queryClient = useQueryClient();
  const opts: UseTacetOptions =
    typeof options === "string" || options == null ? { defaultZoneId: options } : options;
  const { defaultZoneId, ignoredZoneIds, onSnapshotZones } = opts;
  const onSnapshotZonesRef = useRef(onSnapshotZones);
  onSnapshotZonesRef.current = onSnapshotZones;
  const onRendererUnreachableRef = useRef(opts.onRendererUnreachable);
  onRendererUnreachableRef.current = opts.onRendererUnreachable;
  const [zones, updateZones] = useState<ZoneSnapshot[]>([]);
  const zoneRequest = useRef<AbortController | null>(null);
  const [groups, setGroups] = useState<Group[]>([]);
  // Manually added renderers (host-only). Unlike zones this includes entries whose
  // device is offline, so they can be seen and removed from the picker.
  const [savedRenderers, setSavedRenderers] = useState<SavedRenderer[]>([]);
  const [selectedZoneId, setSelectedZoneId] = useState<string>(readSavedZoneId);
  const [settings, setSettings] = useState<Settings>({
    streamMode: "relay",
    qobuzMaxQuality: "flac_24_192",
    libraryWatchEnabled: true,
    libraryScanIntervalMin: 60,
  });
  const [qobuzStatus, updateQobuzStatus] = useState<QobuzStatus | null>(null);
  const accountRef = useRef<string | null>(null);
  const setQobuzStatus = useCallback((status: QobuzStatus) => {
    const account = JSON.stringify([status.configured, status.authenticated, status.cacheEpoch, status.authGen]);
    if (accountRef.current !== null && accountRef.current !== account) resetHome(queryClient);
    accountRef.current = account;
    updateQobuzStatus(status);
  }, [queryClient]);
  const [libraryStatus, setLibraryStatus] = useState<LibraryStatus | null>(null);
  const [connection, setConnection] = useState<ConnectionStatus>("connecting");
  const [error, setError] = useState<string>("");
  const [discovering, setDiscovering] = useState(false);
  const [radioLoadingKey, setRadioLoadingKey] = useState<string | null>(null);
  const radioInFlightRef = useRef<string | null>(null);
  const radioStartRevRef = useRef<number>(0);
  const activeZoneRevRef = useRef<number>(0);

  const activeZoneIdRef = useRef(selectedZoneId);
  const clockOffsetMsRef = useRef(0);
  const recEngineKeyRef = useRef<string | null>(null);
  const getClockOffsetMs = useCallback(() => clockOffsetMsRef.current, []);
  const clearError = useCallback(() => setError(""), []);

  const syncClockOffset = useCallback((serverTime?: string) => {
    if (!serverTime) return;
    const serverMs = Date.parse(serverTime);
    if (Number.isFinite(serverMs)) {
      clockOffsetMsRef.current = Date.now() - serverMs;
    }
  }, []);

  // A zone GET can predate a live update or even a server revision reset.
  // Invalidate it synchronously, before React processes the state update.
  const cancelZoneRequest = useCallback(() => {
    zoneRequest.current?.abort();
    zoneRequest.current = null;
  }, []);

  const setZones = useCallback<typeof updateZones>((next) => {
    cancelZoneRequest();
    updateZones(next);
  }, [cancelZoneRequest]);

  // Apply full snapshot only if its revision is >= our current zone revision.
  const upsertZone = useCallback((incoming: ZoneSnapshot) => {
    setZones((prev) => {
      const idx = prev.findIndex((z) => z.zoneId === incoming.zoneId);
      if (idx === -1) return [...prev, incoming];
      if (incoming.revision < prev[idx].revision) return prev;
      const next = prev.slice();
      next[idx] = incoming;
      return next;
    });
  }, [setZones]);

  // Never overwrite the persisted localStorage preference here: a temporarily
  // absent zone (e.g. local browser player still registering, or UPnP renderer
  // still being discovered after a server restart) will snap back automatically
  // once it appears in `zones`.
  const replaceZones = useCallback((list: ZoneSnapshot[], force = false) => {
    setZones((prev) => {
      const prevById = new Map(prev.map((z) => [z.zoneId, z]));
      return list.map((incoming) => {
        const existing = prevById.get(incoming.zoneId);
        if (!force && existing && incoming.revision < existing.revision) {
          return existing;
        }
        return incoming;
      });
    });
  }, [setZones]);

  const refreshZones = useCallback((force = false) => {
    cancelZoneRequest();
    const request = new AbortController();
    zoneRequest.current = request;
    void tacetClient
      .listZones({ signal: request.signal })
      .then((res) => {
        if (request.signal.aborted) return;
        zoneRequest.current = null;
        replaceZones(res.zones ?? [], force);
      })
      .catch(() => {});
  }, [cancelZoneRequest, replaceZones]);

  const runAction = useCallback(
    async <T,>(fn: () => Promise<T>, onSuccess?: (result: T) => void): Promise<T | undefined> => {
      try {
        setError("");
        const result = await fn();
        onSuccess?.(result);
        return result;
      } catch (err) {
        // A dead renderer connection can mean the local engine tab went away;
        // let the caller recover (promote this tab) and retry the action once.
        const recover = onRendererUnreachableRef.current;
        if (
          recover &&
          err instanceof TacetAPIError &&
          err.code === "RENDERER_ERROR" &&
          err.message.includes("not connected")
        ) {
          try {
            if (await recover(err)) {
              const result = await fn();
              onSuccess?.(result);
              return result;
            }
          } catch (retryErr) {
            setError(retryErr instanceof Error ? retryErr.message : String(retryErr));
            return undefined;
          }
        }
        setError(err instanceof Error ? err.message : String(err));
        return undefined;
      }
    },
    [],
  );

  // SSE subscription is the single live source of truth (initial `snapshot` event
  // delivers zones, settings, qobuz, and library status immediately on connect).
  useEffect(() => {
    let rendererRequest: AbortController | undefined;
    const refreshSavedRenderers = () => {
      rendererRequest?.abort();
      rendererRequest = new AbortController();
      const { signal } = rendererRequest;
      void tacetClient
        .listSavedRenderers({ signal })
        .then((res) => {
          if (!signal.aborted) setSavedRenderers(res.savedRenderers ?? []);
        })
        // 403 for remote (non-host) viewers: there is nothing to manage there.
        .catch(() => {});
    };

    const applyRecommendationsStatus = (st: RecommendStatus) => {
      queryClient.setQueryData(queryKeys.recommendations.status, st);
      const hasProfile = (st.tasteProfile?.clusters.length ?? 0) > 0;
      const key = JSON.stringify([st.enabled, st.variant, st.loaded, st.modelVersion, hasProfile]);
      const previous = recEngineKeyRef.current;
      if (previous === key) return;
      recEngineKeyRef.current = key;

      // Home can fetch a cold shelf before SSE delivers its first ready snapshot.
      if (previous === null) {
        if (!st.enabled) resetHome(queryClient);
        else if (st.loaded || hasProfile) refreshHome(queryClient);
      } else {
        resetHome(queryClient);
        void queryClient.invalidateQueries({ queryKey: queryKeys.discover.all });
        void queryClient.invalidateQueries({
          queryKey: queryKeys.recommendations.all,
          predicate: (q) => q.queryKey[1] !== "status",
        });
        void queryClient.invalidateQueries({ queryKey: ["playlists", "suggestions"] });
      }
    };

    const refreshFeed = async (queryKey: readonly string[]) => {
      // A pending initial GET may predate the committed server change.
      await queryClient.cancelQueries({ queryKey, fetchStatus: "fetching" });
      await queryClient.invalidateQueries({ queryKey });
    };
    const refreshRadioLibrary = () => refreshFeed(queryKeys.radio.library);
    const refreshHistory = () => refreshFeed(["library", "history"]);
    let reconnecting = false;
    const unsubscribe = tacetClient.subscribeEvents({
      onOpen: () => {
        if (reconnecting) resetHome(queryClient);
        reconnecting = false;
        setConnection("live");
        // The SSE snapshot carries zones/groups but not the host-only saved list.
        cancelZoneRequest();
        refreshSavedRenderers();
      },
      onError: () => {
        reconnecting = true;
        setConnection("reconnecting");
      },
      onResync: () => {
        resetHome(queryClient);
        void refreshHistory();
        refreshZones(true);
        refreshSavedRenderers();
      },
      onSnapshot: (snap) => {
        if (queryClient.getQueryData(queryKeys.radio.library)) void refreshRadioLibrary();
        syncClockOffset(snap.serverTime);
        const snapZones = snap.zones ?? [];
        replaceZones(snapZones, true);
        onSnapshotZonesRef.current?.(snapZones);
        if (snap.settings) setSettings(snap.settings);
        if (snap.qobuz) setQobuzStatus(snap.qobuz);
        if (snap.library) setLibraryStatus(snap.library);
        if (snap.groups) setGroups(snap.groups);
        if (snap.enrichment) queryClient.setQueryData(queryKeys.enrichment.status, snap.enrichment);
        if (snap.recommendations) applyRecommendationsStatus(snap.recommendations);
      },
      onZonesUpdated: (ev) => {
        replaceZones(ev.zones ?? []);
      },
      onGroupsUpdated: (ev) => {
        setGroups(ev.groups ?? []);
      },
      onPlayback: (ev) => {
        syncClockOffset(ev.serverTime);
        setZones((prev) => {
          const idx = prev.findIndex((z) => z.zoneId === ev.zoneId);
          if (idx === -1 || ev.revision < prev[idx].revision) return prev;
          const z = prev[idx];
          const next = prev.slice();
          next[idx] = {
            ...z,
            revision: ev.revision,
            state: ev.state,
            positionSec: ev.positionSec,
            positionUpdatedAt: ev.positionUpdatedAt,
            durationSec: ev.durationSec,
            currentIndex: ev.currentIndex,
            currentItemId: ev.currentItemId,
            currentTrack: ev.currentTrack,
            audioQuality: ev.audioQuality ?? z.audioQuality,
            activeQuality: ev.activeQuality,
            radioStreamTrace: ev.radioStreamTrace,
            shuffle: ev.shuffle ?? z.shuffle,
            repeat: ev.repeat ?? z.repeat,
            gaplessArmed: ev.gaplessArmed,
            eventsActive: ev.eventsActive,
          };
          return next;
        });
      },
      onVolume: (ev) => {
        setZones((prev) => {
          const idx = prev.findIndex((z) => z.zoneId === ev.zoneId);
          if (idx === -1 || ev.revision < prev[idx].revision) return prev;
          const z = prev[idx];
          const next = prev.slice();
          next[idx] = {
            ...z,
            revision: ev.revision,
            volume: ev.volume,
            muted: ev.muted,
          };
          return next;
        });
      },
      onQueue: (ev) => {
        if (
          ev.zoneId === activeZoneIdRef.current &&
          radioInFlightRef.current &&
          ev.revision > radioStartRevRef.current
        ) {
          setRadioLoadingKey(null);
        }
        setZones((prev) => {
          const idx = prev.findIndex((z) => z.zoneId === ev.zoneId);
          if (idx === -1 || ev.revision < prev[idx].revision) return prev;
          const z = prev[idx];
          const next = prev.slice();
          next[idx] = {
            ...z,
            revision: ev.revision,
            currentIndex: ev.currentIndex,
            currentItemId: ev.currentItemId,
            currentTrack: ev.currentTrack,
            radioStreamTrace: ev.currentItemId === z.currentItemId && ev.currentTrack?.id === z.currentTrack?.id
              ? z.radioStreamTrace : undefined,
            queue: ev.items ?? [],
          };
          return next;
        });
      },
      onZoneError: (ev) => {
        if (ev.zoneId === activeZoneIdRef.current) {
          setError(ev.error.message);
        }
      },
      onSettingsUpdated: (s) => setSettings(s),
      onQobuzStatus: (st) => setQobuzStatus(st),
      onRadioLibraryUpdated: refreshRadioLibrary,
      onHomeUpdated: ev => {
        if (Array.isArray(ev?.sections)) refreshHome(queryClient, ev.sections);
      },
      onHistoryUpdated: refreshHistory,
      onLibraryUpdated: (st) => setLibraryStatus(st),
      onPlaylistsUpdated: (ev) => {
        if (ev?.playlistId) void refreshFeed(queryKeys.playlists.list());
        if (ev?.playlistId && ev.deleted) {
          queryClient.removeQueries({ queryKey: queryKeys.playlists.detail(ev.playlistId) });
        } else if (ev?.playlistId) {
          void refreshFeed(queryKeys.playlists.detail(ev.playlistId));
        } else {
          void refreshFeed(queryKeys.playlists.all);
        }
      },
      onEnrichmentStatus: (st) => queryClient.setQueryData(queryKeys.enrichment.status, st),
      onRecommendationsStatus: applyRecommendationsStatus,
    });

    return () => {
      unsubscribe();
      cancelZoneRequest();
      rendererRequest?.abort();
    };
  }, [cancelZoneRequest, queryClient, refreshZones, replaceZones, setQobuzStatus, setZones, syncClockOffset]);

  const activeZone = useMemo<ZoneSnapshot | null>(
    () => resolveActiveZone(zones, selectedZoneId, defaultZoneId, ignoredZoneIds),
    [zones, selectedZoneId, defaultZoneId, ignoredZoneIds],
  );
  activeZoneIdRef.current = activeZone?.zoneId ?? "";
  activeZoneRevRef.current = activeZone?.revision ?? 0;

  const selectZone = useCallback((zoneId: string) => {
    setSelectedZoneId(zoneId);
    saveZoneId(zoneId);
    setError("");
  }, []);

  const replaceSelectedZoneIfMatches = useCallback((previousZoneId: string, nextZoneId: string) => {
    setSelectedZoneId((prev) => {
      if (prev === previousZoneId) {
        saveZoneId(nextZoneId);
        return nextZoneId;
      }
      return prev;
    });
  }, []);

  /** Move playback from the active zone to another device and follow the UI to it. */
  const transferTo = useCallback(
    async (toZoneId: string): Promise<boolean> => {
      // Read via ref: this callback must stay stable while the active zone changes.
      const fromZoneId = activeZoneIdRef.current;
      if (!fromZoneId || !toZoneId || toZoneId === fromZoneId) return false;
      const res = await runAction(
        () => tacetClient.zone(fromZoneId).transfer(toZoneId),
        (data) => {
          if (data.zone) upsertZone(data.zone);
          selectZone(toZoneId);
          // A source that changed during the transfer (moved on, edited, or took
          // over locally) is deliberately left untouched — only a genuine stop
          // failure is an error.
          if (data.sourceStopped === false && data.sourceMovedOn !== true) {
            setError("Playback moved, but the previous device could not be stopped.");
          }
          // The source zone's stop arrives via SSE; refetch once as a safety net
          // in case this client missed it (revision-guarded merge).
          refreshZones();
        },
      );
      return Boolean(res);
    },
    [refreshZones, runAction, selectZone, upsertZone],
  );

  const discoverZones = useCallback(async () => {
    setDiscovering(true);
    try {
      await runAction(() => tacetClient.discoverZones(), (res) => replaceZones(res.zones ?? []));
    } finally {
      setDiscovering(false);
    }
  }, [replaceZones, runAction]);

  const connectZone = useCallback(
    async (url: string): Promise<boolean> => {
      const res = await runAction(
        () => tacetClient.connectZone(url),
        (data) => {
          replaceZones(data.zones ?? []);
          if (data.savedRenderers) setSavedRenderers(data.savedRenderers);
          if (data.zone?.zoneId) {
            setSelectedZoneId(data.zone.zoneId);
            saveZoneId(data.zone.zoneId);
          }
        },
      );
      return Boolean(res);
    },
    [replaceZones, runAction],
  );

  /** Create a Songcast group; `memberZoneIds` follow the (auto- or explicit) leader. */
  const createGroup = useCallback(
    async (memberZoneIds: string[], leaderZoneId?: string, name?: string): Promise<Group | undefined> => {
      const res = await runAction(() => tacetClient.createGroup({ memberZoneIds, leaderZoneId, name }));
      if (res?.groups) setGroups(res.groups);
      return res?.group;
    },
    [runAction],
  );

  /** Dissolve a group; followers leave and the group is dropped. */
  const deleteGroup = useCallback(
    async (groupId: string): Promise<boolean> => {
      const res = await runAction(() => tacetClient.deleteGroup(groupId));
      if (res?.groups) setGroups(res.groups);
      return Boolean(res);
    },
    [runAction],
  );

  /** Forget a manually added renderer by URL (works while the device is offline). */
  const forgetRenderer = useCallback(
    async (url: string): Promise<void> => {
      await runAction(
        () => tacetClient.forgetSavedRenderer(url),
        (data) => {
          setSavedRenderers(data.savedRenderers ?? []);
          replaceZones(data.zones ?? []);
        },
      );
    },
    [runAction, replaceZones],
  );

  /** Edit a group's membership in place (add/remove followers); the group keeps its id. */
  const patchGroup = useCallback(
    async (groupId: string, patch: { addZoneIds?: string[]; removeZoneIds?: string[]; name?: string }): Promise<Group | undefined> => {
      const res = await runAction(() => tacetClient.patchGroup(groupId, patch));
      if (res?.groups) setGroups(res.groups);
      return res?.group;
    },
    [runAction],
  );

  /** Re-point a group's followers at its leader (after a device reconnects). */
  const relinkGroup = useCallback(
    async (groupId: string): Promise<boolean> => {
      const res = await runAction(() => tacetClient.relinkGroup(groupId));
      if (res?.groups) setGroups(res.groups);
      return Boolean(res);
    },
    [runAction],
  );

  const setStreamMode = useCallback(
    async (mode: StreamMode) => {
      await runAction(() => tacetClient.patchSettings({ streamMode: mode }), setSettings);
    },
    [runAction],
  );

  const setQobuzMaxQuality = useCallback(
    async (qobuzMaxQuality: QobuzQuality) => {
      await runAction(() => tacetClient.patchSettings({ qobuzMaxQuality }), setSettings);
    },
    [runAction],
  );

  const setLibraryAutoScan = useCallback(
    async (patch: { libraryWatchEnabled?: boolean; libraryScanIntervalMin?: number }) => {
      await runAction(() => tacetClient.patchSettings(patch), setSettings);
    },
    [runAction],
  );

  const activeZoneId = activeZone?.zoneId ?? "";

  const queueAction = useCallback((source: QueueSource, action: () => Promise<ZoneSnapshot>) =>
    runAction(() => action().catch(error => {
      if (source.type === "qobuzPlaylist") throw playlistConflict(queryClient, source.playlistId, error) ?? error;
      throw error;
    }), upsertZone), [queryClient, runAction, upsertZone]);

  const playSource = useCallback(
    (source: QueueSource, startIndex = 0) => {
      if (!activeZoneId) {
        setError("No playback device selected — choose a device in the player bar");
        return Promise.resolve(undefined);
      }
      return queueAction(source, () => tacetClient.zone(activeZoneId).play(source, startIndex));
    },
    [activeZoneId, queueAction],
  );

  const addSource = useCallback(
    (source: QueueSource, position: QueuePosition = "end", autoplay = true) => {
      if (!activeZoneId) {
        setError("No playback device selected — choose a device in the player bar");
        return Promise.resolve(undefined);
      }
      return queueAction(source, () => tacetClient.zone(activeZoneId).addItems(source, { position, autoplay }));
    },
    [activeZoneId, queueAction],
  );

  const startRadio = useCallback(
    async (kind: RadioSeedKind, id: string, options?: RadioStartOptions) => {
      if (!activeZoneId) {
        setError("No playback device selected — choose a device in the player bar");
        return undefined;
      }
      if (radioInFlightRef.current) return undefined;
      const key = radioSeedKey(kind, id, options?.keySuffix);
      radioInFlightRef.current = key;
      radioStartRevRef.current = activeZoneRevRef.current;
      setRadioLoadingKey(key);
      try {
        return await runAction(
          () =>
            tacetClient.zone(activeZoneId).startRadio({
              kind,
              id,
              ...(options?.candidateAlbumIds?.length ? { candidateAlbumIds: options.candidateAlbumIds } : {}),
              ...(options?.candidateArtistIds?.length ? { candidateArtistIds: options.candidateArtistIds } : {}),
            }),
          (res) => upsertZone(res.zone),
        );
      } finally {
        radioInFlightRef.current = null;
        setRadioLoadingKey((cur) => (cur === key ? null : cur));
      }
    },
    [activeZoneId, runAction, upsertZone],
  );

  const jumpItem = useCallback(
    (itemId: string) => {
      if (!activeZoneId) return Promise.resolve(undefined);
      return runAction(() => tacetClient.zone(activeZoneId).jump(itemId), upsertZone);
    },
    [activeZoneId, runAction, upsertZone],
  );

  const removeItem = useCallback(
    (itemId: string) => {
      if (!activeZoneId) return Promise.resolve(undefined);
      return runAction(() => tacetClient.zone(activeZoneId).removeItem(itemId), upsertZone);
    },
    [activeZoneId, runAction, upsertZone],
  );

  const clearQueue = useCallback(() => {
    if (!activeZoneId) return Promise.resolve(undefined);
    return runAction(() => tacetClient.zone(activeZoneId).clearQueue(), upsertZone);
  }, [activeZoneId, runAction, upsertZone]);

  const transport = useCallback(
    (action: TransportAction) => {
      if (!activeZoneId) return Promise.resolve(undefined);
      return runAction(() => tacetClient.zone(activeZoneId).transport(action), upsertZone);
    },
    [activeZoneId, runAction, upsertZone],
  );

  const seek = useCallback(
    (sec: number) => {
      if (!activeZoneId) return Promise.resolve(undefined);
      const targetSec = Math.max(0, Math.round(sec));
      return runAction(() => tacetClient.zone(activeZoneId).seek(targetSec), upsertZone);
    },
    [activeZoneId, runAction, upsertZone],
  );

  const setVolume = useCallback(
    (vol: number) => {
      if (!activeZoneId) return Promise.resolve(undefined);
      const targetVol = Math.max(0, Math.min(100, Math.round(vol)));
      return runAction(() => tacetClient.zone(activeZoneId).setVolume(targetVol), upsertZone);
    },
    [activeZoneId, runAction, upsertZone],
  );

  const setMute = useCallback(
    (muted: boolean) => {
      if (!activeZoneId) return Promise.resolve(undefined);
      return runAction(() => tacetClient.zone(activeZoneId).setMute(muted), upsertZone);
    },
    [activeZoneId, runAction, upsertZone],
  );

  const setZoneQuality = useCallback(
    (zoneId: string, quality: AudioQuality) => {
      return runAction(() => tacetClient.zone(zoneId).setQuality(quality), upsertZone);
    },
    [runAction, upsertZone],
  );

  /** Set volume on a specific zone (used for per-member volume inside a group). */
  const setZoneVolume = useCallback(
    (zoneId: string, vol: number) => {
      const targetVol = Math.max(0, Math.min(100, Math.round(vol)));
      return runAction(() => tacetClient.zone(zoneId).setVolume(targetVol), upsertZone);
    },
    [runAction, upsertZone],
  );

  /** Set mute on a specific zone (used for per-member mute inside a group). */
  const setZoneMute = useCallback(
    (zoneId: string, muted: boolean) =>
      runAction(() => tacetClient.zone(zoneId).setMute(muted), upsertZone),
    [runAction, upsertZone],
  );

  const setShuffle = useCallback(
    (enabled: boolean) => {
      if (!activeZoneId) return Promise.resolve(undefined);
      return runAction(() => tacetClient.zone(activeZoneId).setShuffle(enabled), upsertZone);
    },
    [activeZoneId, runAction, upsertZone],
  );

  const setRepeat = useCallback(
    (mode: RepeatMode) => {
      if (!activeZoneId) return Promise.resolve(undefined);
      return runAction(() => tacetClient.zone(activeZoneId).setRepeat(mode), upsertZone);
    },
    [activeZoneId, runAction, upsertZone],
  );

  return {
    zones,
    groups,
    activeZone,
    getClockOffsetMs,
    settings,
    qobuzStatus,
    setQobuzStatus,
    libraryStatus,
    connection,
    error,
    clearError,
    discovering,
    radioLoadingKey,
    selectZone,
    transferTo,
    upsertZone,
    replaceSelectedZoneIfMatches,
    discoverZones,
    connectZone,
    createGroup,
    deleteGroup,
    relinkGroup,
    patchGroup,
    savedRenderers,
    forgetRenderer,
    setStreamMode,
    setQobuzMaxQuality,
    setLibraryAutoScan,
    playSource,
    addSource,
    startRadio,
    jumpItem,
    removeItem,
    clearQueue,
    transport,
    seek,
    setVolume,
    setMute,
    setZoneQuality,
    setZoneVolume,
    setZoneMute,
    setShuffle,
    setRepeat,
  };
}
