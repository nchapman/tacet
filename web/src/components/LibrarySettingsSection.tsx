import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, HardDrive, RefreshCw } from "lucide-react";
import { useState } from "react";
import { tacetClient } from "@/api/client";
import { fmtCount } from "@/api/format";
import type { LibraryStatus, QobuzStatus } from "@/api/types";
import { type ActivityStage, SettingsActivityStrip } from "@/components/SettingsActivityStrip";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { queryKeys } from "@/lib/query";
import { cn } from "@/lib/utils";

const SCAN_INTERVAL_OPTIONS = [
  { minutes: 0, label: "Off" },
  { minutes: 15, label: "15m" },
  { minutes: 30, label: "30m" },
  { minutes: 60, label: "1h" },
  { minutes: 360, label: "6h" },
  { minutes: 1440, label: "24h" },
] as const;

interface LibrarySettingsSectionProps {
  libraryStatus: LibraryStatus | null;
  qobuzStatus: QobuzStatus | null;
  libraryWatchEnabled: boolean;
  libraryScanIntervalMin: number;
  groupVersions: boolean;
  onLibraryWatchChange: (enabled: boolean) => void;
  onLibraryScanIntervalChange: (minutes: number) => void;
  onGroupVersionsChange: (enabled: boolean) => void;
  onError?: (message: string) => void;
}

function formatLibrarySubtitle(status: LibraryStatus | null): string {
  if (!status) return "Loading status…";
  const base = `${fmtCount(status.albums)} albums · ${fmtCount(status.tracks)} tracks`;
  const local = status.localAlbums ?? 0;
  const remote = status.remoteAlbums ?? 0;
  if (local > 0 && remote > 0) {
    return `${base} · ${fmtCount(local)} local, ${fmtCount(remote)} Qobuz`;
  }
  return base;
}

