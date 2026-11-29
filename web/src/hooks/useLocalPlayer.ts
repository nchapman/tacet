import { useEffect, useMemo, useRef } from "react";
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

  const browserZoneIdRef = useRef(browserPlayer.zoneId);
  browserZoneIdRef.current = browserPlayer.zoneId;
  const browserEnabledRef = useRef(browserPlayer.enabled);
  browserEnabledRef.current = browserPlayer.enabled;
  const browserReconnectRef = useRef(browserPlayer.reconnectNow);
  browserReconnectRef.current = browserPlayer.reconnectNow;

  const tacet = useTacet({
    defaultZoneId: browserPlayer.zoneId,
    onSnapshotZones: (snapZones) => {
      const zid = browserZoneIdRef.current;
      if (browserEnabledRef.current && zid && !snapZones.some((z) => z.zoneId === zid)) {
        browserReconnectRef.current();
      }
    },
  });
  replaceSelectedZoneRef.current = tacet.replaceSelectedZoneIfMatches;
  upsertZoneRef.current = tacet.upsertZone;

  return { nativePlayer, browserPlayer, tacet };
}
