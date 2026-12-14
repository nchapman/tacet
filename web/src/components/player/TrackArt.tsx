import type { ComponentProps } from "react";
import type { Track } from "@/api/types";
import { StationMark } from "@/components/radio/RadioArt";
import { AlbumArt } from "@/components/ui/artwork";
import { isInternetRadio } from "@/lib/internetRadio";

type TrackArtProps = Omit<ComponentProps<typeof AlbumArt>, "artworkUrl" | "fallback"> & {
  track: Track | null | undefined;
};

export function TrackArt({ track, ...props }: TrackArtProps) {
  const fallback = track && isInternetRadio(track)
    ? <StationMark id={track.externalId || track.id.replace(/^radio:/, "")} name={track.title} colors={track.artworkColors} />
    : undefined;
  return <AlbumArt {...props} artworkUrl={track?.artworkUrl} fallback={fallback} />;
}
