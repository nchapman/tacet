import type { ComponentProps } from "react";
import type { Track } from "@/api/types";
import { StationMark } from "@/components/radio/RadioArt";
import { AlbumArt } from "@/components/ui/artwork";
import { radioStationId } from "@/lib/internetRadio";

type TrackArtProps = Omit<ComponentProps<typeof AlbumArt>, "artworkUrl" | "fallback"> & {
  track: Track | null | undefined;
};

export function TrackArt({ track, ...props }: TrackArtProps) {
  const stationId = radioStationId(track);
  const fallback = track && stationId
    ? <StationMark id={stationId} name={track.title} colors={track.artworkColors} />
    : undefined;
  return <AlbumArt {...props} artworkUrl={track?.artworkUrl} fallback={fallback} />;
}
