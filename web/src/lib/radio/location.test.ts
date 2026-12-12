// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { stationInfo } from "./discovery";
import { areaOptions, loadArea, locateByIp, readGeoIp, regionalStations, saveArea } from "./location";

const stations = ["mountain-chill", "octave-radio", "bff-fm", "somafm-deep-space-one", "somafm-lush", "kalx-90-7", "fip"].map(id =>
  stationInfo({ id, name: id, genre: null, homepage: null, artwork: null, streams: [], radiobrowser: null }));
const record = { country_code: "US", region: "California", city: "San Francisco", latitude: 37.7749, longitude: -122.4194, accuracy_radius: 15 };

afterEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("station geography", () => {
  it("keeps sparse results without repeating a broadcaster or claiming a city for imprecise estimates", () => {
    const area = readGeoIp(record);
    const result = regionalStations(stations, area)!;
    expect(result.title).toBe("Around San Francisco");
    expect(result.items.map(s => s.family).sort()).toEqual(["bff-fm", "kalx", "somafm"]);
    expect(regionalStations(stations.filter(s => s.family !== "kalx"), area)?.title).toBe("Around San Francisco");
    for (const accuracy_radius of [100, null]) {
      expect(regionalStations(stations, readGeoIp({ ...record, accuracy_radius }))?.title).toBe("Near the estimated location");
    }
  });

  it("widens rural suggestions honestly and never pads a region with distant picks", () => {
    const options = new Map(areaOptions(stations));
    const ouray = options.get("Ouray, Colorado, United States")!;
    const nearby = regionalStations(stations, ouray)!;
    expect(nearby.title).toBe("Around Ouray");
    expect(nearby.items.map(s => s.id)).toEqual(["mountain-chill"]);
    const region = regionalStations(stations, { ...ouray, center: undefined })!;
    expect(region.title).toBe("From Colorado");
    expect(region.items.map(s => s.id)).toEqual(["mountain-chill", "octave-radio"]);
    expect(regionalStations(stations, { ...ouray, center: undefined, region: "Utah" })?.title).toBe("From the United States");
    expect(regionalStations(stations, { country: "Peru" })).toBeNull();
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
    expect(JSON.stringify(sessionStorage)).not.toMatch(/192\.0\.2\.6|94103/);
    expect(localStorage.length).toBe(0);
    vi.advanceTimersByTime(12 * 3600_000);
    expect(loadArea()).toBeNull();
    expect(sessionStorage.length).toBe(0);
    saveArea({ country: "France" });
    vi.advanceTimersByTime(24 * 3600_000);
    expect(loadArea()).toEqual({ country: "France" });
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
    saveArea({ country: "France" });
    sessionStorage.setItem(key, JSON.stringify({ country: 7 }));
    expect(loadArea()).toEqual({ country: "France" });
    expect(sessionStorage.getItem(key)).toBeNull();
  });

  it("rejects unavailable and malformed estimates without inventing coordinates", async () => {
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValue(new Response(null, { status: 429 })));
    await expect(locateByIp(new AbortController().signal)).rejects.toThrow();
    expect(() => readGeoIp({ country_code: null })).toThrow();
    expect(readGeoIp({ country_code: "GB", latitude: null, longitude: 0 }).center).toBeUndefined();
  });
});
