import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, Code2, Compass, Download, Laptop, Plus, Radio, RefreshCw, Server, Speaker } from "lucide-react";
import { useState } from "react";
import { tacetClient } from "@/api/client";
import { fmtCount } from "@/api/format";
import type { LibraryStatus, QobuzStatus, StreamMode, ZoneSnapshot } from "@/api/types";
import { LibrarySettingsSection } from "@/components/LibrarySettingsSection";
import { RecommendationsSettingsSection } from "@/components/RecommendationsSettingsSection";
import { Button } from "@/components/ui/button";
import { PageBody, PageHeader } from "@/components/ui/PageHeader";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import type { NativePlayerController } from "@/hooks/useNativePlayer";
import { useDebugMode } from "@/lib/debugMode";
import { invalidateQobuzLogout, QOBUZ_SEARCH_GC_TIME_MS, QOBUZ_SEARCH_STALE_TIME_MS, queryKeys } from "@/lib/query";
import { desktop } from "@/lib/platform";
import { checkForDesktopUpdate, installDesktopUpdate, type UpdateCheckResult } from "@/lib/updater";
import { cn } from "@/lib/utils";

interface SettingsViewProps {
  onChangeServer?: () => void;
  nativePlayer?: NativePlayerController;
  libraryStatus: LibraryStatus | null;
  qobuzStatus: QobuzStatus | null;
  streamMode: StreamMode;
  libraryWatchEnabled: boolean;
  libraryScanIntervalMin: number;
  groupVersions: boolean;
  discoverGenreIds: number[];
  zones: ZoneSnapshot[];
  discovering: boolean;
  onStreamModeChange: (mode: StreamMode) => void;
  onLibraryWatchChange: (enabled: boolean) => void;
  onLibraryScanIntervalChange: (minutes: number) => void;
  onGroupVersionsChange: (enabled: boolean) => void;
  onDiscoverGenreIdsChange: (ids: number[]) => void;
  onQobuzStatusChange: (status: QobuzStatus) => void;
  onDiscover: () => void;
  onOpenConnect: () => void;
  onGoToQobuz: () => void;
  onNotify?: (title: string, detail?: string) => void;
}

