import { Download, Laptop, RefreshCw, Server } from "lucide-react";
import { useState } from "react";
import { tacetClient } from "@/api/client";
import { SettingsCard, SettingsSectionHeader } from "@/components/settings/SettingsSection";
import { Button } from "@/components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import type { NativePlayerController } from "@/hooks/useNativePlayer";
import { desktop } from "@/lib/platform";
import { normalizeTailscaleUrl, rememberedServer, rememberedTailscaleServer } from "@/lib/serverConnection";
import { checkForDesktopUpdate, installDesktopUpdate, type UpdateCheckResult } from "@/lib/updater";
import { cn } from "@/lib/utils";

const SYSTEM_DEFAULT_VALUE = "__system_default__";

function formatRejection(e: unknown, fallback: string) {
  return typeof e === "string" && e.trim()
    ? e
    : e instanceof Error && e.message
      ? e.message
      : fallback;
}

interface ServerAndUpdatesSectionProps {
  onChangeServer?: () => void;
  onError: (msg: string) => void;
}

export function ServerAndUpdatesSection({ onChangeServer, onError }: ServerAndUpdatesSectionProps) {
  const [updateChecking, setUpdateChecking] = useState(false);
  const [updateInstalling, setUpdateInstalling] = useState(false);
  const [updateProgressPct, setUpdateProgressPct] = useState<number | null>(null);
  const [updateState, setUpdateState] = useState<UpdateCheckResult | null>(null);
  const [updateNote, setUpdateNote] = useState<string | null>(null);

  if (!onChangeServer && !desktop) return null;

  const handleCheckUpdate = async () => {
    setUpdateChecking(true);
    setUpdateNote(null);
    onError("");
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
      onError(formatRejection(e, "Could not check for updates"));
    } finally {
      setUpdateChecking(false);
    }
  };

  const handleInstallUpdate = async () => {
    setUpdateInstalling(true);
    setUpdateProgressPct(0);
    onError("");
    try {
      await installDesktopUpdate(({ downloaded, total }) => {
        if (total && total > 0) {
          setUpdateProgressPct(Math.min(100, Math.round((downloaded / total) * 100)));
        }
      });
    } catch (e) {
      onError(formatRejection(e, "Could not install update"));
      setUpdateInstalling(false);
      setUpdateProgressPct(null);
    }
  };

  const activeServerUrl = tacetClient.resolveUrl("/").replace(/\/+$/, "");
  const primaryServerUrl = rememberedServer().replace(/\/+$/, "") || activeServerUrl;
  const tailscaleFallbackUrl = normalizeTailscaleUrl(rememberedTailscaleServer());
  const serverUrls = Array.from(
    new Set([primaryServerUrl, tailscaleFallbackUrl, activeServerUrl].filter((u): u is string => Boolean(u))),
  );

  return (
    <SettingsCard>
      {onChangeServer && (
        <SettingsSectionHeader
          icon={<Server className="h-5 w-5" />}
          title="Tacet Server"
          subtitle={
            <span className="flex flex-col gap-0.5">
              {serverUrls.map((url) => (
                <span
                  key={url}
                  className={cn(
                    "truncate font-mono",
                    url === activeServerUrl ? "font-semibold text-white/85" : "text-muted-foreground/75",
                  )}
                >
                  {url}
                </span>
              ))}
            </span>
          }
          action={
            <Button type="button" variant="secondary" size="sm" onClick={onChangeServer}>
              Change Server
            </Button>
          }
        />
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
    </SettingsCard>
  );
}

interface LocalAudioOutputSectionProps {
  nativePlayer?: NativePlayerController;
}

export function LocalAudioOutputSection({ nativePlayer }: LocalAudioOutputSectionProps) {
  if (!nativePlayer?.supported) return null;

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
    <SettingsCard>
      <SettingsSectionHeader
        icon={<Laptop className="h-5 w-5" />}
        iconClassName="bg-emerald-400/10 text-emerald-300 border-emerald-400/20"
        title="Local Audio Output"
        subtitle={statusLabel}
        action={
          isFallback ? (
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
          )
        }
      />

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
            onValueChange={(value) => nativePlayer.setDevice(value === SYSTEM_DEFAULT_VALUE ? "" : value)}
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

        <div className="flex items-center justify-between gap-4 border-t border-white/[0.06] pt-4">
          <div className="min-w-0">
            <label htmlFor="native-songcast-switch" className="text-sm font-medium text-white cursor-pointer">
              Songcast Group Leader
            </label>
            <p className="text-xs text-muted-foreground mt-0.5">
              Let other speakers join this computer and play in sync as one group. Changing this
              restarts the local endpoint.
            </p>
          </div>
          <Switch
            id="native-songcast-switch"
            checked={nativePlayer.config.songcastSender}
            onCheckedChange={nativePlayer.setSongcastSender}
          />
        </div>
      </div>
    </SettingsCard>
  );
}
