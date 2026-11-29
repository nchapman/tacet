import type { ReactNode } from "react";
import type { Album, QueueSource } from "@/api/types";
import { AlbumCard } from "@/components/AlbumCard";
import { cn } from "@/lib/utils";

export const ALBUM_GRID_CLASS =
  "grid grid-cols-2 sm:grid-cols-3 md:grid-cols-4 xl:grid-cols-6 gap-x-5 gap-y-7";

interface AlbumGridProps {
  albums: Album[];
  showInLibraryBadge?: boolean;
  dimmed?: boolean;
  onOpenAlbum: (album: Album) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
  className?: string;
}

/** Responsive 2→6 column grid of `AlbumCard`s shared across Home, Discover, and Heavy Rotation. */
export function AlbumGrid({
  albums,
  showInLibraryBadge,
  dimmed,
  onOpenAlbum,
  onPlay,
  className,
}: AlbumGridProps) {
  return (
    <div
      className={cn(
        ALBUM_GRID_CLASS,
        dimmed && "transition-opacity duration-200 opacity-60",
        className,
      )}
    >
      {albums.map((alb) => (
        <AlbumCard
          key={alb.id}
          album={alb}
          showInLibraryBadge={showInLibraryBadge}
          onOpen={onOpenAlbum}
          onPlay={onPlay}
        />
      ))}
    </div>
  );
}

export function AlbumGridSkeleton({ count = 12, className }: { count?: number; className?: string }) {
  return (
    <div className={cn(ALBUM_GRID_CLASS, className)}>
      {Array.from({ length: count }).map((_, i) => (
        <div key={i} className="space-y-2.5 animate-pulse">
          <div className="aspect-square w-full rounded-lg bg-white/[0.06]" />
          <div className="h-3.5 w-3/4 rounded bg-white/[0.06]" />
          <div className="h-3 w-1/2 rounded bg-white/[0.04]" />
        </div>
      ))}
    </div>
  );
}

interface AlbumShelfProps {
  icon?: ReactNode;
  title: string;
  subtitle?: string;
  action?: ReactNode;
  albums: Album[];
  showInLibraryBadge?: boolean;
  onOpenAlbum: (album: Album) => void;
  onPlay: (source: QueueSource, startIndex?: number) => void;
}

/** Titled section containing an `AlbumGrid` and an optional right-aligned link/action. */
export function AlbumShelf({
  icon,
  title,
  subtitle,
  action,
  albums,
  showInLibraryBadge,
  onOpenAlbum,
  onPlay,
}: AlbumShelfProps) {
  return (
    <section aria-label={title} className="space-y-4">
      <div className={cn("flex justify-between gap-4", subtitle ? "items-end" : "items-center")}>
        <div className="min-w-0">
          <div className="flex items-center gap-2">
            {icon}
            <h2 className="text-lg font-semibold tracking-tight text-white">{title}</h2>
          </div>
          {subtitle && <p className="mt-0.5 text-xs text-muted-foreground truncate">{subtitle}</p>}
        </div>
        {action}
      </div>

      <AlbumGrid
        albums={albums}
        showInLibraryBadge={showInLibraryBadge}
        onOpenAlbum={onOpenAlbum}
        onPlay={onPlay}
      />
    </section>
  );
}
