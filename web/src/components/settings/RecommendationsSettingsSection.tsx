import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Sparkles } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { tacetClient } from "@/api/client";
import { fmtCount } from "@/api/format";
import type { LibraryStatus, RecommendBundleVariant, RecommendStatus, SonicStatus } from "@/api/types";
import { type ActivityStage, SettingsActivityStrip } from "@/components/settings/SettingsActivityStrip";
import { SettingsCard, SettingsSectionHeader } from "@/components/settings/SettingsSection";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { queryKeys } from "@/lib/query";
import { cn } from "@/lib/utils";

const REC_VARIANT_OPTIONS: ReadonlyArray<{
  value: RecommendBundleVariant;
  label: string;
  size: string;
}> = [
  { value: "mini", label: "Mini", size: "474 MB" },
  { value: "lite", label: "Lite", size: "1.0 GB" },
  { value: "full", label: "Full", size: "3.2 GB" },
];

function variantLabel(variant: RecommendBundleVariant): string {
  return REC_VARIANT_OPTIONS.find((opt) => opt.value === variant)?.label ?? variant;
}

function formatSummarySubtitle(
  rec: RecommendStatus | undefined,
  sonic: SonicStatus | undefined,
  localConfigured: boolean,
): string {
  if (!rec && !sonic) return "Loading status…";

  if (rec?.downloading) {
    const prog = rec.downloadProgress;
    if (prog && prog.totalBytes > 0) {
      const pct = Math.min(100, Math.round((prog.downloadedBytes / prog.totalBytes) * 100));
      return `Downloading ${variantLabel(rec.variant)} model (${pct}%)…`;
    }
    return `Downloading ${variantLabel(rec.variant)} model…`;
  }
  if (rec?.loading) {
    return `Loading ${variantLabel(rec.variant)} model…`;
  }
  if (sonic?.downloading) {
    return "Downloading sonic audio model…";
  }
  if (sonic?.running) {
    return `Analyzing audio (${fmtCount(sonic.analyzedTracks)} of ${fmtCount(sonic.totalLocalTracks)})…`;
  }

  const parts: string[] = [];
  if (rec?.enabled) {
    if (rec.loaded) {
      parts.push(rec.modelVersion || `${variantLabel(rec.variant)} model`);
    } else if (rec.bundleReady) {
      parts.push(`${variantLabel(rec.variant)} downloaded`);
    } else {
      parts.push(`${variantLabel(rec.variant)} pending`);
    }
  }
  if (localConfigured && sonic?.enabled) {
    if (sonic.totalLocalTracks > 0) {
      parts.push(`${fmtCount(sonic.analyzedTracks)} of ${fmtCount(sonic.totalLocalTracks)} tracks analyzed`);
    } else if (sonic.modelsReady) {
      parts.push("Sonic ready");
    }
  }

  return parts.length > 0 ? parts.join(" · ") : "Off";
}

interface RecommendationsSettingsSectionProps {
  libraryStatus: LibraryStatus | null;
  onNotify?: (title: string, detail?: string) => void;
  onError?: (message: string) => void;
}

