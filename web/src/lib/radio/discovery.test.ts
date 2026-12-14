import { describe, expect, it } from "vitest";
import type { RadioCatalogStation } from "@/api/types";
import { buildDirectory, dailyStations, stationInfo } from "./discovery";

function station(id: string): RadioCatalogStation {
  return { id, name: id, genres: [], homepage: null, artwork: null, radiobrowser: [], streams: [] };
}

describe("radio discovery", () => {
  it("does not merge ambiguous directory identities or load arbitrary artwork", () => {
    const claim = { stationuuid: "shared", language: null };
    const { all, aliases } = buildDirectory({ stations: ["one", "two"].map(id => ({ ...station(id),
      radiobrowser: [claim, { ...claim, stationuuid: id }], artwork: "artwork/../secret.png", genres: [],
    })) });
    expect(aliases.has("rb-shared")).toBe(false);
    expect(aliases.get("rb-two")).toBe(all[1]);
    expect(all[0].directoryIds).toEqual(["rb-one"]);
    expect(all[0].artworkUrl).toBeUndefined();
  });

  it("rotates catalog picks without repeating broadcasters on the world shelf", () => {
    const { all } = buildDirectory({ stations: Array.from({ length: 12 }, (_, i) => ({
      ...station(String(i)), network_id: i < 2 ? "network" : null,
    })) });
    const seen = new Set<string>();
    for (let day = 0; day < 4; day++) {
      const picks = dailyStations(all, day, 3);
      expect(picks).toHaveLength(3);
      picks.forEach(s => seen.add(s.family));
      const world = dailyStations(all, day, 6, picks);
      expect(world).toHaveLength(6);
      expect(new Set([...picks, ...world].map(s => s.family)).size).toBe(9);
    }
    expect(seen.size).toBe(11);
    expect(dailyStations([], 0, 3)).toEqual([]);
  });

  it("keeps published order and skips missing or repeated stations and empty collections", () => {
    const { featured, groups } = buildDirectory({
      stations: ["a", "b", "c"].map(station), featured: ["b", "missing", "b", "a"],
      collections: [
        { id: "late", name: "Late", description: "", station_ids: ["c", "b", "c"] },
        { id: "empty", name: "Empty", description: "", station_ids: ["missing"] },
      ],
    });
    expect(featured.map(s => s.id)).toEqual(["b", "a"]);
    expect(groups).toHaveLength(1);
    expect(groups[0].items.map(s => s.id)).toEqual(["c", "b"]);
  });

  it("leads with common catalog sounds without changing alphabetical directory filters", () => {
    const { popularGenres, genres } = buildDirectory({ stations: [
      { ...station("one"), genres: ["ambient", "soul"] }, { ...station("two"), genres: ["soul"] },
    ] });
    expect(popularGenres).toEqual(["Soul", "Ambient"]);
    expect(genres).toEqual(["Ambient", "Soul"]);
  });

  it("makes names, descriptions, sounds, countries and all directory languages searchable", () => {
    const s = stationInfo({ ...station("music"), name: "Radio Montréal", description: "Late sets", country: "CA",
      genres: ["hip-hop"], radiobrowser: [{ stationuuid: "a", language: "French" }, { stationuuid: "b", language: "English" }] });
    for (const term of ["radio montreal", "late sets", "canada", "hip-hop", "french", "english"]) expect(s.search).toContain(term);
    expect(s.sounds).toContain("Hip-hop");
  });
});
