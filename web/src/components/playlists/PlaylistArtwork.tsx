import { ListMusic } from "lucide-react";
import { memo } from "react";
import { AlbumArt, type ArtworkSize } from "@/components/ui/artwork";
import { cn } from "@/lib/utils";

interface PlaylistArtworkProps {
  artworkUrl?: string;
  mosaicArtworkUrls?: string[];
  alt: string;
  size?: ArtworkSize;
  className?: string;
  iconClassName?: string;
}

/**
 * Renders a playlist's cover artwork:
 * - Custom artworkUrl if present
 * - Crisp 2x2 mosaic when 4+ distinct album covers exist
 * - Single AlbumArt when 1–3 distinct covers exist
 * - Dark-glass ListMusic placeholder when empty
 */
export const PlaylistArtwork = memo(function PlaylistArtwork({
  artworkUrl,
  mosaicArtworkUrls = [],
  alt,
  size = "sm",
  className,
  iconClassName,
}: PlaylistArtworkProps) {
  if (artworkUrl) {
    return (
      <AlbumArt
        artworkUrl={artworkUrl}
        alt={alt}
        size={size}
        className={className}
        iconClassName={iconClassName}
      />
    );
  }

  const urls = mosaicArtworkUrls.filter(Boolean).slice(0, 4);
  if (urls.length >= 4) {
    return (
      <div
        role="img"
        aria-label={alt}
        className={cn(
          "grid grid-cols-2 grid-rows-2 overflow-hidden bg-zinc-900",
          className,
        )}
      >
        {urls.map((url, idx) => (
          <AlbumArt
            key={`${url}-${idx}`}
            artworkUrl={url}
            alt=""
            size="sm"
            className="h-full w-full rounded-none"
          />
        ))}
      </div>
    );
  }

  if (urls.length > 0) {
    return (
      <AlbumArt
        artworkUrl={urls[0]}
        alt={alt}
        size={size}
        className={className}
        iconClassName={iconClassName}
      />
    );
  }

  return (
    <div
      role="img"
      aria-label={alt}
      className={cn(
        "flex items-center justify-center bg-gradient-to-br from-white/[0.08] via-white/[0.04] to-transparent text-muted-foreground/50",
        className,
      )}
    >
      <ListMusic className={cn("h-1/3 w-1/3", iconClassName)} />
    </div>
  );
});
