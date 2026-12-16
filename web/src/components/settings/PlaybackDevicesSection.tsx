import { useEffect, useState } from "react";
import { Cast, EyeOff, Lock, MonitorPlay, Pencil, Plus, Radio, RefreshCw, Speaker, Wifi, type LucideIcon } from "lucide-react";
import { fmtCount } from "@/api/format";
import { tacetClient } from "@/api/client";
import type { HiddenDevice, ZoneSnapshot } from "@/api/types";
import { DeviceEditDialog } from "@/components/settings/DeviceEditDialog";
import { SettingsCard, SettingsSectionHeader } from "@/components/settings/SettingsSection";
import { Button } from "@/components/ui/button";
import { deviceIconComponent, deviceKeyForZone } from "@/lib/deviceIcons";
import { groupZonesByProtocol, type ProtocolGroup } from "@/lib/protocols";
import { cn } from "@/lib/utils";

const PROTOCOL_ICON: Record<ProtocolGroup, LucideIcon> = {
  cast: Cast,
  openhome: Speaker,
  linkplay: Radio,
  upnp: Wifi,
  player: MonitorPlay,
  other: Speaker,
};

interface PlaybackDevicesSectionProps {
  zones: ZoneSnapshot[];
  discovering: boolean;
  onDiscover: () => void;
  onOpenConnect: () => void;
  /** Zone ids that belong to the app's own machine — shown with a "This device" badge. */
  localZoneIds?: string[];
  /**
   * Server transcode capability (ffmpeg), threaded into the device edit dialog
   * so quality gating matches the player path instead of a silent default.
   */
  transcodeAvailable: boolean;
}

