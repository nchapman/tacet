import { describe, expect, it } from "vitest";
import type { RadioCatalogStation } from "@/api/types";
import { buildDirectory, dailyPicks, stationInfo, worldStations } from "./discovery";
import { collections, editions, features } from "./editorial";

function station(id: string): RadioCatalogStation {
  return { id, name: id, genre: null, homepage: null, artwork: null, radiobrowser: null, streams: [] };
}

describe("radio discovery", () => {
  it("does not merge ambiguous directory identities or load arbitrary artwork", () => {
    const claim = { stationuuid: "shared", language: null };
    const { all, aliases } = buildDirectory(["one", "two"].map(id => ({ ...station(id),
      radiobrowser: [claim, { ...claim, stationuuid: id }], artwork: "artwork/../secret.png", genres: [],
    })));
    expect(aliases.has("rb-shared")).toBe(false);
    expect(aliases.get("rb-two")).toBe(all[1]);
    expect(all[0].directoryIds).toEqual(["rb-one"]);
    expect(all[0].artworkUrl).toBeUndefined();
  });

  it("rotates complete, contrasting editions without repeating broadcasters on the world shelf", () => {
    const { index } = buildDirectory([...features.keys()].map(station));
    const seen = new Set<string>();
    editions.forEach((_, day) => {
      const picks = dailyPicks(index, day);
      expect(new Set(picks.map(s => s.feature?.art)).size).toBe(3);
      picks.forEach(s => seen.add(s.id));
      const world = worldStations(index, day, picks);
      expect(world).toHaveLength(6);
      expect(new Set([...picks, ...world].map(s => s.family)).size).toBe(9);
    });
    expect(seen.size).toBe(editions.length * 3);
  });

  it("fills holes from later editions but never invents an unavailable station or collection", () => {
    const { index, groups } = buildDirectory(["fip-groove", "fip-jazz", "tsf-jazz", "kexp-seattle-public-radio"].map(station));
    expect(dailyPicks(index, 0).map(s => s.id)).toEqual(["fip-groove", "kexp-seattle-public-radio", "tsf-jazz"]);
    expect(groups.find(g => g.id === "after-hours")?.items.map(s => s.id)).toEqual(["tsf-jazz", "fip-jazz"]);
    expect(groups.find(g => g.id === "focus")).toBeUndefined();
    for (const { ids } of collections) expect(new Set(ids).size).toBe(ids.length);
    expect(dailyPicks(new Map(), 0)).toEqual([]);
  });

  it("keeps the original title searchable alongside the editorial title and studio", () => {
    const s = stationInfo({ ...station("wefunk"), name: "WEFUNK Radio Montréal" });
    expect(s.search).toContain("wefunk radio montreal");
    expect(s.search).toContain("canada");
    expect(s.sounds).toContain("Hip-hop");
  });
});
