import type { Query, QueryClient } from "@tanstack/react-query";

const manifestKey = ["library", "home"];
const sectionIds = ["daily-picks", "mixes", "new-releases", "popular"];

function sectionOf({ queryKey }: Query) {
  switch (queryKey[0]) {
    case "home-section": return String(queryKey[1]);
    case "daily-picks": return "daily-picks";
    case "mixes": return "mixes"; // Includes previews and materialized tracklists.
    case "releases": return queryKey[2] === "for-you" ? "new-releases" : "popular";
  }
}

export function isDailyHomeQuery(query: Query) {
  return sectionOf(query) !== undefined || (query.queryKey[0] === "library" && query.queryKey[1] === "home");
}

export function refreshHome(client: QueryClient, sections = sectionIds) {
  const ids = new Set(sections);
  if (!sectionIds.some(id => ids.has(id))) return;
  // Eligibility can add/remove a row even when there's no query for it yet.
  const predicate = (query: Query) => {
    const section = sectionOf(query);
    return section ? ids.has(section) : isDailyHomeQuery(query);
  };
  // Invalidation alone joins a pending first GET, which may still return empty.
  void client.cancelQueries({ predicate, fetchStatus: "fetching" });
  void client.invalidateQueries({ predicate });
}

export function discardShelves(client: QueryClient, type: "all" | "inactive" = "all") {
  const predicate = (query: Query) => sectionOf(query) !== undefined;
  // Removing alone leaves mounted observers (including disabled mix previews)
  // displaying old data. Reset them first, without refetching obsolete keys.
  for (const query of client.getQueryCache().findAll({ predicate })) query.reset();
  client.removeQueries({ predicate, type });
}

export function resetHome(client: QueryClient) {
  discardShelves(client);
  void client.resetQueries({ queryKey: manifestKey });
}
