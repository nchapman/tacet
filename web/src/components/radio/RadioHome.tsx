import { useEffect, useRef, useState, type ReactNode } from "react";
import { ChevronLeft, ChevronRight, Disc3, Heart, MapPin, Radio, Sparkles } from "lucide-react";
import { useRadioNearby } from "@/hooks/useRadioDirectory";
import { Button } from "@/components/ui/button";
import type { RadioHomeResponse } from "@/api/types";
import { areaName, loadArea, nearbyTitle } from "@/lib/radio/location";
import { collectionMotif, featuredMotifs } from "@/lib/radio/motifs";
import { LocationPicker } from "./LocationPicker";
import { RadioArt } from "./RadioArt";
import { StationCard, type StationControls } from "./StationCard";

interface HomeProps {
  home?: RadioHomeResponse;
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
                if (el.children.length < 2) return;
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

function Personal({ controls }: Pick<HomeProps, "controls">) {
  const { recent, favorites, stations } = controls.library;
  const select = (ids: string[]) => [...new Set(ids.flatMap(id => stations.get(id) ?? []))];
  const saved = select(favorites);
  const history = select(recent);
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

function Sounds({ home, browse }: Pick<HomeProps, "home" | "browse">) {
  const genres = home?.filters.genres ?? [];
  const popularGenres = home?.popularGenres ?? [];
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

export function RadioHome({ home, controls, browse }: HomeProps) {
  const [area, setArea] = useState(loadArea);
  useEffect(() => {
    if (!area?.expires) return;
    const timer = window.setTimeout(() => setArea(loadArea()), area.expires - Date.now() + 100);
    return () => window.clearTimeout(timer);
  }, [area]);
  const { featured = [], collections = [], world = [] } = home ?? {};
  const sleeves = featuredMotifs(featured);
  const regional = useRadioNearby(area);
  const [expanded, setExpanded] = useState(false);
  const pages = regional.data?.pages ?? [];
  const nearby = area ? (expanded ? pages.flatMap(p => p.stations) : pages[0]?.stations ?? []) : world;
  const result = expanded ? pages.at(-1) : pages[0];
  const more = regional.hasNextPage || (!expanded && pages.length > 1);
  function showMore() {
    if (expanded || pages.length === 1) void regional.fetchNextPage();
    setExpanded(true);
  }

  return (
    <div className="radio-home space-y-8 sm:space-y-10">
      <Personal controls={controls} />
      {featured.length > 0 && <Rail title="On the dial" icon={<Sparkles className="text-violet-400" />} variant="features"
        tools={<span className="text-xs text-muted-foreground">·&nbsp; Today’s picks</span>}>
        {featured.map((s, i) => <StationCard motif={sleeves[i]} key={s.id} station={s} controls={controls} variant="poster" />)}
      </Rail>}
      <section>
        <div className="radio-heading flex-wrap">
          <MapPin className="text-emerald-400" /><h2>{area ? nearbyTitle(area, result) : world.length ? "Around the world" : "Explore by location"}</h2>
          <LocationPicker countries={home?.filters.countries ?? []} area={area} onChange={value => { setExpanded(false); setArea(value); }} />
        </div>
        {regional.isLoading && <p role="status" className="mb-4 text-sm text-muted-foreground">Finding stations on Radio Browser…</p>}
        {result?.directoryUnavailable && <p role="status" className="mb-4 text-sm text-muted-foreground">Radio Browser is unavailable. Try again later.</p>}
        {area && result?.level === "none" && !result.directoryUnavailable && <p className="text-sm text-muted-foreground">No stations listed for {areaName(area)} yet.</p>}
        <ul className="radio-local">
          {nearby.map(s => <StationCard key={s.id} station={s} controls={controls} variant="local" />)}
        </ul>
        {regional.isError && <div role="alert" className="flex items-center justify-between text-sm text-rose-300">
          Could not load local stations.
          <Button variant="outline" size="sm" onClick={() => void (regional.isFetchNextPageError ? regional.fetchNextPage() : regional.refetch())}>Retry</Button>
        </div>}
        {area && <div className="mt-4 flex justify-center gap-2">
          {more && !regional.isError && <Button variant="secondary" disabled={regional.isFetching} onClick={showMore}>
            {regional.isFetchingNextPage ? "Loading…" : "See more"}
          </Button>}
          {expanded && pages.length > 1 && <Button variant="secondary" onClick={() => setExpanded(false)}>Show fewer</Button>}
        </div>}
      </section>
      <Sounds home={home} browse={browse} />
      {collections.length > 0 && <Rail title="Collections" icon={<Disc3 className="text-amber-300" />} variant="features">
        {collections.map(c => <li key={c.id}>
          <button onClick={() => browse(c.id)} className="group flex w-full cursor-pointer items-center gap-4 rounded-xl border border-white/[.06] bg-white/[.035] p-3 text-left transition-colors hover:bg-white/[.075]">
            <span className="relative size-16 shrink-0 overflow-hidden rounded-full"><RadioArt motif={collectionMotif(c.id)} /></span>
            <span className="min-w-0 flex-1"><span className="block font-semibold tracking-tight">{c.name}</span>
              <span className="mt-1 block text-xs text-muted-foreground">{c.stationCount} {c.stationCount === 1 ? "station" : "stations"}</span></span>
            <ChevronRight className="size-4 text-muted-foreground group-hover:text-white" />
          </button>
        </li>)}
      </Rail>}
    </div>
  );
}
