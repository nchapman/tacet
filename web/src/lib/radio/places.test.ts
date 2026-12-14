import { describe, expect, it } from "vitest";
import { radioPlaces } from "./places";

describe("manual radio locations", () => {
  it("groups each town once with usable labels and coordinates", () => {
    const towns = new Set<string>();
    for (const { city, region, country, lat, lon } of radioPlaces) {
      const town = [city, region, country].join(", ");
      expect(towns.has(town), town).toBe(false);
      towns.add(town);
      expect(city, town).toMatch(/^\S(?:.*\S)?$/);
      if (region !== undefined) expect(region, town).toMatch(/^\S(?:.*\S)?$/);
      expect(country, town).toMatch(/^[A-Z]{2}$/);
      expect(Math.abs(lat), town).toBeLessThanOrEqual(90);
      expect(Math.abs(lon), town).toBeLessThanOrEqual(180);
      expect([lat, lon], town).not.toEqual([0, 0]);
    }
  });

  it.each([
    ["Ouray", "US", 38.02, -107.67],
    ["Spindale", "US", 35.36, -81.93],
    ["La Clusaz", "FR", 45.9, 6.42],
    ["Seyðisfjörður", "IS", 65.26, -14.01],
    ["Cape Town", "ZA", -33.92, 18.42],
    ["Valparaíso", "CL", -33.05, -71.62],
  ] as const)("locates %s in %s", (city, country, lat, lon) => {
    const place = radioPlaces.find(p => p.city === city && p.country === country);
    expect(place?.lat).toBeCloseTo(lat, 1);
    expect(place?.lon).toBeCloseTo(lon, 1);
  });
});
