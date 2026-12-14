import type { DirectoryStation, RadioCatalog, RadioCatalogStation } from "@/api/types";
import { catalogAliases } from "@/lib/internetRadio";

const countries = new Intl.DisplayNames("en", { type: "region" });
export const countryName = (code: string) => countries.of(code) ?? code;

export interface Station {
  id: string;
  name: string;
  family: string;
  country: string;
  directoryIds?: string[];
  artworkUrl?: string;
  description?: string;
  pin?: { lat: number; lon: number; region?: string };
  directoryStation?: DirectoryStation;
  languages: string[];
  sounds: string[];
  homepage?: string;
  search: string;
}

export function fold(value: string) {
  return value.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
}

function website(value?: string | null) {
  if (!value || !/^https?:\/\//i.test(value.trim())) return;
  try {
    const url = new URL(value);
    if (!url.username && !url.password) return url.href;
  } catch { /* Invalid catalog link. */ }
}

export function stationInfo(station: RadioCatalogStation): Station {
  const { id, radiobrowser, name, description, artwork } = station;
  const code = station.country?.toUpperCase() ?? "";
  const country = /^[A-Z]{2}$/.test(code) ? countryName(code) : "";
  const languages = [...new Set(radiobrowser.flatMap(c => (c.language ?? "").split(",").map(s => s.trim().toLowerCase()).filter(Boolean)))];
  const sounds = station.genres.filter(Boolean).map(g => g[0].toUpperCase() + g.slice(1));
  const artworkUrl = artwork && /^artwork\/[0-9a-f]{64}\.png$/.test(artwork) ? `/api/v1/radio/${artwork}` : undefined;
  const search = fold([name, description, code, country, ...languages, ...sounds].join(" "));
  // Conflicting coordinates are not evidence of a single studio location.
  const pins = radiobrowser.filter(c => typeof c.geo_lat === "number" && typeof c.geo_long === "number");
  const first = pins[0];
  const pin = first && pins.every(c => c.geo_lat === first.geo_lat && c.geo_long === first.geo_long)
    ? { lat: first.geo_lat!, lon: first.geo_long!, region: first.state ?? undefined } : undefined;
  return { id, name, description, artworkUrl, family: station.network_id || id, sounds, country, pin,
    languages, search, homepage: website(station.homepage) };
}

export function selectStations(index: Map<string, Station>, ids: readonly string[]) {
  return [...new Set(ids.flatMap(id => index.get(id) ?? []))];
}

// Rotate through the published catalog without repeating networks across shelves.
export function dailyStations(all: Station[], day: number, count: number, skip: Station[] = []) {
  const result: Station[] = [];
  const used = new Set(skip.map(s => s.family));
  for (let i = 0; i < all.length; i++) {
    const station = all[(day * count + i) % all.length];
    if (used.has(station.family) || (station.country && result.some(s => s.country === station.country))) continue;
    used.add(station.family);
    result.push(station);
    if (result.length === count) break;
  }
  return result;
}

export function buildDirectory(catalog?: Pick<RadioCatalog, "stations" | "collections" | "featured">) {
  const stations = catalog?.stations ?? [];
  const all = stations.map(stationInfo);
  const index = new Map(all.map(s => [s.id, s]));
  const groups = (catalog?.collections ?? []).map(c => ({
    id: c.id, name: c.name, note: c.description, items: selectStations(index, c.station_ids),
  })).filter(c => c.items.length);
  const aliases = new Map<string, Station>();
  const { byId } = catalogAliases(stations);
  for (const station of all) {
    station.directoryIds = byId.get(station.id);
    for (const id of station.directoryIds ?? []) aliases.set(id, station);
  }
  const featured = selectStations(index, catalog?.featured ?? []);
  const filters = stationFilters(all);
  const counts = new Map<string, number>();
  for (const { sounds } of all) {
    for (const sound of sounds) counts.set(sound, (counts.get(sound) ?? 0) + 1);
  }
  const popularGenres = [...filters.genres].sort((a, b) => counts.get(b)! - counts.get(a)!).slice(0, 6);
  return { all, index, aliases, groups, featured, popularGenres, ...filters };
}

export function stationFilters(all: Station[]) {
  const options = (values: string[]) => [...new Set(values.filter(Boolean))].sort((a, b) => a.localeCompare(b));
  return { genres: options(all.flatMap(s => s.sounds)), countries: options(all.map(s => s.country)),
    languages: options(all.flatMap(s => s.languages)) };
}

export type Directory = ReturnType<typeof buildDirectory>;

// UUIDs, unlike names or homepages, distinguish different channels of the same broadcaster.
export function mergeStations(directory: Directory, stations: DirectoryStation[]) {
  if (!stations.length) return directory.all;
  const merged = new Map(directory.index);
  const genres = new Map(directory.genres.map(g => [fold(g), g]));
  for (const row of stations) {
    const curated = directory.aliases.get(row.id);
    const country = /^[a-z]{2}$/i.test(row.countryCode) ? countryName(row.countryCode.toUpperCase()) : "";
    const languages = (row.language ?? "").split(",").map(s => s.trim().toLowerCase()).filter(Boolean);
    const sounds = (row.tags ?? []).map(tag => tag.trim()).filter(Boolean).map(tag =>
      genres.get(fold(tag)) ?? tag[0].toUpperCase() + tag.slice(1));
    const search = fold([row.name, country, row.countryCode, row.region, ...languages, ...sounds].join(" "));
    const station = curated ? {
      ...curated, country: curated.country || country, search: `${curated.search} ${search}`,
      sounds: [...new Set([...curated.sounds, ...sounds])], languages: [...new Set([...curated.languages, ...languages])],
    } : {
      id: row.id, name: row.name, family: row.id, country, languages, sounds, search, homepage: website(row.homepage),
    };
    merged.set(station.id, { ...station, directoryStation: row });
  }
  return [...merged.values()];
}
