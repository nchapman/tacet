import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Sparkles } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { tacetClient } from "@/api/client";
import { fmtCount } from "@/api/format";
import type { RecommendBundleVariant, RecommendStatus } from "@/api/types";
import { type ActivityStage, SettingsActivityStrip } from "@/components/settings/SettingsActivityStrip";
import { SettingsCard, SettingsSectionHeader } from "@/components/settings/SettingsSection";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { useDebugMode } from "@/lib/debugMode";
import { queryKeys } from "@/lib/query";
import { cn } from "@/lib/utils";

const REC_VARIANT_OPTIONS: ReadonlyArray<{
  value: RecommendBundleVariant;
  label: string;
  size: string;
}> = [
  { value: "mini", label: "Mini", size: "527 MB" },
  { value: "lite", label: "Lite", size: "1.0 GB" },
  { value: "full", label: "Full", size: "3.2 GB" },
];

function variantLabel(variant: RecommendBundleVariant): string {
  return REC_VARIANT_OPTIONS.find((opt) => opt.value === variant)?.label ?? variant;
}

function formatSummarySubtitle(rec: RecommendStatus | undefined): string {
  if (!rec) return "Loading status…";

  if (rec.downloading) {
    const prog = rec.downloadProgress;
    if (prog && prog.totalBytes > 0) {
      const pct = Math.min(100, Math.round((prog.downloadedBytes / prog.totalBytes) * 100));
      return `Downloading ${variantLabel(rec.variant)} model (${pct}%)…`;
    }
    return `Downloading ${variantLabel(rec.variant)} model…`;
  }
  if (rec.loading) {
    return `Loading ${variantLabel(rec.variant)} model…`;
  }

  if (rec.enabled) {
    if (rec.loaded) {
      return rec.modelVersion || `${variantLabel(rec.variant)} model`;
    }
    if (rec.bundleReady) {
      return `${variantLabel(rec.variant)} downloaded`;
    }
    return `${variantLabel(rec.variant)} pending`;
  }

  return "Off";
}

interface RecommendationsSettingsSectionProps {
  onNotify?: (title: string, detail?: string) => void;
  onError?: (message: string) => void;
}

