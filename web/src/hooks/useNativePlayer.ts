import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { tacetClient } from "@/api/client";
import type { ZoneSnapshot } from "@/api/types";
import {
  listNativeAudioDevices,
  loadKnownNativeZoneIds,
  loadNativeAudioConfig,
  loadOrCreateNativeAudioUuid,
  rememberNativeZoneIds,
  saveNativeAudioConfig,
  startNativeAudio,
  stopNativeAudio,
  type NativeAudioConfig,
  type NativeAudioDevice,
} from "@/lib/nativeAudio";
import { desktop, desktopHostname } from "@/lib/platform";

export type NativePlayerStatus = "off" | "starting" | "connected" | "fallback";

export interface NativePlayerController {
  supported: boolean;
  config: NativeAudioConfig;
  devices: NativeAudioDevice[];
  devicesLoading: boolean;
  devicesError: string | null;
  status: NativePlayerStatus;
  zoneId: string | null;
  /** All deterministic server zone IDs belonging to this desktop's embedded endpoint. */
  ownZoneIds: string[];
  fallbackReason: string | null;
  activeDeviceLabel: string;
  /** True while direct audio is starting or connected, so the default HTTP player stays unregistered. */
  suppressBrowser: boolean;
  refreshDevices: () => Promise<void>;
  setDevice: (device: string) => void;
  setExclusive: (exclusive: boolean) => void;
  setSongcastSender: (songcastSender: boolean) => void;
  retryNative: () => void;
  reconnectNow: () => void;
  /** Songcast sender URI while this computer leads a group; null otherwise. */
  songcastUrl: string | null;
}

export interface UseNativePlayerOptions {
  onZoneConnected?: (zone: ZoneSnapshot) => void;
  onZoneRotated?: (previousZoneId: string, nextZoneId: string) => void;
}

/**
 * Derives the deterministic server zone ID for this desktop's embedded
 * endpoint: `tacet-endpoint::resolve_udn` canonicalizes UUIDs to lowercase and
 * `src/openhome/mod.rs` strips `uuid:`/`UUID:` and formats `openhome:<udn>`.
 */
export function expectedNativeZoneIds(uuid: string): string[] {
  const raw = uuid.trim().replace(/^(?:uuid|UUID):/, "");
  if (!raw) return [];
  return [`openhome:${raw.toLowerCase()}`];
}

function errorMessage(err: unknown): string {
  if (err instanceof Error && err.message) return err.message;
  if (typeof err === "string" && err.trim()) return err.trim();
  return "Native audio renderer could not connect.";
}

