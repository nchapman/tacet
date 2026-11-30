import type { ConnectionStatus } from "@/hooks/useTacet";
import { probeReachableServer, probeServerInfo, type ServerProbeOutcome } from "./serverConnection";

const RECONNECT_DEBOUNCE_MS = 1500;
const CONNECTING_STUCK_MS = 2000;
const BACKOFF_MS = [0, 1500, 3000, 5000, 10000] as const;
const WAKE_COOLDOWN_MS = 1000;
const LIVE_HEALTH_COOLDOWN_MS = 10000;
const IDLE_FAILBACK_COOLDOWN_MS = 45000;

export interface ServerFailoverOptions {
  primaryUrl: string;
  tailscaleUrl: string;
  initialActiveUrl: string;
  onSwitchUrl: (nextUrl: string) => void;
  probeReachable?: (
    primaryUrl: string,
    tailscaleUrl: string,
    options: { signal: AbortSignal; knownServerId?: string | null },
  ) => Promise<ServerProbeOutcome>;
  checkHealth?: (baseUrl: string, signal: AbortSignal) => Promise<boolean>;
  now?: () => number;
  isHidden?: () => boolean;
}

export interface ServerFailoverController {
  setConnection: (status: ConnectionStatus) => void;
  setActiveUrl: (url: string) => void;
  setPlaybackActive: (playing: boolean) => void;
  notifyNetworkWake: () => void;
  stop: () => void;
}

/**
 * Disconnect-first, single-flight LAN <-> Tailscale failover controller.
 * - Zero polling while playback/SSE is healthy.
 * - Debounces transient `reconnecting` blips (1.5s) before probing.
 * - Uses bounded backoff (0 -> 1.5s -> 3s -> 5s -> 10s, paused while hidden) to survive
 *   laptop sleep/wake windows while DHCP and Tailscale WireGuard come back up.
 * - Checks current-URL health once on `online` / wake when `live` to catch half-open TCP
 *   sockets promptly, and optionally fails back from Tailscale -> LAN only when playback is idle.
 */
