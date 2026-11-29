import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Sparkles } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { tacetClient } from "@/api/client";
import { fmtCount } from "@/api/format";
import type { LibraryStatus, RecommendBundleVariant, RecommendStatus, SonicStatus } from "@/api/types";
import { type ActivityStage, SettingsActivityStrip } from "@/components/SettingsActivityStrip";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { queryKeys } from "@/lib/query";
import { cn } from "@/lib/utils";

const REC_VARIANT_OPTIONS: ReadonlyArray<{
  value: RecommendBundleVariant;
  label: string;
  size: string;
}> = [
  { value: "mini", label: "Mini", size: "~474 MB" },
  { value: "lite", label: "Lite", size: "~860 MB" },
  { value: "full", label: "Full", size: "~3.3 GB" },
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
    return `Analyzing local audio (${fmtCount(sonic.analyzedTracks)} of ${fmtCount(sonic.totalLocalTracks)})…`;
  }

  const parts: string[] = [];
  if (rec?.enabled) {
    if (rec.loaded) {
      parts.push(`${variantLabel(rec.variant)} model ready`);
      const clusters = rec.tasteProfile?.clusters.length ?? 0;
      if (clusters > 0) {
        parts.push(`${fmtCount(clusters)} taste ${clusters === 1 ? "cluster" : "clusters"}`);
      }
    } else if (rec.bundleReady) {
      parts.push(`${variantLabel(rec.variant)} bundle downloaded`);
    } else {
      parts.push(`${variantLabel(rec.variant)} bundle pending`);
    }
  }
  if (localConfigured && sonic?.enabled) {
    if (sonic.totalLocalTracks > 0) {
      parts.push(`${fmtCount(sonic.analyzedTracks)} of ${fmtCount(sonic.totalLocalTracks)} tracks analyzed`);
    } else if (sonic.modelsReady) {
      parts.push("Sonic ready");
    }
  }

  if (parts.length === 0) {
    return "Off · enable the model or sonic analysis to personalize recommendations";
  }
  return parts.join(" · ");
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
          "Recommendation Engine Enabled",
          next.bundleReady
            ? "Loading recommendation bundle…"
            : `Downloading ${next.variant} bundle (~${next.approxSizeMb} MB)…`,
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
      label: `Loading ${variantLabel(rec.variant)} recommendation model…`,
    });
  }

  if (sonic?.downloading) {
    activeStages.push({
      id: "sonic-download",
      label: "Downloading sonic audio model (~25 MB)…",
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
  const tasteClusters = rec?.tasteProfile?.clusters ?? [];

  return (
    <section className="rounded-2xl border border-white/[0.08] bg-white/[0.025] p-5 space-y-4">
      {/* Header */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-3 min-w-0">
          <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-indigo-400/10 text-indigo-300 border border-indigo-400/20">
            <Sparkles className="h-5 w-5" />
          </div>
          <div className="min-w-0">
            <h2 className="text-base font-semibold text-white">Recommendations</h2>
            <p className="text-xs text-muted-foreground truncate">
              {formatSummarySubtitle(rec, sonic, localConfigured)}
            </p>
          </div>
        </div>
      </div>

      {/* Download / Load / Audio Analysis Activity Strip */}
      <SettingsActivityStrip stages={activeStages} accent="indigo" />

      {/* Actionable Attention Notices */}
      {rec?.lastError && (
        <div
          role="alert"
          className="flex items-center justify-between gap-3 rounded-xl border border-red-500/25 bg-red-950/35 px-3.5 py-2 text-xs text-red-200"
        >
          <span className="truncate">Recommendation model error: {rec.lastError}</span>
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

      {/* Recommendation Engine & Model Bundle */}
      <div className="border-t border-white/[0.06] pt-4 space-y-3">
        <div className="flex items-center justify-between gap-4">
          <div className="min-w-0">
            <div className="text-sm font-medium text-white">Recommendation engine</div>
            <p className="text-xs text-muted-foreground">
              Offline music graph &amp; taste model powering Personalized Similar Albums, Artists, Tracks, Discover, and
              Radio. Downloads an opt-in model bundle on first use.
            </p>
            {rec?.enabled && !rec.downloading && !rec.loading && (
              <p className="mt-1 text-xs text-muted-foreground">
                {rec.loaded ? (
                  <span className="text-emerald-300/85">
                    Ready · {variantLabel(rec.variant)}
                    {rec.modelVersion ? ` (${rec.modelVersion})` : ""}
                  </span>
                ) : rec.bundleReady ? (
                  <span>Bundle downloaded ({variantLabel(rec.variant)})</span>
                ) : (
                  <span>Model bundle not downloaded yet (~{rec.approxSizeMb} MB)</span>
                )}
              </p>
            )}
          </div>
          <Switch
            aria-label="Recommendation engine"
            checked={Boolean(rec?.enabled)}
            disabled={recBusy || recQuery.isLoading}
            onCheckedChange={(checked) => void handleUpdateRec(checked)}
          />
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2">
          <span className="text-xs text-muted-foreground">Model bundle size</span>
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

        {rec?.loaded && rec.tasteProfile && tasteClusters.length > 0 && (
          <div className="rounded-xl border border-white/[0.06] bg-white/[0.02] px-3.5 py-2.5 space-y-2">
            <div className="flex items-center justify-between gap-2 text-xs">
              <span className="font-medium text-white/90">Library taste profile</span>
              <span className="text-muted-foreground">
                {fmtCount(rec.tasteProfile.itemCount)} {rec.tasteProfile.itemCount === 1 ? "album" : "albums"} ·{" "}
                {fmtCount(tasteClusters.length)} {tasteClusters.length === 1 ? "cluster" : "clusters"}
              </span>
            </div>
            <div className="flex flex-wrap gap-1.5">
              {tasteClusters.map((cluster, idx) => {
                const label = cluster.topGenres[0] ?? `Cluster ${idx + 1}`;
                const pct = Math.round(cluster.weight * 100);
                const detail = cluster.topGenres.length > 1 ? cluster.topGenres.join(" · ") : label;
                return (
                  <span
                    key={`${label}-${idx}`}
                    title={`${detail} (${cluster.itemCount} ${cluster.itemCount === 1 ? "album" : "albums"}, ${pct}%)`}
                    className="inline-flex items-center gap-1.5 rounded-full border border-white/[0.08] bg-white/[0.04] px-2.5 py-0.5 text-[11px] text-white/80"
                  >
                    <span>{label}</span>
                    <span className="font-mono text-[10px] text-muted-foreground tabular-nums">{pct}%</span>
                  </span>
                );
              })}
            </div>
          </div>
        )}
      </div>

      {/* Sonic Analysis */}
      {localConfigured && (
        <div className="border-t border-white/[0.06] pt-4 flex items-center justify-between gap-4">
          <div className="min-w-0">
            <div className="text-sm font-medium text-white">Sonic analysis</div>
            <p className="text-xs text-muted-foreground">
              Analyze local audio to find sonically similar local albums, artists, and tracks. Downloads a ~25 MB model
              on first use.
            </p>
            {sonic?.ffmpegAvailable === false ? (
              <p className="text-xs text-amber-300/90 mt-1">Requires ffmpeg on the server.</p>
            ) : (
              sonic?.enabled &&
              !sonicActive && (
                <p className="text-xs text-muted-foreground mt-1">
                  {sonic.modelsReady ? (
                    <span className="text-emerald-300/85">
                      Ready · {fmtCount(sonic.analyzedTracks)} of {fmtCount(sonic.totalLocalTracks)} local{" "}
                      {sonic.totalLocalTracks === 1 ? "track" : "tracks"} analyzed
                    </span>
                  ) : (
                    <span>Audio model not downloaded yet (~25 MB)</span>
                  )}
                </p>
              )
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
    </section>
  );
}
