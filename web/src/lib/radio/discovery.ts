import type { DirectoryStation, RadioCatalogStation } from "@/api/types";
import { directoryIdFor } from "@/lib/internetRadio";
import { collections, editions, features, type Pick } from "./editorial";
import { radioPlaces, type RadioPlace } from "./places";

const placeById = new Map(radioPlaces.flatMap(place => place.ids.map(id => [id, place] as const)));
const countries = new Intl.DisplayNames("en", { type: "region" });
export const countryName = (code: string) => countries.of(code) ?? code;
const countryAliases = new Map([
  ["The United States Of America", "United States"], ["The United Kingdom Of Great Britain And Northern Ireland", "United Kingdom"],
  ["The Russian Federation", "Russia"], ["The Democratic Peoples Republic Of Korea", "North Korea"],
  ["The Sudan", "Sudan"], ["The Netherlands", "Netherlands"], ["Bosnia And Herzegovina", "Bosnia & Herzegovina"],
]);

const genreNames = new Map([
  ["Ambient, Lo-Fi & Chill", "Ambient"], ["Campus & Public Radio", "Community"], ["Christmas & Holiday", "Holiday"],
  ["Classical & Opera", "Classical"], ["Decades, Oldies & Nostalgia", "Oldies"], ["Experimental, Nerdy & Scanners", "Experimental"],
  ["Funk, Soul, Hip-Hop & Disco", "Soul & funk"], ["Global Independent & Online Communities", "Independent"],
  ["Jazz & Blues", "Jazz"], ["Metal & Heavy", "Metal"], ["News & Spoken Word", "Spoken word"],
  ["Reggae & Dub", "Reggae"], ["Rock, Indie, Alternative, Country & Folk", "Rock"],
  ["Video Game, Chiptune & Soundtracks", "Soundtracks"], ["World & Regional", "World"],
]);

// Refine broad directory labels, including stations with no upstream genre.
const tags: Record<string, string[]> = {
  "Hip-hop": ["90s90s-hiphop-rap", "mrg-fm-planet-hip-hop", "nts-rap-house", "radio-nova-hip-hop", "sensimedia-hip-hop", "bbc-radio-1xtra"],
  Disco: ["dinamo-fm-discotheque", "disco-factory-fm", "intergalacticfm-disco-fetish", "intergalacticfm-disco-fetish-320kbps", "syntheticfm-new-italo-disco"],
  Electronic: ["fip-electro", "bbc-radio-1dance", "doubleclap-radio", "somafm-space-station-soma", "syntheticfm-synth", "the-lot-radio", "refuge-worldwide", "313-fm-detroit"],
  Indie: ["bagel-radio", "nasa-third-rock-radio", "radio-paradise", "kexp-90-3", "the-socal-sound", "kxlu-loyola-marymount", "wxyc-89-3", "radio-woodstock", "fbi-radio", "ignore-radio-shoegaze"],
  Freeform: ["wfmu-91-1", "kalx-90-7", "kzsu-stanford-90-1", "kspc-claremont", "kspc-88-7", "fip", "wfmu-give-the-drummer-radio", "nts-2-los-angeles"],
  Community: ["kafm-western-colorado-public-radio", "kspc-claremont", "radio-reverb-97-2", "three-d-radio-93-7-fm", "wgxc-90-7"],
  Chill: ["somafm-lush", "frisky-chill", "hirschmilch-chillout", "radio-isla-negra-slowbeat", "cafe-del-mar", "chilltraxx", "lofi-radio", "mountain-chill", "nts-poolside"],
  Blues: ["aardvark-blues-fm", "wvpe-blues3", "jazz-radio-blue"],
  Folk: ["birch-street-radio", "wncw-88-7", "svensk-folkmusik-akka", "celtcast"],
  Rock: ["fip-rock", "fip-cultes", "nasa-third-rock-radio"],
  Pop: ["bbc-radio-1", "bbc-radio-2", "fip-pop", "fip-sacre-francais", "fip-nouveautes"],
  Metal: ["fip-metal"], Soundtracks: ["intergalacticfm-the-dream-machine"],
  "Spoken word": ["france-culture", "france-info", "france-inter", "somafm-sf-10-33"],
};

