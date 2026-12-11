import { ChevronLeft, ChevronRight } from "lucide-react";
import { type ComponentProps, type ReactNode, useLayoutEffect, useRef, useState } from "react";
import { AlbumGrid } from "@/components/AlbumShelf";
import { Button } from "@/components/ui/button";

interface PagedAlbumShelfProps extends Pick<ComponentProps<typeof AlbumGrid>, "albums" | "onOpenAlbum" | "onPlay"> {
  title: string;
  icon: ReactNode;
  tabs?: ReactNode;
  /** Changing the active filter resets the page without remounting the focused tab. */
  scope?: string;
}

/** A single page at the same responsive card size as the other album grids. */
export function PagedAlbumShelf({ title, icon, tabs, scope, albums, onOpenAlbum, onPlay }: PagedAlbumShelfProps) {
  const gridHost = useRef<HTMLDivElement>(null);
  const [columns, setColumns] = useState(6);
  const [anchor, setAnchor] = useState(0);
  const lastIndex = Math.max(0, albums.length - 1);
  const start = Math.floor(Math.min(anchor, lastIndex) / columns) * columns;

  useLayoutEffect(() => {
    const grid = gridHost.current?.firstElementChild;
    if (!grid) return;
    function measure() {
      // Browsers resolve the grid's responsive template to one pixel track per column.
      const tracks = window.getComputedStyle(grid!).gridTemplateColumns.trim();
      setColumns(tracks && tracks !== "none" ? tracks.split(/\s+/).length : 6);
    }
    measure();
    window.addEventListener("resize", measure);
    return () => window.removeEventListener("resize", measure);
  }, []);

  useLayoutEffect(() => { setAnchor(0); }, [scope]);

  useLayoutEffect(() => {
    setAnchor(index => Math.min(index, lastIndex));
  }, [lastIndex]);

  return (
    <section aria-label={title} className="min-w-0 space-y-4">
      <div className="flex items-center gap-1.5 sm:gap-3">
        <div className="flex min-w-0 max-w-full items-center gap-1 sm:gap-2">
          {icon}
          <h2 className="truncate text-lg font-semibold tracking-tight text-white">{title}</h2>
        </div>
        {tabs}
        {albums.length > columns && (
          <div className="ml-auto flex shrink-0 gap-1">
            {([-1, 1] as const).map(direction => {
              const next = start + direction * columns;
              const disabled = next < 0 || next >= albums.length;
              const Chevron = direction < 0 ? ChevronLeft : ChevronRight;
              return (
                <Button key={direction} type="button" variant="ghost" size="icon-sm"
                  aria-label={`${direction < 0 ? "Previous" : "Next"} page of ${title}`}
                  aria-disabled={disabled}
                  className="size-7 sm:size-8 rounded-full bg-white/[0.06] aria-disabled:cursor-default aria-disabled:opacity-35"
                  onClick={() => { if (!disabled) setAnchor(next); }}>
                  <Chevron aria-hidden="true" className="size-4" />
                </Button>
              );
            })}
          </div>
        )}
      </div>
      <div ref={gridHost}>
        <AlbumGrid albums={albums.slice(start, start + columns)} onOpenAlbum={onOpenAlbum} onPlay={onPlay} />
      </div>
    </section>
  );
}
