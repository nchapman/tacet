import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, LayoutGrid, Loader2, Search } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { useSearchParams } from "react-router";
import { tacetClient } from "@/api/client";
import type { QueueSource, ZoneSnapshot } from "@/api/types";
import { RadioHome } from "@/components/radio/RadioHome";
import { StationDirectory } from "@/components/radio/StationDirectory";
import type { StationControls } from "@/components/radio/StationCard";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { PageBody, PageHeader } from "@/components/ui/PageHeader";
import { useRadioLibrary } from "@/hooks/useRadioLibrary";
import { queryErrorMessage, queryKeys } from "@/lib/query";
import { buildDirectory } from "@/lib/radio/discovery";

export function RadioView({ activeZone, onPlay }: {
  activeZone: ZoneSnapshot | null;
  onPlay: (source: QueueSource) => Promise<unknown>;
}) {
  const catalog = useQuery({
    queryKey: queryKeys.radio.catalog,
    queryFn: ({ signal }) => tacetClient.getRadioCatalog({ signal }),
  });
  const client = useQueryClient();
  // An offline library read may finish before the new identity index is available.
  useEffect(() => {
    if (catalog.data) void client.invalidateQueries({ queryKey: queryKeys.radio.library });
  }, [catalog.data, client]);
  const directory = useMemo(() => buildDirectory(catalog.data), [catalog.data]);
  const total = directory.all.length;
  const library = useRadioLibrary();
  const [params, setParams] = useSearchParams();
  const [filter, setFilter] = useState("");
  const [pendingId, setPendingId] = useState<string | null>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const requested = params.get("browse") ?? "";
  const group = directory.groups.find(g => g.id === requested);
  // Don't send collection filters to live search while the lineup is loading.
  const scope = requested && catalog.data && !group ? "all" : requested;
  const genre = params.get("genre") ?? "";
  const browsing = !!(scope || filter || genre);

  function navigate(scope: string, genre = "", replace = false) {
    const next = new URLSearchParams(params);
    if (scope) next.set("browse", scope); else next.delete("browse");
    if (genre) next.set("genre", genre); else next.delete("genre");
    setParams(next, { replace });
    if (!replace) setFilter("");
    if (scrollRef.current) scrollRef.current.scrollTop = 0;
  }
  const buffering = activeZone?.state === "buffering";
  const controls: StationControls = {
    library, disabled: !activeZone || pendingId !== null, pendingId, buffering,
    playingId: (buffering || activeZone?.state === "playing") && activeZone?.currentTrack?.id.startsWith("radio:")
      ? activeZone.currentTrack.id.slice(6) : undefined,
    async play(stationId) {
      setPendingId(stationId);
      try { await onPlay({ type: "radio", stationId }); }
      finally { setPendingId(null); }
    },
  };

  return (
    <div className="flex h-full min-h-0 flex-col">
      <PageHeader variant="scroll" className="py-3">
        <div className="mx-auto flex w-full max-w-7xl flex-wrap items-center gap-3">
          <h1 className="mr-auto text-xl font-bold tracking-tight text-white sm:text-2xl">Radio</h1>
          <div className="relative order-last w-full sm:order-none sm:w-72">
            <Search className="pointer-events-none absolute top-2.5 left-3 size-4 text-muted-foreground" />
            <Input type="search" aria-label="Filter stations" placeholder={group ? `Search ${group.name}` : "Search stations"}
              value={filter} className="pl-9" onChange={e => {
                setFilter(e.target.value);
                if (scrollRef.current) scrollRef.current.scrollTop = 0;
              }} />
          </div>
          {browsing ? <Button variant="secondary" onClick={() => navigate("")}><ArrowLeft className="size-4" />Radio home</Button>
            : <Button variant="secondary" onClick={() => navigate("all")}><LayoutGrid className="size-4" />All stations</Button>}
        </div>
      </PageHeader>
      <PageBody scrollRef={scrollRef}>
        <div className="mx-auto max-w-7xl space-y-4 px-4 pt-3 sm:px-8">
          {catalog.isPending && <p role="status" className="flex items-center justify-center gap-2 py-12 text-sm text-muted-foreground">
            <Loader2 className="size-4 animate-spin" /> Loading radio catalog…
          </p>}
          {catalog.isError && <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-red-500/30 bg-red-950/50 px-4 py-3 text-sm text-red-200">
            <div role="alert" className="min-w-0 break-words">
              <p>{catalog.data ? "Could not refresh the radio catalog." : "Could not load the radio catalog."}</p>
              <p className="text-xs">{queryErrorMessage(catalog.error)}</p>
            </div>
            <Button variant="outline" size="sm" disabled={catalog.isFetching} onClick={() => void catalog.refetch()}>Retry</Button>
          </div>}
          {catalog.data && !total && <p className="py-10 text-center text-sm text-muted-foreground">No stations are available in the catalog.</p>}
          {!activeZone && <p className="text-xs text-muted-foreground">Choose a playback device in the player bar to play a station.</p>}
          {library.error && <div role="alert" className="flex items-center justify-between gap-3 text-sm text-rose-300">
            {library.errorStationId ? "Could not update radio favorites. Please try again." : "Could not load your stations."}
            {!library.errorStationId && <Button variant="outline" size="sm" onClick={() => void library.refetch()}>Retry</Button>}
          </div>}
          {browsing ? <StationDirectory key={scope || "all"} directory={directory} controls={controls} scope={scope} filter={filter} genre={genre}
            setGenre={value => navigate(scope || "all", value, true)} clear={() => { setFilter(""); navigate(scope || "all", "", true); }} />
            : <RadioHome directory={directory} controls={controls} browse={navigate} />}
          <div className="mt-10 flex items-center justify-between border-t border-white/[.07] pt-5 text-xs text-muted-foreground">
            <a href="https://github.com/nchapman/tacet-radio" target="_blank" rel="noopener noreferrer" className="hover:text-white">Catalog by tacet-radio</a>
            {!browsing && total > 0 && <button className="cursor-pointer hover:text-white" onClick={() => navigate("all")}>Browse {total} stations</button>}
          </div>
        </div>
      </PageBody>
    </div>
  );
}
