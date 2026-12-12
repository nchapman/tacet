import { useMutation, useMutationState, useQuery, useQueryClient } from "@tanstack/react-query";
import { useMemo } from "react";
import { tacetClient } from "@/api/client";
import type { RadioLibrary } from "@/api/types";
import { queryKeys } from "@/lib/query";

type FavoriteChange = { stationId: string; favorite: boolean };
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
    onSuccess: (data, _change, previous) => {
      // A newer server event may have arrived while this write was in flight.
      // Never cancel its refresh or overwrite a different snapshot.
      if (client.getQueryData(queryKey) === previous) client.setQueryData(queryKey, data);
      else void client.invalidateQueries({ queryKey });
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
  const favorites = useMemo(() => {
    let ids = data.favorites;
    for (const { stationId, favorite } of pending) {
      ids = ids.filter((id) => id !== stationId);
      if (favorite) ids.unshift(stationId);
    }
    return ids;
  }, [data.favorites, pending]);

  function toggleFavorite(stationId: string) {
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
    change.mutate({ stationId, favorite: !current.favorites.includes(stationId) });
  }

  return {
    favorites,
    recent: data.recent,
    toggleFavorite,
    isPending: (stationId: string) => pending.some((item) => item.stationId === stationId),
    isLoading: library.isLoading,
    error: change.error ?? library.error,
    errorStationId: change.isError ? change.variables.stationId : undefined,
    refetch: library.refetch,
  };
}
