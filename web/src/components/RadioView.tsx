import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, LayoutGrid, Loader2, Search } from "lucide-react";
import { useEffect, useRef, useState } from "react";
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
import { radioStationId } from "@/lib/internetRadio";
import { queryErrorMessage, queryKeys } from "@/lib/query";

function useEditionDay() {
  const [day, setDay] = useState(() => Math.floor(Date.now() / 86400000));
  useEffect(() => {
    const timer = window.setTimeout(() => setDay(Math.floor(Date.now() / 86400000)), (day + 1) * 86400000 - Date.now() + 100);
    return () => clearTimeout(timer);
  }, [day]);
  return day;
}

export function RadioView({ activeZone, onPlay }: {
  activeZone: ZoneSnapshot | null;
  onPlay: (source: QueueSource) => Promise<unknown>;
}) {
  const day = useEditionDay();
  const home = useQuery({
    queryKey: queryKeys.radio.home(day),
    queryFn: ({ signal }) => tacetClient.getRadioHome({ signal }),
  });
  const client = useQueryClient();
  // A library request started before /home warmed the station metadata may
  // still be in flight. Replace it rather than reusing its incomplete snapshot.
  useEffect(() => {
    if (!home.dataUpdatedAt) return;
    const queryKey = queryKeys.radio.library;
    void client.cancelQueries({ queryKey, fetchStatus: "fetching" }).then(() => client.invalidateQueries({ queryKey }));
  }, [home.dataUpdatedAt, client]);
  const total = home.data?.stationCount ?? 0;
  const library = useRadioLibrary();
  // A successful page can contain only saved/live stations during an outage.
  // Refresh it on recovery or when the server's saved directory set changes.
  const previous = useRef<{ home: number; directory?: string } | null>(null);
  useEffect(() => {
    const before = previous.current;
    const directory = library.directoryMembership;
    if (home.isPending) return;
    const updated = home.isError ? 0 : home.dataUpdatedAt;
    previous.current = { home: updated, directory };
    if (!before) return;
    const refreshed = updated > 0 && before.home !== updated;
    const savedChanged = before.directory !== undefined && directory !== undefined && before.directory !== directory;
    if (refreshed || savedChanged) void client.invalidateQueries({ queryKey: queryKeys.radio.discovery });
  }, [client, home.dataUpdatedAt, home.isError, home.isPending, library.directoryMembership]);
  const [params, setParams] = useSearchParams();
  const [search, setSearch] = useState({ scope: "", value: "" });
  const [pendingId, setPendingId] = useState<string | null>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const requested = params.get("browse") ?? "";
  const group = home.data?.collections.find(g => g.id === requested);
  // History navigation and a refresh that drops the active collection must
  // never turn a private collection filter into a public directory search.
  const searchScope = home.data && !group ? "all" : requested || "all";
  const filter = search.scope === searchScope ? search.value : "";
  // Don't send collection filters to live search while the lineup is loading.
  const waitingForCollection = requested && requested !== "all" && (!home.data || home.isFetching);
  const scope = requested && !group ? "all" : requested;
  const genre = params.get("genre") ?? "";
  const browsing = !!(scope || filter || genre);

  function navigate(scope: string, genre = "", replace = false, value = "") {
    const next = new URLSearchParams(params);
    if (scope) next.set("browse", scope); else next.delete("browse");
    if (genre) next.set("genre", genre); else next.delete("genre");
    setParams(next, { replace });
    setSearch({ scope: scope || "all", value });
    if (scrollRef.current) scrollRef.current.scrollTop = 0;
  }
  const buffering = activeZone?.state === "buffering";
  const controls: StationControls = {
    library, disabled: !activeZone || pendingId !== null, pendingId, buffering,
    playingId: buffering || activeZone?.state === "playing" ? radioStationId(activeZone?.currentTrack) : undefined,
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
                setSearch({ scope: searchScope, value: [...e.target.value].slice(0, 512).join("") });
                if (scrollRef.current) scrollRef.current.scrollTop = 0;
              }} />
          </div>
          {browsing ? <Button variant="secondary" onClick={() => navigate("")}><ArrowLeft className="size-4" />Radio home</Button>
            : <Button variant="secondary" onClick={() => navigate("all")}><LayoutGrid className="size-4" />All stations</Button>}
        </div>
      </PageHeader>
      <PageBody scrollRef={scrollRef}>
        <div className="mx-auto max-w-7xl space-y-4 px-4 pt-3 sm:px-8">
          {home.isPending && <p role="status" className="flex items-center justify-center gap-2 py-12 text-sm text-muted-foreground">
            <Loader2 className="size-4 animate-spin" /> Loading radio catalog…
          </p>}
          {home.isError && <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-red-500/30 bg-red-950/50 px-4 py-3 text-sm text-red-200">
            <div role="alert" className="min-w-0 break-words">
              <p>{home.data ? "Could not refresh the radio catalog." : "Could not load the radio catalog."}</p>
              <p className="text-xs">{queryErrorMessage(home.error)}</p>
            </div>
            <Button variant="outline" size="sm" disabled={home.isFetching} onClick={() => void home.refetch()}>Retry</Button>
          </div>}
          {home.data && !total && <p className="py-10 text-center text-sm text-muted-foreground">No stations are available in the catalog.</p>}
          {!activeZone && <p className="text-xs text-muted-foreground">Choose a playback device in the player bar to play a station.</p>}
          {library.error && <div role="alert" className="flex items-center justify-between gap-3 text-sm text-rose-300">
            {library.errorStationId ? "Could not update radio favorites. Please try again." : "Could not load your stations."}
            {!library.errorStationId && <Button variant="outline" size="sm" onClick={() => void library.refetch()}>Retry</Button>}
          </div>}
          {browsing ? !waitingForCollection && <StationDirectory key={scope || "all"} filters={home.data?.filters} collection={group} controls={controls} scope={scope} filter={filter} genre={genre}
            setGenre={value => navigate(scope || "all", value, true, filter)} clear={() => navigate(scope || "all", "", true)} />
            : <RadioHome home={home.data} controls={controls} browse={navigate} />}
          <div className="mt-10 flex flex-wrap items-center justify-between gap-3 border-t border-white/[.07] pt-5 text-xs text-muted-foreground">
            <p>
              <a href="https://github.com/nchapman/tacet-radio" target="_blank" rel="noopener noreferrer" className="hover:text-white">Tacet Radio</a>
              {" © 2026 Nick Chapman · "}
              <a href="https://creativecommons.org/licenses/by/4.0/" target="_blank" rel="noopener noreferrer" className="hover:text-white">CC BY 4.0</a>
              {" · Station data from "}
              <a href="https://www.radio-browser.info/" target="_blank" rel="noopener noreferrer" className="hover:text-white">Radio Browser</a>
            </p>
            {!browsing && total > 0 && <button className="cursor-pointer hover:text-white" onClick={() => navigate("all")}>Browse {total} stations</button>}
          </div>
        </div>
      </PageBody>
    </div>
  );
}
