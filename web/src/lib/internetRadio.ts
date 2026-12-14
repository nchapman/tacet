import type { RadioCatalogStation, Track } from "@/api/types";

export const INTERNET_RADIO_LABEL = "Internet Radio";

function directoryIdsFor(station: RadioCatalogStation) {
  const browser = station.radiobrowser;
  const claims = Array.isArray(browser) ? browser : browser ? [browser] : [];
  return [...new Set(claims.flatMap(({ stationuuid }) =>
    typeof stationuuid === "string" && stationuuid.trim() ? [`rb-${stationuuid.trim().toLowerCase()}`] : []))];
}

// Do not collapse an ambiguous directory record into either curated channel.
export function catalogAliases(stations: RadioCatalogStation[]) {
  const owners = new Map<string, string | null>();
  const byId = new Map(stations.map(s => [s.id, directoryIdsFor(s)]));
  for (const [id, aliases] of byId) {
    for (const alias of aliases) owners.set(alias, owners.has(alias) ? null : id);
  }
  for (const [id, aliases] of byId) byId.set(id, aliases.filter(alias => owners.get(alias) === id));
  return { owners, byId };
}

export function isInternetRadio(track?: Track | null): boolean {
  return track?.source?.toLowerCase() === "radio" || track?.provider?.toLowerCase() === "radio";
}

/** The API exposes the selected relay MIME, not a probed codec or bitrate. */
export function radioStreamFormat(track: Track): string {
  switch (track.mime?.split(";", 1)[0].trim().toLowerCase()) {
    case "audio/mpeg":
      return "MPEG audio";
    case "audio/aac":
      return "AAC";
    case "audio/mp4":
      return "MP4 audio";
    case "audio/flac":
      return "FLAC";
    case "audio/ogg":
      return "Ogg";
    case "audio/wav":
      return "WAV";
    default:
      return "";
  }
}
