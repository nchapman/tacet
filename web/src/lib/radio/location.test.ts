// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { areaOptions, loadArea, locateByIp, readGeoIp, nearbyTitle, saveArea } from "./location";

const record = { country_code: "US", region: "California", city: "San Francisco", latitude: 37.7749, longitude: -122.4194, accuracy_radius: 15 };

afterEach(() => {
  saveArea(null);
  localStorage.clear();
  sessionStorage.clear();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("station geography", () => {
  it("uses the server distance and local accuracy to avoid overclaiming a city", () => {
    const area = readGeoIp(record);
    expect(nearbyTitle(area, { level: "nearby", maxDistanceKm: 65 })).toBe("Around San Francisco");
    expect(nearbyTitle(area, { level: "nearby", maxDistanceKm: 66 })).toBe("Near the estimated location");
    expect(nearbyTitle(area, { level: "nearby" })).toBe("Near the estimated location");
    for (const accuracy_radius of [100, null]) {
      expect(nearbyTitle(readGeoIp({ ...record, accuracy_radius }), { level: "nearby", maxDistanceKm: 0 })).toBe("Near the estimated location");
    }
  });

  it("labels broader results and restores manual choices without storing coordinates", () => {
    const options = new Map(areaOptions(["PE"]));
    expect(options.get("Peru")).toEqual({ countryCode: "PE", country: "Peru" });
    const ouray = options.get("Ouray, Colorado, United States")!;
    expect(nearbyTitle(ouray, { level: "nearby", maxDistanceKm: 1 })).toBe("Around Ouray");
    expect(nearbyTitle(ouray, { level: "region" })).toBe("From Colorado");
    expect(nearbyTitle(ouray, { level: "country" })).toBe("From the United States");
    expect(nearbyTitle(ouray, { level: "none" })).toBe("Ouray, Colorado, United States");
    saveArea(ouray);
    expect(JSON.stringify(localStorage)).not.toMatch(/center|38.02|-107.67/);
    expect(loadArea()).toEqual(ouray);
  });

  it("preserves the GeoIP coordinates and accuracy for 12 hours without retaining IP or postal code", async () => {
    vi.useFakeTimers();
    const request = vi.fn<typeof fetch>().mockResolvedValue(Response.json({ ...record, ip: "192.0.2.6", postal_code: "94103" }));
    vi.stubGlobal("fetch", request);
    expect(loadArea()).toBeNull();
    expect(request).not.toHaveBeenCalled();
    const area = await locateByIp(new AbortController().signal);
    expect(request).toHaveBeenCalledWith("https://icanhazgeoip.com/json", expect.objectContaining({ credentials: "omit", referrerPolicy: "no-referrer" }));
    saveArea(area);
    expect(loadArea()?.center).toEqual({ lat: record.latitude, lon: record.longitude, radius: record.accuracy_radius });
    expect(sessionStorage.length).toBe(0);
    expect(JSON.stringify(area)).not.toMatch(/192\.0\.2\.6|94103/);
    expect(localStorage.length).toBe(0);
    vi.advanceTimersByTime(12 * 3600_000);
    expect(loadArea()).toBeNull();
    expect(sessionStorage.length).toBe(0);
    saveArea({ country: "France", countryCode: "FR" });
    vi.advanceTimersByTime(24 * 3600_000);
    expect(loadArea()).toEqual({ country: "France", countryCode: "FR" });
    saveArea(null);
    expect(loadArea()).toBeNull();
  });

  it("does not reuse a location saved before directory sharing was disclosed", () => {
    sessionStorage.setItem("tacet.radio.area.v1", JSON.stringify(readGeoIp(record)));
    expect(loadArea()).toBeNull();
  });

  it("ignores and removes corrupt entries without masking the other store", () => {
    const key = "tacet.radio.area.v2";
    const area = readGeoIp(record);
    saveArea(area);
    for (const invalid of ["{", JSON.stringify({ country: "France", countryCode: "fra" })]) {
      localStorage.setItem(key, invalid);
      expect(loadArea()).toEqual(area);
      expect(localStorage.getItem(key)).toBeNull();
    }
    saveArea({ country: "France", countryCode: "FR" });
    sessionStorage.setItem(key, JSON.stringify({ country: 7 }));
    expect(loadArea()).toEqual({ country: "France", countryCode: "FR" });
    expect(sessionStorage.getItem(key)).toBeNull();
  });

  it("rejects unavailable and malformed estimates without inventing coordinates", async () => {
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValue(new Response(null, { status: 429 })));
    await expect(locateByIp(new AbortController().signal)).rejects.toThrow();
    expect(() => readGeoIp({ country_code: null })).toThrow();
    expect(readGeoIp({ country_code: "GB", latitude: null, longitude: 0 }).center).toBeUndefined();
  });
});
