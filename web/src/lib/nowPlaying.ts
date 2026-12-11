import type { Track } from "@/api/types";
import { INTERNET_RADIO_LABEL, isInternetRadio } from "@/lib/internetRadio";

export function getNowPlayingMetadata(track: Track | null) {
  const isRadio = isInternetRadio(track);
  const artist = track?.artist ?? "";
  const album = track?.album ?? "";
  if (!isRadio) return { isRadio, artist, album, subtitle: artist };

  const streamArtist = artist.trim();
  const streamAlbum = album.trim();
  // The server uses "Internet Radio" as a placeholder album for stations.
  const streamMetadata = streamAlbum === INTERNET_RADIO_LABEL ? "" : streamAlbum;
  return {
    isRadio,
    artist: streamArtist,
    album: streamMetadata,
    subtitle: streamArtist || streamMetadata || INTERNET_RADIO_LABEL,
  };
}
