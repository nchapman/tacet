import { useQueryClient } from "@tanstack/react-query";
import { useCallback, useEffect, useRef, useState } from "react";
import type { QobuzStatus } from "@/api/types";
import { setPrefetchQobuzConnected } from "@/lib/prefetch";
import { invalidateLibraryQueries, invalidateQobuzLogout } from "@/lib/query";

/** Persisted client-side UI preferences stored in `localStorage`. */
export function usePersistedPrefs() {
  const [groupVersions, setGroupVersions] = useState<boolean>(() => {
    try {
      return window.localStorage.getItem("tacet.groupVersions") !== "0";
    } catch {
      return true;
    }
  });
  const setGroupVersionsPersisted = useCallback((enabled: boolean) => {
    setGroupVersions(enabled);
    try {
      window.localStorage.setItem("tacet.groupVersions", enabled ? "1" : "0");
    } catch {
      // ignore storage errors
    }
  }, []);

  const [discoverGenreIds, setDiscoverGenreIds] = useState<number[]>(() => {
    try {
      const raw = window.localStorage.getItem("tacet.discoverGenres");
      if (!raw) return [];
      const parsed: unknown = JSON.parse(raw);
      if (!Array.isArray(parsed)) return [];
      return parsed.filter((v): v is number => typeof v === "number" && Number.isInteger(v) && v > 0);
    } catch {
      return [];
    }
  });
  const setDiscoverGenreIdsPersisted = useCallback((ids: number[]) => {
    const clean = Array.from(new Set(ids.filter((id) => Number.isInteger(id) && id > 0))).sort((a, b) => a - b);
    setDiscoverGenreIds(clean);
    try {
      if (clean.length === 0) window.localStorage.removeItem("tacet.discoverGenres");
      else window.localStorage.setItem("tacet.discoverGenres", JSON.stringify(clean));
    } catch {
      // ignore storage errors
    }
  }, []);

  return {
    groupVersions,
    setGroupVersions: setGroupVersionsPersisted,
    discoverGenreIds,
    setDiscoverGenreIds: setDiscoverGenreIdsPersisted,
  };
}

/** Keeps React Query caches and hover-prefetching synchronized with SSE library & Qobuz status updates. */
export function useServerSyncEffects(libraryEtag: string | undefined, qobuzStatus: QobuzStatus | null) {
  const queryClient = useQueryClient();

  const prevEtagRef = useRef<string | undefined>(undefined);
  useEffect(() => {
    if (!libraryEtag) return;
    if (prevEtagRef.current !== undefined && prevEtagRef.current !== libraryEtag) {
      invalidateLibraryQueries(queryClient);
    }
    prevEtagRef.current = libraryEtag;
  }, [libraryEtag, queryClient]);

  const prevQobuzRef = useRef<{ authenticated: boolean; userName: string } | null>(null);
  const qobuzAuth = qobuzStatus?.authenticated;
  const qobuzUser = qobuzStatus?.userName ?? "";
  useEffect(() => {
    if (qobuzAuth === undefined) return;
    const prev = prevQobuzRef.current;
    if (
      prev &&
      ((prev.authenticated && !qobuzAuth) ||
        (prev.authenticated && qobuzAuth && prev.userName && qobuzUser && prev.userName !== qobuzUser))
    ) {
      invalidateQobuzLogout(queryClient);
    }
    prevQobuzRef.current = { authenticated: qobuzAuth, userName: qobuzUser };
  }, [qobuzAuth, qobuzUser, queryClient]);

  useEffect(() => {
    setPrefetchQobuzConnected(Boolean(qobuzAuth));
  }, [qobuzAuth]);
}

/** Global keyboard shortcuts: Space toggles play/pause, Cmd/Ctrl+K or '/' opens Search. */
export function useAppShortcuts({
  activeState,
  activeHasPlayable,
  onTransport,
  onOpenSearch,
}: {
  activeState: string | undefined;
  activeHasPlayable: boolean;
  onTransport: (action: "play" | "pause") => void;
  onOpenSearch: () => void;
}) {
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        onOpenSearch();
        return;
      }
      const tag = (e.target as HTMLElement | null)?.tagName;
      const inInput =
        tag === "INPUT" ||
        tag === "TEXTAREA" ||
        tag === "SELECT" ||
        (e.target as HTMLElement | null)?.isContentEditable;
      if (e.key === "/" && !e.metaKey && !e.ctrlKey && !e.altKey && !inInput) {
        e.preventDefault();
        onOpenSearch();
        return;
      }
      if (e.code !== "Space" || e.metaKey || e.ctrlKey || e.altKey) return;
      if (inInput || tag === "BUTTON" || tag === "A") return;
      if (!activeHasPlayable) return;
      e.preventDefault();
      onTransport(activeState === "playing" ? "pause" : "play");
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [activeState, activeHasPlayable, onTransport, onOpenSearch]);
}