export function createServerFailoverController(
  options: ServerFailoverOptions,
): ServerFailoverController {
  const {
    primaryUrl,
    tailscaleUrl,
    onSwitchUrl,
    probeReachable = probeReachableServer,
    checkHealth = async (baseUrl, signal) =>
      Boolean(await probeServerInfo(baseUrl, { signal, timeoutMs: 2000 })),
    now = () => Date.now(),
    isHidden = () => typeof document !== "undefined" && document.hidden,
  } = options;

  let activeUrl = options.initialActiveUrl;
  let connection: ConnectionStatus = "connecting";
  let playbackActive = false;
  let knownServerId: string | null = null;
  let stopped = false;

  let retryAttempt = 0;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let inFlight: AbortController | null = null;
  let lastWakeAt = -Infinity;
  let lastLiveHealthAt = -Infinity;
  let lastIdleFailbackAt = -Infinity;

  const clearTimer = () => {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
  };

  const abortInFlight = () => {
    if (inFlight) {
      inFlight.abort();
      inFlight = null;
    }
  };

  const scheduleFailoverProbe = (delayMs: number) => {
    if (stopped || isHidden()) return;
    clearTimer();
    timer = setTimeout(() => {
      timer = null;
      void runFailoverProbe();
    }, delayMs);
  };

  const runFailoverProbe = async () => {
    if (stopped || inFlight || isHidden()) return;
    const controller = new AbortController();
    inFlight = controller;

    try {
      const outcome = await probeReachable(primaryUrl, tailscaleUrl, {
        signal: controller.signal,
        knownServerId,
      });
      if (stopped || controller.signal.aborted) return;

      if (outcome.serverId) {
        knownServerId = outcome.serverId;
      }

      if (outcome.url && outcome.url !== activeUrl) {
        retryAttempt = 0;
        activeUrl = outcome.url;
        onSwitchUrl(outcome.url);
        return;
      }

      if (outcome.url === activeUrl) {
        // Current URL is reachable; let EventSource recover in place without remounting.
        retryAttempt = 0;
        if (connection !== "live") {
          scheduleFailoverProbe(BACKOFF_MS[BACKOFF_MS.length - 1]);
        }
        return;
      }

      // Neither URL responded (e.g. Wi-Fi / Tailscale still coming up after sleep).
      if (connection !== "live") {
        retryAttempt = Math.min(retryAttempt + 1, BACKOFF_MS.length - 1);
        scheduleFailoverProbe(BACKOFF_MS[retryAttempt]);
      }
    } catch {
      if (stopped || controller.signal.aborted) return;
      if (connection !== "live") {
        retryAttempt = Math.min(retryAttempt + 1, BACKOFF_MS.length - 1);
        scheduleFailoverProbe(BACKOFF_MS[retryAttempt]);
      }
    } finally {
      if (inFlight === controller) {
        inFlight = null;
      }
    }
  };

  const runLiveWakeCheck = async () => {
    if (stopped || inFlight || isHidden()) return;
    const t = now();
    if (t - lastLiveHealthAt < LIVE_HEALTH_COOLDOWN_MS) return;
    lastLiveHealthAt = t;

    const controller = new AbortController();
    inFlight = controller;
    let healthy = true;
    try {
      healthy = await checkHealth(activeUrl, controller.signal);
    } catch {
      if (stopped || controller.signal.aborted) return;
      healthy = false;
    } finally {
      if (inFlight === controller) {
        inFlight = null;
      }
    }

    if (stopped) return;

    if (!healthy) {
      retryAttempt = 0;
      void runFailoverProbe();
      return;
    }

    // Idle-only failback: if we're live on Tailscale and nothing is playing, check if LAN is back.
    if (
      activeUrl === tailscaleUrl &&
      !playbackActive &&
      now() - lastIdleFailbackAt >= IDLE_FAILBACK_COOLDOWN_MS
    ) {
      lastIdleFailbackAt = now();
      void runFailoverProbe();
    }
  };

  const handleOnline = () => {
    notifyNetworkWake();
  };

  const handleVisibility = () => {
    if (!isHidden()) {
      notifyNetworkWake();
    } else {
      clearTimer();
    }
  };

  const notifyNetworkWake = () => {
    if (stopped || isHidden()) return;
    const t = now();
    if (t - lastWakeAt < WAKE_COOLDOWN_MS) return;
    lastWakeAt = t;

    if (connection !== "live") {
      retryAttempt = 0;
      clearTimer();
      void runFailoverProbe();
    } else {
      void runLiveWakeCheck();
    }
  };

  if (typeof window !== "undefined") {
    window.addEventListener("online", handleOnline);
  }
  if (typeof document !== "undefined") {
    document.addEventListener("visibilitychange", handleVisibility);
  }

  return {
    setConnection(next) {
      if (stopped) return;
      const prev = connection;
      connection = next;

      if (next === "live") {
        retryAttempt = 0;
        clearTimer();
        abortInFlight();
        return;
      }

      if (next === "reconnecting" && prev !== "reconnecting") {
        retryAttempt = 0;
        scheduleFailoverProbe(RECONNECT_DEBOUNCE_MS);
        return;
      }

      if (next === "connecting" && prev !== "connecting" && !timer && !inFlight) {
        scheduleFailoverProbe(CONNECTING_STUCK_MS);
      }
    },

    setActiveUrl(url) {
      activeUrl = url;
    },

    setPlaybackActive(playing) {
      playbackActive = playing;
    },

    notifyNetworkWake,

    stop() {
      stopped = true;
      clearTimer();
      abortInFlight();
      if (typeof window !== "undefined") {
        window.removeEventListener("online", handleOnline);
      }
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", handleVisibility);
      }
    },
  };
}
