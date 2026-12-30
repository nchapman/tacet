import { artworkPath } from "@/lib/artworkPath";
import { useEffect, useRef } from "react";
import { tacetClient } from "@/api/client";
import type { TransportAction, ZoneSnapshot } from "@/api/types";
import {
  type MediaControlCommand,
  type MediaPlaybackStatus,
  type MediaStateUpdate,
  subscribeDesktopMediaControls,
  updateDesktopMediaState,
} from "@/lib/mediaControls";
import { estimateServerPos } from "@/lib/playbackClock";
import { desktop } from "@/lib/platform";

export interface UseDesktopMediaControlsOptions {
  activeZone: ZoneSnapshot | null | undefined;
  getClockOffsetMs?: () => number;
  onTransport: (action: TransportAction) => void;
  onSeek: (sec: number) => void;
  onVolume: (vol: number) => void;
  onShuffle: (enabled: boolean) => void;
}

function zoneDurationSec(zone: ZoneSnapshot): number {
  const dur = zone.durationSec || zone.currentTrack?.durationSec || 0;
  return Number.isFinite(dur) && dur > 0 ? dur : 0;
}

function zonePositionSec(zone: ZoneSnapshot, nowMs: number): number {
  const updatedMs = Date.parse(zone.positionUpdatedAt);
  const duration = zoneDurationSec(zone);
  return estimateServerPos(
    zone.positionSec,
    updatedMs,
    zone.state === "playing",
    duration,
    nowMs,
  );
}

export function buildMediaStateUpdate(
  zone: ZoneSnapshot | null | undefined,
  nowMs = Date.now(),
  resolveUrl: (url?: string) => string = (url) => tacetClient.resolveUrl(url),
): MediaStateUpdate {
  const track = zone?.currentTrack;
  if (!zone || !track || zone.state === "idle" || zone.state === "stopped") {
    return { status: "stopped" };
  }

  const status: MediaPlaybackStatus =
    zone.state === "playing" ? "playing" : "paused";
  const durationSec = zoneDurationSec(zone);
  const positionSec = zonePositionSec(zone, nowMs);
  const cover = artworkPath(track.artworkUrl);
  const coverUrl = cover ? resolveUrl(cover) : undefined;
  const volume = Number.isFinite(zone.volume)
    ? Math.max(0, Math.min(1, zone.volume / 100))
    : undefined;

  return {
    status,
    title: track.title || undefined,
    artist: track.artist || undefined,
    album: track.album || undefined,
    coverUrl: coverUrl || undefined,
    durationSec: durationSec > 0 ? durationSec : undefined,
    positionSec,
    shuffle: typeof zone.shuffle === "boolean" ? zone.shuffle : undefined,
    volume,
  };
}

export function resolveMediaSeekTarget(
  zone: ZoneSnapshot,
  cmd: Extract<MediaControlCommand, { action: "seek" | "seekBy" }>,
  nowMs = Date.now(),
): number {
  const duration = zoneDurationSec(zone);
  const raw =
    cmd.action === "seek"
      ? cmd.positionSec
      : zonePositionSec(zone, nowMs) + cmd.deltaSec;
  if (!Number.isFinite(raw)) return 0;
  const clamped = Math.max(0, raw);
  return duration > 0 ? Math.min(duration, clamped) : clamped;
}

export function useDesktopMediaControls({
  activeZone,
  getClockOffsetMs,
  onTransport,
  onSeek,
  onVolume,
  onShuffle,
}: UseDesktopMediaControlsOptions): void {
  const latestRef = useRef({
    activeZone,
    getClockOffsetMs,
    onTransport,
    onSeek,
    onVolume,
    onShuffle,
  });
  latestRef.current = {
    activeZone,
    getClockOffsetMs,
    onTransport,
    onSeek,
    onVolume,
    onShuffle,
  };

  useEffect(() => {
    if (!desktop) return;

    let cancelled = false;
    let unlisten: (() => void) | null = null;
    let retryTimer: number | null = null;
    let attempts = 0;
    const MAX_RETRIES = 3;

    const handleCommand = (cmd: MediaControlCommand) => {
      const {
        activeZone: zone,
        onTransport: transport,
        onSeek: seek,
        onVolume: setVolume,
        onShuffle: setShuffle,
      } = latestRef.current;
      if (!zone) return;

      switch (cmd.action) {
        case "play":
          transport("play");
          break;
        case "pause":
          transport("pause");
          break;
        case "toggle":
          transport(zone.state === "playing" ? "pause" : "play");
          break;
        case "next":
          transport("next");
          break;
        case "prev":
          transport("prev");
          break;
        case "stop":
          transport("stop");
          break;
        case "seek":
        case "seekBy": {
          const offset = latestRef.current.getClockOffsetMs?.() ?? 0;
          seek(resolveMediaSeekTarget(zone, cmd, Date.now() + offset));
          break;
        }
        case "setVolume":
          if (Number.isFinite(cmd.volume)) {
            setVolume(Math.round(Math.max(0, Math.min(1, cmd.volume)) * 100));
          }
          break;
        case "setShuffle":
          setShuffle(cmd.enabled);
          break;
      }
    };

    const connect = () => {
      void subscribeDesktopMediaControls(handleCommand)
        .then((fn) => {
          if (cancelled) fn();
          else unlisten = fn;
        })
        .catch((err) => {
          console.warn("Failed to subscribe to desktop media controls:", err);
          if (!cancelled && attempts < MAX_RETRIES) {
            const delayMs = 1000 * 2 ** attempts;
            attempts += 1;
            retryTimer = window.setTimeout(connect, delayMs);
          }
        });
    };

    connect();

    return () => {
      cancelled = true;
      if (retryTimer !== null) window.clearTimeout(retryTimer);
      unlisten?.();
    };
  }, []);

  const track = activeZone?.currentTrack;
  const zoneId = activeZone?.zoneId;
  const state = activeZone?.state;
  const trackId = track?.id;
  const title = track?.title;
  const artist = track?.artist;
  const album = track?.album;
  const artworkUrl = track?.artworkUrl;
  const durationSec = activeZone?.durationSec ?? track?.durationSec;
  const positionSec = activeZone?.positionSec;
  const positionUpdatedAt = activeZone?.positionUpdatedAt;
  const shuffle = activeZone?.shuffle;
  const volume = activeZone?.volume;

  useEffect(() => {
    if (!desktop) return;
    const offset = latestRef.current.getClockOffsetMs?.() ?? 0;
    const update = buildMediaStateUpdate(
      latestRef.current.activeZone,
      Date.now() + offset,
    );
    void updateDesktopMediaState(update).catch((err) => {
      console.warn("Failed to update desktop media state:", err);
    });
  }, [
    zoneId,
    state,
    trackId,
    title,
    artist,
    album,
    artworkUrl,
    durationSec,
    positionSec,
    positionUpdatedAt,
    shuffle,
    volume,
  ]);
}
