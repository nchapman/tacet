import { useEffect, useMemo, useRef, useState } from "react";
import { ChevronRight, LocateFixed, MapPin } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogTitle, DialogTrigger } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { areaName, areaOptions, locateByIp, saveArea, type Area } from "@/lib/radio/location";

function fold(value: string) {
  return value.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
}

export function LocationPicker({ countries, area, onChange }: {
  countries: string[];
  area: Area | null;
  onChange: (area: Area | null) => void;
}) {
  const [open, setOpen] = useState(false);
  const [filter, setFilter] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  const request = useRef<AbortController | null>(null);
  useEffect(() => () => request.current?.abort(), []);
  const options = useMemo(() => areaOptions(countries), [countries]);
  const terms = fold(filter).split(/[,\s]+/).filter(Boolean);
  const matches = options.filter(([name]) => terms.every(t => fold(name).includes(t)));

  function reset() {
    request.current?.abort();
    request.current = null;
    setBusy(false);
    setError(false);
    setFilter("");
  }
  function choose(value: Area | null) {
    reset();
    saveArea(value);
    onChange(value);
    setOpen(false);
  }
  async function locate() {
    if (request.current) return;
    const controller = new AbortController();
    request.current = controller;
    setBusy(true);
    setError(false);
    const timer = window.setTimeout(() => controller.abort(), 7000);
    try {
      const estimate = await locateByIp(controller.signal);
      if (request.current === controller) choose(estimate);
    } catch {
      if (request.current === controller) {
        request.current = null;
        setBusy(false);
        setError(true);
      }
    } finally { window.clearTimeout(timer); }
  }

  return (
    <Dialog open={open} onOpenChange={value => { if (!value) reset(); setOpen(value); }}>
      <DialogTrigger className="ml-auto flex min-h-9 shrink-0 cursor-pointer items-center gap-1 text-xs text-muted-foreground hover:text-white">
        {area ? "Change location" : "Find local stations"}<ChevronRight className="size-3.5" />
      </DialogTrigger>
      <DialogContent className="flex max-h-[85dvh] flex-col gap-4 overflow-y-auto">
        <div className="space-y-1 pr-6">
          <DialogTitle>Explore by location</DialogTitle>
          <DialogDescription>Choose a town, region or country. If there are no nearby stations, we’ll look farther afield.</DialogDescription>
        </div>
        {area && <div className="flex items-center justify-between gap-2 text-sm"><span>{areaName(area)}</span>
          <Button variant="secondary" size="sm" onClick={() => choose(null)}>Clear location</Button></div>}
        <div className="space-y-2">
          <Button variant="secondary" className="w-full" disabled={busy} onClick={locate}>
            <LocateFixed />{busy ? "Finding your area…" : "Use approximate location"}
          </Button>
          <p className="text-xs leading-relaxed text-muted-foreground">Only when you click, this browser contacts icanhazgeoip.com to estimate your location from your IP. This tab remembers the estimate for up to 12 hours or until you reload. Manual choices are saved on this device. To find stations, Tacet sends your selected area (including approximate coordinates when available) to Radio Browser. Clear your location to stop these lookups.</p>
          {error && <p role="alert" className="text-sm text-rose-300">Couldn’t find your area. Choose a place below or try again later.</p>}
        </div>
        <Input value={filter} onChange={e => setFilter(e.target.value)} placeholder="Search places" aria-label="Search places" type="search" />
        <div className="-mx-2 min-h-24 max-h-72 overflow-y-auto overscroll-contain">
          {matches.map(([name, value]) => <button key={name} type="button" onClick={() => choose(value)}
            className="flex min-h-10 w-full cursor-pointer items-center gap-2 rounded-md p-2 text-left text-sm hover:bg-white/10 focus-visible:bg-white/10">
            <MapPin className="size-4 shrink-0 text-emerald-400" />{name}
          </button>)}
          {!matches.length && <p className="p-2 text-sm text-muted-foreground">No towns match. Try a region or country instead.</p>}
        </div>
      </DialogContent>
    </Dialog>
  );
}
