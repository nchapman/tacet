import { useCallback, useEffect, useMemo, useRef } from "react";
import type { ZoneSnapshot } from "@/api/types";
import { type BrowserPlayerController, useBrowserPlayer } from "@/hooks/useBrowserPlayer";
import { useNativePlayer } from "@/hooks/useNativePlayer";
import { useTacet } from "@/hooks/useTacet";

/**
 * Coordinates the desktop native audio renderer, browser Web Audio fallback,
 * local zone-rotation handoff, and the top-level `useTacet` server connection.
 */
export function useLocalPlayer() {
  const replaceSelectedZoneRef = useRef<((prevId: string, nextId: string) => void) | null>(null);
  const upsertZoneRef = useRef<((zone: ZoneSnapshot) => void) | null>(null);
  const nativePlayer = useNativePlayer({
    onZoneConnected: (zone) => upsertZoneRef.current?.(zone),
    onZoneRotated: (prevId, nextId) => replaceSelectedZoneRef.current?.(prevId, nextId),
  });
  const rawBrowserPlayer = useBrowserPlayer({
    suppressed: nativePlayer.suppressBrowser,
    onZoneRotated: (prevId, nextId) => replaceSelectedZoneRef.current?.(prevId, nextId),
  });

  const ownLocalZoneIds = useMemo(() => {
    const ids = new Set<string>(nativePlayer.ownZoneIds);
    if (rawBrowserPlayer.zoneId) ids.add(rawBrowserPlayer.zoneId);
    if (rawBrowserPlayer.expectedZoneId) ids.add(rawBrowserPlayer.expectedZoneId);
    return Array.from(ids);
  }, [nativePlayer.ownZoneIds, rawBrowserPlayer.zoneId, rawBrowserPlayer.expectedZoneId]);

  const browserPlayer = useMemo<BrowserPlayerController>(() => {
    if (nativePlayer.suppressBrowser) {
      const exclusive = Boolean(nativePlayer.config.exclusive && nativePlayer.config.device);
      const subtitle = exclusive
        ? `${nativePlayer.activeDeviceLabel} · Exclusive`
        : nativePlayer.activeDeviceLabel;
      return {
        enabled: true,
        status: nativePlayer.status === "connected" ? "connected" : "connecting",
        zoneId: nativePlayer.zoneId,
        expectedZoneId: nativePlayer.zoneId ?? nativePlayer.ownZoneIds[0] ?? "",
        ownZoneIds: ownLocalZoneIds,
        name: "Tacet Desktop",
        needsUnlock: false,
        error: nativePlayer.fallbackReason,
        subtitle,
        outputInfo: {
          deviceName: nativePlayer.config.device ? nativePlayer.activeDeviceLabel : undefined,
          exclusive,
        },
        enable: async () => nativePlayer.zoneId,
        disable: async () => {},
        rename: async () => {},
        unlockAudio: async () => {},
        reconnectNow: nativePlayer.reconnectNow,
        promote: async () => null,
      };
    }
    if (nativePlayer.supported && nativePlayer.status === "fallback") {
      return {
        ...rawBrowserPlayer,
        ownZoneIds: ownLocalZoneIds,
        subtitle: "System Default",
        outputInfo: { exclusive: false },
      };
    }
    return {
      ...rawBrowserPlayer,
      ownZoneIds: ownLocalZoneIds,
    };
  }, [nativePlayer, rawBrowserPlayer, ownLocalZoneIds]);

  // Keep "This Computer" selected when switching between native DMR and browser
  // audio — including across desktop restarts when a stale local zone still
  // exists on the server.
  const prevLocalZoneIdRef = useRef<string | null>(null);
  useEffect(() => {
    const next = browserPlayer.zoneId;
    if (!next) return;
    const prev = prevLocalZoneIdRef.current;
    if (prev && prev !== next) {
      replaceSelectedZoneRef.current?.(prev, next);
    }
    for (const ownId of ownLocalZoneIds) {
      if (ownId && ownId !== next) {
        replaceSelectedZoneRef.current?.(ownId, next);
      }
    }
    prevLocalZoneIdRef.current = next;
  }, [browserPlayer.zoneId, ownLocalZoneIds]);

  // Any zone ID belonging to this machine that is not currently connected as
  // the live local endpoint (e.g. yesterday's stale desktop OpenHome zone on
  // the server, or a browser player still within the server's grace period
  // before POST /api/v1/players completes) must be ignored during active-zone
  // resolution so we never select a dead/unattached local endpoint.
  const staleLocalZoneIds = useMemo(() => {
    // A viewer tab mirrors an actively playing owner, so its zone is live too;
    // only "off"/failed sessions leave their zone to be treated as stale.
    const liveLocalId =
      browserPlayer.enabled &&
      (browserPlayer.status === "connected" || browserPlayer.status === "viewer")
        ? browserPlayer.zoneId
        : null;
    return ownLocalZoneIds.filter((id) => id !== liveLocalId);
  }, [ownLocalZoneIds, browserPlayer.enabled, browserPlayer.status, browserPlayer.zoneId]);

  const nativeSuppressRef = useRef(nativePlayer.suppressBrowser);
  nativeSuppressRef.current = nativePlayer.suppressBrowser;
  const nativeZoneIdRef = useRef(nativePlayer.zoneId);
  nativeZoneIdRef.current = nativePlayer.zoneId;
  const nativeReconnectRef = useRef(nativePlayer.reconnectNow);
  nativeReconnectRef.current = nativePlayer.reconnectNow;
  const browserSyncRef = useRef(rawBrowserPlayer.syncWithServerZones);
  browserSyncRef.current = rawBrowserPlayer.syncWithServerZones;

  // When a control action fails because the local engine is gone (owning tab
  // closed), promote this viewer tab to engine owner so the retried action
  // has somewhere to play. Never promotes when the browser player is off or
  // suppressed by native desktop audio.
  const handleRendererUnreachable = useCallback(async (_err: unknown): Promise<boolean> => {
    if (nativePlayer.suppressBrowser) return false;
    if (rawBrowserPlayer.status !== "viewer") return false;
    const zoneId = await rawBrowserPlayer.promote();
    return Boolean(zoneId);
  }, [nativePlayer.suppressBrowser, rawBrowserPlayer]);
  const handleRendererUnreachableRef = useRef(handleRendererUnreachable);
  handleRendererUnreachableRef.current = handleRendererUnreachable;

  const tacet = useTacet({
    defaultZoneId: browserPlayer.zoneId,
    ignoredZoneIds: staleLocalZoneIds,
    onRendererUnreachable: useCallback(
      (err: unknown) => handleRendererUnreachableRef.current(err),
      [],
    ),
    onSnapshotZones: (snapZones) => {
      const zoneIds = new Set(snapZones.map((z) => z.zoneId));
      if (nativeSuppressRef.current) {
        const zid = nativeZoneIdRef.current;
        if (zid && !zoneIds.has(zid)) {
          nativeReconnectRef.current();
        }
        return;
      }
      browserSyncRef.current?.(zoneIds);
    },
  });
  replaceSelectedZoneRef.current = tacet.replaceSelectedZoneIfMatches;
  upsertZoneRef.current = tacet.upsertZone;

  return { nativePlayer, browserPlayer, tacet };
}
