import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { ChevronLeft, ChevronRight, Disc3, Heart, MapPin, Radio, Sparkles } from "lucide-react";
import { Button } from "@/components/ui/button";
import { dailyPicks, selectStations, worldStations, type Directory } from "@/lib/radio/discovery";
import { areaName, loadArea, regionalStations } from "@/lib/radio/location";
import { LocationPicker } from "./LocationPicker";
import { RadioArt } from "./RadioArt";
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
  const saved = selectStations(directory.index, favorites);
  const history = selectStations(directory.index, recent);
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

const leadGenres = ["Jazz", "Ambient", "Soul & funk", "Electronic", "Indie", "Freeform"];

function Sounds({ genres, browse }: { genres: string[]; browse: HomeProps["browse"] }) {
  const [expanded, setExpanded] = useState(false);
  const sorted = [...leadGenres.filter(g => genres.includes(g)), ...genres.filter(g => !leadGenres.includes(g))];
  if (!genres.length) return null;
  return (
    <section>
      <div className="radio-heading">
        <Radio className="text-sky-400" /><h2>Browse by sound</h2>
        {genres.length > 6 && <button className="ml-auto min-h-9 cursor-pointer text-xs text-muted-foreground hover:text-white"
          aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>{expanded ? "Show fewer" : "All genres"}</button>}
      </div>
      <div className="radio-genres">
        {(expanded ? sorted : sorted.slice(0, 6)).map(genre => <button key={genre} onClick={() => browse("all", genre)}>{genre}</button>)}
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

export function RadioHome({ directory, controls, browse }: HomeProps) {
  const [area, setArea] = useState(loadArea);
  useEffect(() => {
    if (!area?.expires) return;
    const timer = window.setTimeout(() => setArea(loadArea()), area.expires - Date.now() + 100);
    return () => window.clearTimeout(timer);
  }, [area]);
  const day = useEditionDay();
  const { index, groups, genres, all } = directory;
  const picks = useMemo(() => dailyPicks(index, day), [index, day]);
  const regional = useMemo(() => area && regionalStations(all, area), [area, all]);
  const nearby = regional?.items.slice(0, 6) ?? worldStations(index, day, picks);
  const start = groups.length ? day * 3 % groups.length : 0;
  const collections = [...groups.slice(start), ...groups.slice(0, start)];

  return (
    <div className="radio-home space-y-8 sm:space-y-10">
      <Personal controls={controls} directory={directory} />
      {picks.length > 0 && <Rail title="On the dial" icon={<Sparkles className="text-violet-400" />} variant="features"
        tools={<span className="text-xs text-muted-foreground">·&nbsp; Today’s picks</span>}>
        {picks.map(s => <StationCard key={s.id} station={s} controls={controls} variant="poster" />)}
      </Rail>}
      <section>
        <div className="radio-heading flex-wrap">
          <MapPin className="text-emerald-400" /><h2>{regional?.title ?? "Around the world"}</h2>
          <LocationPicker stations={all} area={area} onChange={setArea} />
        </div>
        {area && !regional && <p className="mb-4 text-sm text-muted-foreground">No stations listed for {areaName(area)} yet. Try these from further afield.</p>}
        <ul className="radio-local">
          {nearby.map(s => <StationCard key={s.id} station={s} controls={controls} variant="local" />)}
        </ul>
      </section>
      <Sounds genres={genres} browse={browse} />
      {collections.length > 0 && <Rail title="Collections" icon={<Disc3 className="text-amber-300" />} variant="features">
        {collections.map(c => <li key={c.id}>
          <button onClick={() => browse(c.id)} className="group flex w-full cursor-pointer items-center gap-4 rounded-xl border border-white/[.06] bg-white/[.035] p-3 text-left transition-colors hover:bg-white/[.075]">
            <span className="relative size-16 shrink-0 overflow-hidden rounded-full"><RadioArt motif={c.art} /></span>
            <span className="min-w-0 flex-1"><span className="block font-semibold tracking-tight">{c.name}</span>
              <span className="mt-1 block text-xs text-muted-foreground">{c.items.length} {c.items.length === 1 ? "station" : "stations"}</span></span>
            <ChevronRight className="size-4 text-muted-foreground group-hover:text-white" />
          </button>
        </li>)}
      </Rail>}
    </div>
  );
}
