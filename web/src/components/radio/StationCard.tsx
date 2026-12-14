import { ExternalLink, Loader2, Play } from "lucide-react";
import type { RadioStation } from "@/api/types";
import { RadioHeart } from "@/components/player/RadioHeart";
import { AlbumArt } from "@/components/ui/artwork";
import { PlayingBars } from "@/components/ui/PlayingBars";
import type { useRadioLibrary } from "@/hooks/useRadioLibrary";
import { matchesStation } from "@/lib/internetRadio";
import { countryName } from "@/lib/radio/location";
import type { Motif } from "@/lib/radio/motifs";
import { RadioArt, StationMark } from "./RadioArt";

function website(value?: string) {
  if (!value || !/^https?:\/\//i.test(value.trim())) return;
  try {
    const url = new URL(value);
    if (!url.username && !url.password) return url.href;
  } catch { /* Invalid station link. */ }
}

export interface StationControls {
  library: ReturnType<typeof useRadioLibrary>;
  disabled: boolean;
  pendingId: string | null;
  playingId?: string;
  buffering: boolean;
  play: (id: string) => void;
}

type Variant = "preset" | "poster" | "local" | "directory";

export function StationCard({ station, controls, variant, motif }: {
  station: RadioStation; controls: StationControls; variant: Variant; motif?: Motif;
}) {
  const { id, name, genres, region, artworkUrl } = station;
  const country = countryName(station.countryCode);
  const homepage = website(station.homepage);
  const current = !!controls.playingId && matchesStation(station, controls.playingId);
  const starting = controls.pendingId === id;
  const status = starting ? "Starting…" : current ? (controls.buffering ? "Buffering…" : "Playing") : "";
  const play = {
    disabled: current || controls.disabled,
    "aria-label": starting ? `Starting ${name}…` : `Play ${name}`,
    onClick: () => controls.play(id),
    title: name,
  };
  const icon = status === "Playing" ? <PlayingBars /> : status ? <Loader2 className="size-4 animate-spin" />
    : <Play className="size-4 fill-current" aria-hidden="true" />;
  const heart = <RadioHeart library={controls.library} stationId={id} station={station} name={name}
    className={variant === "poster" ? "absolute right-3 top-3 bg-black/40 text-white backdrop-blur-sm hover:bg-black/65 aria-pressed:text-rose-300" : "-mr-1"} />;
  const location = [region, country].filter(Boolean).join(" · ");
  if (variant === "poster" && motif) {
    return (
      <li className="min-w-0">
        <div className="radio-poster">
          <RadioArt motif={motif} colors={station.artworkColors} />
          <button type="button" {...play} className="group absolute inset-0 flex items-end justify-between gap-2 p-4 text-left sm:p-[5%]">
            <span className="min-w-0">
              <span className="block truncate text-[10px] font-semibold tracking-[.13em] text-white/90 uppercase">{status || location || genres[0]}</span>
              <span className="mt-1 line-clamp-3 break-words text-[clamp(1.35rem,7.6cqw,2rem)] leading-[1.1] font-bold tracking-tight text-balance">{name}</span>
            </span>
            <span className="grid size-10 shrink-0 place-items-center rounded-full bg-white text-black transition-transform group-enabled:group-hover:scale-110">{icon}</span>
          </button>
          {heart}
        </div>
        {station.description && <p className="mt-2.5 text-[13px] leading-relaxed text-balance text-zinc-300/90">{station.description}</p>}
      </li>
    );
  }

  const mark = <StationMark id={id} name={name} colors={station.artworkColors} wide={variant === "preset"} />;
  const preset = variant === "preset";
  const detailed = variant === "directory";
  const meta = preset ? region || country || genres[0] : detailed
    ? [genres.join(", "), location].filter(Boolean).join(" · ")
    : [region || country, genres[0]].filter(Boolean).join(" · ");
  return (
    <li className={preset ? "relative min-w-0" : "flex min-w-0 items-center gap-1"}>
      <button type="button" {...play} className={`group min-w-0 text-left ${preset ? "block w-full" : "flex flex-1 items-center gap-3"}`}>
        <span className={`relative block shrink-0 ${preset ? "radio-preset-art mb-2" : "size-12 rounded-lg overflow-hidden"}`}>
          {artworkUrl && /^\/[^/\\\s]/.test(artworkUrl) ? <AlbumArt artworkUrl={artworkUrl} alt="" className="size-full [&_img]:object-contain" fallback={mark} /> : mark}
          <span className={`absolute inset-0 grid place-items-center rounded-lg bg-black/60 text-white transition-opacity ${status ? "" : "opacity-0 group-focus-visible:opacity-100 group-enabled:group-hover:opacity-100"}`}>{icon}</span>
        </span>
        <span className={`block min-w-0 ${preset ? "pr-9" : ""}`}>
          <span className={`block text-sm font-medium ${detailed ? "break-words" : "truncate"}`}>{name}</span>
          {detailed && station.description && <span className="block text-xs text-zinc-300">{station.description}</span>}
          <span title={meta} className={`block truncate text-xs ${status ? "text-emerald-300" : "text-muted-foreground"}`}>{status || meta || "Internet Radio"}</span>
        </span>
      </button>
      {detailed && homepage && <a href={homepage} target="_blank" rel="noopener noreferrer" aria-label={`${name} website`} title="Station website"
        className="grid size-9 shrink-0 place-items-center rounded-full text-muted-foreground hover:bg-white/10 hover:text-white"><ExternalLink className="size-3.5" /></a>}
      {preset ? <span className="absolute -bottom-0.5 right-0">{heart}</span> : heart}
    </li>
  );
}
