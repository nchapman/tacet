import { countryName, fold, type Station } from "./discovery";
import { radioPlaces } from "./places";

export interface Area {
  countryCode?: string;
  country: string;
  expires?: number;
  region?: string;
  city?: string;
  center?: { lat: number; lon: number; radius: number };
}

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

// v1 was chosen under a local-only disclosure. Require a new opt-in.
const key = "tacet.radio.area.v2";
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
      && (area.countryCode === undefined || (typeof area.countryCode === "string" && /^[A-Z]{2}$/.test(area.countryCode)))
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

// Resolve catalog country names even for stations without a known studio town.
const codes = new Map<string, string>();
for (const a of "ABCDEFGHIJKLMNOPQRSTUVWXYZ") {
  for (const b of "ABCDEFGHIJKLMNOPQRSTUVWXYZ") {
    const code = a + b;
    const name = countryName(code);
    if (name !== code) codes.set(name, code);
  }
}

export function areaOptions(stations: Station[]) {
  const areas = new Map<string, Area>();
  for (const { country } of stations) {
    if (country) areas.set(country, { country, countryCode: codes.get(country) });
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

function km(a: { lat: number; lon: number }, b: { lat: number; lon: number }) {
  const rad = Math.PI / 180;
  const h = Math.sin((a.lat - b.lat) * rad / 2) ** 2 + Math.cos(a.lat * rad) * Math.cos(b.lat * rad) *
    Math.sin((a.lon - b.lon) * rad / 2) ** 2;
  return 12742 * Math.asin(Math.min(1, Math.sqrt(h)));
}

export const nearbyKm = 80;

/** Studio towns take precedence over sometimes imprecise directory coordinates. */
export function regionalStations(stations: Station[], area: Area) {
  const ranked = stations.map(station => {
    const { lat, lon } = station.place ?? station.pin ?? station.directoryStation ?? {};
    const distance = area.center && coordinate(lat, 90) && coordinate(lon, 180) ? km(area.center, { lat, lon }) : Infinity;
    return { station, distance };
  }).sort((a, b) => a.distance - b.distance
    || (b.station.directoryStation?.votes ?? 0) - (a.station.directoryStation?.votes ?? 0)
    || (b.station.directoryStation?.clicks ?? 0) - (a.station.directoryStation?.clicks ?? 0)
    || Number(!!b.station.feature) - Number(!!a.station.feature));
  const distinct = (items: typeof ranked) => {
    const families = new Set<string>();
    return items.map(item => item.station).filter(s => {
      if (families.has(s.family)) return false;
      families.add(s.family);
      return true;
    });
  };
  if (area.center) {
    const close = ranked.filter(r => r.distance <= nearbyKm);
    if (close.length) {
      // Accuracy affects what we can claim, not which stations are within 80 km of the estimate.
      const confident = close[close.length - 1].distance + area.center.radius <= nearbyKm;
      const title = confident && area.city ? `Around ${area.city}` : "Near the estimated location";
      return { level: "nearby", title, items: distinct(close) };
    }
  }
  const national = ranked.filter(r => r.station.country === area.country);
  if (!national.length) return null;
  if (area.region) {
    const region = fold(area.region);
    const matches = distinct(national.filter(({ station }) => fold(station.place?.region ?? station.pin?.region ?? station.directoryStation?.region ?? "") === region));
    if (matches.length) return { level: "region", title: `From ${area.region}`, items: matches };
  }
  const article = ["United Kingdom", "United States", "Netherlands"].includes(area.country) ? "the " : "";
  return { level: "country", title: `From ${article}${area.country}`, items: distinct(national) };
}
