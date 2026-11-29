import type { SimilarMode } from "@/api/types";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { useDebugMode } from "@/lib/debugMode";
import { cn } from "@/lib/utils";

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