export function SettingsView({
  onChangeServer,
  nativePlayer,
  libraryStatus,
  qobuzStatus,
  streamMode,
  libraryWatchEnabled,
  libraryScanIntervalMin,
  groupVersions,
  discoverGenreIds,
  zones,
  discovering,
  onStreamModeChange,
  onLibraryWatchChange,
  onLibraryScanIntervalChange,
  onGroupVersionsChange,
  onDiscoverGenreIdsChange,
  onQobuzStatusChange,
  onDiscover,
  onOpenConnect,
  onGoToQobuz,
  onNotify,
}: SettingsViewProps) {
  const queryClient = useQueryClient();
  const [debugMode, setDebugMode] = useDebugMode();
  const [syncingQobuz, setSyncingQobuz] = useState(false);
  const [errMsg, setErrMsg] = useState("");
  const [updateChecking, setUpdateChecking] = useState(false);
  const [updateInstalling, setUpdateInstalling] = useState(false);
  const [updateProgressPct, setUpdateProgressPct] = useState<number | null>(null);
  const [updateState, setUpdateState] = useState<UpdateCheckResult | null>(null);
  const [updateNote, setUpdateNote] = useState<string | null>(null);

  const formatRejection = (e: unknown, fallback: string) =>
    typeof e === "string" && e.trim()
      ? e
      : e instanceof Error && e.message
        ? e.message
        : fallback;

  const handleCheckUpdate = async () => {
    setUpdateChecking(true);
    setUpdateNote(null);
    setErrMsg("");
    try {
      const res = await checkForDesktopUpdate();
      setUpdateState(res);
      if (!res) return;
      if (!res.configured) {
        setUpdateNote(`v${res.currentVersion} · Development build (auto-updates enabled in signed releases)`);
      } else if (!res.update) {
        setUpdateNote(`v${res.currentVersion} · Up to date`);
      }
    } catch (e) {
      setErrMsg(formatRejection(e, "Could not check for updates"));
    } finally {
      setUpdateChecking(false);
    }
  };

  const handleInstallUpdate = async () => {
    setUpdateInstalling(true);
    setUpdateProgressPct(0);
    setErrMsg("");
    try {
      await installDesktopUpdate(({ downloaded, total }) => {
        if (total && total > 0) {
          setUpdateProgressPct(Math.min(100, Math.round((downloaded / total) * 100)));
        }
      });
    } catch (e) {
      setErrMsg(formatRejection(e, "Could not install update"));
      setUpdateInstalling(false);
      setUpdateProgressPct(null);
    }
  };

  const discoverQuery = useQuery({
    queryKey: queryKeys.discover.feed([]),
    queryFn: ({ signal }) => tacetClient.getDiscover(undefined, { signal }),
    enabled: Boolean(qobuzStatus?.authenticated),
    staleTime: QOBUZ_SEARCH_STALE_TIME_MS,
    gcTime: QOBUZ_SEARCH_GC_TIME_MS,
  });
  const discoverGenres = discoverQuery.data?.genres ?? [];

  const toggleDiscoverGenre = (genreId: number) => {
    if (discoverGenreIds.includes(genreId)) {
      onDiscoverGenreIdsChange(discoverGenreIds.filter((id) => id !== genreId));
    } else {
      onDiscoverGenreIdsChange([...discoverGenreIds, genreId]);
    }
  };

  const handleSyncQobuz = async () => {
    setSyncingQobuz(true);
    setErrMsg("");
    try {
      await tacetClient.syncLibrary("qobuz", false);
    } catch (err) {
      setErrMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setSyncingQobuz(false);
    }
  };

  const handleLogoutQobuz = async () => {
    setErrMsg("");
    try {
      const st = await tacetClient.qobuzLogout();
      onQobuzStatusChange(st);
      invalidateQobuzLogout(queryClient);
      onNotify?.("Signed Out of Qobuz", "Your play history is preserved.");
    } catch (err) {
      setErrMsg(err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <div className="flex h-full min-h-0 flex-col">
      <PageHeader>
        <div className="w-full max-w-3xl">
          <h1 className="text-xl sm:text-2xl font-bold tracking-tight text-white">Settings</h1>
        </div>
      </PageHeader>

      <PageBody>
        <div className="max-w-3xl px-4 sm:px-8 pt-6 space-y-6">
        {errMsg && (
          <div role="alert" className="rounded-xl border border-red-500/30 bg-red-950/50 px-4 py-2.5 text-sm text-red-200">
            {errMsg}
          </div>
        )}

        {(onChangeServer || desktop) && (
          <section className="rounded-2xl border border-white/[0.08] bg-white/[0.025] p-5 space-y-4">
            {onChangeServer && (
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="flex min-w-0 items-center gap-3">
                  <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-white/[0.06] text-white/80 border border-white/[0.12]">
                    <Server className="h-5 w-5" />
                  </div>
                  <div className="min-w-0">
                    <h2 className="text-base font-semibold text-white">Tacet Server</h2>
                    <p className="truncate text-xs text-muted-foreground">
                      {tacetClient.resolveUrl("/").replace(/\/+$/, "")}
                    </p>
                  </div>
                </div>
                <Button type="button" variant="secondary" size="sm" onClick={onChangeServer}>
                  Change Server
                </Button>
              </div>
            )}

            {desktop && (
              <div
                className={cn(
                  "flex flex-wrap items-center justify-between gap-3",
                  onChangeServer && "border-t border-white/[0.06] pt-4",
                )}
              >
                <div className="min-w-0">
                  <div className="text-sm font-medium text-white">Desktop Updates</div>
                  <p className="text-xs text-muted-foreground">
                    {updateState?.update
                      ? `Version ${updateState.update.version} is ready to install.`
                      : updateNote || "Check GitHub Releases for newer versions of Tacet Desktop."}
                  </p>
                </div>
                {updateState?.update ? (
                  <Button
                    type="button"
                    size="sm"
                    disabled={updateInstalling}
                    onClick={() => void handleInstallUpdate()}
                  >
                    <Download className="h-3.5 w-3.5" />
                    {updateInstalling
                      ? updateProgressPct !== null
                        ? `Installing ${updateProgressPct}%…`
                        : "Installing…"
                      : `Install v${updateState.update.version}`}
                  </Button>
                ) : (
                  <Button
                    type="button"
                    variant="secondary"
                    size="sm"
                    disabled={updateChecking}
                    onClick={() => void handleCheckUpdate()}
                  >
                    <RefreshCw className={cn("h-3.5 w-3.5", updateChecking && "animate-spin")} />
                    {updateChecking ? "Checking…" : "Check for Updates"}
                  </Button>
                )}
              </div>
            )}
          </section>
        )}

        {/* Unified Library (Scan, Enrichment, and Organization Settings) */}
        <LibrarySettingsSection
          libraryStatus={libraryStatus}
          qobuzStatus={qobuzStatus}
          libraryWatchEnabled={libraryWatchEnabled}
          libraryScanIntervalMin={libraryScanIntervalMin}
          groupVersions={groupVersions}
          onLibraryWatchChange={onLibraryWatchChange}
          onLibraryScanIntervalChange={onLibraryScanIntervalChange}
          onGroupVersionsChange={onGroupVersionsChange}
          onError={setErrMsg}
        />

        {/* Recommendations (Model Bundle, Taste Profile, and Sonic Analysis) */}
        <RecommendationsSettingsSection
          libraryStatus={libraryStatus}
          onNotify={onNotify}
          onError={setErrMsg}
        />

        {/* Qobuz Account & Streaming Delivery */}
        <section className="rounded-2xl border border-white/[0.08] bg-white/[0.025] p-5 space-y-5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex items-center gap-3">
              <div className="flex h-10 w-10 items-center justify-center rounded-xl bg-sky-400/10 text-sky-300 border border-sky-400/20">
                <Radio className="h-5 w-5" />
              </div>
              <div>
                <h2 className="text-base font-semibold text-white">Qobuz</h2>
                <p className="text-xs text-muted-foreground">
                  {qobuzStatus?.authenticated
                    ? `Signed in as ${qobuzStatus.userName || "Account"}${qobuzStatus.subscription ? ` (${qobuzStatus.subscription})` : ""}`
                    : "Not connected"}
                </p>
              </div>
            </div>

            <div className="flex items-center gap-2">
              {qobuzStatus?.authenticated ? (
                <>
                  <Button type="button" variant="secondary" size="sm" disabled={syncingQobuz || Boolean(libraryStatus?.scanning)} onClick={() => void handleSyncQobuz()}>
                    Sync Favorites
                  </Button>
                  <Button type="button" variant="ghost" size="sm" onClick={() => void handleLogoutQobuz()}>
                    Sign Out
                  </Button>
                </>
              ) : (
                <Button type="button" size="sm" onClick={onGoToQobuz}>
                  Connect Qobuz
                </Button>
              )}
            </div>
          </div>

          {/* Delivery Mode Radio Cards */}
          <div className="space-y-2 border-t border-white/[0.06] pt-4">
            <div className="text-xs font-medium text-foreground/90">Stream Delivery Mode</div>
            <div className="grid sm:grid-cols-2 gap-2.5">
              <button
                type="button"
                onClick={() => onStreamModeChange("relay")}
                className={cn(
                  "rounded-xl border p-3.5 text-left transition-colors cursor-pointer",
                  streamMode === "relay"
                    ? "border-white/30 bg-white/[0.08]"
                    : "border-white/[0.08] bg-white/[0.02] hover:bg-white/[0.05]",
                )}
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="text-sm font-medium text-white">Relay</span>
                  {streamMode === "relay" && (
                    <span className="inline-flex items-center gap-1 text-[11px] font-medium text-white/90">
                      <Check className="h-3.5 w-3.5" />
                      Active
                    </span>
                  )}
                </div>
                <p className="mt-1 text-xs text-muted-foreground leading-relaxed">
                  Server terminates HTTPS and streams raw bit-perfect bytes over plain LAN HTTP.
                </p>
              </button>

              <button
                type="button"
                onClick={() => onStreamModeChange("direct")}
                className={cn(
                  "rounded-xl border p-3.5 text-left transition-colors cursor-pointer",
                  streamMode === "direct"
                    ? "border-white/30 bg-white/[0.08]"
                    : "border-white/[0.08] bg-white/[0.02] hover:bg-white/[0.05]",
                )}
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="text-sm font-medium text-white">Handoff</span>
                  {streamMode === "direct" && (
                    <span className="inline-flex items-center gap-1 text-[11px] font-medium text-white/90">
                      <Check className="h-3.5 w-3.5" />
                      Active
                    </span>
                  )}
                </div>
                <p className="mt-1 text-xs text-muted-foreground leading-relaxed">
                  Renderer streams HTTPS FLAC directly from Qobuz CDN. Zero audio traffic through the NAS.
                </p>
              </button>
            </div>
          </div>
        </section>

        {/* Discovery Preferences */}
        {qobuzStatus?.authenticated && discoverGenres.length > 0 && (
          <section className="rounded-2xl border border-white/[0.08] bg-white/[0.025] p-5 space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="flex items-center gap-3">
                <div className="flex h-10 w-10 items-center justify-center rounded-xl bg-[#d4af68]/10 text-[#dfc07b] border border-[#d4af68]/20">
                  <Compass className="h-5 w-5" />
                </div>
                <div>
                  <h2 className="text-base font-semibold text-white">Discovery Genres</h2>
                  <p className="text-xs text-muted-foreground">
                    {discoverGenreIds.length === 0
                      ? "Showing editorial picks across all genres on Home"
                      : `Filtering Home discovery shelves to ${fmtCount(discoverGenreIds.length)} favorite ${discoverGenreIds.length === 1 ? "genre" : "genres"}`}
                  </p>
                </div>
              </div>
              {discoverGenreIds.length > 0 && (
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  onClick={() => onDiscoverGenreIdsChange([])}
                >
                  Reset to All
                </Button>
              )}
            </div>

            <div className="flex flex-wrap gap-2" role="group" aria-label="Favorite discovery genres">
              <button
                type="button"
                aria-pressed={discoverGenreIds.length === 0}
                onClick={() => onDiscoverGenreIdsChange([])}
                className={cn(
                  "inline-flex items-center gap-1.5 rounded-full px-3 py-1.5 text-xs font-medium transition-colors cursor-pointer border",
                  discoverGenreIds.length === 0
                    ? "border-white bg-white text-black"
                    : "border-white/[0.08] bg-white/[0.04] text-muted-foreground hover:bg-white/[0.08] hover:text-foreground",
                )}
              >
                {discoverGenreIds.length === 0 && <Check className="h-3 w-3" />}
                All Genres
              </button>
              {discoverGenres.map((genre) => {
                const selected = discoverGenreIds.includes(genre.id);
                return (
                  <button
                    key={genre.id}
                    type="button"
                    aria-pressed={selected}
                    onClick={() => toggleDiscoverGenre(genre.id)}
                    className={cn(
                      "inline-flex items-center gap-1.5 rounded-full px-3 py-1.5 text-xs font-medium transition-colors cursor-pointer border",
                      selected
                        ? "border-white bg-white text-black"
                        : "border-white/[0.08] bg-white/[0.04] text-muted-foreground hover:bg-white/[0.08] hover:text-foreground",
                    )}
                  >
                    {selected && <Check className="h-3 w-3" />}
                    {genre.name}
                  </button>
                );
              })}
            </div>
          </section>
        )}

        {nativePlayer?.supported && (() => {
          const SYSTEM_DEFAULT_VALUE = "__system_default__";
          const isFallback = nativePlayer.status === "fallback";
          const selectedDevice = nativePlayer.devices.find((d) => d.id === nativePlayer.config.device);
          const hasDisconnectedSaved = Boolean(nativePlayer.config.device && !selectedDevice);
          const canExclusive =
            !isFallback &&
            Boolean(nativePlayer.config.device && (selectedDevice ? selectedDevice.supportsExclusive : true));
          const statusLabel = isFallback
            ? "System Default"
            : nativePlayer.status === "connected"
              ? nativePlayer.config.exclusive && nativePlayer.config.device
                ? `${nativePlayer.activeDeviceLabel} · Exclusive`
                : nativePlayer.activeDeviceLabel
              : "Connecting audio…";

          return (
            <section className="rounded-2xl border border-white/[0.08] bg-white/[0.025] p-5 space-y-4">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="flex items-center gap-3">
                  <div className="flex h-10 w-10 items-center justify-center rounded-xl bg-emerald-400/10 text-emerald-300 border border-emerald-400/20">
                    <Laptop className="h-5 w-5" />
                  </div>
                  <div>
                    <h2 className="text-base font-semibold text-white">Local Audio Output</h2>
                    <p className="text-xs text-muted-foreground">{statusLabel}</p>
                  </div>
                </div>
                {isFallback ? (
                  <Button type="button" variant="secondary" size="sm" onClick={nativePlayer.retryNative}>
                    <RefreshCw className="h-3.5 w-3.5" />
                    Retry
                  </Button>
                ) : (
                  <Button
                    type="button"
                    variant="secondary"
                    size="sm"
                    disabled={nativePlayer.devicesLoading}
                    onClick={() => void nativePlayer.refreshDevices()}
                  >
                    <RefreshCw className={cn("h-3.5 w-3.5", nativePlayer.devicesLoading && "animate-spin")} />
                    Refresh
                  </Button>
                )}
              </div>

              <div className="space-y-4 border-t border-white/[0.06] pt-4">
                <div className="flex flex-wrap items-center justify-between gap-4">
                  <div className="min-w-0">
                    <div className="text-sm font-medium text-white">Output Device</div>
                    <p className="text-xs text-muted-foreground mt-0.5">
                      {isFallback
                        ? nativePlayer.fallbackReason || "Device selection is unavailable on this connection."
                        : "Choose which audio output on this computer plays music."}
                    </p>
                  </div>
                  <Select
                    disabled={isFallback}
                    value={isFallback || !nativePlayer.config.device ? SYSTEM_DEFAULT_VALUE : nativePlayer.config.device}
                    onValueChange={(value) =>
                      nativePlayer.setDevice(value === SYSTEM_DEFAULT_VALUE ? "" : value)
                    }
                  >
                    <SelectTrigger aria-label="Local audio output device" className="w-full sm:w-64">
                      <SelectValue placeholder="System Default" />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value={SYSTEM_DEFAULT_VALUE}>System Default</SelectItem>
                      {nativePlayer.devices.map((d) => (
                        <SelectItem key={d.id} value={d.id}>
                          {d.description}
                        </SelectItem>
                      ))}
                      {hasDisconnectedSaved && (
                        <SelectItem value={nativePlayer.config.device}>
                          {nativePlayer.config.device} (disconnected)
                        </SelectItem>
                      )}
                    </SelectContent>
                  </Select>
                </div>

                {!isFallback && nativePlayer.devicesError && (
                  <p className="text-xs text-amber-300/90">{nativePlayer.devicesError}</p>
                )}

                <div className="flex items-center justify-between gap-4 border-t border-white/[0.06] pt-4">
                  <div className="min-w-0">
                    <label htmlFor="native-exclusive-switch" className="text-sm font-medium text-white cursor-pointer">
                      Exclusive Mode
                    </label>
                    <p className="text-xs text-muted-foreground mt-0.5">
                      {isFallback
                        ? "Unavailable while using system default audio."
                        : canExclusive
                          ? "Lock the selected DAC and match each track's native sample rate."
                          : "Select a specific audio device above to enable exclusive mode."}
                    </p>
                  </div>
                  <Switch
                    id="native-exclusive-switch"
                    disabled={!canExclusive}
                    checked={canExclusive && nativePlayer.config.exclusive}
                    onCheckedChange={nativePlayer.setExclusive}
                  />
                </div>
              </div>
            </section>
          );
        })()}

        {/* Playback Devices */}
        <section className="rounded-2xl border border-white/[0.08] bg-white/[0.025] p-5 space-y-4">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex items-center gap-3">
              <div className="flex h-10 w-10 items-center justify-center rounded-xl bg-violet-400/10 text-violet-300 border border-violet-400/20">
                <Speaker className="h-5 w-5" />
              </div>
              <div>
                <h2 className="text-base font-semibold text-white">Playback Devices</h2>
                <p className="text-xs text-muted-foreground">
                  {fmtCount(zones.length)} {zones.length === 1 ? "zone" : "zones"} available · monitored automatically
                </p>
              </div>
            </div>
            <div className="flex items-center gap-2">
              <Button type="button" variant="secondary" size="sm" disabled={discovering} onClick={onDiscover}>
                <RefreshCw className={cn("h-3.5 w-3.5", discovering && "animate-spin")} />
                {discovering ? "Scanning…" : "Scan Network"}
              </Button>
              <Button type="button" variant="ghost" size="sm" onClick={onOpenConnect}>
                <Plus className="h-3.5 w-3.5" />
                Connect URL
              </Button>
            </div>
          </div>

          <div className="border-t border-white/[0.06] pt-3">
            {zones.length === 0 ? (
              <p className="text-xs text-muted-foreground py-1">
                No playback devices found on the network yet. Click Scan Network or Connect URL to add one.
              </p>
            ) : (
              <ul className="divide-y divide-white/[0.05]">
                {zones.map((z) => {
                  const isPlaying = z.state === "playing";
                  const isPaused = z.state === "paused";
                  const kindLabel =
                    z.renderer.kind === "player"
                      ? "Remote Player"
                      : z.renderer.kind === "cast"
                        ? "Google Cast"
                        : z.renderer.kind === "openhome"
                          ? "OpenHome"
                          : "UPnP / DLNA";
                  const model = [z.renderer.manufacturer, z.renderer.model].filter(Boolean).join(" ");
                  const meta = [kindLabel, model, z.renderer.host].filter(Boolean).join(" · ");
                  return (
                    <li key={z.zoneId} className="flex items-center justify-between gap-3 py-2.5 first:pt-1 last:pb-0">
                      <div className="min-w-0">
                        <div className="truncate text-sm font-medium text-white">{z.renderer.name}</div>
                        <div className="truncate text-xs text-muted-foreground">{meta}</div>
                      </div>
                      <span className="shrink-0 inline-flex items-center gap-1.5 text-xs text-muted-foreground">
                        <span
                          className={cn(
                            "h-1.5 w-1.5 rounded-full",
                            isPlaying ? "bg-emerald-400" : isPaused ? "bg-white/60" : "bg-white/30",
                          )}
                        />
                        {isPlaying ? "Playing" : isPaused ? "Paused" : "Ready"}
                      </span>
                    </li>
                  );
                })}
              </ul>
            )}
          </div>
        </section>

        {/* Developer Mode */}
        <section className="rounded-2xl border border-white/[0.08] bg-white/[0.025] p-5">
          <div className="flex items-center justify-between gap-4">
            <div className="flex items-center gap-3 min-w-0">
              <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-white/[0.06] text-white/75 border border-white/[0.12]">
                <Code2 className="h-5 w-5" />
              </div>
              <div className="min-w-0">
                <h2 className="text-base font-semibold text-white">Developer mode</h2>
                <p className="text-xs text-muted-foreground">
                  Show diagnostic controls such as recommendation source switchers.
                </p>
              </div>
            </div>
            <Switch
              aria-label="Developer mode"
              checked={debugMode}
              onCheckedChange={setDebugMode}
            />
          </div>
        </section>
        </div>
      </PageBody>
    </div>
  );
}
