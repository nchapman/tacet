import { useMemo, useState } from "react";
import { ArrowDownAZ, ArrowUpAZ, ListOrdered } from "lucide-react";
import { fmtCount } from "@/api/format";
import { Button } from "@/components/ui/button";
import { useRadioDirectory } from "@/hooks/useRadioDirectory";
import { fold, mergeStations, stationFilters, type Directory } from "@/lib/radio/discovery";
import { StationCard, type StationControls } from "./StationCard";

function Filter({ label, values, value, onChange }: {
  label: string; values: string[]; value: string; onChange: (value: string) => void;
}) {
  return <select className="h-9 min-w-0 cursor-pointer rounded-lg border border-white/[.09] bg-white/[.05] px-2 text-sm text-foreground [color-scheme:dark]"
    aria-label={label} value={value} onChange={e => onChange(e.target.value)}>
    <option value="">All {label === "Country" ? "countries" : `${label.toLowerCase()}s`}</option>
    {value && !values.includes(value) && <option value={value}>{value}</option>}
    {values.map(option => <option key={option} value={option}>{option[0].toUpperCase() + option.slice(1)}</option>)}
  </select>;
}

const batch = 36;

export function StationDirectory({ directory, controls, scope, genre, filter, setGenre, clear }: {
  directory: Directory; controls: StationControls; scope: string; genre: string; filter: string;
  setGenre: (genre: string) => void; clear: () => void;
}) {
  const [country, setCountry] = useState("");
  const [language, setLanguage] = useState("");
  const [limit, setLimit] = useState(batch);
  const [sort, setSort] = useState<"relevance" | "asc" | "desc">("relevance");
  const group = directory.groups.find(g => g.id === scope);
  const query = !scope || scope === "all" ? filter.trim() : "";
  const request = useMemo(() => {
    const length = [...query].length;
    return length >= 2 && length <= 120 ? { query } : null;
  }, [query]);
  const live = useRadioDirectory(request);
  const liveRank = new Map(live.stations.map((s, i) => [s.id, i]));
  const relevance = !!request && sort === "relevance";
  const descending = sort === "desc";
  const source = group?.items ?? mergeStations(directory, [...controls.library.stations, ...live.stations]);
  const options = source === directory.all ? directory : stationFilters(source);
  const terms = fold(filter).trim().split(/\s+/).filter(Boolean);
  const matches = source.filter(s => (!genre || s.sounds.includes(genre)) && (!country || s.country === country)
    && (!language || s.languages.includes(language)) && (liveRank.has(s.id) || s.directoryIds?.some(id => liveRank.has(id)) || terms.every(term => s.search.includes(term))));
  if (!group) matches.sort((a, b) => Number(directory.index.has(b.id)) - Number(directory.index.has(a.id))
    || (relevance ? (liveRank.get(a.id) ?? live.stations.length) - (liveRank.get(b.id) ?? live.stations.length) : 0)
    || (descending ? -1 : 1) * a.name.localeCompare(b.name));
  const narrowed = Boolean(genre || country || language || filter);
  const total = source.length;
  function selectFilter(setValue: (value: string) => void, value: string) {
    setValue(value);
    setLimit(batch);
    // Stay in the directory if the user clears the search that opened it.
    if (!scope) setGenre(genre);
  }
  function reset() {
    setCountry("");
    setLanguage("");
    setLimit(batch);
    clear();
  }
  return (
    <section className="space-y-4">
      {group && <div>
        <h2 className="text-xl font-semibold tracking-tight">{group.name}</h2>
        <p className="mt-1 text-sm text-muted-foreground">{group.note}</p>
      </div>}
      {!group && <div className="grid grid-cols-2 gap-2 sm:grid-cols-[repeat(3,minmax(0,1fr))_auto]">
        <Filter label="Genre" values={options.genres} value={genre} onChange={value => { setGenre(value); setLimit(batch); }} />
        <Filter label="Country" values={options.countries} value={country} onChange={value => selectFilter(setCountry, value)} />
        <Filter label="Language" values={options.languages} value={language} onChange={value => selectFilter(setLanguage, value)} />
        <Button variant="secondary" onClick={() => setSort(relevance ? "asc" : descending ? "relevance" : "desc")}>
          {relevance ? <><ListOrdered className="size-4" />Relevance</> : descending
            ? <><ArrowUpAZ className="size-4" />Z–A</> : <><ArrowDownAZ className="size-4" />A–Z</>}
        </Button>
      </div>}
      <div className="flex items-center justify-between text-xs text-muted-foreground">
        <p role="status">{matches.length === total ? `${fmtCount(total)} ${total === 1 ? "station" : "stations"}` : `${fmtCount(matches.length)} of ${fmtCount(total)} stations`}</p>
        {narrowed && <button className="cursor-pointer py-1 hover:text-white" onClick={reset}>Clear filters</button>}
      </div>
      {live.loading && <p role="status" className="text-xs text-muted-foreground">Searching Radio Browser…</p>}
      {live.failed && <p role="status" className="text-xs text-muted-foreground">Radio Browser is unavailable. Showing matches from the catalog and your stations.</p>}
      {[...query].length > 120 && <p className="text-xs text-muted-foreground">Use up to 120 characters to search Radio Browser.</p>}
      {matches.length ? <ul aria-label="Radio stations" className="grid gap-x-8 gap-y-4 xl:grid-cols-2">
        {matches.slice(0, limit).map(s => <StationCard key={s.id} station={s} controls={controls} variant="directory" />)}
      </ul> : live.loading && !genre && !country && !language ? null : <p className="py-10 text-center text-sm text-muted-foreground">No stations match your filters.</p>}
      {matches.length > limit && <Button variant="secondary" className="mx-auto flex" onClick={() => setLimit(limit + batch)}>Show more stations</Button>}
    </section>
  );
}
