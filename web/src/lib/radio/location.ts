import { countryName, fold, type Station } from "./discovery";

export interface Area {
  country: string;
  expires?: number;
  region?: string;
  city?: string;
  center?: { lat: number; lon: number; radius: number };
}

export const areaName = (area: Area) => [area.city, area.region, area.country].filter(Boolean).join(", ");
const validName = (s: unknown): s is string => typeof s === "string" && s.trim().length > 0 && s.length < 100;
const coordinate = (n: unknown, max: number): n is number => typeof n === "number" && Math.abs(n) <= max;

// Only keep a coarse estimate. The full record (including IP and postal code)
// must never enter the server, the query cache, or browser storage.
export function readGeoIp(record: Record<string, unknown>): Area {
  const { country_code, city, region, latitude, longitude, accuracy_radius } = record;
  if (typeof country_code !== "string" || !/^[A-Z]{2}$/.test(country_code)) {
    throw new Error("Couldn’t identify a country. Choose a place below instead.");
  }
  const area: Area = { country: countryName(country_code), expires: Date.now() + 12 * 3600_000 };
  if (validName(region)) area.region = region;
  if (validName(city)) area.city = city;
  if (coordinate(latitude, 90) && coordinate(longitude, 180)) {
    area.center = {
      lat: Math.round(latitude * 10) / 10, lon: Math.round(longitude * 10) / 10,
      // Allow for rounding to a tenth of a degree. Unknown accuracy can rank
      // country results but must not authorize a city-level claim.
      radius: typeof accuracy_radius === "number" && accuracy_radius >= 0 ? accuracy_radius + 8 : 20000,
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

const key = "tacet.radio.area.v1";
export function saveArea(area: Area | null) {
  try {
    localStorage.removeItem(key);
    sessionStorage.removeItem(key);
    if (area) {
      (area.expires ? sessionStorage : localStorage).setItem(key, JSON.stringify(area));
    }
  } catch { /* The in-memory selection still works in private browsing. */ }
}

function storedArea(store: "localStorage" | "sessionStorage"): Area | null {
  try {
    const storage = window[store];
    const raw = storage.getItem(key);
    if (!raw) return null;
    let area: Area | null = null;
    try { area = JSON.parse(raw); } catch { /* Discard invalid data below. */ }
    const center = area?.center;
    const validExpiry = store === "sessionStorage"
      ? typeof area?.expires === "number" && area.expires > Date.now()
      : area?.expires === undefined;
    if (area && validExpiry && validName(area.country)
      && [area.city, area.region].every(v => v == null || validName(v))
      && (!center || (coordinate(center.lat, 90) && coordinate(center.lon, 180) && Number.isFinite(center.radius) && center.radius >= 0))) {
      return area;
    }
    storage.removeItem(key);
  } catch { /* Browser storage may be disabled. */ }
  return null;
}

export function loadArea(): Area | null {
  const estimate = storedArea("sessionStorage");
  return storedArea("localStorage") ?? estimate;
}

export function areaOptions(stations: Station[]) {
  const areas = new Map<string, Area>();
  for (const { country, place } of stations) {
    if (!country) continue;
    areas.set(country, { country });
    if (!place) continue;
    const { region, city, lat, lon } = place;
    if (region) areas.set(areaName({ country, region }), { country, region });
    const area = { country, region, city, center: { lat, lon, radius: 0 } };
    areas.set(areaName(area), area);
  }
  return [...areas].sort(([a], [b]) => a.localeCompare(b));
}

function km(a: { lat: number; lon: number }, b: { lat: number; lon: number }) {
  const rad = Math.PI / 180;
  const h = Math.sin((a.lat - b.lat) * rad / 2) ** 2 + Math.cos(a.lat * rad) * Math.cos(b.lat * rad) *
    Math.sin((a.lon - b.lon) * rad / 2) ** 2;
  return 12742 * Math.asin(Math.min(1, Math.sqrt(h)));
}

/** Prefer studio towns, not IPs of stream hosts. Don't pad a local shelf with
 * distant stations, or count ten feeds from one studio as ten local options. */
export function regionalStations(stations: Station[], area: Area) {
  const ranked = stations.filter(s => s.country === area.country).map(station => ({
    station,
    distance: station.place && area.center ? km(area.center, station.place) : Infinity,
  })).sort((a, b) => a.distance - b.distance || Number(!!b.station.feature) - Number(!!a.station.feature));
  if (!ranked.length) return null;
  const distinct = (items: typeof ranked) => {
    const families = new Set<string>();
    return items.map(item => item.station).filter(s => {
      if (families.has(s.family)) return false;
      families.add(s.family);
      return true;
    });
  };
  if (area.city && area.center) {
    const radius = area.center.radius;
    const close = distinct(ranked.filter(r => r.distance + radius <= 80));
    if (close.length >= 3) return { title: `Around ${area.city}`, items: close };
  }
  if (area.region) {
    const region = fold(area.region);
    const matches = distinct(ranked.filter(r => fold(r.station.place?.region ?? "") === region));
    if (matches.length) return { title: `From ${area.region}`, items: matches };
  }
  const article = ["United Kingdom", "United States", "Netherlands"].includes(area.country) ? "the " : "";
  return { title: `From ${article}${area.country}`, items: distinct(ranked) };
}