export function useNativePlayer(options?: UseNativePlayerOptions): NativePlayerController {
  const [config, setConfig] = useState<NativeAudioConfig>(() =>
    desktop ? loadNativeAudioConfig() : { device: "", exclusive: false, songcastSender: false },
  );
  const [devices, setDevices] = useState<NativeAudioDevice[]>([]);
  const [devicesLoading, setDevicesLoading] = useState(false);
  const [devicesError, setDevicesError] = useState<string | null>(null);
  const [status, setStatus] = useState<NativePlayerStatus>(() => (desktop ? "starting" : "off"));
  const [zoneId, setZoneId] = useState<string | null>(null);
  const [knownZoneIds, setKnownZoneIds] = useState<string[]>(() => (desktop ? loadKnownNativeZoneIds() : []));
  const [fallbackReason, setFallbackReason] = useState<string | null>(null);
  const [songcastUrl, setSongcastUrl] = useState<string | null>(null);
  const [retryNonce, setRetryNonce] = useState(0);

  const uuidRef = useRef<string>(desktop ? loadOrCreateNativeAudioUuid() : "");
  const zoneIdRef = useRef<string | null>(null);
  const descriptionUrlRef = useRef<string | null>(null);
  const genRef = useRef(0);
  const transitionQueueRef = useRef<Promise<void>>(Promise.resolve());
  const lastReconnectRef = useRef(0);
  const onZoneConnectedRef = useRef(options?.onZoneConnected);
  onZoneConnectedRef.current = options?.onZoneConnected;
  const onZoneRotatedRef = useRef(options?.onZoneRotated);
  onZoneRotatedRef.current = options?.onZoneRotated;

  const refreshDevices = useCallback(async () => {
    if (!desktop) return;
    setDevicesLoading(true);
    setDevicesError(null);
    try {
      const list = await listNativeAudioDevices();
      setDevices(list);
    } catch (err) {
      setDevicesError(errorMessage(err));
    } finally {
      setDevicesLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!desktop) return;
    void refreshDevices();
  }, [refreshDevices]);

  useEffect(() => {
    if (!desktop) return;
    const gen = ++genRef.current;

    setStatus("starting");
    setFallbackReason(null);

    const serverUrl = tacetClient.resolveUrl("/");
    const effectiveExclusive = Boolean(config.device) && config.exclusive;

    // Serialize start + connectZone transitions so an older registration can
    // never finish after a newer device switch and replace the active controller.
    const run = async () => {
      if (gen !== genRef.current) return;
      try {
        // Name the native endpoint after the machine's hostname so it is distinct per
        // install instead of the colliding "Tacet Desktop". The endpoint advertises it
        // as its OpenHome friendly name. Falls back to the generic label off-desktop /
        // on lookup failure.
        const host = await desktopHostname();
        if (gen !== genRef.current) return;
        const started = await startNativeAudio({
          serverUrl,
          device: config.device,
          exclusive: effectiveExclusive,
          name: host || "Tacet Desktop",
          uuid: uuidRef.current,
          songcastSender: config.songcastSender,
        });
        if (gen !== genRef.current) return;
        const connected = await tacetClient.connectZone(started.descriptionUrl);
        if (gen !== genRef.current) return;
        descriptionUrlRef.current = started.descriptionUrl;
        setSongcastUrl(started.songcastUrl ?? null);

        const prevZid = zoneIdRef.current;
        const nextZid = connected.zone.zoneId;
        zoneIdRef.current = nextZid;
        lastReconnectRef.current = Date.now();
        setKnownZoneIds(rememberNativeZoneIds([nextZid]));
        onZoneConnectedRef.current?.(connected.zone);
        setZoneId(nextZid);
        setStatus("connected");
        if (prevZid && prevZid !== nextZid) {
          onZoneRotatedRef.current?.(prevZid, nextZid);
        }
      } catch (err) {
        if (gen !== genRef.current) return;
        descriptionUrlRef.current = null;
        zoneIdRef.current = null;
        setSongcastUrl(null);
        setZoneId(null);
        setStatus("fallback");
        setFallbackReason(errorMessage(err));
        await stopNativeAudio().catch(() => {});
      }
    };

    transitionQueueRef.current = transitionQueueRef.current.then(run, run);
  }, [config.device, config.exclusive, config.songcastSender, retryNonce]);

  // Stop the embedded renderer if the React root unmounts (e.g. server switch).
  useEffect(() => {
    if (!desktop) return;
    return () => {
      genRef.current++;
      const stop = () => stopNativeAudio().catch(() => {});
      transitionQueueRef.current = transitionQueueRef.current.then(stop, stop);
    };
  }, []);

  const updateConfig = useCallback((updater: (prev: NativeAudioConfig) => NativeAudioConfig) => {
    setConfig((prev) => {
      const next = updater(prev);
      const normalized: NativeAudioConfig = {
        device: next.device,
        exclusive: Boolean(next.device) && next.exclusive,
        songcastSender: next.songcastSender,
      };
      saveNativeAudioConfig(normalized);
      return normalized;
    });
  }, []);

  const setDevice = useCallback(
    (device: string) => {
      updateConfig((prev) => ({
        ...prev,
        device,
        exclusive: device ? prev.exclusive : false,
      }));
    },
    [updateConfig],
  );

  const setExclusive = useCallback(
    (exclusive: boolean) => {
      updateConfig((prev) => ({
        ...prev,
        exclusive: Boolean(prev.device) && exclusive,
      }));
    },
    [updateConfig],
  );

  const setSongcastSender = useCallback(
    (songcastSender: boolean) => {
      updateConfig((prev) => ({ ...prev, songcastSender }));
    },
    [updateConfig],
  );

  const retryNative = useCallback(() => {
    setRetryNonce((n) => n + 1);
  }, []);

  const reconnectNow = useCallback(() => {
    if (!desktop) return;
    const descUrl = descriptionUrlRef.current;
    if (!descUrl) return;
    if (Date.now() - lastReconnectRef.current < 1500) return;
    lastReconnectRef.current = Date.now();
    const gen = genRef.current;
    void tacetClient
      .connectZone(descUrl)
      .then((connected) => {
        if (gen !== genRef.current) return;
        const prevZid = zoneIdRef.current;
        const nextZid = connected.zone.zoneId;
        zoneIdRef.current = nextZid;
        setKnownZoneIds(rememberNativeZoneIds([nextZid]));
        onZoneConnectedRef.current?.(connected.zone);
        setZoneId(nextZid);
        setStatus("connected");
        if (prevZid && prevZid !== nextZid) {
          onZoneRotatedRef.current?.(prevZid, nextZid);
        }
      })
      .catch(() => {
        if (gen !== genRef.current) return;
        setRetryNonce((n) => n + 1);
      });
  }, []);

  const activeDeviceLabel = useMemo(() => {
    if (!config.device) return "System Default";
    const match = devices.find((d) => d.id === config.device);
    return match ? match.description : config.device;
  }, [config.device, devices]);

  const ownZoneIds = useMemo(() => {
    if (!desktop) return [];
    const ids = new Set(expectedNativeZoneIds(uuidRef.current));
    for (const id of knownZoneIds) ids.add(id);
    if (zoneId) ids.add(zoneId);
    return Array.from(ids);
  }, [knownZoneIds, zoneId]);

  const suppressBrowser = desktop && (status === "starting" || status === "connected");

  return {
    supported: desktop,
    config,
    devices,
    devicesLoading,
    devicesError,
    status,
    zoneId,
    ownZoneIds,
    fallbackReason,
    activeDeviceLabel,
    suppressBrowser,
    refreshDevices,
    setDevice,
    setExclusive,
    setSongcastSender,
    retryNative,
    reconnectNow,
    songcastUrl,
  };
}