export function RecommendationsSettingsSection({
  onNotify,
  onError,
}: RecommendationsSettingsSectionProps) {
  const queryClient = useQueryClient();
  const [debugMode] = useDebugMode();
  const [recBusy, setRecBusy] = useState(false);

  // Live updates arrive via SSE (`recommendations.status`) in useTacet; this query only
  // hydrates on mount if not already populated by the SSE snapshot.
  const recQuery = useQuery({
    queryKey: queryKeys.recommendations.status,
    queryFn: ({ signal }) => tacetClient.getRecommendationsStatus({ signal }),
    staleTime: Number.POSITIVE_INFINITY,
  });

  const rec = recQuery.data;

  // Invalidate recommendation and discover views once the model finishes loading.
  const prevRecLoadedRef = useRef(false);
  useEffect(() => {
    const loaded = Boolean(rec?.loaded);
    if (!prevRecLoadedRef.current && loaded) {
      void queryClient.invalidateQueries({ queryKey: queryKeys.recommendations.all });
      void queryClient.invalidateQueries({ queryKey: queryKeys.discover.all });
    }
    prevRecLoadedRef.current = loaded;
  }, [rec?.loaded, queryClient]);

  const handleUpdateRec = async (enabled: boolean, variant?: RecommendBundleVariant) => {
    setRecBusy(true);
    try {
      const next = await tacetClient.setRecommendationsConfig(enabled, variant);
      queryClient.setQueryData(queryKeys.recommendations.status, next);
      if (enabled && !next.loaded) {
        onNotify?.(
          "Music Graph Model Enabled",
          next.bundleReady
            ? "Loading recommendation model…"
            : `Downloading ${variantLabel(next.variant)} model (~${next.approxSizeMb} MB)…`,
        );
      }
    } catch (err) {
      onError?.(err instanceof Error ? err.message : String(err));
    } finally {
      setRecBusy(false);
    }
  };

  const activeStages: ActivityStage[] = [];
  if (rec?.downloading) {
    const prog = rec.downloadProgress;
    const pct =
      prog && prog.totalBytes > 0
        ? Math.min(100, Math.round((prog.downloadedBytes / prog.totalBytes) * 100))
        : undefined;
    const mbDone = prog ? Math.round(prog.downloadedBytes / (1024 * 1024)) : 0;
    const mbTotal = prog && prog.totalBytes > 0 ? Math.round(prog.totalBytes / (1024 * 1024)) : rec.approxSizeMb;
    const fileNote =
      prog && prog.totalFiles > 1
        ? ` · file ${Math.min(prog.completedFiles + 1, prog.totalFiles)}/${prog.totalFiles}`
        : "";
    activeStages.push({
      id: "rec-download",
      label: `Downloading ${variantLabel(rec.variant)} model · ${mbDone} / ${mbTotal} MB${fileNote}`,
      pct,
    });
  } else if (rec?.loading) {
    activeStages.push({
      id: "rec-load",
      label: `Loading ${variantLabel(rec.variant)} model…`,
    });
  }

  const tasteProfile = rec?.loaded && (rec.tasteProfile?.clusters.length ?? 0) > 0 ? rec.tasteProfile : null;
  // Present each cluster as a distinct "taste interest", largest share first. Weights are
  // normalized for display so the bars read as percentages regardless of how the model scales them.
  const tasteWeightTotal = tasteProfile
    ? tasteProfile.clusters.reduce((sum, c) => sum + Math.max(0, c.weight), 0)
    : 0;
  const tasteInterests = tasteProfile
    ? [...tasteProfile.clusters]
        .sort((a, b) => b.weight - a.weight)
        .map((c) => ({
          itemCount: c.itemCount,
          genres: Array.from(new Set(c.topGenres.map((g) => g.trim()).filter(Boolean))).slice(0, 4),
          pct: tasteWeightTotal > 0 ? Math.round((Math.max(0, c.weight) / tasteWeightTotal) * 100) : 0,
        }))
    : [];

  return (
    <SettingsCard>
      <SettingsSectionHeader
        icon={<Sparkles className="h-5 w-5" />}
        iconClassName="bg-indigo-400/10 text-indigo-300 border-indigo-400/20"
        title="Recommendations"
        subtitle={formatSummarySubtitle(rec)}
        truncateSubtitle
      />

      {/* Transient Activity Strip (only visible while downloading/loading) */}
      <SettingsActivityStrip stages={activeStages} accent="indigo" />

      {/* Actionable Attention Notices */}
      {rec?.lastError && (
        <div
          role="alert"
          className="flex items-center justify-between gap-3 rounded-xl border border-red-500/25 bg-red-950/35 px-3.5 py-2 text-xs text-red-200"
        >
          <span className="truncate">Model error: {rec.lastError}</span>
          {rec.enabled && !rec.downloading && !rec.loading && (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled={recBusy}
              onClick={() => void handleUpdateRec(true, rec.variant)}
            >
              Retry
            </Button>
          )}
        </div>
      )}

      {/* Music Graph Model */}
      <div className="border-t border-white/[0.06] pt-4 space-y-3">
        <div className="flex items-center justify-between gap-4">
          <div className="min-w-0">
            <div className="text-sm font-medium text-white">Music graph model</div>
            <p className="text-xs text-muted-foreground">
              Curates recommendations, radio, and Discover, privately, on your server.
            </p>
          </div>
          <Switch
            aria-label="Music graph model"
            checked={Boolean(rec?.enabled)}
            disabled={recBusy || recQuery.isLoading}
            onCheckedChange={(checked) => void handleUpdateRec(checked)}
          />
        </div>

        {/* Model size is a diagnostic control: Mini is baked into the server image; larger
            variants are opt-in under Developer / Debug mode. */}
        {debugMode && (
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-xs text-muted-foreground">Model size</span>
            <div className="flex items-center gap-1 rounded-xl border border-white/[0.08] bg-white/[0.03] p-1">
              {REC_VARIANT_OPTIONS.map((opt) => {
                const active = (rec?.variant ?? "mini") === opt.value;
                return (
                  <button
                    key={opt.value}
                    type="button"
                    aria-pressed={active}
                    disabled={recBusy || Boolean(rec?.downloading || rec?.loading)}
                    onClick={() => {
                      if (!active) void handleUpdateRec(Boolean(rec?.enabled), opt.value);
                    }}
                    className={cn(
                      "rounded-lg px-2.5 py-1 text-xs font-medium transition-colors cursor-pointer disabled:opacity-50",
                      active
                        ? "bg-white text-black"
                        : "text-muted-foreground hover:text-foreground hover:bg-white/[0.06]",
                    )}
                  >
                    {opt.label} <span className="opacity-70">{opt.size}</span>
                  </button>
                );
              })}
            </div>
          </div>
        )}
      </div>

      {/* Personal Taste Profile: one row per discovered interest, sized by its share of taste. */}
      {tasteProfile && (
        <div className="border-t border-white/[0.06] pt-4 space-y-3">
          <div className="min-w-0">
            <div className="text-sm font-medium text-white">Taste profile</div>
            <p className="text-xs text-muted-foreground">
              Your taste spans {tasteInterests.length}{" "}
              {tasteInterests.length === 1 ? "style" : "styles"} · {fmtCount(tasteProfile.itemCount)}{" "}
              matched {tasteProfile.itemCount === 1 ? "item" : "items"}
            </p>
          </div>
          <div className="space-y-2.5">
            {tasteInterests.map((interest) => (
              <div key={`${interest.genres.join("|")}-${interest.itemCount}`} className="space-y-1">
                <div className="flex items-center justify-between gap-2">
                  <div className="flex min-w-0 flex-wrap gap-1">
                    {interest.genres.length > 0 ? (
                      interest.genres.map((genre) => (
                        <span
                          key={genre}
                          className="rounded-full border border-white/[0.08] bg-white/[0.03] px-2 py-0.5 text-[11px] text-white/70"
                        >
                          {genre}
                        </span>
                      ))
                    ) : (
                      <span className="text-[11px] text-muted-foreground">Mixed styles</span>
                    )}
                  </div>
                  <span className="shrink-0 text-[11px] tabular-nums text-muted-foreground">
                    {interest.pct}% · {fmtCount(interest.itemCount)}
                  </span>
                </div>
                <div className="h-1 overflow-hidden rounded-full bg-white/[0.06]">
                  <div
                    className="h-full rounded-full bg-indigo-400/70"
                    style={{ width: `${interest.pct}%` }}
                  />
                </div>
              </div>
            ))}
          </div>
        </div>
      )}
    </SettingsCard>
  );
}