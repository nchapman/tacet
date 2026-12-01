import { type ReactNode, useEffect, useState } from "react";
import { fmtCount } from "@/api/format";
import type { ArtistSummary, QobuzArtistDetail, RadioSeedKind } from "@/api/types";
import { RadioIconButton } from "@/components/RadioButton";
import { AlbumArt, isArtworkLoaded, markArtworkLoaded, resolveArtworkSrc } from "@/components/ui/artwork";
import { EditorialNote } from "@/components/ui/EditorialNote";
import { cn } from "@/lib/utils";

/**
 * Smoothly expands late-arriving enrichment (biography, popular tracks) without a harsh snap,
 * while rendering instantaneously open on frame 1 when data is already cached.
 */
export function SmoothReveal({ open, children }: { open: boolean; children: ReactNode }) {
  return (
    <div
      className={cn(
        "grid transition-[grid-template-rows,opacity] duration-300 ease-out motion-reduce:transition-none",
        open ? "grid-rows-[1fr] opacity-100" : "grid-rows-[0fr] opacity-0",
      )}
    >
      <div className="min-h-0 overflow-hidden">{children}</div>
    </div>
  );
}

interface ArtistHeroProps {
  artist: string;
  heroArt?: string;
  summary?: ArtistSummary;
  remoteDetail: QobuzArtistDetail | null;
  errMsg?: string;
  onStartRadio?: (kind: RadioSeedKind, id: string) => void;
  radioLoadingKey?: string | null;
}

export function ArtistHero({
  artist,
  heroArt,
  summary,
  remoteDetail,
  errMsg,
  onStartRadio,
  radioLoadingKey,
}: ArtistHeroProps) {
  return (
    <>
      <div className="flex items-end gap-4 pb-6 border-b border-white/[0.07]">
        <ArtistAvatar
          artworkUrl={heroArt}
          alt={artist}
          className="h-16 w-16 sm:h-20 sm:w-20 shrink-0 rounded-full shadow-xl ring-1 ring-white/15"
        />
        <div className="min-w-0 flex-1">
          <div className="text-[11px] font-semibold uppercase tracking-[0.14em] text-muted-foreground">
            Artist
          </div>
          <h2 className="truncate text-2xl sm:text-3xl font-bold tracking-tight text-white">
            {artist}
          </h2>
          <p className="text-xs text-muted-foreground mt-1">
            {summary ? (
              <>
                {fmtCount(summary.albumCount)} {summary.albumCount === 1 ? "album" : "albums"} ·{" "}
                {fmtCount(summary.trackCount)} tracks in library
              </>
            ) : remoteDetail ? (
              <>Qobuz Artist · {fmtCount(remoteDetail.albums.length)} releases</>
            ) : (
              <>In your library</>
            )}
          </p>
        </div>
        <RadioIconButton
          kind="artist"
          seedId={remoteDetail?.artist.id ? String(remoteDetail.artist.id) : artist}
          label={`Start Artist Radio from ${artist}`}
          onStartRadio={onStartRadio}
          radioLoadingKey={radioLoadingKey}
          variant="circle"
          size="md"
        />
      </div>

      <SmoothReveal open={Boolean(remoteDetail?.artist.biography)}>
        {remoteDetail?.artist.biography && (
          <div className="pt-4">
            <EditorialNote
              text={remoteDetail.artist.biography}
              title={`About ${artist}`}
              targetWords={30}
              className="max-w-3xl"
            />
          </div>
        )}
      </SmoothReveal>

      {errMsg && (
        <div role="alert" className="mt-4 rounded-xl border border-red-500/30 bg-red-950/50 px-4 py-3 text-sm text-red-200">
          {errMsg}
        </div>
      )}
    </>
  );
}

/**
 * Hero artist avatar that keeps showing the current loaded cover while a higher-priority
 * portrait image downloads, then crossfades smoothly instead of flashing blank.
 */
function ArtistAvatar({ artworkUrl, alt, className }: { artworkUrl?: string; alt: string; className?: string }) {
  const nextSrc = resolveArtworkSrc(artworkUrl, "sm");
  const [baseSrc, setBaseSrc] = useState(nextSrc);
  const [incomingLoaded, setIncomingLoaded] = useState(false);

  const isUpgrading = Boolean(nextSrc && baseSrc && nextSrc !== baseSrc);

  useEffect(() => {
    if (!nextSrc) {
      setBaseSrc("");
      setIncomingLoaded(false);
      return;
    }
    if (!baseSrc) {
      setBaseSrc(nextSrc);
      setIncomingLoaded(false);
      return;
    }
    if (nextSrc !== baseSrc) {
      setIncomingLoaded(false);
    }
  }, [nextSrc, baseSrc]);

  useEffect(() => {
    if (!isUpgrading || !incomingLoaded) return;
    const timer = window.setTimeout(() => {
      setBaseSrc(nextSrc);
      setIncomingLoaded(false);
    }, 310);
    return () => window.clearTimeout(timer);
  }, [isUpgrading, incomingLoaded, nextSrc]);

  if (!baseSrc && !nextSrc) {
    return <AlbumArt artworkUrl={undefined} alt={alt} className={className} priority />;
  }

  return (
    <div className={cn("relative overflow-hidden bg-white/[0.05]", className)}>
      {baseSrc && (
        <img
          src={baseSrc}
          alt={alt}
          loading="eager"
          decoding={isArtworkLoaded(baseSrc) ? "sync" : "async"}
          onLoad={() => markArtworkLoaded(baseSrc)}
          className="h-full w-full object-cover"
        />
      )}
      {isUpgrading && (
        <img
          key={nextSrc}
          src={nextSrc}
          alt={alt}
          loading="eager"
          decoding={isArtworkLoaded(nextSrc) ? "sync" : "async"}
          onLoad={() => {
            markArtworkLoaded(nextSrc);
            setIncomingLoaded(true);
          }}
          className={cn(
            "absolute inset-0 h-full w-full object-cover transition-opacity duration-300 ease-out motion-reduce:transition-none",
            incomingLoaded ? "opacity-100" : "opacity-0",
          )}
        />
      )}
    </div>
  );
}