export function PlaybackDevicesSection({
  zones,
  discovering,
  onDiscover,
  onOpenConnect,
  localZoneIds = [],
  transcodeAvailable,
}: PlaybackDevicesSectionProps) {
  const [editing, setEditing] = useState<ZoneSnapshot | null>(null);
  const localSet = new Set(localZoneIds);

  // Recovery list: hidden devices are absent from `zones`, so fetch them separately
  // and allow unhiding — any viewer can hide or unhide (list hygiene, not a control
  // boundary). Re-fetch when the visible zone count changes so a device hidden during
  // the session (not just before mount) surfaces here for recovery.
  const [hidden, setHidden] = useState<HiddenDevice[]>([]);
  const [actionError, setActionError] = useState<string | null>(null);
  const visibleCount = zones.length;
  useEffect(() => {
    let alive = true;
    tacetClient
      .listHiddenDevices()
      .then((d) => alive && setHidden(d))
      .catch(() => {
        /* offline: nothing to recover here */
      });
    return () => {
      alive = false;
    };
  }, [visibleCount]);

  // Hide straight from the row — no edit dialog. The server re-emits zones.updated,
  // so the row leaves the list on the next SSE frame; the explicit refetch below
  // keeps the recovery list current even if that frame is missed or delayed.
  const hide = async (zone: ZoneSnapshot) => {
    setActionError(null);
    try {
      await tacetClient.updateDevice(deviceKeyForZone(zone), { hidden: true });
    } catch (err) {
      setActionError(err instanceof Error ? err.message : "Failed to hide device");
      return;
    }
    // Mirror unhide()'s optimistic update: without it, a missed zones.updated
    // frame would leave the just-hidden device absent from both lists until
    // something else changes the zone count.
    try {
      setHidden(await tacetClient.listHiddenDevices());
    } catch {
      /* offline: the zones.updated-driven refetch still has it covered */
    }
  };

  const unhide = async (id: string) => {
    setActionError(null);
    try {
      await tacetClient.updateDevice(id, { hidden: false });
      setHidden((prev) => prev.filter((d) => d.id !== id));
    } catch (err) {
      setActionError(err instanceof Error ? err.message : "Failed to unhide device");
    }
  };
  return (
    <SettingsCard>
      <SettingsSectionHeader
        icon={<Speaker className="h-5 w-5" />}
        iconClassName="bg-violet-400/10 text-violet-300 border-violet-400/20"
        title="Playback Devices"
        subtitle={`${fmtCount(zones.length)} ${zones.length === 1 ? "zone" : "zones"} available · monitored automatically`}
        action={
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
        }
      />

      <div className="border-t border-white/[0.06] pt-3">
        {zones.length === 0 ? (
          <p className="text-xs text-muted-foreground py-1">
            No playback devices found on the network yet. Click Scan Network or Connect URL to add one.
          </p>
        ) : (
          <div className="space-y-4">
            {groupZonesByProtocol(zones).map(({ meta, zones: groupZones }) => {
              const Icon = PROTOCOL_ICON[meta.group];
              return (
                <section
                  key={meta.group}
                  aria-label={meta.label}
                  className="overflow-hidden rounded-xl border border-white/[0.08] bg-white/[0.015]"
                >
                  <div className="flex items-center justify-between gap-3 border-b border-white/[0.08] bg-white/[0.03] px-3 py-2">
                    <div className="flex min-w-0 items-center gap-2">
                      <Icon className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                      <h4 className="truncate text-[11px] font-semibold uppercase tracking-wider text-white/75">
                        {meta.label}
                      </h4>
                      <span className="shrink-0 rounded-full bg-white/[0.07] px-1.5 py-0.5 text-[10px] leading-none text-muted-foreground">
                        {groupZones.length}
                      </span>
                    </div>
                    <span className="shrink-0 text-[11px] text-muted-foreground/70">{meta.groupingHint}</span>
                  </div>
                  <ul>
                    {groupZones.map((z, i) => {
                      const isPlaying = z.state === "playing";
                      const isPaused = z.state === "paused";
                      const isLocal = localSet.has(z.zoneId);
                      const DeviceIcon = deviceIconComponent(z.icon);
                      const model = [z.renderer.manufacturer, z.renderer.model].filter(Boolean).join(" ");
                      const metaLine = [model, z.renderer.host].filter(Boolean).join(" · ");
                      return (
                        <li
                          key={z.zoneId}
                          className={cn(
                            "flex items-center justify-between gap-3 px-3 py-2.5",
                            i > 0 && "border-t border-white/[0.05]",
                          )}
                        >
                          <div className="flex min-w-0 items-center gap-2.5">
                            <span className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-white/[0.05] text-muted-foreground">
                              <DeviceIcon className="h-4 w-4" />
                            </span>
                            <div className="min-w-0">
                              <div className="flex min-w-0 items-center gap-1.5">
                                <span className="truncate text-sm font-medium text-white">{z.renderer.name}</span>
                                {isLocal ? (
                                  <span className="shrink-0 rounded-full bg-emerald-500/15 px-1.5 py-0.5 text-[10px] leading-none text-emerald-300">
                                    This device
                                  </span>
                                ) : null}
                                {z.private ? (
                                  <span
                                    className="inline-flex shrink-0 items-center gap-1 rounded-full bg-white/[0.05] px-1.5 py-0.5 text-[10px] leading-none text-muted-foreground"
                                    title="Private — control only from the host machine (reads stay open)"
                                  >
                                    <Lock className="h-2.5 w-2.5" />
                                    Private
                                  </span>
                                ) : null}
                              </div>
                              {metaLine ? (
                                <div className="truncate text-xs text-muted-foreground">{metaLine}</div>
                              ) : null}
                            </div>
                          </div>
                          <span className="flex shrink-0 items-center gap-2">
                            <span className="inline-flex items-center gap-1.5 text-xs text-muted-foreground">
                              <span
                                className={cn(
                                  "h-1.5 w-1.5 rounded-full",
                                  isPlaying ? "bg-emerald-400" : isPaused ? "bg-white/60" : "bg-white/30",
                                )}
                              />
                              {isPlaying ? "Playing" : isPaused ? "Paused" : "Ready"}
                            </span>
                            <button
                              type="button"
                              onClick={() => hide(z)}
                              aria-label={`Hide ${z.renderer.name}`}
                              title="Hide from device lists"
                              className="flex h-7 w-7 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-white/10 hover:text-foreground cursor-pointer"
                            >
                              <EyeOff className="h-3.5 w-3.5" />
                            </button>
                            <button
                              type="button"
                              onClick={() => setEditing(z)}
                              aria-label={`Edit ${z.renderer.name}`}
                              className="flex h-7 w-7 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-white/10 hover:text-foreground cursor-pointer"
                            >
                              <Pencil className="h-3.5 w-3.5" />
                            </button>
                          </span>
                        </li>
                      );
                    })}
                  </ul>
                </section>
              );
            })}
          </div>
        )}
      </div>
      {actionError ? (
        <p className="mt-2 text-[11px] text-red-400" role="alert">
          {actionError}
        </p>
      ) : null}
      {hidden.length > 0 ? (
        <div className="mt-3 border-t border-white/[0.06] pt-3">
          <div className="mb-2 flex items-center gap-2 text-[11px] font-semibold uppercase tracking-wider text-white/60">
            <EyeOff className="h-3.5 w-3.5" />
            Hidden devices ({hidden.length})
          </div>
          <ul className="space-y-1">
            {hidden.map((d) => {
              const label = d.displayName || d.name || d.id;
              return (
                <li
                  key={d.id}
                  className="flex items-center justify-between gap-3 rounded-lg border border-white/[0.06] bg-white/[0.02] px-3 py-2"
                >
                  <div className="min-w-0">
                    <div className="truncate text-sm text-white/80">{label}</div>
                    {label !== d.id ? (
                      <div className="truncate text-[11px] text-muted-foreground">{d.id}</div>
                    ) : null}
                  </div>
                  <button
                    type="button"
                    onClick={() => unhide(d.id)}
                    className="shrink-0 rounded-lg px-2 py-1 text-xs text-muted-foreground transition-colors hover:bg-white/10 hover:text-foreground cursor-pointer"
                  >
                    Unhide
                  </button>
                </li>
              );
            })}
          </ul>
        </div>
      ) : null}
      {editing ? (
        <DeviceEditDialog
          zone={editing}
          isLocal={localSet.has(editing.zoneId)}
          transcodeAvailable={transcodeAvailable}
          open={editing !== null}
          onOpenChange={(o) => !o && setEditing(null)}
        />
      ) : null}
    </SettingsCard>
  );
}