export function LibrarySettingsSection({
  libraryStatus,
  qobuzStatus,
  libraryWatchEnabled,
  libraryScanIntervalMin,
  groupVersions,
  onLibraryWatchChange,
  onLibraryScanIntervalChange,
  onGroupVersionsChange,
  onError,
}: LibrarySettingsSectionProps) {
  const queryClient = useQueryClient();
  const [scanStarting, setScanStarting] = useState(false);
  const [enrichBusy, setEnrichBusy] = useState(false);

  // Live updates arrive via SSE (`enrichment.status`) in useTacet;
  // this query only hydrates on mount if not already populated by the SSE snapshot.
  const enrichQuery = useQuery({
    queryKey: queryKeys.enrichment.status,
    queryFn: ({ signal }) => tacetClient.getEnrichmentStatus({ signal }),
    staleTime: Number.POSITIVE_INFINITY,
  });

  const enrich = enrichQuery.data;

  const localConfigured = Boolean(libraryStatus?.configured);
  const qobuzConnected = Boolean(qobuzStatus?.authenticated);
  const scanning = Boolean(libraryStatus?.scanning);

  const handleScan = async () => {
    setScanStarting(true);
    try {
      const provider = localConfigured ? (qobuzConnected ? "all" : "local") : "qobuz";
      await tacetClient.syncLibrary(provider, false);
    } catch (err) {
      onError?.(err instanceof Error ? err.message : String(err));
    } finally {
      setScanStarting(false);
    }
  };

  const handleRetryEnrichment = async () => {
    setEnrichBusy(true);
    try {
      const next = await tacetClient.runEnrichment(true);
      queryClient.setQueryData(queryKeys.enrichment.status, next);
    } catch (err) {
      onError?.(err instanceof Error ? err.message : String(err));
    } finally {
      setEnrichBusy(false);
    }
  };

  const activeStages: ActivityStage[] = [];
  if (scanning) {
    activeStages.push({ id: "scan", label: "Scanning library…" });
  }
  if (enrich?.running) {
    const done = Math.max(0, enrich.totalAlbums - enrich.pendingAlbums);
    const pct = enrich.totalAlbums > 0 ? Math.min(100, Math.round((done / enrich.totalAlbums) * 100)) : 0;
    activeStages.push({
      id: "enrich",
      label: `Enriching metadata · ${fmtCount(done)} of ${fmtCount(enrich.totalAlbums)} albums`,
      pct,
    });
  }

  const showFailedEnrich = !enrich?.running && (enrich?.failedAlbums ?? 0) > 0;
  const missingTracks = libraryStatus?.missingTracks ?? 0;

  return (
    <section className="rounded-2xl border border-white/[0.08] bg-white/[0.025] p-5 space-y-4">
      {/* Header + Primary Action */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-3 min-w-0">
          <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-emerald-400/10 text-emerald-300 border border-emerald-400/20">
            <HardDrive className="h-5 w-5" />
          </div>
          <div className="min-w-0">
            <h2 className="text-base font-semibold text-white">Library</h2>
            <p className="text-xs text-muted-foreground">{formatLibrarySubtitle(libraryStatus)}</p>
          </div>
        </div>

        <Button
          type="button"
          variant="secondary"
          size="sm"
          disabled={scanStarting || scanning}
          onClick={() => void handleScan()}
        >
          <RefreshCw className={cn("h-3.5 w-3.5", (scanStarting || scanning) && "animate-spin")} />
          {scanning ? "Scanning…" : localConfigured ? "Scan Library" : "Sync Library"}
        </Button>
      </div>

      {/* Activity Strip (scan / metadata enrichment) */}
      <SettingsActivityStrip stages={activeStages} accent="emerald" />

      {/* Actionable Attention Notices */}
      {enrich?.lastError && (
        <div
          role="alert"
          className="flex items-center justify-between gap-3 rounded-xl border border-red-500/25 bg-red-950/35 px-3.5 py-2 text-xs text-red-200"
        >
          <span className="truncate">Metadata enrichment error: {enrich.lastError}</span>
          {!enrich.running && (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled={enrichBusy}
              onClick={() => void handleRetryEnrichment()}
            >
              Retry
            </Button>
          )}
        </div>
      )}

      {missingTracks > 0 && (
        <p className="flex items-center gap-2 text-xs text-amber-200/80">
          <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-amber-300/80" />
          <span>
            {fmtCount(missingTracks)} local {missingTracks === 1 ? "track" : "tracks"} missing — they&apos;ll restore
            automatically if their drive reconnects.
          </span>
        </p>
      )}

      {showFailedEnrich && !enrich?.lastError && (
        <div className="flex items-center justify-between gap-3 rounded-xl border border-white/[0.06] bg-white/[0.02] px-3.5 py-2 text-xs text-muted-foreground">
          <span className="flex items-center gap-2">
            <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-amber-300/80" />
            {fmtCount(enrich!.failedAlbums)} {enrich!.failedAlbums === 1 ? "album" : "albums"} couldn&apos;t be
            enriched
          </span>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            disabled={enrichBusy}
            onClick={() => void handleRetryEnrichment()}
          >
            Retry
          </Button>
        </div>
      )}

      {/* Library Settings Rows */}
      {localConfigured && (
        <>
          <div className="border-t border-white/[0.06] pt-4 flex items-center justify-between gap-4">
            <div className="min-w-0">
              <div className="text-sm font-medium text-white">Watch for file changes</div>
              <p className="text-xs text-muted-foreground">
                Automatically update your library when local audio files are added, edited, or removed.
              </p>
            </div>
            <Switch
              aria-label="Watch for file changes"
              checked={libraryWatchEnabled}
              onCheckedChange={onLibraryWatchChange}
            />
          </div>

          <div className="border-t border-white/[0.06] pt-4 flex flex-wrap items-center justify-between gap-3">
            <div className="min-w-0">
              <div className="text-sm font-medium text-white">Scheduled scan</div>
              <p className="text-xs text-muted-foreground">
                Run a periodic background check. Helpful for network drives and NAS mounts.
              </p>
            </div>
            <div className="flex items-center gap-1 rounded-xl border border-white/[0.08] bg-white/[0.03] p-1">
              {SCAN_INTERVAL_OPTIONS.map((opt) => {
                const active = libraryScanIntervalMin === opt.minutes;
                return (
                  <button
                    key={opt.minutes}
                    type="button"
                    aria-pressed={active}
                    onClick={() => {
                      if (!active) onLibraryScanIntervalChange(opt.minutes);
                    }}
                    className={cn(
                      "rounded-lg px-2.5 py-1 text-xs font-medium transition-colors cursor-pointer",
                      active
                        ? "bg-white text-black"
                        : "text-muted-foreground hover:text-foreground hover:bg-white/[0.06]",
                    )}
                  >
                    {opt.label}
                  </button>
                );
              })}
            </div>
          </div>
        </>
      )}

      <div className="border-t border-white/[0.06] pt-4 flex items-center justify-between gap-4">
        <div className="min-w-0">
          <div className="text-sm font-medium text-white">Group album versions</div>
          <p className="text-xs text-muted-foreground">
            Combine multiple editions of the same album into a single entry.
          </p>
        </div>
        <Switch
          aria-label="Group album versions"
          checked={groupVersions}
          onCheckedChange={onGroupVersionsChange}
        />
      </div>
    </section>
  );
}