export function RecommendationsSettingsSection({
  libraryStatus,
  onNotify,
  onError,
}: RecommendationsSettingsSectionProps) {
  const queryClient = useQueryClient();
  const [recBusy, setRecBusy] = useState(false);
  const [sonicBusy, setSonicBusy] = useState(false);

  // Live updates arrive via SSE (`recommendations.status` / `sonic.status`) in useTacet;
  // these queries only hydrate on mount if not already populated by the SSE snapshot.
  const recQuery = useQuery({
    queryKey: queryKeys.recommendations.status,
    queryFn: ({ signal }) => tacetClient.getRecommendationsStatus({ signal }),
    staleTime: Number.POSITIVE_INFINITY,
  });

  const sonicQuery = useQuery({
    queryKey: queryKeys.sonic.status,
    queryFn: ({ signal }) => tacetClient.getSonicStatus({ signal }),
    staleTime: Number.POSITIVE_INFINITY,
  });

  const rec = recQuery.data;
  const sonic = sonicQuery.data;

  // Invalidate recommendation and discover views once background model/analysis work finishes.
  const prevSonicRunningRef = useRef(false);
  useEffect(() => {
    const running = Boolean(sonic?.running || sonic?.downloading);
    if (prevSonicRunningRef.current && !running && sonic && !sonic.lastError) {
      void queryClient.invalidateQueries({ queryKey: queryKeys.sonic.all });
      void queryClient.invalidateQueries({ queryKey: queryKeys.recommendations.all });
      void queryClient.invalidateQueries({ queryKey: queryKeys.discover.all });
    }
    prevSonicRunningRef.current = running;
  }, [sonic, queryClient]);

  const prevRecLoadedRef = useRef(false);
  useEffect(() => {
    const loaded = Boolean(rec?.loaded);
    if (!prevRecLoadedRef.current && loaded) {
      void queryClient.invalidateQueries({ queryKey: queryKeys.recommendations.all });
      void queryClient.invalidateQueries({ queryKey: queryKeys.discover.all });
    }
    prevRecLoadedRef.current = loaded;
  }, [rec?.loaded, queryClient]);

  const localConfigured = Boolean(libraryStatus?.configured);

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

  const handleToggleSonic = async (enabled: boolean) => {
    setSonicBusy(true);
    try {
      const next = await tacetClient.runSonic(enabled);
      queryClient.setQueryData(queryKeys.sonic.status, next);
      if (enabled) {
        onNotify?.(
          "Sonic Analysis Enabled",
          next.modelsReady
            ? "Analyzing local audio in the background…"
            : "Downloading audio model (~25 MB) and starting analysis…",
        );
      }
    } catch (err) {
      onError?.(err instanceof Error ? err.message : String(err));
    } finally {
      setSonicBusy(false);
    }
  };

  const handleRunSonic = async () => {
    setSonicBusy(true);
    try {
      const next = await tacetClient.runSonic();
      queryClient.setQueryData(queryKeys.sonic.status, next);
    } catch (err) {
      onError?.(err instanceof Error ? err.message : String(err));
    } finally {
      setSonicBusy(false);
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

  if (sonic?.downloading) {
    activeStages.push({
      id: "sonic-download",
      label: "Downloading audio model (~25 MB)…",
    });
  } else if (sonic?.running) {
    const pct =
      sonic.totalLocalTracks > 0
        ? Math.min(100, Math.round((sonic.analyzedTracks / sonic.totalLocalTracks) * 100))
        : 0;
    activeStages.push({
      id: "sonic-analyze",
      label: `Analyzing audio · ${fmtCount(sonic.analyzedTracks)} of ${fmtCount(sonic.totalLocalTracks)} tracks`,
      pct,
    });
  }

  const sonicActive = Boolean(sonic?.running || sonic?.downloading);
  const showPendingSonic =
    localConfigured && Boolean(sonic?.enabled) && !sonicActive && (sonic?.pendingTracks ?? 0) > 0;
  const tasteProfile = rec?.loaded && (rec.tasteProfile?.clusters.length ?? 0) > 0 ? rec.tasteProfile : null;
  const tasteGenres = tasteProfile
    ? Array.from(
        new Set(
          tasteProfile.clusters
            .flatMap((c) => c.topGenres)
            .map((g) => g.trim())
            .filter(Boolean),
        ),
      ).slice(0, 8)
    : [];

  return (
    <SettingsCard>
      <SettingsSectionHeader
        icon={<Sparkles className="h-5 w-5" />}
        iconClassName="bg-indigo-400/10 text-indigo-300 border-indigo-400/20"
        title="Recommendations"
        subtitle={formatSummarySubtitle(rec, sonic, localConfigured)}
        truncateSubtitle
      />

      {/* Transient Activity Strip (only visible while downloading/loading/analyzing) */}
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

      {sonic?.lastError && (
        <div
          role="alert"
          className="flex items-center justify-between gap-3 rounded-xl border border-red-500/25 bg-red-950/35 px-3.5 py-2 text-xs text-red-200"
        >
          <span className="truncate">Sonic analysis error: {sonic.lastError}</span>
          {sonic.enabled && !sonicActive && (
            <Button type="button" variant="ghost" size="sm" disabled={sonicBusy} onClick={() => void handleRunSonic()}>
              Retry
            </Button>
          )}
        </div>
      )}

      {showPendingSonic && !sonic?.lastError && (
        <div className="flex items-center justify-between gap-3 rounded-xl border border-white/[0.06] bg-white/[0.02] px-3.5 py-2 text-xs text-muted-foreground">
          <span>
            {fmtCount(sonic!.pendingTracks)} local {sonic!.pendingTracks === 1 ? "track" : "tracks"} awaiting sonic
            analysis
          </span>
          <Button type="button" variant="ghost" size="sm" disabled={sonicBusy} onClick={() => void handleRunSonic()}>
            Analyze
          </Button>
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
      </div>

      {/* Sonic Analysis */}
      {localConfigured && (
        <div className="border-t border-white/[0.06] pt-4 flex items-center justify-between gap-4">
          <div className="min-w-0">
            <div className="text-sm font-medium text-white">Sonic analysis</div>
            <p className="text-xs text-muted-foreground">
              Analyzes local audio (~25 MB model) to match tracks and albums by sound.
            </p>
            {sonic?.ffmpegAvailable === false && (
              <p className="text-xs text-amber-300/90 mt-1">Requires ffmpeg on the server.</p>
            )}
          </div>
          <Switch
            aria-label="Sonic analysis"
            checked={Boolean(sonic?.enabled)}
            disabled={sonicBusy || sonicQuery.isLoading || sonic?.ffmpegAvailable === false}
            onCheckedChange={(checked) => void handleToggleSonic(checked)}
          />
        </div>
      )}

      {/* Personal Taste Profile */}
      {tasteProfile && (
        <div className="border-t border-white/[0.06] pt-4 space-y-2.5">
          <div className="min-w-0">
            <div className="text-sm font-medium text-white">Taste profile</div>
            <p className="text-xs text-muted-foreground">
              {fmtCount(tasteProfile.itemCount)} matched{" "}
              {tasteProfile.itemCount === 1 ? "item" : "items"} across {tasteProfile.clusters.length}{" "}
              {tasteProfile.clusters.length === 1 ? "cluster" : "clusters"}
            </p>
          </div>
          {tasteGenres.length > 0 && (
            <div className="flex flex-wrap gap-1.5">
              {tasteGenres.map((genre) => (
                <span
                  key={genre}
                  className="rounded-full border border-white/[0.08] bg-white/[0.03] px-2.5 py-0.5 text-[11px] text-white/70"
                >
                  {genre}
                </span>
              ))}
            </div>
          )}
        </div>
      )}
    </SettingsCard>
  );
}
