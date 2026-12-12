import { useState } from "react";
import { ArrowDownAZ, ArrowUpAZ } from "lucide-react";
import { fmtCount } from "@/api/format";
import { Button } from "@/components/ui/button";
import { fold, type Directory } from "@/lib/radio/discovery";
import { StationCard, type StationControls } from "./StationCard";

function Filter({ label, values, value, onChange }: {
  label: string; values: string[]; value: string; onChange: (value: string) => void;
}) {
  return <select className="h-9 min-w-0 cursor-pointer rounded-lg border border-white/[.09] bg-white/[.05] px-2 text-sm text-foreground [color-scheme:dark]"
    aria-label={label} value={value} onChange={e => onChange(e.target.value)}>
    <option value="">All {label === "Country" ? "countries" : `${label.toLowerCase()}s`}</option>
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
  const [descending, setDescending] = useState(false);
  const group = directory.groups.find(g => g.id === scope);
  const source = group?.items ?? directory.all;
  const terms = fold(filter).trim().split(/\s+/).filter(Boolean);
  const matches = source.filter(s => (!genre || s.sounds.includes(genre)) && (!country || s.country === country)
    && (!language || s.languages.includes(language)) && terms.every(term => s.search.includes(term)));
  if (!group) matches.sort((a, b) => (descending ? -1 : 1) * a.name.localeCompare(b.name));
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
        <Filter label="Genre" values={directory.genres} value={genre} onChange={value => { setGenre(value); setLimit(batch); }} />
        <Filter label="Country" values={directory.countries} value={country} onChange={value => selectFilter(setCountry, value)} />
        <Filter label="Language" values={directory.languages} value={language} onChange={value => selectFilter(setLanguage, value)} />
        <Button variant="secondary" onClick={() => setDescending(!descending)}>
          {descending ? <ArrowUpAZ className="size-4" /> : <ArrowDownAZ className="size-4" />}{descending ? "Z–A" : "A–Z"}
        </Button>
      </div>}
      <div className="flex items-center justify-between text-xs text-muted-foreground">
        <p role="status">{matches.length === total ? `${fmtCount(total)} ${total === 1 ? "station" : "stations"}` : `${fmtCount(matches.length)} of ${fmtCount(total)} stations`}</p>
        {narrowed && <button className="cursor-pointer py-1 hover:text-white" onClick={reset}>Clear filters</button>}
      </div>
      {matches.length ? <ul aria-label="Radio stations" className="grid gap-x-8 gap-y-4 xl:grid-cols-2">
        {matches.slice(0, limit).map(s => <StationCard key={s.id} station={s} controls={controls} variant="directory" />)}
      </ul> : <p className="py-10 text-center text-sm text-muted-foreground">No stations match your filters.</p>}
      {matches.length > limit && <Button variant="secondary" className="mx-auto flex" onClick={() => setLimit(limit + batch)}>Show more stations</Button>}
    </section>
  );
}
