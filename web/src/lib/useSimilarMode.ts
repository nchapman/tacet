import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import type { SimilarMode } from "@/api/types";
import { useDefaultSimilarMode } from "@/components/SimilarModeSelect";
import { useDebugMode } from "@/lib/debugMode";

interface UseSimilarQueryOptions<TData extends { availableModes?: SimilarMode[] }> {
  /** Resets the selected mode whenever the seed entity changes. */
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
  const [similarMode, setSimilarMode] = useState<SimilarMode>(defaultSimilarMode);

  useEffect(() => {
    setSimilarMode(defaultSimilarMode);
  }, [seedKey, defaultSimilarMode]);

  useEffect(() => {
    if (!debugMode) setSimilarMode(defaultSimilarMode);
  }, [debugMode, defaultSimilarMode]);

  const query = useQuery({
    queryKey: queryKeyForMode(similarMode),
    queryFn: ({ signal }) => queryFn(similarMode, signal),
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
    availableModes && availableModes.length > 0 && !availableModes.includes(similarMode)
      ? availableModes[0]
      : similarMode;

  useEffect(() => {
    if (effectiveMode !== similarMode) {
      setSimilarMode(effectiveMode);
    }
  }, [effectiveMode, similarMode]);

  const isDefaultMode = effectiveMode === (availableModes?.[0] ?? "personalized");
  const isBlendedMode = effectiveMode === "personalized" || effectiveMode === "smart";

  return {
    query,
    mode: similarMode,
    effectiveMode,
    setMode: setSimilarMode,
    availableModes,
    isDefaultMode,
    isBlendedMode,
    debugMode,
  };
}
