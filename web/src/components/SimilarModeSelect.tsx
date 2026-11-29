import { useQuery } from "@tanstack/react-query";
import { tacetClient } from "@/api/client";
import type { SimilarMode } from "@/api/types";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { useDebugMode } from "@/lib/debugMode";
import { queryKeys } from "@/lib/query";
import { cn } from "@/lib/utils";

/**
 * Returns the default similarity mode for the current server state without firing extra
 * requests: uses `"personalized"` when the recommendation model & taste profile are loaded
 * (hydrated via SSE), else `"smart"`, avoiding a duplicate refetch when the model is off.
 */
export function useDefaultSimilarMode(): SimilarMode {
  const { data: rec } = useQuery({
    queryKey: queryKeys.recommendations.status,
    queryFn: ({ signal }) => tacetClient.getRecommendationsStatus({ signal }),
    staleTime: Number.POSITIVE_INFINITY,
  });
  if (!rec) return "personalized";
  return rec.loaded && (rec.tasteProfile?.clusters.length ?? 0) > 0 ? "personalized" : "smart";
}

const MODE_LABELS: Record<SimilarMode, string> = {
  personalized: "Personalized",
  smart: "Smart",
  sonic: "Sonically Similar",
  qobuz: "Qobuz",
};

interface SimilarModeSelectProps {
  mode: SimilarMode;
  availableModes?: SimilarMode[];
  onChange: (mode: SimilarMode) => void;
  className?: string;
}

/**
 * Compact inline selector for switching a similar-items shelf between Personalized (default
 * when a TasteProfile is active), Smart, Sonically Similar, and Qobuz. Only shown when
 * Developer mode is enabled and more than one mode is available.
 */
export function SimilarModeSelect({
  mode,
  availableModes,
  onChange,
  className,
}: SimilarModeSelectProps) {
  const [debugMode] = useDebugMode();
  const modes: SimilarMode[] =
    availableModes && availableModes.length > 0 ? availableModes : ["smart"];
  if (!debugMode || modes.length <= 1) {
    return null;
  }

  const effectiveMode = modes.includes(mode) ? mode : modes[0];

  return (
    <Select value={effectiveMode} onValueChange={(v) => onChange(v as SimilarMode)}>
      <SelectTrigger
        aria-label="Similarity source"
        className={cn("h-7 pl-3 pr-2 text-[11px] font-medium text-muted-foreground hover:text-foreground", className)}
      >
        <SelectValue />
      </SelectTrigger>
      <SelectContent align="end" onCloseAutoFocus={(e) => e.preventDefault()}>
        {modes.map((m) => (
          <SelectItem key={m} value={m}>
            {MODE_LABELS[m]}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}
