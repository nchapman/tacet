import {
  skipToken, useInfiniteQuery, useQueryClient,
  type InfiniteData, type QueryKey, type UseInfiniteQueryResult,
} from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { tacetClient } from "@/api/client";
import type { RadioNearbyQuery, RadioPage, RadioStationsQuery } from "@/api/types";
import { queryKeys } from "@/lib/query";
import type { Area } from "@/lib/radio/location";

// Search terms and coordinates are never persisted. Drop the in-memory pages
// as soon as the listener changes the request or leaves the view.
const pageOptions = {
  gcTime: 0,
  initialPageParam: 0,
  getNextPageParam(page: RadioPage) {
    const next = page.offset + page.stations.length;
    return page.stations.length && next < page.total ? next : undefined;
  },
};

// Both directory availability and the nearby shelf affect ordering. Hide
// incompatible pages until a fresh request starts at offset zero.
function useConsistentPages<T extends RadioPage & { level?: string }>(
  queryKey: QueryKey, result: UseInfiniteQueryResult<InfiniteData<T>>,
) {
  const client = useQueryClient();
  const pages = result.data?.pages;
  const changed = pages?.some(page => page.directoryUnavailable !== pages[0].directoryUnavailable
    || page.level !== pages[0].level);
  useEffect(() => {
    if (changed) void client.resetQueries({ queryKey, exact: true });
  }, [changed, client, queryKey]);
  return changed ? { ...result, data: undefined, hasNextPage: false } : result;
}

function useStations(params: RadioStationsQuery, enabled: boolean) {
  const queryKey = queryKeys.radio.stations(params);
  const stations = useInfiniteQuery({
    ...pageOptions,
    queryKey,
    queryFn: ({ pageParam, signal }) => tacetClient.getRadioStations({ ...params, offset: pageParam, limit: 36 }, { signal }),
    enabled,
  });
  return useConsistentPages(queryKey, stations);
}

export function useRadioDirectory(params: RadioStationsQuery) {
  const query = params.query ?? "";
  const length = [...query].length;
  const eligible = !params.collection && length >= 2 && length <= 120;
  const [settled, setSettled] = useState("");
  useEffect(() => {
    setSettled("");
    if (!eligible) return;
    const timer = window.setTimeout(() => setSettled(query), 300);
    return () => window.clearTimeout(timer);
  }, [eligible, query]);

  // Keep the local page for this exact search visible until the merged page
  // arrives. A late local response must never replace the merged results.
  const ready = eligible && settled === query;
  const local = useStations(params, !ready);
  const live = useStations({ ...params, includeDirectory: true }, ready);
  const results = ready && (live.data || !local.data) ? live : local;
  return {
    results,
    eligible,
    searching: eligible && (!ready || live.isPending),
    unavailable: results.data?.pages.at(-1)?.directoryUnavailable || (ready && live.isLoadingError && !!local.data),
  };
}

function nearbyParams({ center, countryCode, region }: Area): RadioNearbyQuery {
  const params = { country: countryCode, region, includeDirectory: true };
  return center ? { ...params, lat: center.lat, lon: center.lon } : params;
}

export function useRadioNearby(area: Area | null) {
  const params = area && nearbyParams(area);
  const queryKey = queryKeys.radio.nearby(params);
  const regional = useInfiniteQuery({
    ...pageOptions,
    queryKey,
    queryFn: params ? ({ pageParam, signal }) => tacetClient.getRadioNearby({
      ...params, offset: pageParam, limit: pageParam === 0 ? 6 : 36,
    }, { signal }) : skipToken,
  });
  return useConsistentPages(queryKey, regional);
}
