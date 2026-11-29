import { Loader2 } from "lucide-react";
import { cn } from "@/lib/utils";

export interface ActivityStage {
  id: string;
  label: string;
  pct?: number;
}

interface SettingsActivityStripProps {
  stages: ActivityStage[];
  accent?: "emerald" | "indigo";
}

export function SettingsActivityStrip({ stages, accent = "emerald" }: SettingsActivityStripProps) {
  if (stages.length === 0) return null;
  const spinnerColor = accent === "indigo" ? "text-indigo-400" : "text-emerald-400";
  const barColor = accent === "indigo" ? "bg-indigo-400" : "bg-emerald-400";

  return (
    <div
      role="status"
      aria-live="polite"
      className="rounded-xl border border-white/[0.07] bg-white/[0.03] px-3.5 py-3 space-y-2.5"
    >
      {stages.map((stage) => {
        const determinate = stage.pct !== undefined;
        return (
          <div key={stage.id} className="space-y-1.5">
            <div className="flex items-center justify-between gap-2 text-xs text-white/85">
              <span className="flex items-center gap-2 min-w-0 truncate">
                <Loader2 className={cn("h-3.5 w-3.5 shrink-0 animate-spin", spinnerColor)} />
                <span className="truncate">{stage.label}</span>
              </span>
              {determinate && (
                <span className="font-mono text-[11px] tabular-nums text-muted-foreground shrink-0">
                  {stage.pct}%
                </span>
              )}
            </div>
            <div
              role="progressbar"
              aria-label={stage.label}
              aria-valuenow={determinate ? stage.pct : undefined}
              aria-valuemin={determinate ? 0 : undefined}
              aria-valuemax={determinate ? 100 : undefined}
              className="h-1 w-full overflow-hidden rounded-full bg-white/[0.08]"
            >
              {determinate ? (
                <div
                  className={cn("h-full rounded-full transition-[width] duration-300 ease-out", barColor)}
                  style={{ width: `${stage.pct}%` }}
                />
              ) : (
                <div className={cn("h-full w-1/3 rounded-full animate-pulse", barColor)} />
              )}
            </div>
          </div>
        );
      })}
    </div>
  );
}
