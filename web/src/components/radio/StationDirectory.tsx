import { useMemo, useState } from "react";
import { ArrowDownAZ, ArrowUpAZ, ListOrdered } from "lucide-react";
import { fmtCount } from "@/api/format";
import type { RadioCollection, RadioFilters } from "@/api/types";
import { Button } from "@/components/ui/button";
import { useRadioDirectory } from "@/hooks/useRadioDirectory";
import { countryName } from "@/lib/radio/location";
import { StationCard, type StationControls } from "./StationCard";

function Filter({ label, values, value, onChange }: {
  label: string; values: string[]; value: string; onChange: (value: string) => void;
}) {
  const display = (option: string) => label === "Country" ? countryName(option) : option.charAt(0).toUpperCase() + option.slice(1);
  return <select className="h-9 min-w-0 cursor-pointer rounded-lg border border-white/[.09] bg-white/[.05] px-2 text-sm text-foreground [color-scheme:dark]"
    aria-label={label} value={value} onChange={e => onChange(e.target.value)}>
    <option value="">All {label === "Country" ? "countries" : `${label.toLowerCase()}s`}</option>
    {value && !values.includes(value) && <option value={value}>{display(value)}</option>}
    {values.map(option => <option key={option} value={option}>{display(option)}</option>)}
  </select>;
}

export function StationDirectory({ filters, collection, controls, scope, genre, filter, setGenre, clear }: {
  filters?: RadioFilters; collection?: RadioCollection; controls: StationControls; scope: string; genre: string; filter: string;
  setGenre: (genre: string) => void; clear: () => void;
}) {
  const [country, setCountry] = useState("");
  const [language, setLanguage] = useState("");
  const [sort, setSort] = useState<"relevance" | "asc" | "desc">("relevance");
  const query = filter.trim();
  const { results, eligible, searching, unavailable } = useRadioDirectory({
    q: query, collection: collection?.id, genre, country, language,
    sort: collection ? undefined : sort,
  });
  const relevance = eligible && sort === "relevance";
  const descending = sort === "desc";
  const page = results.data?.pages.at(-1);
  const options = page?.filters ?? filters;
  const countries = useMemo(() => [...(options?.countries ?? [])]
    .sort((a, b) => countryName(a).localeCompare(countryName(b))), [options?.countries]);
  const stations = results.data?.pages.flatMap(p => p.stations) ?? [];
  const total = page?.total ?? 0;
  const count = stations.length < total ? `${fmtCount(stations.length)} of ${fmtCount(total)}` : fmtCount(total);
  const narrowed = Boolean(genre || country || language || filter);
  function selectFilter(setValue: (value: string) => void, value: string) {
    setValue(value);
    // Stay in the directory if the user clears the search that opened it.
    if (!scope) setGenre(genre);
  }
  function reset() {
    setCountry("");
    setLanguage("");
    clear();
  }
  return (
    <section className="space-y-4">
      {collection && <div>
        <h2 className="text-xl font-semibold tracking-tight">{collection.name}</h2>
        <p className="mt-1 text-sm text-muted-foreground">{collection.description}</p>
      </div>}
      {!collection && <div className="grid grid-cols-2 gap-2 sm:grid-cols-[repeat(3,minmax(0,1fr))_auto]">
        <Filter label="Genre" values={options?.genres ?? []} value={genre} onChange={setGenre} />
        <Filter label="Country" values={countries} value={country} onChange={value => selectFilter(setCountry, value)} />
        <Filter label="Language" values={options?.languages ?? []} value={language} onChange={value => selectFilter(setLanguage, value)} />
        <Button variant="secondary" onClick={() => setSort(relevance ? "asc" : descending ? "relevance" : "desc")}>
          {relevance ? <><ListOrdered className="size-4" />Relevance</> : descending
            ? <><ArrowUpAZ className="size-4" />Z–A</> : <><ArrowDownAZ className="size-4" />A–Z</>}
        </Button>
      </div>}
      <div className="flex items-center justify-between text-xs text-muted-foreground">
        <p role="status">{page ? `${count} ${total === 1 ? "station" : "stations"}` : results.isPending ? "Loading stations…" : null}</p>
        {narrowed && <button className="cursor-pointer py-1 hover:text-white" onClick={reset}>Clear filters</button>}
      </div>
      {searching && <p role="status" className="text-xs text-muted-foreground">Searching Radio Browser…</p>}
      {unavailable && <p role="status" className="text-xs text-muted-foreground">Radio Browser is unavailable. Showing matches from the catalog and your stations.</p>}
      {!collection && [...query].length > 120 && <p className="text-xs text-muted-foreground">Use up to 120 characters to search Radio Browser.</p>}
      {stations.length > 0 ? <ul aria-label="Radio stations" className="grid gap-x-8 gap-y-4 xl:grid-cols-2">
        {stations.map(s => <StationCard key={s.id} station={s} controls={controls} variant="directory" />)}
      </ul> : page && !searching && <p className="py-10 text-center text-sm text-muted-foreground">No stations match your filters.</p>}
      {results.isError && !searching && <div role="alert" className="flex items-center justify-between text-sm text-rose-300">
        Could not load stations.
        <Button variant="outline" size="sm" onClick={() => void (results.isFetchNextPageError ? results.fetchNextPage() : results.refetch())}>Retry</Button>
      </div>}
      {results.hasNextPage && !results.isError && !searching && <Button variant="secondary" className="mx-auto flex"
        disabled={results.isFetching} onClick={() => void results.fetchNextPage()}>{results.isFetchingNextPage ? "Loading…" : "Show more stations"}</Button>}
    </section>
  );
}
