import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { ChevronLeft, ChevronRight, Disc3, Heart, MapPin, Radio, Sparkles } from "lucide-react";
import { useRadioDirectory } from "@/hooks/useRadioDirectory";
import { Button } from "@/components/ui/button";
import { dailyStations, mergeStations, selectStations, type Directory, type Station } from "@/lib/radio/discovery";
import { areaName, loadArea, nearbyKm, regionalStations, type Area } from "@/lib/radio/location";
import { LocationPicker } from "./LocationPicker";
import { motifs, RadioArt } from "./RadioArt";
import { StationCard, type StationControls } from "./StationCard";

interface HomeProps {
  directory: Directory;
  controls: StationControls;
  browse: (scope: string, genre?: string) => void;
}

// Native scroll snapping keeps the next sleeve visible on touch screens.
function Rail({ title, icon, tools, variant, children }: {
  title: string; icon: ReactNode; tools?: ReactNode; variant: string; children: ReactNode;
}) {
  const ref = useRef<HTMLUListElement>(null);
  const [edges, setEdges] = useState({ left: false, right: false });
  useEffect(() => {
    const el = ref.current!;
    function measure() {
      const left = el.scrollLeft > 1;
      const right = el.scrollWidth - el.clientWidth - el.scrollLeft > 1;
      setEdges(old => old.left === left && old.right === right ? old : { left, right });
    }
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    el.addEventListener("scroll", measure);
    return () => { observer.disconnect(); el.removeEventListener("scroll", measure); };
  }, [variant, children]);
  return (
    <section aria-label={title}>
      <div className="radio-heading">
        {icon}<h2>{title}</h2>{tools}
        {(edges.left || edges.right) && <div className="ml-auto flex shrink-0 gap-1">
          {([-1, 1] as const).map(delta => {
            const Icon = delta === 1 ? ChevronRight : ChevronLeft;
            return <Button key={delta} variant="ghost" size="icon-sm" className="size-7 bg-white/[.06] sm:size-8"
              aria-label={`${delta === 1 ? "Next" : "Previous"} page of ${title}`} disabled={delta === 1 ? !edges.right : !edges.left}
              onClick={() => {
                const el = ref.current!;
                const step = el.children[1].getBoundingClientRect().left - el.children[0].getBoundingClientRect().left;
                el.scrollBy({ left: delta * step * Math.max(1, Math.round(el.clientWidth / step)), behavior: "smooth" });
              }}><Icon className="size-4" /></Button>;
          })}
        </div>}
      </div>
      <ul ref={ref} className={`radio-rail ${variant}`}>{children}</ul>
    </section>
  );
}

function Personal({ controls, directory }: Pick<HomeProps, "controls" | "directory">) {
  const { recent, favorites } = controls.library;
  const index = new Map<string, Station>();
  for (const station of mergeStations(directory, controls.library.stations)) {
    index.set(station.id, station);
    for (const id of station.directoryIds ?? []) index.set(id, station);
  }
  const saved = selectStations(index, favorites);
  const history = selectStations(index, recent);
  const [showRecent, setShowRecent] = useState(false);
  const isRecent = history.length > 0 && (showRecent || saved.length === 0);
  if (!saved.length && !history.length) return null;
  return (
    <Rail title="Your stations" icon={<Heart className="text-rose-300" />} variant="presets"
      tools={<div className="radio-tabs">
        <button disabled={!saved.length} aria-pressed={!isRecent} onClick={() => setShowRecent(false)}>Favorites</button>
        <button disabled={!history.length} aria-pressed={isRecent} onClick={() => setShowRecent(true)}>Recent</button>
      </div>}>
      {(isRecent ? history : saved).map(s => <StationCard key={s.id} station={s} variant="preset" controls={controls} />)}
    </Rail>
  );
}

function Sounds({ directory: { genres, popularGenres }, browse }: Pick<HomeProps, "directory" | "browse">) {
  const [expanded, setExpanded] = useState(false);
  if (!genres.length) return null;
  return (
    <section>
      <div className="radio-heading">
        <Radio className="text-sky-400" /><h2>Browse by sound</h2>
        {genres.length > popularGenres.length && <button className="ml-auto min-h-9 cursor-pointer text-xs text-muted-foreground hover:text-white"
          aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>{expanded ? "Show fewer" : "All genres"}</button>}
      </div>
      <div className="radio-genres">
        {(expanded ? genres : popularGenres).map(genre => <button key={genre} onClick={() => browse("all", genre)}>{genre}</button>)}
      </div>
    </section>
  );
}

function useEditionDay() {
  const [day, setDay] = useState(() => Math.floor(Date.now() / 86400000));
  useEffect(() => {
    const timer = window.setTimeout(() => setDay(Math.floor(Date.now() / 86400000)), (day + 1) * 86400000 - Date.now() + 100);
    return () => clearTimeout(timer);
  }, [day]);
  return day;
}

