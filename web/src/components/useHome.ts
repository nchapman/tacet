import { useQueries, useQuery } from "@tanstack/react-query";
import { tacetClient } from "@/api/client";
import type { Album, MixSummary } from "@/api/types";
import { queryKeys } from "@/lib/query";

interface Section {
  id: string;
  title: string;
  kind: "albums" | "mixes";
  path: string;
}

interface Manifest {
  libraryEmpty: boolean;
  sections: Section[];
}

// Keep each feed under its existing SSE invalidation and account scope.
function cache({ id, path }: Section, session: string | null) {
  const hour = 60 * 60_000;
  switch (id) {
    case "recently-played": return { queryKey: [...queryKeys.library.recentlyPlayed, path] };
    case "daily-picks": return { queryKey: ["daily-picks", path], staleTime: hour };
    case "mixes": return { queryKey: path === "/api/v2/mixes" ? queryKeys.mixes.list() : [...queryKeys.mixes.list(), path], staleTime: hour };
    case "new-releases": return { queryKey: queryKeys.recentReleases(path, session), staleTime: 3 * hour };
    case "popular": return { queryKey: queryKeys.popularReleases(path, session), staleTime: 3 * hour };
    default: return { queryKey: ["library", "home-section", session, path] };
  }
}

export function useHome(session: string | null) {
  const manifest = useQuery({
    queryKey: queryKeys.home(session),
    queryFn: async ({ signal }) => {
      const data = await tacetClient.request<Manifest>("/api/v2/home", { redirect: "error" }, undefined, { signal });
      if (!Array.isArray(data?.sections)) throw new Error("Invalid Home response");
      return data;
    },
  });
  const sections = (manifest.data?.sections ?? [])
    .filter(s => (s?.kind === "albums" || s?.kind === "mixes") &&
      typeof s.id === "string" && typeof s.title === "string" &&
      typeof s.path === "string" && s.path.startsWith("/api/v2/"));
  const queries = useQueries({ queries: sections.map(section => ({
    ...cache(section, session),
    queryFn: ({ signal }: { signal: AbortSignal }) =>
      tacetClient.request<{ items?: Album[]; mixes?: MixSummary[] }>(section.path, { redirect: "error" }, undefined, { signal }),
  })) });
  const rows = sections.map((section, i) => ({ ...section, data: queries[i].data, error: queries[i].error }));
  return { rows, libraryEmpty: manifest.data?.libraryEmpty, error: manifest.error };
}
