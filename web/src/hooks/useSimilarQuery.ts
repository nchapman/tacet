import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useCallback, useEffect, useState } from "react";
import { tacetClient } from "@/api/client";
import type { SimilarMode } from "@/api/types";
import { useDebugMode } from "@/lib/debugMode";
import { queryKeys } from "@/lib/query";

/**
 * Returns the default similarity mode for the current server state without firing extra
 * requests: uses `"personalized"` when the recommendation model & taste profile are loaded
 * (hydrated via SSE), else `"smart"`, avoiding a duplicate refetch when the model is off.
 */
export function useDefaultSimilarMode(): SimilarMode {
  const { data: rec } = useQuery({
    queryKey: queryKeys.recommendations.status,
    queryFn: ({ signal }) => tacetClient.getRecommendationsStatus({ signal }),
    staleTime: Number.POSITIVE_INFINITY,
  });
  if (!rec) return "personalized";
  return rec.loaded && (rec.tasteProfile?.clusters.length ?? 0) > 0 ? "personalized" : "smart";
}

interface UseSimilarQueryOptions<TData extends { availableModes?: SimilarMode[] }> {
  /** Resets the selected mode synchronously whenever the seed entity changes. */
  seedKey: string;
  queryKeyForMode: (mode: SimilarMode) => readonly unknown[];
  queryFn: (mode: SimilarMode, signal: AbortSignal) => Promise<TData>;
  enabled: boolean;
  staleTime: number;
  gcTime?: number;
  /** Keeps the previous shelf visible while switching modes on the same seed. */
  matchesPlaceholderSeed: (prevQueryKey: readonly unknown[]) => boolean;
}

/**
 * Shared state machine + React Query wrapper for similar-item shelves (Similar Albums,
 * Similar Artists, Queue Related Tracks). Handles default mode selection, Developer mode
 * gating, clamping against server-reported `availableModes`, and flicker-free mode switches.
 */
export function useSimilarQuery<TData extends { availableModes?: SimilarMode[] }>({
  seedKey,
  queryKeyForMode,
  queryFn,
  enabled,
  staleTime,
  gcTime,
  matchesPlaceholderSeed,
}: UseSimilarQueryOptions<TData>) {
  const queryClient = useQueryClient();
  const [debugMode] = useDebugMode();
  const defaultSimilarMode = useDefaultSimilarMode();
  const [userSelection, setUserSelection] = useState<{ seedKey: string; mode: SimilarMode } | null>(null);
  const [clampedSelection, setClampedSelection] = useState<{
    seedKey: string;
    baseMode: SimilarMode;
    mode: SimilarMode;
  } | null>(null);

  // Derive the active mode synchronously so switching seeds or turning off Developer mode
  // never fires a wasted request under the previous seed's override, while still allowing
  // server-reported `availableModes` clamping even when Developer mode is off.
  const hasUserOverride = debugMode && userSelection?.seedKey === seedKey;
  const selectedMode: SimilarMode = hasUserOverride
    ? userSelection.mode
    : clampedSelection?.seedKey === seedKey && clampedSelection.baseMode === defaultSimilarMode
      ? clampedSelection.mode
      : defaultSimilarMode;

  const setMode = useCallback(
    (mode: SimilarMode) => {
      setUserSelection({ seedKey, mode });
    },
    [seedKey],
  );

  const query = useQuery({
    queryKey: queryKeyForMode(selectedMode),
    queryFn: ({ signal }) => queryFn(selectedMode, signal),
    enabled,
    staleTime,
    gcTime,
    placeholderData: (prev, prevQuery) =>
      prevQuery && matchesPlaceholderSeed(prevQuery.queryKey) ? prev : undefined,
  });

  const availableModes =
    query.data?.availableModes ??
    queryClient.getQueryData<TData>(queryKeyForMode("personalized"))?.availableModes ??
    queryClient.getQueryData<TData>(queryKeyForMode("smart"))?.availableModes;

  const effectiveMode: SimilarMode =
    availableModes && availableModes.length > 0 && !availableModes.includes(selectedMode)
      ? availableModes[0]
      : selectedMode;

  useEffect(() => {
    if (effectiveMode === selectedMode) return;
    if (hasUserOverride) {
      setUserSelection({ seedKey, mode: effectiveMode });
    } else {
      setClampedSelection({ seedKey, baseMode: defaultSimilarMode, mode: effectiveMode });
    }
  }, [defaultSimilarMode, effectiveMode, hasUserOverride, seedKey, selectedMode]);

  const isDefaultMode = effectiveMode === (availableModes?.[0] ?? defaultSimilarMode);
  const isBlendedMode = effectiveMode === "personalized" || effectiveMode === "smart";

  return {
    query,
    mode: selectedMode,
    effectiveMode,
    setMode,
    availableModes,
    isDefaultMode,
    isBlendedMode,
    debugMode,
  };
}