function useRegionalStations(directory: Directory, area: Area | null) {
  const coordinates = useMemo(() => area?.center ? {
    lat: area.center.lat, lon: area.center.lon, radiusKm: nearbyKm,
  } : null, [area]);
  const near = useRadioDirectory(coordinates);
  const local = useMemo(() => area && regionalStations(mergeStations(directory, near.stations), area),
    [directory, area, near.stations]);

  // Only widen an empty shelf. Even one station is enough to stop here.
  const tryRegion = !near.loading && !near.failed && local?.level !== "nearby";
  const regionRequest = useMemo(() => tryRegion && area?.countryCode && area.region
    ? { country: area.countryCode, region: area.region } : null, [tryRegion, area]);
  const region = useRadioDirectory(regionRequest);
  const regional = useMemo(() => area && region.stations.length
    ? regionalStations(mergeStations(directory, region.stations), area) : local, [directory, area, region.stations, local]);

  const tryCountry = tryRegion && !region.loading && !region.failed && (!regional || regional.level === "country");
  const countryRequest = useMemo(() => tryCountry && area?.countryCode ? { country: area.countryCode } : null, [tryCountry, area]);
  const country = useRadioDirectory(countryRequest);
  const result = useMemo(() => area && country.stations.length
    ? regionalStations(mergeStations(directory, country.stations), area) : regional, [directory, area, country.stations, regional]);
  return {
    result,
    loading: near.loading || region.loading || country.loading,
    failed: near.failed || region.failed || country.failed,
  };
}

export function RadioHome({ directory, controls, browse }: HomeProps) {
  const [area, setArea] = useState(loadArea);
  useEffect(() => {
    if (!area?.expires) return;
    const timer = window.setTimeout(() => setArea(loadArea()), area.expires - Date.now() + 100);
    return () => window.clearTimeout(timer);
  }, [area]);
  const day = useEditionDay();
  const { featured, groups, all } = directory;
  // Keep small catalogs on the world shelf rather than moving every station into posters.
  const picks = useMemo(() => featured.length || all.length <= 3 ? featured : dailyStations(all, day, 3), [featured, all, day]);
  const { result: regional, loading, failed } = useRegionalStations(directory, area);
  const [expanded, setExpanded] = useState(false);
  const nearby = regional?.items ?? (area ? [] : dailyStations(all, day, 6, picks));

  return (
    <div className="radio-home space-y-8 sm:space-y-10">
      <Personal controls={controls} directory={directory} />
      {picks.length > 0 && <Rail title="On the dial" icon={<Sparkles className="text-violet-400" />} variant="features"
        tools={<span className="text-xs text-muted-foreground">·&nbsp; Today’s picks</span>}>
        {picks.map((s, i) => <StationCard motif={motifs[i % motifs.length]} key={s.id} station={s} controls={controls} variant="poster" />)}
      </Rail>}
      <section>
        <div className="radio-heading flex-wrap">
          <MapPin className="text-emerald-400" /><h2>{regional?.title ?? (area ? areaName(area) : nearby.length ? "Around the world" : "Explore by location")}</h2>
          <LocationPicker stations={all} area={area} onChange={value => { setExpanded(false); setArea(value); }} />
        </div>
        {loading && <p role="status" className="mb-4 text-sm text-muted-foreground">Finding stations on Radio Browser…</p>}
        {failed && <p role="status" className="mb-4 text-sm text-muted-foreground">Radio Browser is unavailable. Try again later.</p>}
        {area && !regional && !loading && !failed && <p className="text-sm text-muted-foreground">No stations listed for {areaName(area)} yet.</p>}
        <ul className="radio-local">
          {nearby.slice(0, expanded ? undefined : 6).map(s => <StationCard key={s.id} station={s} controls={controls} variant="local" />)}
        </ul>
        {nearby.length > 6 && <Button variant="secondary" className="mx-auto mt-4 flex" aria-expanded={expanded}
          onClick={() => setExpanded(!expanded)}>{expanded ? "Show fewer" : "See more"}</Button>}
      </section>
      <Sounds directory={directory} browse={browse} />
      {groups.length > 0 && <Rail title="Collections" icon={<Disc3 className="text-amber-300" />} variant="features">
        {groups.map((c, i) => <li key={c.id}>
          <button onClick={() => browse(c.id)} className="group flex w-full cursor-pointer items-center gap-4 rounded-xl border border-white/[.06] bg-white/[.035] p-3 text-left transition-colors hover:bg-white/[.075]">
            <span className="relative size-16 shrink-0 overflow-hidden rounded-full"><RadioArt motif={motifs[i % motifs.length]} /></span>
            <span className="min-w-0 flex-1"><span className="block font-semibold tracking-tight">{c.name}</span>
              <span className="mt-1 block text-xs text-muted-foreground">{c.items.length} {c.items.length === 1 ? "station" : "stations"}</span></span>
            <ChevronRight className="size-4 text-muted-foreground group-hover:text-white" />
          </button>
        </li>)}
      </Rail>}
    </div>
  );
}
