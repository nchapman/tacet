import { ChevronLeft, ChevronRight } from "lucide-react";
import { type ReactNode, useLayoutEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";

export interface ShelfHeaderProps {
  title: string;
  icon: ReactNode;
  tabs?: ReactNode;
  /** Changing the active filter resets the page without remounting the focused tab. */
  scope?: string;
}

interface PagedShelfProps<T> extends ShelfHeaderProps {
  items: T[];
  fallbackColumns: number;
  /** Return a responsive grid, even for an empty page, so its tracks can be measured. */
  renderPage: (items: T[]) => ReactNode;
}

export function PagedShelf<T>({ title, icon, tabs, scope, items, fallbackColumns, renderPage }: PagedShelfProps<T>) {
  const gridHost = useRef<HTMLDivElement>(null);
  const [columns, setColumns] = useState<number | null>(null);
  const [anchor, setAnchor] = useState(0);
  const lastIndex = Math.max(0, items.length - 1);
  const start = columns === null ? 0 : Math.floor(Math.min(anchor, lastIndex) / columns) * columns;

  useLayoutEffect(() => {
    const grid = gridHost.current?.firstElementChild;
    if (!grid) return;
    function measure() {
      // Browsers resolve the grid's responsive template to one pixel track per column.
      const tracks = window.getComputedStyle(grid!).gridTemplateColumns.trim();
      setColumns(tracks && tracks !== "none" ? tracks.split(/\s+/).length : fallbackColumns);
    }
    measure();
    window.addEventListener("resize", measure);
    const observer = typeof ResizeObserver !== "undefined" ? new ResizeObserver(measure) : null;
    observer?.observe(grid);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", measure);
    };
  }, [fallbackColumns]);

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
        {columns !== null && items.length > columns && (
          <div className="ml-auto flex shrink-0 gap-1">
            {([-1, 1] as const).map(direction => {
              const next = start + direction * columns;
              const disabled = next < 0 || next >= items.length;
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
      <div ref={gridHost} className="@container">
        {/* Measure the empty grid before mounting cards that may fetch detail data. */}
        {renderPage(columns === null ? [] : items.slice(start, start + columns))}
      </div>
    </section>
  );
}
