import type { RadioStation, Track } from "@/api/types";

export const INTERNET_RADIO_LABEL = "Internet Radio";

export function matchesStation(station: RadioStation, id: string) {
  return station.id === id || station.aliases.includes(id);
}

export function isInternetRadio(track?: Track | null): boolean {
  return track?.source?.toLowerCase() === "radio" || track?.provider?.toLowerCase() === "radio";
}

export function radioStationId(track?: Track | null): string | undefined {
  if (!track || !isInternetRadio(track)) return undefined;
  return track.externalId || track.id.replace(/^radio:/, "");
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
