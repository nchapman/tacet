import { useCallback, useEffect, useRef, useState } from "react";
import { desktopHostname, localPlayerModel } from "../lib/platform";
import { TacetAPIError, tacetClient } from "../api/client";
import type { PlayerStateReport } from "../api/types";
import { canonicalServerKey } from "../lib/serverConnection";
import { BrowserAudioEngine, defaultBrowserPlayerName, detectBrowserCodecs } from "../player/browserPlayer";

const PLAYER_ID_KEY = "tacet.browserPlayerId";
const PLAYER_NAME_KEY = "tacet.browserPlayerName";
const PLAYER_ENABLED_KEY = "tacet.browserPlayerEnabled";
const PLAYER_TOKEN_KEY = "tacet.browserPlayerToken";

function generateRandomPlayerId(): string {
  try {
    const bytes = new Uint8Array(6);
    window.crypto.getRandomValues(bytes);
    return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  } catch {
    return "web-" + Math.random().toString(16).slice(2, 10);
  }
}

function playerTokenKey() {
  const server = canonicalServerKey(tacetClient.resolveUrl("/"));
  return server === "/" ? PLAYER_TOKEN_KEY : `${PLAYER_TOKEN_KEY}:${server}`;
}

export function loadPlayerToken(): string {
  try {
    const key = playerTokenKey();
    const local = window.localStorage.getItem(key);
    if (local) return local;
    // One-time migration from older builds that stored the token in sessionStorage.
    const session = window.sessionStorage.getItem(key);
    if (session) {
      window.localStorage.setItem(key, session);
      window.sessionStorage.removeItem(key);
      return session;
    }
    return "";
  } catch {
    return "";
  }
}

export function savePlayerToken(token: string): void {
  try {
    const key = playerTokenKey();
    if (token) window.localStorage.setItem(key, token);
    else window.localStorage.removeItem(key);
    window.sessionStorage.removeItem(key);
  } catch {
    // Ignore storage failures.
  }
}

export type BrowserPlayerStatus = "off" | "connecting" | "connected" | "reconnecting";

function loadOrCreatePlayerId(): string {
  try {
    const saved = window.localStorage.getItem(PLAYER_ID_KEY);
    if (saved && saved.length > 0) return saved;
    const id = generateRandomPlayerId();
    window.localStorage.setItem(PLAYER_ID_KEY, id);
    return id;
  } catch {
    return generateRandomPlayerId();
  }
}

function rotatePlayerId(): string {
  const next = generateRandomPlayerId();
  try {
    window.localStorage.setItem(PLAYER_ID_KEY, next);
  } catch {
    // Ignore storage failures.
  }
  return next;
}

function loadPlayerName(): string {
  try {
    const saved = window.localStorage.getItem(PLAYER_NAME_KEY);
    if (saved && saved.trim().length > 0) return saved.trim();
  } catch {
    // Ignore storage failures.
  }
  return defaultBrowserPlayerName();
}

/**
 * Returns whether the local browser player should be active on startup.
 * Defaults to enabled for first-time visitors; only disabled when the user
 * explicitly turned it off ("0").
 */
export function shouldEnableBrowserPlayer(storedValue: string | null): boolean {
  return storedValue !== "0";
}

function loadEnabled(): boolean {
  try {
    return shouldEnableBrowserPlayer(window.localStorage.getItem(PLAYER_ENABLED_KEY));
  } catch {
    return true;
  }
}

export interface BrowserPlayerController {
  enabled: boolean;
  status: BrowserPlayerStatus;
  zoneId: string | null;
  expectedZoneId: string;
  /** All zone IDs representing this local machine (e.g. desktop native + browser fallback). */
  ownZoneIds?: string[];
  name: string;
  needsUnlock: boolean;
  error: string | null;
  subtitle?: string;
  outputInfo?: { deviceName?: string; exclusive?: boolean };
  enable: (selectAfter?: boolean) => Promise<string | null>;
  disable: () => Promise<void>;
  rename: (nextName: string) => Promise<void>;
  unlockAudio: () => Promise<void>;
  reconnectNow: () => void;
  /** Re-attach when main server SSE confirms the server is live and our zone is missing. */
  syncWithServerZones?: (zoneIds: ReadonlySet<string>) => void;
}

