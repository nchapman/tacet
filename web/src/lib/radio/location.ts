import type { RadioNearbyResponse } from "@/api/types";
import { radioPlaces } from "./places";

export interface Area {
  countryCode: string;
  country: string;
  expires?: number;
  region?: string;
  city?: string;
  center?: { lat: number; lon: number; radius: number };
}

const countries = new Intl.DisplayNames("en", { type: "region" });
export const countryName = (code: string) => /^[A-Z]{2}$/.test(code) ? countries.of(code) ?? code : "";

export const areaName = (area: Area) => [area.city, area.region, area.country].filter(Boolean).join(", ");
const validName = (s: unknown): s is string => typeof s === "string" && s.trim().length > 0 && s.length < 100;
const coordinate = (n: unknown, max: number): n is number => typeof n === "number" && Math.abs(n) <= max;

// Keep the GeoIP estimate as supplied. The full record (including IP and postal code)
// must never enter the server, the query cache, or browser storage.
export function readGeoIp(record: Record<string, unknown>): Area {
  const { country_code, city, region, latitude, longitude, accuracy_radius } = record;
  if (typeof country_code !== "string" || !/^[A-Z]{2}$/.test(country_code)) {
    throw new Error("Couldn’t identify a country. Choose a place below instead.");
  }
  const area: Area = { countryCode: country_code, country: countryName(country_code), expires: Date.now() + 12 * 3600_000 };
  if (validName(region)) area.region = region;
  if (validName(city)) area.city = city;
  if (coordinate(latitude, 90) && coordinate(longitude, 180)) {
    area.center = {
      lat: latitude, lon: longitude,
      // Unknown accuracy cannot support a city-level claim.
      radius: typeof accuracy_radius === "number" && Number.isFinite(accuracy_radius) && accuracy_radius >= 0 ? accuracy_radius : 20000,
    };
  }
  return area;
}

export async function locateByIp(signal: AbortSignal) {
  const response = await fetch("https://icanhazgeoip.com/json", {
    signal, credentials: "omit", referrerPolicy: "no-referrer", cache: "no-store", redirect: "error",
  });
  if (!response.ok) throw new Error("Location lookup unavailable");
  return readGeoIp(await response.json());
}

// Keep estimates in memory only. Persist a manual place selection, never coordinates.
const key = "tacet.radio.area.v2";
let estimate: Area | null = null;

export function saveArea(area: Area | null) {
  estimate = area?.expires ? area : null;
  try {
    localStorage.removeItem(key);
    sessionStorage.removeItem(key);
    if (area && !area.expires) {
      const { countryCode, region, city } = area;
      localStorage.setItem(key, JSON.stringify({ countryCode, region, city }));
    }
  } catch { /* The in-memory selection still works in private browsing. */ }
}

export function loadArea(): Area | null {
  if (estimate?.expires && estimate.expires <= Date.now()) estimate = null;
  try {
    // Older builds stored full estimates here, before coordinates became memory-only.
    sessionStorage.removeItem(key);
    const raw = localStorage.getItem(key);
    if (!raw) return estimate;
    let area: Area | null = null;
    try { area = JSON.parse(raw); } catch { /* Discard invalid data below. */ }
    if (area && !area.expires && typeof area.countryCode === "string" && countryName(area.countryCode)
      && [area.city, area.region].every(v => v === undefined || validName(v))) {
      const { countryCode, region, city } = area;
      const place = radioPlaces.find(p => p.country === countryCode && p.region === region && p.city === city);
      if (!city || place) {
        const choice: Area = { countryCode, country: countryName(countryCode), region, city };
        if (place) choice.center = { lat: place.lat, lon: place.lon, radius: 0 };
        if (area.center) saveArea(choice);
        return choice;
      }
    }
    localStorage.removeItem(key);
  } catch { /* Browser storage may be disabled. */ }
  return estimate;
}

export function areaOptions(countryCodes: string[]) {
  const areas = new Map<string, Area>();
  for (const countryCode of countryCodes) {
    const country = countryName(countryCode);
    if (country) areas.set(country, { country, countryCode });
  }
  // Manual browsing remains available even when the catalog can't be downloaded.
  for (const { country: countryCode, region, city, lat, lon } of radioPlaces) {
    const base = { country: countryName(countryCode), countryCode };
    areas.set(base.country, base);
    if (region) areas.set(areaName({ ...base, region }), { ...base, region });
    const area = { ...base, region, city, center: { lat, lon, radius: 0 } };
    areas.set(areaName(area), area);
  }
  return [...areas].sort(([a], [b]) => a.localeCompare(b));
}

export function nearbyTitle(area: Area, result?: Pick<RadioNearbyResponse, "level" | "maxDistanceKm">) {
  switch (result?.level) {
    case "nearby": {
      // Accuracy changes what we can claim, never which stations the server selects.
      const confident = area.center && result.maxDistanceKm !== undefined && result.maxDistanceKm + area.center.radius <= 80;
      return confident && area.city ? `Around ${area.city}` : "Near the estimated location";
    }
    case "region": return `From ${area.region}`;
    case "country": {
      const article = ["United Kingdom", "United States", "Netherlands"].includes(area.country) ? "the " : "";
      return `From ${article}${area.country}`;
    }
    default: return areaName(area);
  }
}
