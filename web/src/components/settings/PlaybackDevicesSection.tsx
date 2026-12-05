import { Cast, MonitorPlay, Plus, Radio, RefreshCw, Speaker, Wifi, type LucideIcon } from "lucide-react";
import { fmtCount } from "@/api/format";
import type { ZoneSnapshot } from "@/api/types";
import { SettingsCard, SettingsSectionHeader } from "@/components/settings/SettingsSection";
import { Button } from "@/components/ui/button";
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
}

export function PlaybackDevicesSection({
  zones,
  discovering,
  onDiscover,
  onOpenConnect,
}: PlaybackDevicesSectionProps) {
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
                          <div className="min-w-0">
                            <div className="truncate text-sm font-medium text-white">{z.renderer.name}</div>
                            {metaLine ? (
                              <div className="truncate text-xs text-muted-foreground">{metaLine}</div>
                            ) : null}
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
                </section>
              );
            })}
          </div>
        )}
      </div>
    </SettingsCard>
  );
}