export interface Station {
  id: string;
  name: string;
  family: string;
  country: string;
  place?: RadioPlace;
  directoryId?: string;
  directoryStation?: DirectoryStation;
  languages: string[];
  sounds: string[];
  feature?: Pick;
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

export function stationFamily(id: string) {
  return id.match(/^(somafm|fip|nts|bbc|wfmu|frisky|hirschmilch|intergalacticfm|radio-paradise|kexp|kalx|kspc|the-jazz-groove|france-musique|subsonic-radio|echoes-of-bluemars)(?:-|$)/)?.[1] ?? id;
}

export function stationInfo(station: RadioCatalogStation): Station {
  const { id, radiobrowser, genre } = station;
  const feature = features.get(id);
  const place = placeById.get(id);
  const rawCountry = radiobrowser?.country?.trim() ?? "";
  const country = place ? countryName(place.country) : countryAliases.get(rawCountry) ?? rawCountry;
  const languages = (radiobrowser?.language ?? "").split(",").map(s => s.trim().toLowerCase()).filter(Boolean);
  const family = stationFamily(id);
  const custom = Object.keys(tags).filter(key => tags[key].includes(id));
  if (["frisky", "hirschmilch", "intergalacticfm"].includes(family)) custom.push("Electronic");
  const sounds = feature?.sounds ?? (custom.length ? custom : genre ? [genreNames.get(genre) ?? genre] : []);
  const name = feature?.title ?? station.name;
  const search = fold([station.name, name, genre, country, rawCountry, place?.city, place?.region, place?.country,
    ...languages, ...sounds, feature?.note].join(" "));
  const directoryId = directoryIdFor(station);
  return { id, directoryId, name, family, feature, sounds, country, place, languages, search, homepage: website(station.homepage) };
}

export function selectStations(index: Map<string, Station>, ids: readonly string[]) {
  return [...new Set(ids.flatMap(id => index.get(id) ?? []))];
}

export function dailyPicks(index: Map<string, Station>, day: number) {
  const picks: Station[] = [];
  // Missing catalog entries are filled from later editions; never show the
  // same broadcaster twice, or two posters with the same illustration.
  for (let i = 0; i < editions.length; i++) {
    for (const { id } of editions[(day + i) % editions.length]) {
      const station = index.get(id);
      if (station && !picks.some(s => s.family === station.family || s.feature?.art === station.feature?.art)) picks.push(station);
      if (picks.length === 3) return picks;
    }
  }
  return picks;
}

const international = ["nts-1-london", "radio-isla-negra-slowbeat", "tsf-jazz", "bondi-radio", "mad-radio-bogota", "ckut-90-3",
  "oroko-radio", "radio-suisse-jazz", "kiosk-radio", "dublin-digital-radio", "wwoz-90-7", "tsubaki-fm", "refuge-worldwide",
  "radio-al-hara", "kexp-seattle-public-radio", "subcity-radio", "fip", "bbc-radio-6-music", "nts-2-los-angeles", "kutx-98-9"];

export function worldStations(index: Map<string, Station>, day: number, skip: Station[]) {
  const start = day * 3 % international.length;
  const ordered = selectStations(index, [...international.slice(start), ...international.slice(0, start)]);
  const result: Station[] = [];
  const used = new Set(skip.map(s => s.family));
  for (const station of [...ordered, ...index.values()]) {
    if (used.has(station.family) || (station.country && result.some(s => s.country === station.country))) continue;
    used.add(station.family);
    result.push(station);
    if (result.length === 6) break;
  }
  return result;
}

export function buildDirectory(stations: RadioCatalogStation[]) {
  const all = stations.map(stationInfo);
  const index = new Map(all.map(s => [s.id, s]));
  const groups = collections.map(c => ({ ...c, items: selectStations(index, c.ids) })).filter(c => c.items.length);
  const aliases = new Map(all.flatMap(s => s.directoryId ? [[s.directoryId, s] as const] : []));
  return { all, index, aliases, groups, ...stationFilters(all) };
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
