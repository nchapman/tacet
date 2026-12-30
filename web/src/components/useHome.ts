import { useQueries, useQuery } from "@tanstack/react-query";
import { TacetAPIError, tacetClient } from "@/api/client";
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

// A pre-manifest server can still supply the original web shelves. Don't
// reconstruct missing shelves from history or other lower-level endpoints.
function legacySections(connected: boolean): Section[] {
  const sections: Section[] = [
    { id: "recently-played", title: "Recently Played", kind: "albums", path: "/api/v1/library/recently-played" },
    { id: "recently-added", title: "Recently Added", kind: "albums", path: "/api/v1/library/albums?sort=added&groupVersions=true&limit=24" },
    { id: "daily-picks", title: "Daily picks", kind: "albums", path: "/api/v1/daily-picks?limit=24" },
    { id: "mixes", title: "Today's mixes", kind: "mixes", path: "/api/v1/mixes" },
  ];
  if (connected) sections.push(
    { id: "new-releases", title: "New releases for you", kind: "albums", path: "/api/v1/releases/for-you?limit=24" },
    { id: "popular", title: "Popular picks for you", kind: "albums", path: "/api/v1/releases/popular?limit=24" },
  );
  return sections;
}

// Keep each feed under its existing SSE invalidation and account scope.
function cache({ id, path }: Section, session: string | null) {
  const hour = 60 * 60_000;
  switch (id) {
    case "recently-played": return { queryKey: [...queryKeys.library.recentlyPlayed, path] };
    case "daily-picks": return { queryKey: ["daily-picks", path], staleTime: hour };
    case "mixes": return { queryKey: path === "/api/v1/mixes" ? queryKeys.mixes.list() : [...queryKeys.mixes.list(), path], staleTime: hour };
    case "new-releases": return { queryKey: queryKeys.recentReleases(path, session), staleTime: 3 * hour };
    case "popular": return { queryKey: queryKeys.popularReleases(path, session), staleTime: 3 * hour };
    default: return { queryKey: ["library", "home-section", session, path] };
  }
}

function missing(error: unknown) {
  return error instanceof TacetAPIError && error.status === 404;
}

export function useHome(session: string | null) {
  const manifest = useQuery({
    queryKey: queryKeys.home(session),
    queryFn: async ({ signal }) => {
      try {
        const data = await tacetClient.request<Manifest>("/api/v1/home", { redirect: "error" }, undefined, { signal });
        if (!Array.isArray(data?.sections)) throw new Error("Invalid Home response");
        return data;
      } catch (error) {
        if (missing(error)) return null;
        throw error;
      }
    },
  });
  const legacy = manifest.data === null;
  const sections = (legacy ? legacySections(session !== null) : manifest.data?.sections ?? [])
    .filter(s => (s?.kind === "albums" || s?.kind === "mixes") &&
      typeof s.id === "string" && typeof s.title === "string" &&
      typeof s.path === "string" && s.path.startsWith("/api/v1/"));
  const queries = useQueries({ queries: sections.map(section => ({
    ...cache(section, session),
    queryFn: ({ signal }: { signal: AbortSignal }) =>
      tacetClient.request<{ items?: Album[]; mixes?: MixSummary[] }>(section.path, { redirect: "error" }, undefined, { signal }),
  })) });
  const rows = sections.map((section, i) => ({ ...section, data: queries[i].data, error: queries[i].error }))
    .filter(row => !(legacy && missing(row.error)));
  return { rows, legacy, libraryEmpty: manifest.data?.libraryEmpty, error: manifest.error };
}
