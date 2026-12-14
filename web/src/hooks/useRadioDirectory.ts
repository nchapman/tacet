import { skipToken, useInfiniteQuery, useQueryClient } from "@tanstack/react-query";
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

function useStations(params: RadioStationsQuery, enabled: boolean) {
  return useInfiniteQuery({
    ...pageOptions,
    queryKey: queryKeys.radio.stations(params),
    queryFn: ({ pageParam, signal }) => tacetClient.getRadioStations({ ...params, offset: pageParam, limit: 36 }, { signal }),
    enabled,
  });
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
  const client = useQueryClient();
  const params = area && nearbyParams(area);
  const regional = useInfiniteQuery({
    ...pageOptions,
    queryKey: queryKeys.radio.nearby(params),
    queryFn: params ? ({ pageParam, signal }) => tacetClient.getRadioNearby({
      ...params, offset: pageParam, limit: pageParam === 0 ? 6 : 36,
    }, { signal }) : skipToken,
  });
  // A recovered live lookup may select a narrower shelf on a later page.
  // Its offset is no longer meaningful: never append it or relabel older rows.
  const pages = regional.data?.pages;
  const changed = pages?.some(page => page.level !== pages[0].level);
  useEffect(() => {
    if (changed && area) void client.resetQueries({ queryKey: queryKeys.radio.nearby(nearbyParams(area)), exact: true });
  }, [area, changed, client]);
  return changed ? { ...regional, data: undefined, hasNextPage: false } : regional;
}
