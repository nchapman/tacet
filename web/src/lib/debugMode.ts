import { useSyncExternalStore } from "react";

const STORAGE_KEY = "tacet.debugMode";

type Listener = () => void;

const listeners = new Set<Listener>();
let storageBound = false;

function readStoredDebugMode(): boolean {
  try {
    return typeof localStorage !== "undefined" && localStorage.getItem(STORAGE_KEY) === "1";
  } catch {
    return false;
  }
}

function notify(): void {
  for (const listener of listeners) {
    listener();
  }
}

function bindStorageListener(): void {
  if (storageBound || typeof window === "undefined") return;
  storageBound = true;
  window.addEventListener("storage", (e) => {
    if (e.key === STORAGE_KEY || e.key === null) {
      notify();
    }
  });
}

export function getDebugMode(): boolean {
  return readStoredDebugMode();
}

export function setDebugMode(enabled: boolean): void {
  try {
    if (typeof localStorage !== "undefined") {
      if (enabled) {
        localStorage.setItem(STORAGE_KEY, "1");
      } else {
        localStorage.removeItem(STORAGE_KEY);
      }
    }
  } catch {
    // Ignore storage errors (private browsing / quota).
  }
  notify();
}

export function subscribeDebugMode(listener: Listener): () => void {
  bindStorageListener();
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/**
 * App-wide Developer / Debug mode preference persisted in localStorage.
 * Gates diagnostic and comparison UI such as recommendation source switchers.
 */
export function useDebugMode(): [boolean, (enabled: boolean) => void] {
  const enabled = useSyncExternalStore(subscribeDebugMode, getDebugMode, () => false);
  return [enabled, setDebugMode];
}
