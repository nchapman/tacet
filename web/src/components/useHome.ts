import { useQueries, useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { useEffect } from "react";
import { tacetClient } from "@/api/client";
import type { Album, HomeEdition, MixSummary } from "@/api/types";
import { discardShelves, resetHome } from "@/lib/home";
import { queryKeys } from "@/lib/query";

interface Section {
  id: string;
  title: string;
  kind: "albums" | "mixes";
  path: string;
}

interface Manifest extends HomeEdition {
  libraryEmpty: boolean;
  sections: Section[];
}

type Shelf = HomeEdition & { items?: Album[]; mixes?: MixSummary[] };

function expiry(data?: HomeEdition) {
  return data?.homeExpiresAt === undefined ? Infinity : Date.parse(data.homeExpiresAt);
}

function scopeOf(session: string | null, data?: HomeEdition) {
  return data?.homeScope || data?.homeDate ? JSON.stringify([session, data.homeScope, data.homeDate]) : session;
}

// Mix links and the standalone index also need the manifest: tracklists don't
// carry edition metadata, and the same mix ID can recur across accounts.
export function useHomeManifest(session: string | null) {
  const client = useQueryClient();
  const queryKey = queryKeys.home(session);
  const manifest = useQuery({
    queryKey,
    queryFn: async ({ signal }) => {
      const data = await tacetClient.request<Manifest>("/api/v2/home", { redirect: "error" }, undefined, { signal });
      signal.throwIfAborted();
      if (!Array.isArray(data?.sections)) throw new Error("Invalid Home response");
      if (!(expiry(data) > Date.now())) throw new Error("Expired Home edition");
      const previous = client.getQueryData<Manifest>(queryKey);
      if (previous && scopeOf(session, previous) !== scopeOf(session, data)) discardShelves(client);
      return data;
    },
  });
  const boundary = expiry(manifest.data);
  useEffect(() => {
    if (!Number.isFinite(boundary)) return;
    const expire = () => {
      if (boundary <= Date.now()) resetHome(client);
    };
    const timer = setTimeout(expire, Math.max(0, boundary - Date.now()));
    document.addEventListener("visibilitychange", expire);
    return () => {
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", expire);
    };
  }, [boundary, client]);
  const data = boundary > Date.now() ? manifest.data : undefined;
  const mixesEnabled = !!data && (!data.homeScope || data.sections.some(section => section?.id === "mixes"));
  return { data, scope: scopeOf(session, data), mixesEnabled, error: manifest.error };
}

export async function fetchShelf(client: QueryClient, path: string, manifest: HomeEdition, signal: AbortSignal) {
  const data = await tacetClient.request<Shelf>(path, { redirect: "error" }, undefined, { signal });
  signal.throwIfAborted();
  if (!(expiry(data) > Date.now())) throw new Error("Expired Home section");
  if (data.homeScope !== manifest.homeScope || data.homeDate !== manifest.homeDate || !(expiry(manifest) > Date.now())) {
    // A shelf can observe a rollover before the manifest or the SSE hint.
    // Fence its siblings too, even if the manifest recheck subsequently fails.
    // Keep empty active observers until verification to avoid a retry loop.
    discardShelves(client, "inactive");
    void client.invalidateQueries({ queryKey: ["library", "home"] });
    throw new Error("Home edition changed");
  }
  return data;
}

// Keep each feed under its existing SSE invalidation and account scope.
function cache({ id, path }: Section, session: string | null, scope: string | null) {
  switch (id) {
    case "recently-played": return [...queryKeys.library.recentlyPlayed, path];
    case "daily-picks": return ["daily-picks", scope, path];
    case "mixes": return path === "/api/v2/mixes" ? queryKeys.mixes.list(scope) : [...queryKeys.mixes.list(scope), path];
    case "new-releases": return queryKeys.recentReleases(path, session, scope);
    case "popular": return queryKeys.popularReleases(path, session, scope);
    case "recently-added":
    case "heavy-rotation": return ["library", "home-section", session, path];
    default: return ["home-section", id, scope, path];
  }
}

export function useHome(session: string | null) {
  const client = useQueryClient();
  const manifest = useHomeManifest(session);
  const sections = (manifest.data?.sections ?? [])
    .filter(s => (s?.kind === "albums" || s?.kind === "mixes") &&
      typeof s.id === "string" && typeof s.title === "string" &&
      typeof s.path === "string" && s.path.startsWith("/api/v2/"));
  const queries = useQueries({ queries: sections.map(section => {
    const queryKey = cache(section, session, manifest.scope);
    return {
      queryKey,
      queryFn: ({ signal }: { signal: AbortSignal }) => queryKey[0] === "library"
        ? tacetClient.request<Shelf>(section.path, { redirect: "error" }, undefined, { signal })
        : fetchShelf(client, section.path, manifest.data!, signal),
    };
  }) });
  const rows = sections.map((section, i) => ({ ...section, data: queries[i].data, error: queries[i].error }));
  return { rows, scope: manifest.scope, libraryEmpty: manifest.data?.libraryEmpty, error: manifest.error };
}
