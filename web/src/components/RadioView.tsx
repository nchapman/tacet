import { useQuery } from "@tanstack/react-query";
import { ExternalLink, Loader2, Play, Radio } from "lucide-react";
import { useMemo, useRef, useState } from "react";
import { tacetClient } from "@/api/client";
import { fmtCount } from "@/api/format";
import type { QueueSource, RadioCatalogStation, ZoneSnapshot } from "@/api/types";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { PageBody, PageHeader } from "@/components/ui/PageHeader";
import { queryErrorMessage, queryKeys } from "@/lib/query";

function homepageHref(homepage: string | null): string | undefined {
  if (!homepage || !/^https?:\/\//i.test(homepage.trim())) return undefined;
  try {
    const url = new URL(homepage);
    if ((url.protocol === "http:" || url.protocol === "https:") && !url.username && !url.password) {
      return url.href;
    }
  } catch {
    return undefined;
  }
}

function StationRow({ station, playback, pending, disabled, onPlay }: {
  station: RadioCatalogStation;
  playback: "Playing" | "Buffering…" | undefined;
  pending: boolean;
  disabled: boolean;
  onPlay: () => void;
}) {
  const homepage = homepageHref(station.homepage);
  const metadata = [station.genre, station.radiobrowser?.country].filter(Boolean).join(" · ");
  return (
    <li className="flex min-w-0 items-center gap-3 rounded-lg border border-white/[0.07] bg-white/[0.03] px-3 py-2.5">
      <span className="flex size-8 shrink-0 items-center justify-center rounded-md bg-white/[0.06] text-muted-foreground">
        <Radio className="size-4" aria-hidden="true" />
      </span>
      <div className="min-w-0 flex-1">
        <div className="break-words text-sm font-medium text-foreground">{station.name}</div>
        {metadata && <div className="break-words text-xs text-muted-foreground">{metadata}</div>}
        {playback && <div className="text-xs text-primary">{playback}</div>}
      </div>
      <Button
        type="button"
        variant="secondary"
        size="sm"
        className="shrink-0"
        disabled={disabled || Boolean(playback)}
        aria-label={pending ? `Starting ${station.name}…` : `Play ${station.name}`}
        onClick={onPlay}
      >
        {pending ? <Loader2 className="size-3.5 animate-spin" aria-hidden="true" /> : <Play className="size-3.5 fill-current" aria-hidden="true" />}
        {pending ? "Starting…" : "Play"}
      </Button>
      {homepage && (
        <Button asChild variant="ghost" size="icon-sm" className="shrink-0">
          <a href={homepage} target="_blank" rel="noopener noreferrer" aria-label={`${station.name} website`} title="Station website">
            <ExternalLink className="size-3.5" aria-hidden="true" />
          </a>
        </Button>
      )}
    </li>
  );
}

export function RadioView({ activeZone, onPlay }: {
  activeZone: ZoneSnapshot | null;
  onPlay: (source: QueueSource) => Promise<unknown>;
}) {
  const catalogQuery = useQuery({
    queryKey: queryKeys.radio.catalog,
    queryFn: ({ signal }) => tacetClient.getRadioCatalog({ signal }),
  });
  const [filter, setFilter] = useState("");
  const [genre, setGenre] = useState("");
  const [pendingStationId, setPendingStationId] = useState<string | null>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const catalog = catalogQuery.data;
  const genres = useMemo(() => {
    const values = new Set<string>();
    for (const station of catalog?.stations ?? []) {
      if (station.genre) values.add(station.genre);
    }
    return [...values].sort((a, b) => a.localeCompare(b));
  }, [catalog]);
  const stations = useMemo(() => {
    const terms = filter.trim().toLowerCase().split(/\s+/).filter(Boolean);
    return catalog?.stations.filter((station) => {
      if (genre && station.genre !== genre) return false;
      const text = [station.name, station.genre, station.radiobrowser?.country, station.radiobrowser?.language]
        .join(" ").toLowerCase();
      return terms.every((term) => text.includes(term));
    }) ?? [];
  }, [catalog, filter, genre]);
  const total = catalog?.stations.length ?? 0;
  const playback = activeZone?.state === "playing" ? "Playing" : activeZone?.state === "buffering" ? "Buffering…" : undefined;

  async function playStation(stationId: string) {
    setPendingStationId(stationId);
    try {
      await onPlay({ type: "radio", stationId });
    } finally {
      setPendingStationId(null);
    }
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      <PageHeader>
        <div className="mx-auto flex w-full max-w-7xl items-center justify-between gap-3">
          <h1 className="text-xl font-bold tracking-tight text-white sm:text-2xl">Radio</h1>
          <a
            href="https://github.com/nchapman/tacet-radio"
            target="_blank"
            rel="noopener noreferrer"
            className="text-xs text-muted-foreground underline underline-offset-2 hover:text-foreground"
          >
            Catalog by tacet-radio
          </a>
        </div>
      </PageHeader>

      {total > 0 && (
        <div className="mx-auto w-full max-w-7xl shrink-0 space-y-2 px-4 pt-4 pb-2 sm:px-8">
          <div className="grid gap-2 sm:grid-cols-[minmax(0,1fr)_minmax(0,16rem)]">
            <Input
              type="search"
              aria-label="Filter stations"
              placeholder="Filter by name, genre, country, or language"
              value={filter}
              onChange={(event) => {
                setFilter(event.target.value);
                if (scrollRef.current) scrollRef.current.scrollTop = 0;
              }}
            />
            {genres.length > 0 && (
              <select
                aria-label="Genre"
                value={genre}
                onChange={(event) => {
                  setGenre(event.target.value);
                  if (scrollRef.current) scrollRef.current.scrollTop = 0;
                }}
                className="h-9 w-full min-w-0 rounded-lg border border-white/[0.09] bg-white/[0.05] px-3 text-sm text-foreground [color-scheme:dark]"
              >
                <option value="">All genres</option>
                {genres.map((value) => <option key={value}>{value}</option>)}
              </select>
            )}
          </div>
          <p role="status" className="text-xs text-muted-foreground">
            {stations.length === total
              ? `${fmtCount(total)} ${total === 1 ? "station" : "stations"}`
              : `${fmtCount(stations.length)} of ${fmtCount(total)} stations`}
          </p>
          {!activeZone && (
            <p className="text-xs text-muted-foreground">Choose a playback device in the player bar to play a station.</p>
          )}
        </div>
      )}

      <PageBody scrollRef={scrollRef}>
        <div className="mx-auto max-w-7xl space-y-3 px-4 pt-2 sm:px-8">
          {catalogQuery.isPending && (
            <p role="status" className="flex items-center justify-center gap-2 py-12 text-sm text-muted-foreground">
              <Loader2 className="size-4 animate-spin" aria-hidden="true" /> Loading radio catalog…
            </p>
          )}
          {catalogQuery.isError && (
            <div className="mt-2 flex flex-wrap items-center justify-between gap-3 rounded-xl border border-red-500/30 bg-red-950/50 px-4 py-3 text-sm text-red-200">
              <div role="alert" className="min-w-0 break-words">
                <p>{catalog ? "Could not refresh the radio catalog." : "Could not load the radio catalog."}</p>
                <p className="text-xs">{queryErrorMessage(catalogQuery.error)}</p>
              </div>
              <Button type="button" variant="outline" size="sm" disabled={catalogQuery.isFetching} onClick={() => void catalogQuery.refetch()}>
                Retry
              </Button>
            </div>
          )}
          {catalog && (stations.length > 0 ? (
            <ul role="list" aria-label="Radio stations" className="grid gap-2 xl:grid-cols-2">
              {stations.map((station) => (
                <StationRow
                  key={station.id}
                  station={station}
                  playback={activeZone?.currentTrack?.id === `radio:${station.id}` ? playback : undefined}
                  pending={pendingStationId === station.id}
                  disabled={!activeZone || pendingStationId !== null}
                  onPlay={() => void playStation(station.id)}
                />
              ))}
            </ul>
          ) : (
            <div className="rounded-xl border border-dashed border-white/10 px-4 py-10 text-center text-sm text-muted-foreground">
              <p>{total === 0 ? "No stations are available in the catalog." : "No stations match your filters."}</p>
              {total > 0 && (
                <Button type="button" variant="outline" size="sm" className="mt-3" onClick={() => { setFilter(""); setGenre(""); }}>
                  Clear filters
                </Button>
              )}
            </div>
          ))}
        </div>
      </PageBody>
    </div>
  );
}
