import { useEffect, useRef, useState } from "react";
import type { ZoneSnapshot } from "@/api/types";
import { type PlaybackClockState, syncPlaybackClock, tickPlaybackClock } from "@/lib/playbackClock";

/**
 * Tracks live playback position for `activeZone` by anchoring to server snapshots
 * (compensated by `getClockOffsetMs`) and ticking at 250ms while playing.
 */
export function usePlaybackClock(
  activeZone: ZoneSnapshot | null,
  getClockOffsetMs: () => number,
): number {
  const clockRef = useRef<PlaybackClockState | null>(null);
  const [positionSec, setPositionSec] = useState<number>(() => activeZone?.positionSec ?? 0);

  useEffect(() => {
    if (!activeZone) {
      clockRef.current = null;
      setPositionSec(0);
      return;
    }
    const nowMs = Date.now();
    const rawUpdatedMs = Date.parse(activeZone.positionUpdatedAt);
    const updatedMs = Number.isFinite(rawUpdatedMs) ? rawUpdatedMs + getClockOffsetMs() : nowMs;
    const trackKey =
      activeZone.currentItemId ||
      activeZone.currentTrack?.id ||
      (activeZone.currentTrack
        ? `${activeZone.currentTrack.title}\0${activeZone.currentTrack.artist}\0${activeZone.currentTrack.album}`
        : String(activeZone.currentIndex));
    const durationSec = Math.max(0, activeZone.durationSec || activeZone.currentTrack?.durationSec || 0);
    const playing = activeZone.state === "playing";

    const synced = syncPlaybackClock(clockRef.current, {
      zoneId: activeZone.zoneId,
      trackKey,
      playing,
      serverPosSec: activeZone.positionSec ?? 0,
      positionUpdatedAtMs: updatedMs,
      durationSec,
      nowMs,
    });
    clockRef.current = synced;
    const initialDisplay = Math.floor(synced.displayPos);
    setPositionSec((prev) => (prev === initialDisplay ? prev : initialDisplay));

    if (!playing) return;
    const id = window.setInterval(() => {
      if (!clockRef.current) return;
      clockRef.current = tickPlaybackClock(clockRef.current, Date.now());
      const next = Math.floor(clockRef.current.displayPos);
      setPositionSec((prev) => (prev === next ? prev : next));
    }, 250);
    return () => window.clearInterval(id);
  }, [activeZone, getClockOffsetMs]);

  return positionSec;
}
