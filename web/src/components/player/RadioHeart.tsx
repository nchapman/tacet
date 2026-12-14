import { Heart } from "lucide-react";
import type { RadioStation } from "@/api/types";
import { Button } from "@/components/ui/button";
import { useRadioLibrary } from "@/hooks/useRadioLibrary";
import { cn } from "@/lib/utils";

interface RadioHeartProps {
  stationId: string;
  station?: RadioStation;
  name: string;
  className?: string;
  library?: ReturnType<typeof useRadioLibrary>;
}

export function RadioHeart(props: RadioHeartProps) {
  return props.library ? <HeartButton {...props} library={props.library} /> : <ConnectedHeart {...props} />;
}

function ConnectedHeart(props: RadioHeartProps) {
  const library = useRadioLibrary();
  return <HeartButton {...props} library={library} />;
}

function HeartButton({ stationId: id, station, name, className, library }: RadioHeartProps & { library: ReturnType<typeof useRadioLibrary> }) {
  const known = library.stations.get(id) ?? station;
  const stationId = known?.aliases.find(alias => library.favorites.includes(alias) || library.isPending(alias)) ?? known?.id ?? id;
  const error = !library.errorStationId || library.errorStationId === stationId ? library.error : null;
  const saved = library.favorites.includes(stationId);
  const busy = library.isLoading || library.isPending(stationId);
  const label = saved ? `Remove ${name} from favorites` : `Add ${name} to favorites`;
  return (
    <Button
      type="button"
      variant="ghost"
      size="icon"
      aria-label={label}
      title={error?.message ?? label}
      aria-pressed={saved}
      aria-busy={busy}
      aria-disabled={busy}
      className={cn(
        "shrink-0 touch-manipulation pointer-coarse:size-11 hover:text-rose-400 active:scale-90",
        saved && "text-rose-400",
        busy && "cursor-wait",
        className,
      )}
      onKeyDown={(event) => {
        if (event.key === "Enter" || event.key === " ") event.stopPropagation();
      }}
      onClick={(event) => {
        event.stopPropagation();
        if (!busy) library.toggleFavorite(stationId, known);
      }}
    >
      <Heart size={16} aria-hidden="true" fill={saved ? "currentColor" : "none"} />
      {error && library.errorStationId && <span role="alert" className="sr-only">{error.message}</span>}
    </Button>
  );
}
