import { useMutation, useMutationState, useQuery, useQueryClient } from "@tanstack/react-query";
import { useMemo } from "react";
import { tacetClient } from "@/api/client";
import type { RadioStation, RadioLibrary } from "@/api/types";
import { queryKeys } from "@/lib/query";

type FavoriteChange = { stationId: string; favorite: boolean; station?: RadioStation };
const empty: RadioLibrary = { favorites: [], recent: [] };
const queryKey = queryKeys.radio.library;
const mutationKey = queryKeys.radio.favorite;

export function useRadioLibrary(enabled = true) {
  const client = useQueryClient();
  const library = useQuery({
    queryKey,
    queryFn: ({ signal }) => tacetClient.getRadioLibrary({ signal }),
    enabled,
    refetchOnWindowFocus: "always",
  });
  const change = useMutation({
    mutationKey,
    // Each write returns a full snapshot; apply them in user action order.
    scope: { id: "radio-favorites" },
    mutationFn: ({ stationId, favorite }: FavoriteChange) => tacetClient.setRadioFavorite(stationId, favorite),
    onMutate: () => client.getQueryData<RadioLibrary>(queryKey),
    onSuccess: (data, { station }, previous) => {
      // A newer server event may have arrived while this write was in flight.
      // Never cancel its refresh or overwrite a different snapshot.
      if (client.getQueryData(queryKey) !== previous) {
        void client.invalidateQueries({ queryKey });
        return;
      }
      // A write can return just the ID lists. Retain known metadata for those IDs.
      const known = new Map(previous?.stations?.map(s => [s.id, s]));
      if (station) known.set(station.id, station);
      const ids = new Set([...data.favorites, ...data.recent]);
      const retained = [...known.values()].filter(s => ids.has(s.id) || s.aliases.some(alias => ids.has(alias)));
      client.setQueryData(queryKey, !data.stations && retained.length ? { ...data, stations: retained } : data);
    },
    onError: () => void client.invalidateQueries({ queryKey }),
  });
  // Overlay pending changes across all surfaces. Failed writes drop out without
  // rolling back successful changes or a newer play history from a refetch.
  const pending = useMutationState({
    filters: { mutationKey, status: "pending" },
    select: (mutation) => mutation.state.variables as FavoriteChange,
  });
  const data = library.data ?? empty;
  const directoryMembership = useMemo(() => {
    if (!library.data) return;
    const ids = [...library.data.favorites, ...library.data.recent].filter(id => id.startsWith("rb-"));
    return [...new Set(ids)].sort().join(",");
  }, [library.data]);
  const favorites = useMemo(() => {
    let ids = data.favorites;
    for (const { stationId, favorite } of pending) {
      ids = ids.filter((id) => id !== stationId);
      if (favorite) ids.unshift(stationId);
    }
    return ids;
  }, [data.favorites, pending]);

  // Only the library knows which ID was actually saved. A player or a card
  // may refer to the same station by a different ID.
  const stations = useMemo(() => {
    const known = new Map<string, RadioStation>();
    for (const station of [...(data.stations ?? []), ...pending.flatMap(p => p.favorite && p.station ? [p.station] : [])]) {
      known.set(station.id, station);
      for (const alias of station.aliases) known.set(alias, station);
    }
    return known;
  }, [data.stations, pending]);

  function toggleFavorite(stationId: string, station?: RadioStation) {
    if (!enabled || !stationId) return;
    const current = client.getQueryData<RadioLibrary>(queryKey);
    if (!current) {
      if (library.isError) void library.refetch();
      return;
    }
    // Guard even a second click before React has rendered the pending state.
    const inFlight = client.isMutating({
      mutationKey,
      predicate: (mutation) => (mutation.state.variables as FavoriteChange).stationId === stationId,
    });
    if (inFlight) return;
    change.mutate({ stationId, station, favorite: !current.favorites.includes(stationId) });
  }

  return {
    favorites,
    recent: data.recent,
    directoryMembership,
    stations,
    toggleFavorite,
    isPending: (stationId: string) => pending.some((item) => item.stationId === stationId),
    isLoading: library.isLoading,
    error: change.error ?? library.error,
    errorStationId: change.isError ? change.variables.stationId : undefined,
    refetch: library.refetch,
  };
}
