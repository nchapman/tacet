import { describe, expect, it } from "vitest";
import { radioPlaces } from "./places";

describe("radio station homes", () => {
  it("groups each town once with usable labels and coordinates", () => {
    const towns = new Set<string>();
    for (const { city, region, country, lat, lon, ids } of radioPlaces) {
      const town = [city, region, country].join(", ");
      expect(towns.has(town), town).toBe(false);
      towns.add(town);
      expect(city, town).toMatch(/^\S(?:.*\S)?$/);
      if (region !== undefined) expect(region, town).toMatch(/^\S(?:.*\S)?$/);
      expect(country, town).toMatch(/^[A-Z]{2}$/);
      expect(Math.abs(lat), town).toBeLessThanOrEqual(90);
      expect(Math.abs(lon), town).toBeLessThanOrEqual(180);
      expect([lat, lon], town).not.toEqual([0, 0]);
      expect(ids.length, town).toBeGreaterThan(0);
    }
  });

  it("assigns each bare catalog ID to only one home", () => {
    const seen = new Set<string>();
    for (const { ids } of radioPlaces) {
      for (const id of ids) {
        expect(id).toMatch(/^[a-z0-9]+(?:-[a-z0-9]+)*$/);
        expect(seen.has(id), id).toBe(false);
        seen.add(id);
      }
    }
  });

  it.each([
    ["mountain-chill", "Ouray", "US", 38.02, -107.67],
    ["wncw-88-7", "Spindale", "US", 35.36, -81.93],
    ["radiomeuh", "La Clusaz", "FR", 45.9, 6.42],
    ["sey-isfjor-ur-community-radio", "Seyðisfjörður", "IS", 65.26, -14.01],
    ["uct-radio", "Cape Town", "ZA", -33.92, 18.42],
    ["radio-tsonami", "Valparaíso", "CL", -33.05, -71.62],
  ] as const)("locates %s near its home community", (id, city, country, lat, lon) => {
    const place = radioPlaces.find((p) => p.ids.includes(id));
    expect(place).toMatchObject({ city, country });
    expect(place?.lat).toBeCloseTo(lat, 1);
    expect(place?.lon).toBeCloseTo(lon, 1);
  });

  it("keeps alternate catalog entries together", () => {
    const seattle = radioPlaces.find((p) => p.city === "Seattle" && p.country === "US");
    expect(seattle?.ids).toEqual(expect.arrayContaining(["kexp-90-3", "kexp-seattle-public-radio"]));
  });
});
