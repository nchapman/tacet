import { useQuery } from "@tanstack/react-query";
import { Heart } from "lucide-react";
import { useMemo } from "react";
import type { DirectoryStation, RadioCatalog } from "@/api/types";
import { Button } from "@/components/ui/button";
import { useRadioLibrary } from "@/hooks/useRadioLibrary";
import { directoryIdFor } from "@/lib/internetRadio";
import { queryKeys } from "@/lib/query";
import { cn } from "@/lib/utils";

interface RadioHeartProps {
  stationId: string;
  station?: DirectoryStation;
  directoryId?: string;
  name: string;
  className?: string;
  library?: ReturnType<typeof useRadioLibrary>;
}

export function RadioHeart(props: RadioHeartProps) {
  return props.library ? <HeartButton {...props} library={props.library} /> : <ConnectedHeart {...props} />;
}

function ConnectedHeart(props: RadioHeartProps) {
  const library = useRadioLibrary();
  // Recognize aliases already discovered in Radio without loading the catalog for playback.
  const { data } = useQuery<RadioCatalog>({ queryKey: queryKeys.radio.catalog, enabled: false });
  const curated = useMemo(() => data?.stations.find(s => s.id === props.stationId || directoryIdFor(s) === props.stationId),
    [data, props.stationId]);
  return <HeartButton {...props} library={library} stationId={curated?.id ?? props.stationId}
    directoryId={curated && directoryIdFor(curated)} />;
}

function HeartButton({ stationId: id, directoryId, station, name, className, library }: RadioHeartProps & { library: ReturnType<typeof useRadioLibrary> }) {
  const stationId = directoryId && (library.favorites.includes(directoryId) || library.isPending(directoryId)) ? directoryId : id;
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
        if (!busy) library.toggleFavorite(stationId, station);
      }}
    >
      <Heart size={16} aria-hidden="true" fill={saved ? "currentColor" : "none"} />
      {error && library.errorStationId && <span role="alert" className="sr-only">{error.message}</span>}
    </Button>
  );
}