export interface UseBrowserPlayerOptions {
  /** When true (e.g. desktop native audio active), keep the browser player unregistered. */
  suppressed?: boolean;
  onZoneRegistered?: (zoneId: string) => void;
  onZoneRotated?: (previousZoneId: string, nextZoneId: string) => void;
}

const RECONNECT_BACKOFF_MS = [500, 1000, 2000, 4000] as const;
const MAX_REGISTER_RETRIES = 6;

export function isRetryableRegistrationError(err: unknown): boolean {
  if (err instanceof TacetAPIError) {
    return err.status >= 500 || err.retryable;
  }
  return err instanceof TypeError || (err instanceof DOMException && err.name === "AbortError");
}

export function useBrowserPlayer(options?: UseBrowserPlayerOptions): BrowserPlayerController {
  const suppressed = Boolean(options?.suppressed);
  const suppressedRef = useRef(suppressed);
  suppressedRef.current = suppressed;
  const [enabled, setEnabled] = useState<boolean>(() => !suppressed && loadEnabled());
  const [status, setStatus] = useState<BrowserPlayerStatus>(() => (!suppressed && loadEnabled() ? "connecting" : "off"));
  const [zoneId, setZoneId] = useState<string | null>(null);
  const [name, setName] = useState<string>(loadPlayerName);
  const [needsUnlock, setNeedsUnlock] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const playerIdRef = useRef<string>(loadOrCreatePlayerId());
  const [expectedZoneId, setExpectedZoneId] = useState<string>(() => `player:${playerIdRef.current}`);
  const tokenRef = useRef<string>(loadPlayerToken());
  const zoneIdRef = useRef<string | null>(null);
  const engineRef = useRef<BrowserAudioEngine | null>(null);
  const unsubRef = useRef<(() => void) | null>(null);
  const reregisterTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const reconnectAttemptRef = useRef(0);
  const retryExhaustedRef = useRef(false);
  const connectGenRef = useRef(0);
  const enabledRef = useRef(enabled);
  enabledRef.current = enabled;
  const statusRef = useRef<BrowserPlayerStatus>(status);
  statusRef.current = status;
  const lastRegisteredAtRef = useRef(0);
  const lastConnectAttemptAtRef = useRef(0);
  const onZoneRegisteredRef = useRef(options?.onZoneRegistered);
  onZoneRegisteredRef.current = options?.onZoneRegistered;
  const onZoneRotatedRef = useRef(options?.onZoneRotated);
  onZoneRotatedRef.current = options?.onZoneRotated;

  const stopSession = useCallback(() => {
    connectGenRef.current++;
    if (reregisterTimerRef.current !== null) {
      clearTimeout(reregisterTimerRef.current);
      reregisterTimerRef.current = null;
    }
    unsubRef.current?.();
    unsubRef.current = null;
    engineRef.current?.dispose();
    engineRef.current = null;
  }, []);

  const connect = useCallback(
    async (playerName: string, unlockNow: boolean, selectAfter: boolean): Promise<string | null> => {
      stopSession();
      const gen = ++connectGenRef.current;
      lastConnectAttemptAtRef.current = Date.now();
      setStatus("connecting");
      setError(null);
      // Seed the client's ambient player token from the persisted session BEFORE the
      // (re)registration round-trip. During the reload/grace window the server still
      // holds this zone under the persisted token, so control clicks made before
      // registration completes must still carry it or the private-by-default zone
      // would reject the tab's own control. Registration refreshes the token below.
      tacetClient.setPlayerToken(tokenRef.current);

      const codecs = detectBrowserCodecs();
      let engine: BrowserAudioEngine | null = null;
      const createEngine = () =>
        new BrowserAudioEngine({
          resolveUrl: (u) => tacetClient.resolveUrl(u),
          onAutoplayBlocked: setNeedsUnlock,
          onReportState: (rep: PlayerStateReport) => {
            const zid = zoneIdRef.current;
            if (!zid || gen !== connectGenRef.current) return;
            void tacetClient.reportPlayerState(zid, rep, tokenRef.current).catch(() => {});
          },
          onMediaSessionAction: (action, seekTime) => {
            const zid = zoneIdRef.current;
            if (!zid || gen !== connectGenRef.current) return;
            const z = tacetClient.zone(zid);
            if (action === "play") void z.transport("play").catch(() => {});
            else if (action === "pause") void z.transport("pause").catch(() => {});
            else if (action === "previoustrack") void z.transport("prev").catch(() => {});
            else if (action === "nexttrack") void z.transport("next").catch(() => {});
            else if (action === "seekto" && typeof seekTime === "number") void z.seek(seekTime).catch(() => {});
          },
        });

      if (unlockNow) {
        // Create & unlock synchronously inside user click handler before awaiting network.
        engine = createEngine();
        engine.unlock();
        engineRef.current = engine;
      }

      // Desktop can supply the OS hostname for a stable device name; browsers get null.
      const hostname = await desktopHostname();
      const registerOnce = (pid: string, tok: string) =>
        tacetClient.registerPlayer(
          {
            playerId: pid,
            name: playerName,
            hostname: hostname ?? undefined,
            model: localPlayerModel,
            codecs,
            preferRelativeMedia: true,
            qobuzDelivery: "force",
          },
          tok || undefined,
        );

      try {
        let reg;
        const initialPid = playerIdRef.current;
        try {
          reg = await registerOnce(initialPid, tokenRef.current);
        } catch (err) {
          // If the server still holds our old playerId with a different token
          // (e.g. localStorage token cleared during the 90s grace window),
          // rotate to a fresh playerId and retry once instead of giving up.
          if (err instanceof TacetAPIError && err.status === 401) {
            const nextPid = rotatePlayerId();
            playerIdRef.current = nextPid;
            setExpectedZoneId(`player:${nextPid}`);
            tokenRef.current = "";
            savePlayerToken("");
            reg = await registerOnce(nextPid, "");
            if (gen === connectGenRef.current) {
              onZoneRotatedRef.current?.(`player:${initialPid}`, reg.zoneId);
            }
          } else {
            throw err;
          }
        }

        if (gen !== connectGenRef.current) {
          engine?.dispose();
          return null;
        }

        tokenRef.current = reg.token;
        savePlayerToken(reg.token);
        // Let the API client present this token so the server authorizes control of
        // the tab's own (private-by-default) zone from any peer address.
        tacetClient.setPlayerToken(reg.token);
        zoneIdRef.current = reg.zoneId;
        lastRegisteredAtRef.current = Date.now();
        setZoneId(reg.zoneId);
        setExpectedZoneId(reg.zoneId);

        if (!engine) {
          engine = createEngine();
          engineRef.current = engine;
        }

        const activeEngine = engine;
        unsubRef.current = tacetClient.subscribePlayerCommands(reg.zoneId, {
          onConnected: () => {
            if (gen !== connectGenRef.current) return;
            reconnectAttemptRef.current = 0;
            retryExhaustedRef.current = false;
            if (reregisterTimerRef.current !== null) {
              clearTimeout(reregisterTimerRef.current);
              reregisterTimerRef.current = null;
            }
            setStatus("connected");
            setError(null);
          },
          onCommand: (cmd) => {
            if (gen !== connectGenRef.current) return;
            void activeEngine.handleCommand(cmd);
          },
          onReplaced: () => {
            if (gen !== connectGenRef.current) return;
            // Another tab in this browser took over the player session; stop
            // locally without persisting "0" so the active tab stays enabled.
            retryExhaustedRef.current = false;
            stopSession();
            setEnabled(false);
            setStatus("off");
            setZoneId(null);
            zoneIdRef.current = null;
            // This tab no longer owns the zone; stop presenting its (now-replaced)
            // token on API calls. The persisted token in localStorage is left intact
            // so the active tab keeps it.
            tacetClient.setPlayerToken("");
          },
          onError: () => {
            if (gen !== connectGenRef.current) return;
            setStatus("reconnecting");
            // Recover quickly if tacet restarted and dropped the player session (HTTP 404).
            if (reregisterTimerRef.current === null && loadEnabled()) {
              const delay =
                RECONNECT_BACKOFF_MS[Math.min(reconnectAttemptRef.current, RECONNECT_BACKOFF_MS.length - 1)];
              reconnectAttemptRef.current++;
              reregisterTimerRef.current = setTimeout(() => {
                reregisterTimerRef.current = null;
                if (gen === connectGenRef.current && loadEnabled()) {
                  void connect(loadPlayerName(), false, false);
                }
              }, delay);
            }
          },
        }, reg.token);

        if (selectAfter) {
          onZoneRegisteredRef.current?.(reg.zoneId);
        }
        return reg.zoneId;
      } catch (err) {
        if (gen !== connectGenRef.current) {
          engine?.dispose();
          return null;
        }
        const transient = isRetryableRegistrationError(err);
        const canRetry = transient && reconnectAttemptRef.current < MAX_REGISTER_RETRIES;
        stopSession();
        setError(err instanceof Error ? err.message : "Failed to register browser player");
        if (canRetry && !suppressedRef.current && loadEnabled()) {
          setStatus("reconnecting");
          const retryGen = connectGenRef.current;
          const delay =
            RECONNECT_BACKOFF_MS[Math.min(reconnectAttemptRef.current, RECONNECT_BACKOFF_MS.length - 1)];
          reconnectAttemptRef.current++;
          reregisterTimerRef.current = setTimeout(() => {
            reregisterTimerRef.current = null;
            if (retryGen === connectGenRef.current && !suppressedRef.current && loadEnabled()) {
              void connect(loadPlayerName(), false, selectAfter);
            }
          }, delay);
        } else {
          // If the retry budget ran out during a prolonged server outage, mark
          // for automatic recovery once the main SSE stream reconnects.
          retryExhaustedRef.current = transient && !suppressedRef.current && loadEnabled();
          setEnabled(false);
          setStatus("off");
          setZoneId(null);
          zoneIdRef.current = null;
          // Match the other teardown paths: while the tab believes its player is off it
          // must not keep attaching a token. tokenRef/localStorage are kept so recovery
          // (syncWithServerZones → connect) re-seeds the ambient token when the zone returns.
          tacetClient.setPlayerToken("");
        }
        return null;
      }
    },
    [stopSession],
  );

  // Auto-attach on load unless suppressed (desktop native audio) or explicitly turned off.
  useEffect(() => {
    reconnectAttemptRef.current = 0;
    retryExhaustedRef.current = false;
    if (suppressed) {
      const zid = zoneIdRef.current;
      const tok = tokenRef.current;
      stopSession();
      setEnabled(false);
      setStatus("off");
      setNeedsUnlock(false);
      setZoneId(null);
      zoneIdRef.current = null;
      tacetClient.setPlayerToken("");
      if (zid) {
        void tacetClient.unregisterPlayer(zid, tok || undefined).catch(() => {});
      }
      return;
    }
    if (!loadEnabled()) return;
    setEnabled(true);
    void connect(loadPlayerName(), false, false);
    return () => stopSession();
  }, [connect, stopSession, suppressed]);

  // Synchronously unlock <audio> on the user's first pointer/keyboard gesture so
  // clicking Play on an auto-attached browser player never hits autoplay blocks.
  useEffect(() => {
    if (!enabled) return;
    const onGesture = () => {
      engineRef.current?.unlock();
    };
    window.addEventListener("pointerdown", onGesture, { once: true, capture: true, passive: true });
    window.addEventListener("keydown", onGesture, { once: true, capture: true, passive: true });
    return () => {
      window.removeEventListener("pointerdown", onGesture, { capture: true });
      window.removeEventListener("keydown", onGesture, { capture: true });
    };
  }, [enabled, zoneId]);

  const enable = useCallback(
    async (selectAfter = true): Promise<string | null> => {
      reconnectAttemptRef.current = 0;
      retryExhaustedRef.current = false;
      setEnabled(true);
      try {
        window.localStorage.setItem(PLAYER_ENABLED_KEY, "1");
      } catch {
        // Ignore storage errors.
      }
      return connect(name, true, selectAfter);
    },
    [connect, name],
  );

  const disable = useCallback(async () => {
    const zid = zoneIdRef.current;
    const tok = tokenRef.current;
    retryExhaustedRef.current = false;
    stopSession();
    setEnabled(false);
    setStatus("off");
    setNeedsUnlock(false);
    setZoneId(null);
    zoneIdRef.current = null;
    tokenRef.current = "";
    savePlayerToken("");
    tacetClient.setPlayerToken("");
    try {
      window.localStorage.setItem(PLAYER_ENABLED_KEY, "0");
    } catch {
      // Ignore storage errors.
    }
    if (zid) {
      await tacetClient.unregisterPlayer(zid, tok || undefined).catch(() => {});
    }
  }, [stopSession]);

  const rename = useCallback(
    async (nextName: string) => {
      const cleaned = nextName.trim();
      if (!cleaned) return;
      setName(cleaned);
      try {
        window.localStorage.setItem(PLAYER_NAME_KEY, cleaned);
      } catch {
        // Ignore storage errors.
      }
      if (enabled && zoneIdRef.current) {
        await tacetClient
          .updatePlayer(zoneIdRef.current, { name: cleaned }, tokenRef.current || undefined)
          .catch(() => {});
      }
    },
    [enabled],
  );

  const unlockAudio = useCallback(async () => {
    await engineRef.current?.resumeFromGesture();
  }, []);

  const reconnectNow = useCallback(() => {
    if (
      suppressedRef.current ||
      !loadEnabled() ||
      statusRef.current === "connecting" ||
      reregisterTimerRef.current !== null ||
      reconnectAttemptRef.current >= MAX_REGISTER_RETRIES
    ) {
      return;
    }
    if (Date.now() - lastRegisteredAtRef.current < 1000) return;
    void connect(loadPlayerName(), false, false);
  }, [connect]);

  const syncWithServerZones = useCallback(
    (zoneIds: ReadonlySet<string>) => {
      if (
        suppressedRef.current ||
        !loadEnabled() ||
        statusRef.current === "connecting" ||
        reregisterTimerRef.current !== null
      ) {
        return;
      }
      // Server just sent a fresh snapshot — recover from a prolonged outage
      // where the retry budget ran out while the server was unreachable.
      if (retryExhaustedRef.current) {
        if (Date.now() - lastConnectAttemptAtRef.current < 5000) return;
        retryExhaustedRef.current = false;
        reconnectAttemptRef.current = 0;
        setEnabled(true);
        void connect(loadPlayerName(), false, false);
        return;
      }
      const zid = zoneIdRef.current;
      if (enabledRef.current && zid && !zoneIds.has(zid)) {
        reconnectNow();
      }
    },
    [connect, reconnectNow],
  );

  return {
    enabled,
    status,
    zoneId,
    expectedZoneId,
    name,
    needsUnlock,
    error,
    enable,
    disable,
    rename,
    unlockAudio,
    reconnectNow,
    syncWithServerZones,
  };
}
